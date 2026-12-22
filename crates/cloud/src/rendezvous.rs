//! Nine-digit device registration with the rendezvous server, TOFU certificate pinning, and the
//! end-to-end TLS control channel over a punched UDP path (udp_control.rs).

use base64::{engine::general_purpose::STANDARD, Engine};
use remotecraft_core::{write_frame, Message};
use remotecraft_nat::{is_lan_or_private_ip, NatPolicy};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    net::SocketAddr,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    task::{Context, Poll},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};

pub type CloudError = String;
pub trait AsyncReadWrite: AsyncRead + AsyncWrite {}
impl<T: AsyncRead + AsyncWrite + ?Sized> AsyncReadWrite for T {}
pub type BoxStream = Box<dyn AsyncReadWrite + Unpin + Send>;

/// Format a `reqwest::Error` into a clean user-facing `CloudError` that NEVER exposes
/// server URLs, IP addresses, ports, API paths, or raw transport internals.
pub(crate) fn format_http_send_error(prefix: &str, err: &reqwest::Error) -> CloudError {
    tracing::debug!("{prefix}: {}", sanitize_error_message(&err.to_string()));
    if err.is_timeout() {
        format!("{prefix}：网络连接超时，请稍后重试")
    } else if err.is_connect() {
        format!("{prefix}：网络连接失败，请检查网络设置")
    } else {
        // Tell apart the cases that need different fixes: a certificate mismatch will never be
        // solved by "check your network", and a DNS failure points at the configured address.
        let raw = err.to_string().to_ascii_lowercase();
        if raw.contains("certificate") || raw.contains("tls") || raw.contains("handshake") {
            format!("{prefix}：安全连接失败（服务器证书校验未通过）")
        } else if raw.contains("dns") || raw.contains("resolve") || raw.contains("name or service") {
            format!("{prefix}：无法解析服务器地址，请检查服务配置")
        } else {
            format!("{prefix}：网络连接异常，请检查网络后重试")
        }
    }
}

/// Scrub any accidental URL (`https://...`), API path (`/v1/...`), or IPv4/IPv6 host:port
/// from an error message so server topology is never leaked to end users.
pub fn sanitize_error_message(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw.trim();
    while !rest.is_empty() {
        let lower = rest.to_ascii_lowercase();
        if lower.starts_with("for url (") {
            if let Some(end) = rest.find(')') {
                rest = rest[end + 1..].trim_start();
                continue;
            }
        }
        if lower.starts_with("https://")
            || lower.starts_with("http://")
            || lower.starts_with("wss://")
            || lower.starts_with("ws://")
            || lower.starts_with("tls://")
            || lower.starts_with("tcp://")
        {
            let cut = rest
                .find(|c: char| c.is_whitespace() || matches!(c, ')' | '）' | ']' | '"' | '\'' | '，' | ','))
                .unwrap_or(rest.len());
            rest = &rest[cut..];
            continue;
        }
        if rest.starts_with("/v1/") || rest.starts_with("/healthz") {
            let cut = rest
                .find(|c: char| c.is_whitespace() || matches!(c, ')' | '）' | ']' | '"' | '\'' | '，' | ','))
                .unwrap_or(rest.len());
            rest = &rest[cut..];
            continue;
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out.replace("()", "").replace("（）", "").trim().to_string()
}

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const OFFER_HTTP_TIMEOUT: Duration = Duration::from_millis(1500);

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CloudSettings {
    pub server_url: String,
    pub enrollment_key: String,
    /// Additional trust anchor scoped to this cloud and its relay connections.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_certificate_pem: Option<String>,
}

impl CloudSettings {
    pub fn validate(&self) -> Result<(), CloudError> {
        validate_server_url(&self.server_url)?;
        validate_ca(self.ca_certificate_pem.as_deref())?;
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct DeviceIdentity {
    pub device_code: String,
    pub device_token: String,
    pub certificate_der: Vec<u8>,
    pub private_key_der: Vec<u8>,
    pub server_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_certificate_pem: Option<String>,
}

impl DeviceIdentity {
    pub fn code(&self) -> &str {
        &self.device_code
    }

    pub fn fingerprint(&self) -> String {
        identity_fingerprint(self)
    }
}

/// TOFU (Trust-On-First-Use) pinned device certificate record stored in `known-hosts.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct KnownHost {
    pub fingerprint: String,
    pub first_seen_unix: u64,
    pub last_seen_unix: u64,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct PendingSession {
    pub session_id: String,
    pub host_token: String,
    /// The coordinator swaps UDP punch candidates (`/v1/sessions/{id}/udp`): the control
    /// channel may come over QUIC on a punched path (udp_control.rs).
    #[serde(default)]
    pub udp_control: bool,
    /// Whether the coordinator offers a TLS relay fallback (`relay_port`).
    #[serde(default = "default_true_bool")]
    pub relay: bool,
    /// TCP port of the coordinator's TLS relay, when offered.
    #[serde(default)]
    pub relay_port: Option<u16>,
    /// The coordinator multiplexes the relay onto its main HTTPS port as a WebSocket
    /// (`/relay-ws`) — reachable wherever the control channel is, regardless of whether
    /// the dedicated relay port is firewalled.
    #[serde(default)]
    pub relay_ws: bool,
}

#[derive(Deserialize)]
struct ViewerSession {
    session_id: String,
    viewer_token: String,
    certificate: String,
    #[serde(default = "default_true_bool")]
    relay: bool,
    #[serde(default)]
    relay_port: Option<u16>,
    #[serde(default)]
    relay_ws: bool,
}

static OVERRIDE_STATE_DIR: std::sync::OnceLock<std::sync::RwLock<Option<PathBuf>>> =
    std::sync::OnceLock::new();

/// Set an in-process state directory override (used on Android/iOS instead of mutating process
/// environment variables via `std::env::set_var`, which is unsafe across concurrent threads on Bionic).
pub fn set_state_dir_override(path: PathBuf) {
    let lock = OVERRIDE_STATE_DIR.get_or_init(|| std::sync::RwLock::new(None));
    if let Ok(mut guard) = lock.write() {
        *guard = Some(path);
    }
}

pub fn default_state_dir() -> PathBuf {
    if let Some(lock) = OVERRIDE_STATE_DIR.get() {
        if let Ok(guard) = lock.read() {
            if let Some(ref dir) = *guard {
                return dir.clone();
            }
        }
    }
    if let Some(path) = std::env::var_os("RC_STATE_DIR") {
        return PathBuf::from(path);
    }
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".remotecraft")
}

pub fn settings_path(state_dir: &Path) -> PathBuf {
    state_dir.join("cloud.json")
}
pub fn identity_path(state_dir: &Path) -> PathBuf {
    state_dir.join("host-identity.json")
}
pub fn access_code_path(state_dir: &Path) -> PathBuf {
    state_dir.join("host-access-code.json")
}
pub fn known_hosts_path(state_dir: &Path) -> PathBuf {
    state_dir.join("known-hosts.json")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredAccessCode {
    device_code: String,
    access_code: String,
    #[serde(default)]
    is_fixed: bool,
}

/// Generate a cryptographically random 6-digit numeric connection code (`100000`–`999999`).
pub fn generate_access_code() -> String {
    let mut buf = [0u8; 4];
    if rustls::crypto::ring::default_provider()
        .secure_random
        .fill(&mut buf)
        .is_err()
    {
        buf.copy_from_slice(&uuid::Uuid::new_v4().as_bytes()[..4]);
    }
    let val = 100_000u32 + (u32::from_le_bytes(buf) % 900_000);
    format!("{val:06}")
}

/// Normalize user-entered connection code: trims whitespace and strips spaces inside pure-digit codes (e.g. `482 917` -> `482917`).
pub fn normalize_access_code_input(raw: &str) -> String {
    let trimmed = raw.trim();
    if !trimmed.is_empty()
        && trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || c == ' ' || c == '-')
    {
        trimmed.chars().filter(|c| c.is_ascii_digit()).collect()
    } else {
        trimmed.to_string()
    }
}

/// Format a 6-digit connection code as `XXX XXX` (or 8-char code as `XXXX XXXX`) while keeping custom fixed passwords intact.
pub fn format_access_code_display(code: &str) -> String {
    let trimmed = code.trim();
    if trimmed.len() == 6 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
        format!("{} {}", &trimmed[..3], &trimmed[3..])
    } else if trimmed.len() == 8 && trimmed.bytes().all(|b| b.is_ascii_alphanumeric()) {
        format!("{} {}", &trimmed[..4], &trimmed[4..])
    } else {
        trimmed.to_string()
    }
}

pub fn save_local_access_code(
    state_dir: &Path,
    device_code: &str,
    access_code: &str,
) -> Result<(), CloudError> {
    save_local_access_code_with_mode(state_dir, device_code, access_code, false)
}

pub fn save_local_access_code_with_mode(
    state_dir: &Path,
    device_code: &str,
    access_code: &str,
    is_fixed: bool,
) -> Result<(), CloudError> {
    let normalized = normalize_device_code(device_code)?;
    if !(6..=128).contains(&access_code.chars().count()) {
        return Err("连接码需要 6–128 个字符".into());
    }
    fs::create_dir_all(state_dir).map_err(|_| "无法创建本地配置目录".to_string())?;
    let record = StoredAccessCode {
        device_code: normalized,
        access_code: access_code.to_string(),
        is_fixed,
    };
    write_private_json(&access_code_path(state_dir), &record)
}

pub fn load_local_access_code(
    state_dir: &Path,
    expected_device_code: &str,
) -> Result<Option<String>, CloudError> {
    Ok(load_local_access_code_with_mode(state_dir, expected_device_code)?.map(|(code, _)| code))
}

pub fn load_local_access_code_with_mode(
    state_dir: &Path,
    expected_device_code: &str,
) -> Result<Option<(String, bool)>, CloudError> {
    let expected = normalize_device_code(expected_device_code)?;
    let Some(record) = read_json::<StoredAccessCode>(&access_code_path(state_dir))? else {
        return Ok(None);
    };
    if normalize_device_code(&record.device_code).ok().as_deref() != Some(expected.as_str()) {
        return Ok(None);
    }
    if !(6..=128).contains(&record.access_code.chars().count()) {
        return Ok(None);
    }
    Ok(Some((record.access_code, record.is_fixed)))
}

fn peer_access_codes_path(state_dir: &Path) -> PathBuf {
    state_dir.join("peer-access-codes.json")
}

/// Persist the last verified connection code for a remote 9-digit `device_code` (`0600` private JSON)
/// so subsequent reconnects succeed in 1 click as long as the peer's connection code has not rotated.
pub fn save_peer_access_code(
    state_dir: &Path,
    device_code: &str,
    access_code: &str,
) -> Result<(), CloudError> {
    let code = normalize_device_code(device_code)?;
    let normalized_pw = normalize_access_code_input(access_code);
    if !(6..=128).contains(&normalized_pw.chars().count()) {
        return Err("连接码需要 6–128 个字符".into());
    }
    fs::create_dir_all(state_dir).map_err(|_| "无法创建本地配置目录".to_string())?;
    let path = peer_access_codes_path(state_dir);
    let mut map: BTreeMap<String, String> = read_json(&path)?.unwrap_or_default();
    if map.len() >= 128 && !map.contains_key(&code) {
        if let Some(oldest_key) = map.keys().next().cloned() {
            map.remove(&oldest_key);
        }
    }
    map.insert(code, normalized_pw);
    write_private_json(&path, &map)
}

/// Load a previously verified connection code for `device_code`, if cached locally.
pub fn load_peer_access_code(
    state_dir: &Path,
    device_code: &str,
) -> Result<Option<String>, CloudError> {
    let code = normalize_device_code(device_code)?;
    let Some(map) = read_json::<BTreeMap<String, String>>(&peer_access_codes_path(state_dir))?
    else {
        return Ok(None);
    };
    Ok(map
        .get(&code)
        .filter(|pw| (6..=128).contains(&pw.chars().count()))
        .cloned())
}

/// Invalidate any cached connection code for `device_code` (e.g. after remote host rotated its code).
pub fn clear_peer_access_code(state_dir: &Path, device_code: &str) -> Result<(), CloudError> {
    let code = normalize_device_code(device_code)?;
    let path = peer_access_codes_path(state_dir);
    let Some(mut map) = read_json::<BTreeMap<String, String>>(&path)? else {
        return Ok(());
    };
    if map.remove(&code).is_some() {
        write_private_json(&path, &map)?;
    }
    Ok(())
}

/// Compute uppercase colon-separated SHA-256 fingerprint (`AA:BB:CC:...`, 95 chars) of DER X.509 certificate.
pub fn certificate_fingerprint_sha256(cert_der: &[u8]) -> String {
    let digest = Sha256::digest(cert_der);
    let mut out = String::with_capacity(95);
    for (idx, byte) in digest.iter().enumerate() {
        if idx > 0 {
            out.push(':');
        }
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02X}");
    }
    out
}

/// Compute the verifiable SHA-256 certificate fingerprint for this Host's `DeviceIdentity`.
pub fn identity_fingerprint(identity: &DeviceIdentity) -> String {
    certificate_fingerprint_sha256(&identity.certificate_der)
}

fn short_fingerprint(fp: &str) -> &str {
    fp.get(..23).unwrap_or(fp)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn known_host_key(server_url: &str, device_code: &str) -> Result<String, CloudError> {
    validate_server_url(server_url)?;
    let code = normalize_device_code(device_code)?;
    let canonical = server_url.trim_end_matches('/');
    Ok(format!("{canonical}|{code}"))
}

pub fn load_known_hosts(state_dir: &Path) -> Result<BTreeMap<String, KnownHost>, CloudError> {
    Ok(read_json(&known_hosts_path(state_dir))?.unwrap_or_default())
}

/// Remove a saved TOFU device fingerprint from `known-hosts.json` so a re-enrolled device can be trusted anew.
pub fn clear_known_host(
    state_dir: &Path,
    server_url: &str,
    device_code: &str,
) -> Result<(), CloudError> {
    let key = known_host_key(server_url, device_code)?;
    let code = normalize_device_code(device_code)?;
    let raw_key = format!("{server_url}|{code}");
    let path = known_hosts_path(state_dir);
    if !path.exists() {
        return Ok(());
    }
    let _guard = KnownHostsLock::acquire(&state_dir.join("known-hosts.lock"))?;
    let mut hosts = load_known_hosts(state_dir)?;
    let removed_a = hosts.remove(&key).is_some();
    let removed_b = hosts.remove(&raw_key).is_some();
    if removed_a || removed_b {
        write_private_json(&path, &hosts)?;
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TofuOutcome {
    New,
    Trusted,
    Updated,
}

fn verify_or_record_known_host(
    state_dir: &Path,
    server_url: &str,
    device_code: &str,
    cert_der: &[u8],
) -> Result<(String, TofuOutcome), CloudError> {
    let key = known_host_key(server_url, device_code)?;
    let code = normalize_device_code(device_code)?;
    let raw_key = format!("{server_url}|{code}");
    let fp = certificate_fingerprint_sha256(cert_der);
    let now = unix_now();

    fs::create_dir_all(state_dir).map_err(|e| format!("无法创建状态目录：{e}"))?;
    let _guard = KnownHostsLock::acquire(&state_dir.join("known-hosts.lock"))?;
    let path = known_hosts_path(state_dir);
    let mut hosts = load_known_hosts(state_dir)?;

    let existing = hosts
        .get(&key)
        .cloned()
        .or_else(|| hosts.remove(&raw_key));

    let outcome = match existing {
        None => {
            hosts.insert(
                key,
                KnownHost {
                    fingerprint: fp.clone(),
                    first_seen_unix: now,
                    last_seen_unix: now,
                },
            );
            write_private_json(&path, &hosts)?;
            TofuOutcome::New
        }
        Some(record) if record.fingerprint == fp => {
            hosts.insert(
                key,
                KnownHost {
                    fingerprint: fp.clone(),
                    first_seen_unix: record.first_seen_unix,
                    last_seen_unix: now.max(record.last_seen_unix),
                },
            );
            write_private_json(&path, &hosts)?;
            TofuOutcome::Trusted
        }
        Some(record) => {
            let trust_override =
                std::env::var("RC_TRUST_NEW_FINGERPRINT").as_deref() == Ok("1");
            if trust_override {
                std::env::remove_var("RC_TRUST_NEW_FINGERPRINT");
                hosts.insert(
                    key,
                    KnownHost {
                        fingerprint: fp.clone(),
                        first_seen_unix: now,
                        last_seen_unix: now,
                    },
                );
                write_private_json(&path, &hosts)?;
                TofuOutcome::Updated
            } else {
                let formatted = format_device_code(&code).unwrap_or(code);
                let old_short = short_fingerprint(&record.fingerprint);
                let new_short = short_fingerprint(&fp);
                return Err(format!(
                    "[TOFU_MISMATCH] 安全警告：设备 {formatted} 的证书指纹已变更（已信任指纹 {old_short}，当前指纹 {new_short}），已中止连接。若确认被控端已重装或重新注册，请选择信任新指纹后重试"
                ));
            }
        }
    };

    match outcome {
        TofuOutcome::New => emit_stdout_telemetry(format_args!("REMOTECRAFT_FINGERPRINT {fp} new")),
        TofuOutcome::Trusted => {
            emit_stdout_telemetry(format_args!("REMOTECRAFT_FINGERPRINT {fp} trusted"))
        }
        TofuOutcome::Updated => {
            emit_stdout_telemetry(format_args!("REMOTECRAFT_FINGERPRINT {fp} updated"))
        }
    }
    Ok((fp, outcome))
}

static SUPPRESS_STDOUT_TELEMETRY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);


#[inline]
fn emit_stdout_telemetry(args: std::fmt::Arguments<'_>) {
    if !SUPPRESS_STDOUT_TELEMETRY.load(std::sync::atomic::Ordering::Relaxed) {
        println!("{args}");
    }
}

pub fn normalize_device_code(input: &str) -> Result<String, CloudError> {
    let mut code = String::with_capacity(9);
    for byte in input.bytes() {
        match byte {
            b'0'..=b'9' => code.push(byte as char),
            b' ' | b'-' => {}
            _ => return Err("设备码必须是 9 位 ASCII 数字，可包含空格或短横杠".into()),
        }
    }
    if code.len() != 9 {
        return Err("设备码必须是 9 位数字".into());
    }
    Ok(code)
}

pub fn format_device_code(input: &str) -> Result<String, CloudError> {
    let code = normalize_device_code(input)?;
    Ok(format!("{} {} {}", &code[..3], &code[3..6], &code[6..]))
}

fn is_loopback_host(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    })
}

pub(crate) fn validate_server_url(raw: &str) -> Result<reqwest::Url, CloudError> {
    let url = reqwest::Url::parse(raw).map_err(|_| "云服务地址不是有效 URL".to_string())?;
    let _host = url
        .host_str()
        .ok_or_else(|| "云服务地址缺少主机名".to_string())?;
    let loopback = is_loopback_host(&url);
    if url.scheme() != "https" && !(url.scheme() == "http" && loopback) {
        return Err("云服务必须使用 HTTPS；仅本机回环地址允许 HTTP".into());
    }
    let authority = raw
        .split_once("://")
        .map(|(_, rest)| rest.split(['/', '?', '#']).next().unwrap_or(""))
        .unwrap_or("");
    if authority.contains('@')
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return Err("云服务地址只允许 HTTPS 源站地址，不得包含账号、密码、路径、查询或片段".into());
    }
    Ok(url)
}

pub(crate) fn endpoint(server_url: &str, path: &str) -> Result<reqwest::Url, CloudError> {
    validate_server_url(server_url)?
        .join(path)
        .map_err(|_| "服务配置无效".to_string())
}

fn validate_session_id(session_id: &str) -> Result<(), CloudError> {
    if session_id.is_empty()
        || session_id.len() > 128
        || !session_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("无效会话标识".into());
    }
    Ok(())
}

pub(crate) fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Option<T>, CloudError> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err("无法读取本地状态文件".into()),
    };
    if file.metadata().map_err(|_| "无法读取文件属性".to_string())?.len() > 128 * 1024 {
        return Err("本地配置文件过大".into());
    }
    serde_json::from_reader(file)
        .map(Some)
        .map_err(|_| "本地配置文件格式无效".into())
}

pub(crate) fn write_private_json<T: Serialize>(path: &Path, value: &T) -> Result<(), CloudError> {
    let parent = path
        .parent()
        .ok_or_else(|| "配置文件缺少父目录".to_string())?;
    fs::create_dir_all(parent).map_err(|e| format!("无法创建配置目录：{e}"))?;
    let temporary = parent.join(format!(".cloud-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temporary)
            .map_err(|e| format!("无法创建私密配置：{e}"))?;
        serde_json::to_writer_pretty(&mut file, value)
            .map_err(|e| format!("配置序列化失败：{e}"))?;
        file.write_all(b"\n").map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| format!("配置同步失败：{e}"))?;
        fs::rename(&temporary, path).map_err(|e| format!("配置保存失败：{e}"))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn bundled_settings_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(macos_dir) = exe.parent() {
            if let Some(contents_dir) = macos_dir.parent() {
                out.push(contents_dir.join("Resources").join("cloud.json"));
            }
            out.push(macos_dir.join("cloud.json"));
        }
    }
    out
}

pub fn load_settings(state_dir: &Path) -> Result<Option<CloudSettings>, CloudError> {
    let primary = settings_path(state_dir);
    let mut loaded_from_bundle = false;
    let settings: Option<CloudSettings> = match read_json(&primary)? {
        Some(s) => Some(s),
        None if !cfg!(test) => {
            let mut found = None;
            for cand in bundled_settings_candidates() {
                if let Ok(Some(s)) = read_json::<CloudSettings>(&cand) {
                    found = Some(s);
                    loaded_from_bundle = true;
                    break;
                }
            }
            found
        }
        None => None,
    };
    if let Some(settings) = &settings {
        settings.validate()?;
        if loaded_from_bundle {
            let _ = fs::create_dir_all(state_dir);
            let _ = write_private_json(&primary, settings);
        }
    }
    Ok(settings)
}

fn default_true_bool() -> bool {
    true
}

pub fn save_settings(settings: &CloudSettings, state_dir: &Path) -> Result<(), CloudError> {
    settings.validate()?;
    write_private_json(&settings_path(state_dir), settings)
}

pub fn load_identity(path: &Path) -> Result<Option<DeviceIdentity>, CloudError> {
    let identity: Option<DeviceIdentity> = read_json(path)?;
    if let Some(identity) = &identity {
        validate_server_url(&identity.server_url)?;
        validate_ca(identity.ca_certificate_pem.as_deref())?;
        if normalize_device_code(&identity.device_code)? != identity.device_code
            || identity.device_token.is_empty()
        {
            return Err("设备身份文件无效".into());
        }
        server_tls(identity)?;
    }
    Ok(identity)
}

#[allow(dead_code)]
fn parse_pem_certificates(pem: &str) -> Result<Vec<CertificateDer<'static>>, CloudError> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let mut out = Vec::new();
    let mut rest = pem;
    while let Some(s_idx) = rest.find(BEGIN) {
        let after_begin = &rest[s_idx + BEGIN.len()..];
        let Some(e_idx) = after_begin.find(END) else {
            return Err("云服务 CA 不是有效 PEM X.509 证书".into());
        };
        let b64: String = after_begin[..e_idx]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let der = STANDARD
            .decode(&b64)
            .map_err(|_| "云服务 CA 不是有效 PEM X.509 证书".to_string())?;
        if der.is_empty() {
            return Err("云服务 CA 不是有效 PEM X.509 证书".into());
        }
        out.push(CertificateDer::from(der));
        rest = &after_begin[e_idx + END.len()..];
    }
    if out.is_empty() {
        return Err("云服务 CA 不是有效 PEM X.509 证书".into());
    }
    Ok(out)
}

fn validate_ca(pem: Option<&str>) -> Result<(), CloudError> {
    if let Some(pem) = pem {
        if pem.is_empty() || pem.len() > 64 * 1024 {
            return Err("云服务 CA 证书为空或超过 64 KiB".into());
        }
        // A PEM bundle (leaf followed by its root) is legitimate input — an older relay hands
        // out exactly that — so every block is checked. reqwest's parser alone is not enough:
        // with rustls it accepts text that holds no certificate at all.
        parse_pem_certificates(pem)?;
    }
    Ok(())
}

fn ensure_rustls_crypto_provider() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}


fn http_client_with_timeout(ca: Option<&str>, timeout: Duration) -> Result<reqwest::Client, CloudError> {
    ensure_rustls_crypto_provider();
    static CLIENT_POOL: std::sync::OnceLock<
        std::sync::Mutex<BTreeMap<([u8; 32], u64, bool), reqwest::Client>>,
    > = std::sync::OnceLock::new();

    let use_sys_proxy = std::env::var_os("RC_USE_SYSTEM_PROXY").is_some();
    let ca_hash: [u8; 32] = match ca {
        Some(pem) => Sha256::digest(pem.as_bytes()).into(),
        None => [0u8; 32],
    };
    let key = (ca_hash, timeout.as_millis() as u64, use_sys_proxy);
    let pool = CLIENT_POOL.get_or_init(|| std::sync::Mutex::new(BTreeMap::new()));
    if let Ok(guard) = pool.lock() {
        if let Some(cached) = guard.get(&key) {
            return Ok(cached.clone());
        }
    }

    validate_ca(ca)?;
    let mut builder = reqwest::Client::builder();
    // Zero: no total limit, only one on connecting.
    builder = if timeout.is_zero() {
        builder.connect_timeout(Duration::from_secs(15))
    } else {
        builder.timeout(timeout)
    };
    let mut builder = builder
        .pool_idle_timeout(Duration::from_secs(90))
        .tcp_keepalive(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none());
    if !use_sys_proxy {
        builder = builder.no_proxy();
    }
    if let Some(ca) = ca {
        for cert in parse_pem_certificates(ca)? {
            builder = builder.add_root_certificate(
                reqwest::Certificate::from_der(cert.as_ref())
                    .map_err(|_| "安全证书无法加载".to_string())?,
            );
        }
    }
    let client = builder
        .build()
        .map_err(|_| "网络客户端初始化失败".to_string())?;
    if let Ok(mut guard) = pool.lock() {
        if guard.len() > 32 {
            guard.clear();
        }
        guard.insert(key, client.clone());
    }
    Ok(client)
}


pub(crate) fn http_client(ca: Option<&str>) -> Result<reqwest::Client, CloudError> {
    http_client_with_timeout(ca, REQUEST_TIMEOUT)
}

async fn response_json<T: for<'de> Deserialize<'de>>(
    response: reqwest::Response,
) -> Result<T, CloudError> {
    let status = response.status();
    if !status.is_success() {
        // Never echo server bodies: they might reflect passwords or bearer tokens.
        let reason = match status.as_u16() {
            401 | 403 => "认证失败、连接码错误或设备不在线",
            409 => "设备身份已存在，或当前会话已被使用",
            429 => "请求过于频繁，请稍后重试",
            _ => "请求未完成，请稍后重试",
        };
        return Err(format!("{reason}（{}）", status.as_u16()));
    }
    if response
        .content_length()
        .is_some_and(|length| length > 64 * 1024)
    {
        return Err("响应数据过大".into());
    }
    let mut response = response;
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format_http_send_error("读取响应失败", &e))?
    {
        if bytes.len() + chunk.len() > 64 * 1024 {
            return Err("响应数据过大".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| "响应数据格式无效".to_string())
}

fn generate_certificate() -> Result<(Vec<u8>, Vec<u8>), CloudError> {
    let certified = rcgen::generate_simple_self_signed(vec!["remotecraft".into()])
        .map_err(|e| format!("设备 TLS 证书生成失败：{e}"))?;
    Ok((
        certified.cert.der().to_vec(),
        certified.key_pair.serialize_der(),
    ))
}

// Keep the inode stable: deleting a lock file can let a racing process lock a
// different inode. flock is released by the kernel even after SIGKILL/crash.
struct RegistrationLock {
    _file: fs::File,
}
impl RegistrationLock {
    #[cfg(unix)]
    fn acquire(path: &Path) -> Result<Self, CloudError> {
        use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
            .map_err(|e| format!("无法打开设备注册锁：{e}"))?;
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let error = std::io::Error::last_os_error();
            return Err(if error.kind() == std::io::ErrorKind::WouldBlock {
                "另一个进程正在注册设备，请稍后重试".into()
            } else {
                format!("无法锁定设备注册状态：{error}")
            });
        }
        Ok(Self { _file: file })
    }

    #[cfg(windows)]
    fn acquire(path: &Path) -> Result<Self, CloudError> {
        use std::os::windows::fs::OpenOptionsExt;
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .share_mode(0)
            .open(path)
            .map_err(|e| {
                if e.raw_os_error() == Some(32) {
                    "另一个进程正在注册设备，请稍后重试".into()
                } else {
                    format!("无法打开设备注册锁：{e}")
                }
            })?;
        Ok(Self { _file: file })
    }

    #[cfg(not(any(unix, windows)))]
    fn acquire(path: &Path) -> Result<Self, CloudError> {
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .open(path)
            .map_err(|e| format!("无法打开设备注册锁：{e}"))?;
        Ok(Self { _file: file })
    }
}

/// Process-lifetime lease for temporary guest connection-code access ("允许他人远程连接").
///
/// Held exclusively by the open desktop app while the user switched guest access ON.
/// Released automatically by the OS kernel when toggled OFF, when the app exits (`⌘Q` / crash),
/// or across a machine reboot — keeping the lock file inode stable just like `RegistrationLock`.
pub struct GuestAccessLease {
    _file: fs::File,
}

impl GuestAccessLease {
    #[cfg(unix)]
    pub fn acquire(state_dir: &Path) -> Result<Self, CloudError> {
        use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
        fs::create_dir_all(state_dir).map_err(|e| format!("无法创建状态目录：{e}"))?;
        let path = state_dir.join("guest-access.lock");
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)
            .map_err(|e| format!("无法打开临时访问锁：{e}"))?;
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err("另一个窗口已开启临时远程连接".into());
        }
        Ok(Self { _file: file })
    }

    #[cfg(windows)]
    pub fn acquire(state_dir: &Path) -> Result<Self, CloudError> {
        use std::os::windows::fs::OpenOptionsExt;
        fs::create_dir_all(state_dir).map_err(|e| format!("无法创建状态目录：{e}"))?;
        // Clean up any stale pre-0.8.218 static marker so crashed installs self-heal immediately.
        let _ = fs::remove_file(state_dir.join("guest-access.active"));
        let path = state_dir.join("guest-access.lock");
        match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .share_mode(0)
            .open(&path)
        {
            Ok(file) => Ok(Self { _file: file }),
            Err(err) if err.raw_os_error() == Some(32) => {
                Err("另一个窗口已开启临时远程连接".into())
            }
            Err(err) => Err(format!("无法打开临时访问锁：{err}")),
        }
    }

    #[cfg(not(any(unix, windows)))]
    pub fn acquire(state_dir: &Path) -> Result<Self, CloudError> {
        fs::create_dir_all(state_dir).map_err(|e| format!("无法创建状态目录：{e}"))?;
        let path = state_dir.join("guest-access.lock");
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .open(&path)
            .map_err(|e| format!("无法打开临时访问锁：{e}"))?;
        Ok(Self { _file: file })
    }
}

/// Whether an active desktop session currently holds the temporary guest-access lease.
pub fn guest_access_active(state_dir: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
        let path = state_dir.join("guest-access.lock");
        let Ok(file) = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)
        else {
            return false;
        };
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock
        } else {
            unsafe {
                let _ = libc::flock(file.as_raw_fd(), libc::LOCK_UN);
            }
            false
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let _ = fs::remove_file(state_dir.join("guest-access.active"));
        let path = state_dir.join("guest-access.lock");
        if !path.exists() {
            return false;
        }
        match fs::OpenOptions::new().read(true).share_mode(0).open(&path) {
            Ok(_) => false,
            Err(err) => err.raw_os_error() == Some(32),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = state_dir;
        false
    }
}

/// Kernel-released exclusive lease held by the active `rc-host --cloud` serving `state_dir`.
///
/// Scoped strictly to `state_dir/cloud-host.lock` (never a global `pgrep` / `tasklist` scan),
/// so isolated/temp `RC_STATE_DIR` instances can never trick `rc-daemon` into leaving the real
/// user profile without a running host, and kernel automatic lock release on process termination
/// prevents stale PID false positives.
pub struct CloudHostLease {
    _file: fs::File,
}

impl CloudHostLease {
    pub fn try_acquire(state_dir: &Path) -> Result<Option<Self>, CloudError> {
        fs::create_dir_all(state_dir).map_err(|e| format!("无法创建状态目录：{e}"))?;
        let lock_path = state_dir.join("cloud-host.lock");
        #[cfg(unix)]
        {
            use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&lock_path)
                .map_err(|e| format!("无法打开云被控实例锁：{e}"))?;
            if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::WouldBlock {
                    return Ok(None);
                }
                return Err(format!("获取云被控实例锁失败：{err}"));
            }
            let _ = fs::write(
                state_dir.join("cloud-host.pid"),
                format!("{}\n", std::process::id()),
            );
            Ok(Some(Self { _file: file }))
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            match fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .share_mode(0)
                .open(&lock_path)
            {
                Ok(file) => {
                    let _ = fs::write(
                        state_dir.join("cloud-host.pid"),
                        format!("{}\n", std::process::id()),
                    );
                    Ok(Some(Self { _file: file }))
                }
                Err(err) if err.raw_os_error() == Some(32) => Ok(None),
                Err(err) => Err(format!("无法打开云被控实例锁：{err}")),
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .open(&lock_path)
                .map_err(|e| format!("无法打开云被控实例锁：{e}"))?;
            let _ = fs::write(
                state_dir.join("cloud-host.pid"),
                format!("{}\n", std::process::id()),
            );
            Ok(Some(Self { _file: file }))
        }
    }
}

/// Whether an active `rc-host --cloud` process currently holds the kernel lock for `state_dir`.
pub fn cloud_host_active(state_dir: &Path) -> bool {
    let lock_path = state_dir.join("cloud-host.lock");
    #[cfg(unix)]
    {
        use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
        let Ok(file) = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&lock_path)
        else {
            return false;
        };
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock
        } else {
            unsafe {
                let _ = libc::flock(file.as_raw_fd(), libc::LOCK_UN);
            }
            false
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        if !lock_path.exists() {
            return false;
        }
        match fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&lock_path)
        {
            Ok(_) => false,
            Err(err) => err.raw_os_error() == Some(32),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = lock_path;
        false
    }
}

struct KnownHostsLock {
    #[cfg(unix)]
    _file: fs::File,
}
impl KnownHostsLock {
    #[cfg(unix)]
    fn acquire(path: &Path) -> Result<Self, CloudError> {
        use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
            .map_err(|e| format!("无法打开已知主机锁：{e}"))?;
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) } != 0 {
            let error = std::io::Error::last_os_error();
            return Err(format!("无法锁定已知主机状态：{error}"));
        }
        Ok(Self { _file: file })
    }

    #[cfg(not(unix))]
    fn acquire(_path: &Path) -> Result<Self, CloudError> {
        Ok(Self {})
    }
}

fn detect_hardware_machine_seed() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/usr/sbin/ioreg")
            .args(["-rd1", "-c", "IOPlatformExpertDevice"])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            if line.contains("IOPlatformUUID") {
                if let Some((_, rhs)) = line.split_once('=') {
                    let cleaned = rhs.trim().trim_matches('"').trim();
                    if cleaned.len() >= 16 {
                        return Some(cleaned.to_ascii_lowercase());
                    }
                }
            }
        }
        None
    }
    #[cfg(target_os = "linux")]
    {
        for path in ["/etc/machine-id", "/var/lib/dbus/machine-id"] {
            if let Ok(raw) = fs::read_to_string(path) {
                let cleaned = raw.trim();
                if cleaned.len() >= 16 {
                    return Some(cleaned.to_ascii_lowercase());
                }
            }
        }
        None
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let out = std::process::Command::new("reg")
            .args([
                "query",
                r"HKLM\SOFTWARE\Microsoft\Cryptography",
                "/v",
                "MachineGuid",
            ])
            .creation_flags(0x0800_0000)
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        for line in text.lines() {
            if line.contains("MachineGuid") {
                if let Some(last) = line.split_whitespace().last() {
                    if last.len() >= 16 {
                        return Some(last.to_ascii_lowercase());
                    }
                }
            }
        }
        None
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        None
    }
}

/// Derive a deterministic hardware-scoped `(installation_id_uuid, reclaim_token)` when operating in
/// the real user state directory (`~/.remotecraft`), ensuring one physical machine only ever holds
/// a single 9-digit `device_code` even if local files are deleted and reinstalled.
fn resolve_machine_registration_ids(
    state_dir: &Path,
    server_url: &str,
) -> Result<(String, Option<String>), CloudError> {
    let installation_path = state_dir.join("installation-id.json");
    let reclaim_path = state_dir.join("reclaim-token.json");
    let is_production_state_dir =
        !cfg!(test) && std::env::var_os("RC_STATE_DIR").is_none();

    if is_production_state_dir {
        if let Some(hw_seed) = detect_hardware_machine_seed() {
            let canonical_srv = server_url.trim().trim_end_matches('/').to_ascii_lowercase();
            let mut h_inst = Sha256::new();
            h_inst.update(b"ddremote-hw-installation-v1:");
            h_inst.update(canonical_srv.as_bytes());
            h_inst.update(b":");
            h_inst.update(hw_seed.as_bytes());
            let digest_inst: [u8; 32] = h_inst.finalize().into();
            let mut uuid_bytes = [0u8; 16];
            uuid_bytes.copy_from_slice(&digest_inst[..16]);
            uuid_bytes[6] = (uuid_bytes[6] & 0x0f) | 0x50;
            uuid_bytes[8] = (uuid_bytes[8] & 0x3f) | 0x80;
            let hw_uuid = uuid::Uuid::from_bytes(uuid_bytes).to_string();

            let mut h_rec = Sha256::new();
            h_rec.update(b"ddremote-hw-reclaim-v1:");
            h_rec.update(canonical_srv.as_bytes());
            h_rec.update(b":");
            h_rec.update(hw_seed.as_bytes());
            let rec_hex = {
                let d = h_rec.finalize();
                let mut s = String::with_capacity(64);
                for b in d {
                    use std::fmt::Write as _;
                    let _ = write!(&mut s, "{b:02x}");
                }
                s
            };
            let _ = write_private_json(&installation_path, &hw_uuid);
            let _ = write_private_json(&reclaim_path, &rec_hex);
            return Ok((hw_uuid, Some(rec_hex)));
        }
    }

    let installation_id = match read_json::<String>(&installation_path)? {
        Some(value) => {
            uuid::Uuid::parse_str(&value).map_err(|_| "installation_id 文件无效".to_string())?;
            value
        }
        None => {
            let id = uuid::Uuid::new_v4().to_string();
            write_private_json(&installation_path, &id)?;
            id
        }
    };
    let reclaim_tok = if is_production_state_dir {
        match read_json::<String>(&reclaim_path)? {
            Some(v) if v.len() >= 16 => Some(v),
            _ => {
                let v = format!("{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple());
                let _ = write_private_json(&reclaim_path, &v);
                Some(v)
            }
        }
    } else {
        None
    };
    Ok((installation_id, reclaim_tok))
}

pub async fn register_host(
    settings: &CloudSettings,
    access_password: &str,
    name: &str,
    state_dir: &Path,
) -> Result<DeviceIdentity, CloudError> {
    settings.validate()?;
    if let Some(identity) = load_identity(&identity_path(state_dir))? {
        if validate_server_url(&identity.server_url)? != validate_server_url(&settings.server_url)?
        {
            return Err("设备身份属于另一云服务，请使用独立的状态目录或先注销旧设备".into());
        }
        return Ok(identity);
    }
    let initial_pw = normalize_access_code_input(access_password);
    if !(6..=128).contains(&initial_pw.chars().count()) {
        return Err("连接码需要 6–128 个字符".into());
    }
    if !(1..=128).contains(&name.trim().chars().count()) {
        return Err("设备名称需要 1–128 个字符".into());
    }
    fs::create_dir_all(state_dir).map_err(|e| format!("无法创建状态目录：{e}"))?;
    let lock_path = state_dir.join("register.lock");
    let _lock = RegistrationLock::acquire(&lock_path)?;
    if let Some(identity) = load_identity(&identity_path(state_dir))? {
        return Ok(identity);
    }
    let (installation_id, reclaim_token) =
        resolve_machine_registration_ids(state_dir, &settings.server_url)?;
    let (certificate_der, private_key_der) = generate_certificate()?;
    #[derive(Deserialize)]
    struct Registered {
        device_code: String,
        device_token: String,
    }
    let is_auto_six_digit =
        initial_pw.len() == 6 && initial_pw.bytes().all(|b| b.is_ascii_digit());
    let mut candidate_pw = initial_pw;
    let client = http_client(settings.ca_certificate_pem.as_deref())?;
    let reg_url = endpoint(&settings.server_url, "/v1/devices")?;
    let cert_b64 = STANDARD.encode(&certificate_der);
    let explicit_key = settings.enrollment_key.trim();
    let mut bearer_token: Option<String> = if !explicit_key.is_empty() {
        Some(explicit_key.to_string())
    } else {
        None
    };

    let mut registered_opt: Option<Registered> = None;
    let max_tries = if is_auto_six_digit { 6 } else { 1 };
    for attempt in 0..max_tries {
        let mut payload = serde_json::json!({
            "installation_id": installation_id,
            "name": name.trim(),
            "access_password": candidate_pw,
            "certificate": cert_b64,
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "version": env!("CARGO_PKG_VERSION"),
        });
        if let Some(ref rec) = reclaim_token {
            payload["reclaim_token"] = serde_json::Value::String(rec.clone());
        }
        let mut req = client.post(reg_url.clone());
        if let Some(ref tok) = bearer_token {
            req = req.bearer_auth(tok);
        }
        let mut response = req
            .json(&payload)
            .send()
            .await
            .map_err(|e| format_http_send_error("设备注册失败", &e))?;
        if response.status().as_u16() == 401 && explicit_key.is_empty() && bearer_token.is_some() {
            bearer_token = None;
            response = client
                .post(reg_url.clone())
                .json(&payload)
                .send()
                .await
                .map_err(|e| format_http_send_error("设备注册失败", &e))?;
        }
        if response.status().as_u16() == 409 && attempt + 1 < max_tries {
            candidate_pw = generate_access_code();
            continue;
        }
        registered_opt = Some(response_json(response).await?);
        break;
    }
    let registered = registered_opt.ok_or_else(|| "设备注册失败：无法分配唯一连接码".to_string())?;
    let device_code = normalize_device_code(&registered.device_code)?;
    if registered.device_token.is_empty() {
        return Err("设备令牌无效".into());
    }
    let identity = DeviceIdentity {
        device_code,
        device_token: registered.device_token,
        certificate_der,
        private_key_der,
        server_url: settings.server_url.clone(),
        ca_certificate_pem: settings.ca_certificate_pem.clone(),
    };
    write_private_json(&identity_path(state_dir), &identity)?;
    let _ = save_local_access_code(state_dir, &identity.device_code, &candidate_pw);
    Ok(identity)
}

pub async fn update_host_password(
    identity: &DeviceIdentity,
    access_password: &str,
    state_dir: &Path,
) -> Result<(), CloudError> {
    update_host_password_with_mode(identity, access_password, false, state_dir).await
}

pub async fn update_host_password_with_mode(
    identity: &DeviceIdentity,
    access_password: &str,
    is_fixed: bool,
    state_dir: &Path,
) -> Result<(), CloudError> {
    let mut candidate_pw = normalize_access_code_input(access_password);
    if !(6..=128).contains(&candidate_pw.chars().count()) {
        return Err("连接码需要 6–128 个字符".into());
    }
    let client = http_client(identity.ca_certificate_pem.as_deref())?;
    let url = endpoint(&identity.server_url, "/v1/devices/me/password")?;
    let max_tries = if !is_fixed && candidate_pw.len() == 6 && candidate_pw.bytes().all(|b| b.is_ascii_digit()) {
        6
    } else {
        1
    };
    for attempt in 0..max_tries {
        let body = serde_json::json!({ "access_password": candidate_pw });
        let response = match client
            .put(url.clone())
            .bearer_auth(&identity.device_token)
            .json(&body)
            .send()
            .await
        {
            Ok(r) => r,
            Err(_) => {
                tokio::time::sleep(Duration::from_millis(250)).await;
                client
                    .put(url.clone())
                    .bearer_auth(&identity.device_token)
                    .json(&body)
                    .send()
                    .await
                    .map_err(|e| format_http_send_error("更新连接码失败", &e))?
            }
        };
        if response.status().as_u16() == 409 {
            if attempt + 1 < max_tries {
                candidate_pw = generate_access_code();
                continue;
            }
            return Err("该连接码已被其他设备占用或与设备 ID 冲突，请更换其他连接码".into());
        }
        if !response.status().is_success() {
            response_json::<serde_json::Value>(response).await?;
        }
        save_local_access_code_with_mode(state_dir, &identity.device_code, &candidate_pw, is_fixed)?;
        return Ok(());
    }
    Err("无法分配唯一连接码，请稍后重试".into())
}

/// Rotate the coordinator's stored password hash to an unguessable 256-bit random token when
/// temporary guest access is off, without overwriting the user's saved local access-code file.
pub async fn lock_host_password(identity: &DeviceIdentity) -> Result<(), CloudError> {
    use rand::RngCore;
    let mut raw = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut raw);
    let mut lock_token = String::with_capacity(64);
    for byte in raw {
        use std::fmt::Write as _;
        let _ = write!(&mut lock_token, "{byte:02x}");
    }
    let client = http_client(identity.ca_certificate_pem.as_deref())?;
    let url = endpoint(&identity.server_url, "/v1/devices/me/password")?;
    let body = serde_json::json!({ "access_password": lock_token });
    let response = match client
        .put(url.clone())
        .bearer_auth(&identity.device_token)
        .json(&body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => {
            tokio::time::sleep(Duration::from_millis(250)).await;
            client
                .put(url)
                .bearer_auth(&identity.device_token)
                .json(&body)
                .send()
                .await
                .map_err(|e| format_http_send_error("锁定临时连接码失败", &e))?
        }
    };
    if !response.status().is_success() {
        response_json::<serde_json::Value>(response).await?;
    }
    Ok(())
}

pub async fn heartbeat(identity: &DeviceIdentity) -> Result<(), CloudError> {
    let response = http_client(identity.ca_certificate_pem.as_deref())?
        .post(endpoint(&identity.server_url, "/v1/heartbeat")?)
        .bearer_auth(&identity.device_token)
        .json(&serde_json::json!({
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "version": env!("CARGO_PKG_VERSION"),
        }))
        .send()
        .await
        .map_err(|e| format_http_send_error("状态同步失败", &e))?;
    if response.status().is_success() {
        Ok(())
    } else {
        response_json::<serde_json::Value>(response)
            .await
            .map(|_| ())
    }
}

pub async fn heartbeat_with_mode(
    identity: &DeviceIdentity,
    accept_code: bool,
) -> Result<(), CloudError> {
    let payload = serde_json::json!({
        "accept_code": accept_code,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "version": env!("CARGO_PKG_VERSION"),
    });
    let response = http_client(identity.ca_certificate_pem.as_deref())?
        .post(endpoint(&identity.server_url, "/v1/heartbeat")?)
        .bearer_auth(&identity.device_token)
        .json(&payload)
        .send()
        .await
        .map_err(|e| format_http_send_error("状态同步失败", &e))?;
    if response.status().is_success() {
        Ok(())
    } else {
        response_json::<serde_json::Value>(response).await.map(|_| ())
    }
}


/// Report that the desktop app is running, and whether it currently accepts sessions.
///
/// This keeps the roster honest when the app is open but remote access is off: the coordinator
/// marks the device present without advertising it as connectable.
pub async fn send_presence(identity: &DeviceIdentity, accepting: bool) -> Result<(), CloudError> {
    send_presence_with_mode(identity, accepting, accepting).await
}

pub async fn send_presence_with_mode(
    identity: &DeviceIdentity,
    accepting: bool,
    accept_code: bool,
) -> Result<(), CloudError> {
    let response = http_client(identity.ca_certificate_pem.as_deref())?
        .post(endpoint(&identity.server_url, "/v1/presence")?)
        .bearer_auth(&identity.device_token)
        .json(&serde_json::json!({
            "accepting": accepting,
            "accept_code": accept_code,
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "version": env!("CARGO_PKG_VERSION"),
        }))
        .send()
        .await
        .map_err(|e| format_http_send_error("在线状态同步失败", &e))?;
    if response.status().is_success() {
        Ok(())
    } else {
        response_json::<serde_json::Value>(response)
            .await
            .map(|_| ())
    }
}

pub async fn pending(identity: &DeviceIdentity) -> Result<Vec<PendingSession>, CloudError> {
    let response = http_client(identity.ca_certificate_pem.as_deref())?
        .get(endpoint(&identity.server_url, "/v1/sessions/pending")?)
        .bearer_auth(&identity.device_token)
        .send()
        .await
        .map_err(|e| format_http_send_error("读取连接请求失败", &e))?;
    response_json(response).await
}

pub async fn unregister_host(identity: &DeviceIdentity) -> Result<(), CloudError> {
    let response = http_client(identity.ca_certificate_pem.as_deref())?
        .delete(endpoint(&identity.server_url, "/v1/devices/me")?)
        .bearer_auth(&identity.device_token)
        .send()
        .await
        .map_err(|e| format_http_send_error("注销设备失败", &e))?;
    if response.status().is_success() {
        Ok(())
    } else {
        response_json::<serde_json::Value>(response)
            .await
            .map(|_| ())
    }
}

fn server_tls(identity: &DeviceIdentity) -> Result<rustls::ServerConfig, CloudError> {
    rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| format!("TLS 协议配置失败：{e}"))?
    .with_no_client_auth()
    .with_single_cert(
        vec![CertificateDer::from(identity.certificate_der.clone())],
        PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(identity.private_key_der.clone())),
    )
    .map_err(|e| format!("设备 TLS 身份无效：{e}"))
}

fn pinned_client_tls(certificate: &[u8]) -> Result<rustls::ClientConfig, CloudError> {
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(CertificateDer::from(certificate.to_vec()))
        .map_err(|e| format!("设备证书无效：{e}"))?;
    Ok(rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| format!("TLS 协议配置失败：{e}"))?
    .with_root_certificates(roots)
    .with_no_client_auth())
}

// The coordinator selects a relay origin. Long-lived device/enrollment credentials
// stay with the coordinator; this route is used only with a role session ticket.
pub async fn fetch_stun_servers(server_url: &str, ca: Option<&str>) -> Option<Vec<String>> {
    #[derive(Deserialize)]
    struct StunEnvelope {
        #[serde(default)]
        servers: Vec<String>,
    }
    let url = endpoint(server_url, "/v1/stun").ok()?;
    let client = http_client_with_timeout(ca, Duration::from_millis(1500)).ok()?;
    let response = client.get(url).send().await.ok()?;
    if !response.status().is_success() {
        return None;
    }
    let envelope: StunEnvelope = response.json().await.ok()?;
    let mut seen = std::collections::HashSet::new();
    let servers: Vec<String> = envelope
        .servers
        .into_iter()
        .filter(|server| valid_stun_endpoint(server))
        .filter(|server| seen.insert(server.clone()))
        .take(16)
        .collect();
    (!servers.is_empty()).then_some(servers)
}

fn valid_stun_endpoint(server: &str) -> bool {
    let trimmed = server.trim();
    if trimmed.is_empty() || trimmed.len() > 260 || trimmed != server {
        return false;
    }
    let Some((host, port)) = trimmed.rsplit_once(':') else {
        return false;
    };
    !host.is_empty()
        && !host.contains('/')
        && port.parse::<u16>().map(|value| value > 0).unwrap_or(false)
}

async fn resolve_stun_servers(
    server_url: &str,
    ca: Option<&str>,
    include_loopback: bool,
) -> Vec<String> {
    static STUN_CACHE: std::sync::OnceLock<
        std::sync::Mutex<BTreeMap<String, (std::time::Instant, Option<Vec<String>>)>>,
    > = std::sync::OnceLock::new();

    if std::env::var_os("RC_STUN_SERVERS").is_some() {
        return configured_stun_servers(include_loopback);
    }
    if include_loopback {
        return Vec::new();
    }
    let cache = STUN_CACHE.get_or_init(|| std::sync::Mutex::new(BTreeMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some((fetched_at, ref cached)) = guard.get(server_url) {
            let ttl = if cached.is_some() {
                Duration::from_secs(45)
            } else {
                Duration::from_secs(15)
            };
            if fetched_at.elapsed() < ttl {
                return cached
                    .clone()
                    .unwrap_or_else(|| configured_stun_servers(include_loopback));
            }
        }
    }
    let fetched = tokio::time::timeout(
        Duration::from_millis(800),
        fetch_stun_servers(server_url, ca),
    )
    .await
    .ok()
    .flatten();
    if let Ok(mut guard) = cache.lock() {
        if guard.len() > 32 {
            guard.clear();
        }
        guard.insert(
            server_url.to_string(),
            (std::time::Instant::now(), fetched.clone()),
        );
    }
    fetched.unwrap_or_else(|| configured_stun_servers(include_loopback))
}

fn configured_stun_servers(is_loopback_coordinator: bool) -> Vec<String> {
    if let Ok(raw) = std::env::var("RC_STUN_SERVERS") {
        return raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
    }
    if is_loopback_coordinator {
        Vec::new()
    } else {
        vec![
            "stun.miwifi.com:3478".to_string(),
            "stun.qq.com:3478".to_string(),
            "stun.cloudflare.com:3478".to_string(),
        ]
    }
}

const UDP_PEER_WAIT: Duration = Duration::from_secs(10);
/// How long the host keeps its punched sockets open for the viewer's QUIC connection.
const UDP_HOST_ACCEPT_WAIT: Duration = Duration::from_secs(12);

async fn post_udp_offer(
    server_url: &str,
    session_id: &str,
    role_token: &str,
    ca: Option<&str>,
    offer: &crate::udp_control::UdpOffer,
) -> Result<(), CloudError> {
    let url = endpoint(server_url, &format!("/v1/sessions/{session_id}/udp"))?;
    let client = http_client_with_timeout(ca, OFFER_HTTP_TIMEOUT)?;
    let resp = client
        .post(url)
        .bearer_auth(role_token)
        .json(offer)
        .send()
        .await
        .map_err(|e| format_http_send_error("提交打洞地址失败", &e))?;
    if resp.status().is_success() {
        Ok(())
    } else {
        Err(format!("服务器不接受打洞地址（HTTP {}）", resp.status().as_u16()))
    }
}

async fn poll_udp_peer(
    server_url: &str,
    session_id: &str,
    role_token: &str,
    ca: Option<&str>,
    wait: Duration,
) -> Result<crate::udp_control::UdpOffer, CloudError> {
    let url = endpoint(server_url, &format!("/v1/sessions/{session_id}/udp"))?;
    let client = http_client_with_timeout(ca, OFFER_HTTP_TIMEOUT)?;
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        if let Ok(resp) = client.get(url.clone()).bearer_auth(role_token).send().await {
            if !resp.status().is_success() {
                return Err(format!("服务器不提供打洞地址（HTTP {}）", resp.status().as_u16()));
            }
            let peer: crate::udp_control::UdpPeerResponse = response_json(resp).await?;
            if peer.ready {
                if let Some(token) = peer.token {
                    return Ok(crate::udp_control::UdpOffer { candidates: peer.candidates, token });
                }
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err("等待对端打洞地址超时".to_string());
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
}

fn filter_offer_candidates(offer: &mut crate::udp_control::UdpOffer, policy: NatPolicy) {
    if policy == NatPolicy::LanOnly {
        offer.candidates.retain(|raw| {
            raw.parse::<SocketAddr>()
                .map(|a| is_lan_or_private_ip(a.ip()))
                .unwrap_or(false)
        });
    }
}

async fn gather_udp_control(
    server_url: &str,
    ca: Option<&str>,
    policy: NatPolicy,
) -> Result<crate::udp_control::Gathered, CloudError> {
    let include_loopback = is_loopback_host(&validate_server_url(server_url)?);
    let stun = resolve_stun_servers(server_url, ca, include_loopback).await;
    let refs: Vec<&str> = stun.iter().map(String::as_str).collect();
    let mut gathered = crate::udp_control::gather(&refs).await?;
    filter_offer_candidates(&mut gathered.offer, policy);
    if gathered.offer.candidates.is_empty() {
        return Err("没有符合当前策略的打洞候选地址".to_string().into());
    }
    Ok(gathered)
}

/// Build a rustls client connector pinning the coordinator CA, shared by the relay
/// transports (dedicated TLS port and the WebSocket-multiplexed path).
fn relay_tls_connector(ca: Option<&str>) -> Result<tokio_rustls::TlsConnector, CloudError> {
    let pem = ca.ok_or_else(|| "中继连接需要服务器 CA 证书".to_string())?;
    let mut roots = rustls::RootCertStore::empty();
    for cert in parse_pem_certificates(pem)? {
        roots
            .add(CertificateDer::from(cert))
            .map_err(|_| "中继证书无效".to_string())?;
    }
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| format!("TLS 协议配置失败：{e}"))?
    .with_root_certificates(roots)
    .with_no_client_auth();
    Ok(tokio_rustls::TlsConnector::from(Arc::new(config)))
}

/// Connect the relay over a WebSocket multiplexed onto the coordinator's main HTTPS port.
/// Works through firewalls/security groups that only allow the primary port; used first,
/// with the caller falling back to the dedicated relay port when unavailable.
async fn relay_ws_connect(
    server_url: &str,
    ca: Option<&str>,
    session_id: &str,
    role_token: &str,
) -> Result<BoxStream, CloudError> {
    use tokio::io::AsyncWriteExt;
    let url = validate_server_url(server_url)?;
    let host = url
        .host_str()
        .ok_or_else(|| "云服务地址缺少主机名".to_string())?
        .trim_matches(['[', ']'])
        .to_string();
    let port = url.port_or_known_default().unwrap_or(443);
    ensure_rustls_crypto_provider();
    let connector = relay_tls_connector(ca)?;
    let tcp = tokio::time::timeout(
        Duration::from_secs(4),
        tokio::net::TcpStream::connect((host.as_str(), port)),
    )
    .await
    .map_err(|_| "连接中继服务器超时".to_string())?
    .map_err(|_| "无法连接中继服务器".to_string())?;
    let _ = tcp.set_nodelay(true);
    let server_name = rustls::pki_types::ServerName::try_from(host.clone())
        .map_err(|_| "中继服务器地址无效".to_string())?;
    let stream = tokio::time::timeout(
        Duration::from_secs(4),
        connector.connect(server_name, tcp),
    )
    .await
    .map_err(|_| "中继 TLS 握手超时".to_string())?
    .map_err(|_| "中继 TLS 握手失败".to_string())?;
    let host_header = format!("{host}:{port}");
    let path = format!("/relay-ws?sid={session_id}&tok={role_token}");
    let ws = crate::relay_ws::client_handshake(stream, &host_header, &path)
        .await
        .map_err(|e| format!("{e}"))?;
    // Authentication already rode in the request URL; the server feeds those credentials
    // into its relay pipeline. No inline handshake bytes may be sent here — anything we
    // write becomes protocol payload for the peer.
    Ok(Box::new(ws))
}

/// Open a TLS stream to the coordinator's relay port and authenticate as this session's role.
async fn relay_connect(
    server_url: &str,
    ca: Option<&str>,
    session_id: &str,
    role_token: &str,
    relay_port: u16,
    prefer_ws: bool,
) -> Result<BoxStream, CloudError> {
    use tokio::io::AsyncWriteExt;
    let url = validate_server_url(server_url)?;
    let host = url
        .host_str()
        .ok_or_else(|| "云服务地址缺少主机名".to_string())?
        .trim_matches(['[', ']'])
        .to_string();
    if prefer_ws {
        match relay_ws_connect(server_url, ca, session_id, role_token).await {
            Ok(stream) => return Ok(stream),
            Err(error) => {
                eprintln!("中继 WebSocket 通道不可用，回退专用中继端口：{error}");
            }
        }
    }
    ensure_rustls_crypto_provider();
    let connector = relay_tls_connector(ca)?;
    let tcp = tokio::time::timeout(
        Duration::from_secs(4),
        tokio::net::TcpStream::connect((host.as_str(), relay_port)),
    )
    .await
    .map_err(|_| "连接中继服务器超时".to_string())?
    .map_err(|_| "无法连接中继服务器".to_string())?;
    // Low-latency frames and input events must not wait on Nagle's algorithm.
    let _ = tcp.set_nodelay(true);
    let server_name = rustls::pki_types::ServerName::try_from(host)
        .map_err(|_| "中继服务器地址无效".to_string())?;
    let mut stream = tokio::time::timeout(
        Duration::from_secs(4),
        connector.connect(server_name, tcp),
    )
    .await
    .map_err(|_| "中继 TLS 握手超时".to_string())?
    .map_err(|_| "中继 TLS 握手失败".to_string())?;
    let handshake = format!("{session_id}\n{role_token}\n");
    stream
        .write_all(handshake.as_bytes())
        .await
        .map_err(|_| "中继握手发送失败".to_string())?;
    stream
        .flush()
        .await
        .map_err(|_| "中继握手发送失败".to_string())?;
    Ok(Box::new(stream))
}

async fn host_udp_control(
    identity: &DeviceIdentity,
    session: &PendingSession,
    policy: NatPolicy,
    peer_offer_seen: Option<Arc<AtomicBool>>,
) -> Result<(BoxStream, SelectedPath), CloudError> {
    let ca = identity.ca_certificate_pem.as_deref();
    let mine = gather_udp_control(&identity.server_url, ca, policy).await?;
    post_udp_offer(&identity.server_url, &session.session_id, &session.host_token, ca, &mine.offer)
        .await?;
    let mut peer =
        poll_udp_peer(&identity.server_url, &session.session_id, &session.host_token, ca, UDP_PEER_WAIT)
            .await?;
    if let Some(flag) = peer_offer_seen {
        flag.store(true, Ordering::Relaxed);
    }
    filter_offer_candidates(&mut peer, policy);
    let (stream, addr) =
        crate::udp_control::host_accept(mine, &peer, server_tls(identity)?, UDP_HOST_ACCEPT_WAIT).await?;
    println!("REMOTECRAFT_PATH udp {addr}");
    Ok((Box::new(stream), SelectedPath::Udp(addr)))
}

async fn viewer_udp_control_with_wait(
    settings: &CloudSettings,
    session_id: &str,
    viewer_token: &str,
    certificate: &[u8],
    peer_wait: Duration,
    policy: NatPolicy,
) -> Result<(BoxStream, SelectedPath), CloudError> {
    let ca = settings.ca_certificate_pem.as_deref();
    let mine = gather_udp_control(&settings.server_url, ca, policy).await?;
    post_udp_offer(&settings.server_url, session_id, viewer_token, ca, &mine.offer).await?;
    let mut peer = poll_udp_peer(&settings.server_url, session_id, viewer_token, ca, peer_wait).await?;
    filter_offer_candidates(&mut peer, policy);
    let (stream, addr) =
        crate::udp_control::viewer_connect(mine, &peer, pinned_client_tls(certificate)?).await?;
    emit_stdout_telemetry(format_args!("REMOTECRAFT_PATH udp {addr}"));
    Ok((Box::new(stream), SelectedPath::Udp(addr)))
}


/// No relay here: sessions only ever come over a punched path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelaySession {}

#[derive(Debug, Clone, PartialEq, Eq)]
enum SelectedPath {
    /// QUIC on a punched UDP path (udp_control.rs).
    Udp(SocketAddr),
    /// TLS stream relayed by the coordinator (shown as host:port).
    Relay(String),
}

/// A stream with already-peeked bytes placed back in front of it, so peeking on relay never
/// drops a byte of the framed protocol.
struct PrependStream {
    prefix: Vec<u8>,
    offset: usize,
    inner: BoxStream,
}

impl PrependStream {
    fn new(prefix: Vec<u8>, inner: BoxStream) -> Self {
        Self { prefix, offset: 0, inner }
    }
}

impl AsyncRead for PrependStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        if self.offset < self.prefix.len() {
            let rem = &self.prefix[self.offset..];
            let n = rem.len().min(buf.remaining());
            buf.put_slice(&rem[..n]);
            self.offset += n;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for PrependStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, data)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

fn relay_label(server_url: &str, port: u16) -> String {
    let host = validate_server_url(server_url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default();
    format!("{host}:{port}")
}

/// Viewer commits to relay by sending a standard framed `Ping`. A new host peeks for this
/// signal and starts `serve_stream` with these bytes prepended; an old host simply answers
/// `Pong`. Both stay 100% wire-compatible.
async fn commit_viewer_relay(
    mut stream: BoxStream,
    label: String,
) -> Result<(BoxStream, SelectedPath), CloudError> {
    write_frame(&mut stream, &Message::Ping { nonce: 1 })
        .await
        .map_err(|e| format!("中继通道握手失败：{e}"))?;
    emit_stdout_telemetry(format_args!("REMOTECRAFT_PATH relay {label}"));
    Ok((stream, SelectedPath::Relay(label)))
}

async fn host_relay_only(
    identity: &DeviceIdentity,
    session: &PendingSession,
    port: u16,
) -> Result<(BoxStream, SelectedPath), CloudError> {
    let stream = relay_connect(
        &identity.server_url,
        identity.ca_certificate_pem.as_deref(),
        &session.session_id,
        &session.host_token,
        port,
        session.relay_ws,
    )
    .await?;
    let label = relay_label(&identity.server_url, port);
    println!("REMOTECRAFT_PATH relay {label}");
    Ok((stream, SelectedPath::Relay(label)))
}

async fn viewer_relay_only(
    settings: &CloudSettings,
    session_id: &str,
    viewer_token: &str,
    port: u16,
    prefer_ws: bool,
) -> Result<(BoxStream, SelectedPath), CloudError> {
    let stream = relay_connect(
        &settings.server_url,
        settings.ca_certificate_pem.as_deref(),
        session_id,
        viewer_token,
        port,
        prefer_ws,
    )
    .await?;
    let label = relay_label(&settings.server_url, port);
    emit_stdout_telemetry(format_args!("REMOTECRAFT_PATH relay {label}"));
    Ok((stream, SelectedPath::Relay(label)))
}

/// NAT policy honoured. `Auto` / `LanOnly` run a coordinated race:
/// - both peers connect the relay in parallel with UDP hole punching (a warm fallback),
/// - both prefer the punched QUIC path whenever it comes up inside the preference window,
/// - when P2P loses, the viewer commits relay explicitly and the host peeks that signal (or
///   falls back to relay for old viewers that never send anything first).
async fn open_host_stream_inner(
    identity: &DeviceIdentity,
    session: &PendingSession,
    policy: NatPolicy,
) -> Result<(BoxStream, SelectedPath), CloudError> {
    let relay_port = if session.relay { session.relay_port } else { None };
    if policy == NatPolicy::RelayOnly {
        let port = relay_port.ok_or_else(|| "服务器未提供中继端口".to_string())?;
        return host_relay_only(identity, session, port).await;
    }

    if let Some(port) = relay_port {
        let label = relay_label(&identity.server_url, port);
        let ca = identity.ca_certificate_pem.as_deref();
        let peer_offer_seen = Arc::new(AtomicBool::new(false));
        let mut udp_fut = Box::pin(tokio::time::timeout(
            Duration::from_secs(20),
            host_udp_control(identity, session, policy, Some(peer_offer_seen.clone())),
        ));
        let mut relay_fut = Box::pin(relay_connect(
            &identity.server_url,
            ca,
            &session.session_id,
            &session.host_token,
            port,
            session.relay_ws,
        ));
        let mut udp_open = true;
        let mut relay_open = true;
        let mut ready_relay: Option<BoxStream> = None;
        let mut relay_since: Option<tokio::time::Instant> = None;
        let mut relay_reader_open = false;
        let mut peek_buf = vec![0u8; 2048];
        let mut udp_err: Option<String> = None;
        let mut relay_err: Option<String> = None;

        loop {
            let fallback_at = relay_since.map(|t0| {
                // Old viewers never post a UDP offer; give them relay after 3.2s. Once a UDP
                // offer arrived the viewer is P2P-capable, so give it until 5.0s to commit.
                let budget = if peer_offer_seen.load(Ordering::Relaxed) {
                    Duration::from_millis(5000)
                } else {
                    Duration::from_millis(3200)
                };
                t0 + budget
            });
            tokio::select! {
                biased;
                res = &mut udp_fut, if udp_open => {
                    udp_open = false;
                    match res {
                        Ok(Ok(pair)) => return Ok(pair),
                        Ok(Err(e)) => udp_err = Some(e),
                        Err(_) => udp_err = Some("UDP 打洞通道超时".to_string()),
                    }
                    if ready_relay.is_none() && !relay_open {
                        return Err(format!("P2P 与中继均连接失败（{}）", udp_err.clone().unwrap_or_default()));
                    }
                }
                res = &mut relay_fut, if relay_open => {
                    relay_open = false;
                    match res {
                        Ok(s) => {
                            ready_relay = Some(s);
                            relay_since = Some(tokio::time::Instant::now());
                            relay_reader_open = true;
                        }
                        Err(e) => {
                            relay_err = Some(e);
                            if !udp_open {
                                return Err(format!(
                                    "中继连接失败（{}）；P2P：{}",
                                    relay_err.clone().unwrap_or_default(),
                                    udp_err.unwrap_or_default()
                                ));
                            }
                        }
                    }
                }
                n = async {
                    match ready_relay.as_mut() {
                        Some(s) => s.read(&mut peek_buf).await,
                        None => std::future::pending::<std::io::Result<usize>>().await,
                    }
                }, if ready_relay.is_some() && relay_reader_open => {
                    match n {
                        Ok(0) | Err(_) => {
                            // Viewer closed relay: it chose UDP (or aborted). Keep waiting on UDP.
                            relay_reader_open = false;
                            ready_relay = None;
                            relay_since = None;
                        }
                        Ok(n) => {
                            // Viewer explicitly committed to relay (sent framed Ping).
                            let stream = ready_relay.take().unwrap();
                            println!("REMOTECRAFT_PATH relay {label}");
                            return Ok((
                                Box::new(PrependStream::new(peek_buf[..n].to_vec(), stream)),
                                SelectedPath::Relay(label),
                            ));
                        }
                    }
                }
                _ = tokio::time::sleep_until(fallback_at.unwrap_or_else(|| tokio::time::Instant::now() + Duration::from_secs(3600))), if fallback_at.is_some() && relay_reader_open => {
                    if let Some(stream) = ready_relay.take() {
                        println!("REMOTECRAFT_PATH relay {label}");
                        return Ok((
                            Box::new(PrependStream::new(Vec::new(), stream)),
                            SelectedPath::Relay(label),
                        ));
                    }
                }
                else => {
                    return Err(format!(
                        "P2P 与中继均未建立（P2P：{}；中继：{}）",
                        udp_err.unwrap_or_else(|| "无可用通道".to_string()),
                        relay_err.unwrap_or_else(|| "已断开".to_string()),
                    ));
                }
            }
        }
    }

    host_udp_control(identity, session, policy, None).await
}

pub async fn open_host_stream(
    identity: &DeviceIdentity,
    session: &PendingSession,
) -> Result<BoxStream, CloudError> {
    let (stream, _, _) = open_host_stream_with_peer(identity, session).await?;
    Ok(stream)
}

pub async fn open_host_stream_with_peer(
    identity: &DeviceIdentity,
    session: &PendingSession,
) -> Result<(BoxStream, Option<SocketAddr>, Option<RelaySession>), CloudError> {
    let (stream, path) = open_host_stream_inner(identity, session, NatPolicy::from_env()).await?;
    Ok(match path {
        SelectedPath::Udp(addr) => (stream, Some(addr), None),
        SelectedPath::Relay(_) => (stream, None, None),
    })
}

enum ViewerAuth<'a> {
    AccessPassword(&'a str),
}

async fn open_viewer_stream_inner(
    settings: &CloudSettings,
    code: &str,
    password: &str,
    state_dir: &Path,
    policy: NatPolicy,
) -> Result<(BoxStream, SelectedPath), CloudError> {
    open_viewer_stream_with_auth(
        settings,
        code,
        ViewerAuth::AccessPassword(password),
        state_dir,
        policy,
    )
    .await
}

async fn open_viewer_stream_with_auth(
    settings: &CloudSettings,
    code: &str,
    auth: ViewerAuth<'_>,
    state_dir: &Path,
    policy: NatPolicy,
) -> Result<(BoxStream, SelectedPath), CloudError> {
    settings.validate()?;
    let code = normalize_device_code(code)?;
    let req_body = match auth {
        ViewerAuth::AccessPassword(password) => serde_json::json!({
            "device_code": code,
            "access_password": password,
        }),
    };
    let client = http_client(settings.ca_certificate_pem.as_deref())?;
    let sess_url = endpoint(&settings.server_url, "/v1/sessions")?;
    let build_req = |url: reqwest::Url| {
        let req = client.post(url);
        req.json(&req_body)
    };
    let response = match build_req(sess_url.clone()).send().await {
        Ok(r) => r,
        Err(_) => {
            tokio::time::sleep(Duration::from_millis(250)).await;
            build_req(sess_url)
                .send()
                .await
                .map_err(|e| format_http_send_error("发起远程连接失败", &e))?
        }
    };
    let session: ViewerSession = response_json(response).await?;
    validate_session_id(&session.session_id)?;
    let certificate = STANDARD
        .decode(&session.certificate)
        .map_err(|_| "设备证书不是有效 Base64".to_string())?;
    let config = Arc::new(pinned_client_tls(&certificate)?);
    // TOFU certificate fingerprint verification before connecting.
    verify_or_record_known_host(state_dir, &settings.server_url, &code, &certificate)?;

    let _ = config;

    let relay_port = if session.relay { session.relay_port } else { None };
    if policy == NatPolicy::RelayOnly {
        let port = relay_port.ok_or_else(|| "服务器未提供中继端口".to_string())?;
        return viewer_relay_only(&settings, &session.session_id, &session.viewer_token, port, session.relay_ws).await;
    }

    if let Some(port) = relay_port {
        let label = relay_label(&settings.server_url, port);
        let ca = settings.ca_certificate_pem.as_deref();
        // Bounded P2P preference window: UU-style fast connect — take direct QUIC when it
        // comes up within 2.8s (or immediately when it succeeds), else take warm relay.
        const VIEWER_P2P_PREFERENCE: Duration = Duration::from_millis(2800);
        const VIEWER_RACE_PEER_WAIT: Duration = Duration::from_millis(2400);
        let grace_deadline = tokio::time::Instant::now() + VIEWER_P2P_PREFERENCE;

        let mut udp_fut = Box::pin(viewer_udp_control_with_wait(
            settings,
            &session.session_id,
            &session.viewer_token,
            &certificate,
            VIEWER_RACE_PEER_WAIT,
            policy,
        ));
        let mut relay_fut = Box::pin(relay_connect(
            &settings.server_url,
            ca,
            &session.session_id,
            &session.viewer_token,
            port,
            session.relay_ws,
        ));
        let mut udp_open = true;
        let mut relay_open = true;
        let mut ready_relay: Option<BoxStream> = None;
        let mut relay_reader_open = false;
        let mut rbuf = vec![0u8; 2048];
        let mut udp_err: Option<String> = None;
        let mut relay_err: Option<String> = None;
        let mut prefer_relay_now = false;
        let mut retried_relay = false;

        loop {
            if prefer_relay_now {
                if let Some(stream) = ready_relay.take() {
                    return commit_viewer_relay(stream, label).await;
                }
                if !relay_open {
                    if !retried_relay {
                        retried_relay = true;
                        match relay_connect(
                            &settings.server_url,
                            ca,
                            &session.session_id,
                            &session.viewer_token,
                            port,
                            session.relay_ws,
                        )
                        .await
                        {
                            Ok(s) => return commit_viewer_relay(s, label).await,
                            Err(e) => relay_err = Some(e),
                        }
                    }
                    // Relay unavailable right now; fall back to whatever P2P may still achieve.
                    prefer_relay_now = false;
                }
            }

            tokio::select! {
                biased;
                res = &mut udp_fut, if udp_open => {
                    udp_open = false;
                    match res {
                        Ok(pair) => return Ok(pair),
                        Err(e) => {
                            udp_err = Some(e);
                            prefer_relay_now = true;
                            if let Some(stream) = ready_relay.take() {
                                return commit_viewer_relay(stream, label).await;
                            }
                        }
                    }
                }
                res = &mut relay_fut, if relay_open => {
                    relay_open = false;
                    match res {
                        Ok(s) => {
                            ready_relay = Some(s);
                            relay_reader_open = true;
                            if prefer_relay_now || tokio::time::Instant::now() >= grace_deadline {
                                let stream = ready_relay.take().unwrap();
                                return commit_viewer_relay(stream, label).await;
                            }
                        }
                        Err(e) => {
                            relay_err = Some(e);
                            if !udp_open {
                                return Err(format!(
                                    "连接失败（P2P：{}；中转：{}）",
                                    udp_err.clone().unwrap_or_default(),
                                    relay_err.clone().unwrap_or_default()
                                ));
                            }
                        }
                    }
                }
                n = async {
                    match ready_relay.as_mut() {
                        Some(s) => s.read(&mut rbuf).await,
                        None => std::future::pending::<std::io::Result<usize>>().await,
                    }
                }, if ready_relay.is_some() && relay_reader_open => {
                    match n {
                        Ok(0) | Err(_) => {
                            relay_reader_open = false;
                            ready_relay = None;
                        }
                        Ok(n) => {
                            // Legacy relay-first host writes Hello immediately on relay: switch to
                            // that already-open stream right away without sending anything extra.
                            let stream = ready_relay.take().unwrap();
                            emit_stdout_telemetry(format_args!("REMOTECRAFT_PATH relay {label}"));
                            return Ok((
                                Box::new(PrependStream::new(rbuf[..n].to_vec(), stream)),
                                SelectedPath::Relay(label),
                            ));
                        }
                    }
                }
                _ = tokio::time::sleep_until(grace_deadline), if !prefer_relay_now => {
                    prefer_relay_now = true;
                }
                else => {
                    return Err(format!(
                        "连接通道均未建立（P2P：{}；中转：{}）",
                        udp_err.unwrap_or_else(|| "未就绪".to_string()),
                        relay_err.unwrap_or_else(|| "未就绪".to_string()),
                    ));
                }
            }
        }
    }

    viewer_udp_control_with_wait(
        settings,
        &session.session_id,
        &session.viewer_token,
        &certificate,
        UDP_PEER_WAIT,
        policy,
    )
    .await
}
    
pub async fn open_viewer_stream(
    settings: &CloudSettings,
    code: &str,
    password: &str,
) -> Result<BoxStream, CloudError> {
    let (stream, _, _) = open_viewer_stream_with_peer(settings, code, password).await?;
    Ok(stream)
}

pub async fn open_viewer_stream_with_peer(
    settings: &CloudSettings,
    code: &str,
    password: &str,
) -> Result<(BoxStream, Option<SocketAddr>, Option<RelaySession>), CloudError> {
    let state_dir = default_state_dir();
    let (stream, path) =
        open_viewer_stream_inner(settings, code, password, &state_dir, NatPolicy::from_env())
            .await?;
    Ok(match path {
        SelectedPath::Udp(addr) => (stream, Some(addr), None),
        SelectedPath::Relay(_) => (stream, None, None),
    })
}

/// Test harness entry point with an explicit NAT policy (avoids mutating process env in tests).
#[doc(hidden)]
pub async fn open_host_stream_with_policy(
    identity: &DeviceIdentity,
    session: &PendingSession,
    policy: NatPolicy,
) -> Result<(BoxStream, Option<SocketAddr>), CloudError> {
    let (stream, path) = open_host_stream_inner(identity, session, policy).await?;
    Ok(match path {
        SelectedPath::Udp(addr) => (stream, Some(addr)),
        SelectedPath::Relay(_) => (stream, None),
    })
}

/// Test harness entry point with an explicit NAT policy (avoids mutating process env in tests).
#[doc(hidden)]
pub async fn open_viewer_stream_with_policy(
    settings: &CloudSettings,
    code: &str,
    password: &str,
    policy: NatPolicy,
) -> Result<(BoxStream, Option<SocketAddr>), CloudError> {
    let state_dir = default_state_dir();
    let (stream, path) =
        open_viewer_stream_inner(settings, code, password, &state_dir, policy).await?;
    Ok(match path {
        SelectedPath::Udp(addr) => (stream, Some(addr)),
        SelectedPath::Relay(_) => (stream, None),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use remotecraft_core::{read_frame, Message};
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn prepend_stream_replays_peeked_ping_and_keeps_trailing_bytes_in_sync() {
        let (server_side, client_side) = tokio::io::duplex(64 * 1024);
        let mut client_stream: BoxStream = Box::new(client_side);

        // Client (viewer) commits to relay with framed Ping, then immediately sends more data.
        let client_write = tokio::spawn(async move {
            write_frame(&mut client_stream, &Message::Ping { nonce: 1 })
                .await
                .unwrap();
            client_stream.write_all(b"tail-bytes").await.unwrap();
            client_stream.flush().await.unwrap();
        });

        // Host peeks the first bytes from relay (like open_host_stream_inner).
        let mut server_reader = server_side;
        let mut peek = vec![0u8; 16];
        let n = server_reader.read(&mut peek).await.unwrap();
        assert!(n > 4, "framed Ping must be readable on peek");

        let mut stream = PrependStream::new(peek[..n].to_vec(), Box::new(server_reader));
        // Prepending wrapper itself is read by serve_stream's read_frame...
        // Wrap reader half so write half is unused here.
        let first = read_frame(&mut stream).await.unwrap();
        assert!(matches!(first, Message::Ping { nonce: 1 }));

        let mut tail = [0u8; 10];
        tokio::io::AsyncReadExt::read_exact(&mut stream, &mut tail)
            .await
            .unwrap();
        assert_eq!(&tail, b"tail-bytes");
        client_write.await.unwrap();
    }

    #[tokio::test]
    async fn prepend_stream_handles_prefix_larger_than_read_buffer_and_writes() {
        let (a, mut b) = tokio::io::duplex(4096);
        let prefix = vec![7u8; 100];
        let mut s = PrependStream::new(prefix.clone(), Box::new(a));

        // Write direction delegates straight to the inner stream.
        s.write_all(b"from-client").await.unwrap();
        s.flush().await.unwrap();
        let mut from_s = vec![0u8; 11];
        tokio::io::AsyncReadExt::read_exact(&mut b, &mut from_s)
            .await
            .unwrap();
        assert_eq!(&from_s, b"from-client");

        // Read direction yields prefix first, then live stream bytes, across small reads.
        b.write_all(b"stream-tail").await.unwrap();
        b.flush().await.unwrap();
        let mut got = Vec::new();
        let mut buf = [0u8; 7];
        while got.len() < 111 {
            let n = tokio::time::timeout(Duration::from_secs(1), s.read(&mut buf))
                .await
                .unwrap()
                .unwrap();
            if n == 0 {
                break;
            }
            got.extend_from_slice(&buf[..n]);
        }
        assert_eq!(got.len(), 111);
        assert_eq!(got[..100], prefix[..]);
        assert_eq!(&got[100..], b"stream-tail");
    }
}

