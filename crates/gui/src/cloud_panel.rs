//! Open-source local device registration, access-code controls, and self-hosted server settings.

use crate::i18n::{access_pw_show_label, catalog, localize_message, UiLanguage};
use crate::session::{find_host_binary, ConnectConfig, ViewerEvent, ViewerProcess};
use crate::theme::*;
use egui::{Align, Frame, Layout, Margin, Pos2, RichText, Rounding, Sense, TextEdit, Ui, Vec2};
use remotecraft_cloud::rendezvous::{self, CloudSettings};
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(target_os = "macos")]
mod apple_ffi {
    use std::ffi::c_void;

    pub type CFTypeRef = *const c_void;
    pub type CFStringRef = *const c_void;
    pub type CFDictionaryRef = *const c_void;

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        pub static kCFBooleanTrue: CFTypeRef;
        pub static kCFTypeDictionaryKeyCallBacks: u8;
        pub static kCFTypeDictionaryValueCallBacks: u8;
        pub fn CFDictionaryCreate(
            allocator: CFTypeRef,
            keys: *const CFTypeRef,
            values: *const CFTypeRef,
            num_values: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFDictionaryRef;
        pub fn CFRelease(cf: CFTypeRef);
    }
}

#[cfg(target_os = "macos")]
#[link(name = "CoreGraphics", kind = "framework")]
#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn CGPreflightScreenCaptureAccess() -> bool;
    fn CGRequestScreenCaptureAccess() -> bool;
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: apple_ffi::CFDictionaryRef) -> bool;
    static kAXTrustedCheckOptionPrompt: apple_ffi::CFStringRef;
}

pub fn macos_permissions_status() -> (bool, bool) {
    #[cfg(target_os = "macos")]
    unsafe {
        (CGPreflightScreenCaptureAccess(), AXIsProcessTrusted())
    }
    #[cfg(not(target_os = "macos"))]
    {
        (true, true)
    }
}

#[cfg(target_os = "macos")]
fn open_macos_screen_settings_pane() {
    let _ = Command::new("open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture")
        .spawn();
}

#[cfg(target_os = "macos")]
fn open_macos_accessibility_settings_pane() {
    let _ = Command::new("open")
        .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility")
        .spawn();
}

#[cfg(target_os = "macos")]
fn open_macos_screen_permission() {
    unsafe {
        let _ = CGRequestScreenCaptureAccess();
    }
    open_macos_screen_settings_pane();
}

#[cfg(target_os = "macos")]
fn open_macos_accessibility_permission() {
    if unsafe { !AXIsProcessTrusted() } {
        unsafe {
            use apple_ffi::{
                kCFBooleanTrue, kCFTypeDictionaryKeyCallBacks, kCFTypeDictionaryValueCallBacks,
                CFDictionaryCreate, CFRelease, CFTypeRef,
            };
            let keys: [CFTypeRef; 1] = [kAXTrustedCheckOptionPrompt];
            let values: [CFTypeRef; 1] = [kCFBooleanTrue];
            let opts = CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                (&raw const kCFTypeDictionaryKeyCallBacks).cast(),
                (&raw const kCFTypeDictionaryValueCallBacks).cast(),
            );
            if !opts.is_null() {
                let _ = AXIsProcessTrustedWithOptions(opts);
                CFRelease(opts);
            }
        }
    }
    open_macos_accessibility_settings_pane();
}

fn decode_standard_base64(input: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = input
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if clean.len() < 8 {
        return None;
    }
    let val = |b: u8| -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    };
    let unpadded = clean.iter().copied().take_while(|&b| b != b'=').collect::<Vec<u8>>();
    if clean[unpadded.len()..].iter().any(|&b| b != b'=') || unpadded.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity((unpadded.len() * 3) / 4);
    let mut chunks = unpadded.chunks_exact(4);
    for c in &mut chunks {
        let (a, b, d, e) = (val(c[0])?, val(c[1])?, val(c[2])?, val(c[3])?);
        out.push((a << 2) | (b >> 4));
        out.push((b << 4) | (d >> 2));
        out.push((d << 6) | e);
    }
    let rem = chunks.remainder();
    if rem.len() == 2 {
        let (a, b) = (val(rem[0])?, val(rem[1])?);
        out.push((a << 2) | (b >> 4));
    } else if rem.len() == 3 {
        let (a, b, d) = (val(rem[0])?, val(rem[1])?, val(rem[2])?);
        out.push((a << 2) | (b >> 4));
        out.push((b << 4) | (d >> 2));
    }
    Some(out)
}

/// Unpack a `client.json` payload (either raw JSON or the one-line Base64 string printed by
/// `server/install.sh`) into `CloudSettings`.
pub(crate) fn try_unpack_client_config_blob(raw: &str) -> Option<CloudSettings> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 96 * 1024 {
        return None;
    }
    if trimmed.starts_with('{') {
        let mut parsed: CloudSettings = serde_json::from_str(trimmed).ok()?;
        parsed.server_url = parsed.server_url.trim().trim_end_matches('/').to_string();
        parsed.enrollment_key = parsed.enrollment_key.trim().to_string();
        parsed.ca_certificate_pem = parsed
            .ca_certificate_pem
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .map(|s| format!("{s}\n"));
        return (!parsed.server_url.is_empty()).then_some(parsed);
    }
    if trimmed.contains("://") {
        return None;
    }
    let decoded = decode_standard_base64(trimmed)?;
    let text = std::str::from_utf8(&decoded).ok()?.trim();
    if !text.starts_with('{') {
        return None;
    }
    try_unpack_client_config_blob(text)
}

fn canonical_server_tag(server_url: &str) -> String {
    let norm = server_url.trim().trim_end_matches('/').to_ascii_lowercase();
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in norm.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn archived_identity_paths(state_dir: &Path, server_url: &str) -> (PathBuf, PathBuf) {
    let tag = canonical_server_tag(server_url);
    (
        state_dir.join(format!("host-identity.{tag}.json")),
        state_dir.join(format!("host-access-code.{tag}.json")),
    )
}

enum PasswordSyncOp {
    Update { code: String, is_fixed: bool },
    Lock,
}

pub struct CloudPanel {
    state_dir: PathBuf,
    pub lang: UiLanguage,
    pub server_url: String,
    pub enrollment_key: String,
    pub ca_certificate_pem: Option<String>,
    pub ca_pem_input: String,
    access_password: String,
    pub device_code: Option<String>,
    host: ViewerProcess,
    pub(crate) online: bool,
    pub guest_access_enabled: bool,
    guest_lease: Option<rendezvous::GuestAccessLease>,
    pub error: Option<String>,
    pub saved: bool,
    pub config_dirty: bool,
    pub settings_saved_notice: bool,
    permissions_override: Option<(bool, bool)>,
    pub local_access_code: Option<String>,
    pub access_code_fixed: bool,
    pub show_access_code: bool,
    pub editing_access_code: bool,
    pub custom_access_code_input: String,
    pub password_busy: bool,
    silent_password_sync: bool,
    pending_password_update: Option<PasswordSyncOp>,
    password_worker_rx: Option<std::sync::mpsc::Receiver<Result<Option<(String, bool)>, String>>>,
    pre_enroll_rx: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
    host_owner_override: Option<bool>,
    last_pre_enroll_attempt: Option<std::time::Instant>,
}

impl CloudPanel {
    pub fn new() -> Self {
        Self::from_dir(rendezvous::default_state_dir())
    }

    pub(crate) fn from_dir(state_dir: PathBuf) -> Self {
        let mut panel = Self {
            state_dir,
            lang: UiLanguage::default(),
            server_url: String::new(),
            enrollment_key: String::new(),
            ca_certificate_pem: None,
            ca_pem_input: String::new(),
            access_password: rendezvous::generate_access_code(),
            device_code: None,
            host: ViewerProcess::new_host(),
            online: false,
            guest_access_enabled: false,
            guest_lease: None,
            error: None,
            saved: false,
            config_dirty: false,
            settings_saved_notice: false,
            permissions_override: None,
            local_access_code: None,
            access_code_fixed: false,
            show_access_code: true,
            editing_access_code: false,
            custom_access_code_input: String::new(),
            password_busy: false,
            silent_password_sync: false,
            pending_password_update: None,
            password_worker_rx: None,
            pre_enroll_rx: None,
            host_owner_override: None,
            last_pre_enroll_attempt: None,
        };
        match rendezvous::load_settings(&panel.state_dir) {
            Ok(Some(settings)) => {
                panel.server_url = settings.server_url;
                panel.enrollment_key = settings.enrollment_key;
                panel.ca_pem_input = settings.ca_certificate_pem.clone().unwrap_or_default();
                panel.ca_certificate_pem = settings.ca_certificate_pem;
                panel.saved = true;
            }
            Ok(None) => {}
            Err(error) => panel.error = Some(error),
        }
        if panel.saved && !panel.server_url.trim().is_empty() {
            let target_url = panel.server_url.clone();
            panel.sync_active_identity_for_server(&target_url);
        } else {
            panel.reload_active_identity_state(true);
        }
        panel
    }

    fn reload_active_identity_state(&mut self, lock_on_startup: bool) {
        self.device_code = None;
        self.local_access_code = None;
        self.access_code_fixed = false;
        self.pending_password_update = None;
        match rendezvous::load_identity(&rendezvous::identity_path(&self.state_dir)) {
            Ok(Some(identity)) => {
                if let Ok(Some((saved_code, is_fixed))) =
                    rendezvous::load_local_access_code_with_mode(
                        &self.state_dir,
                        &identity.device_code,
                    )
                {
                    let is_six_digits =
                        saved_code.len() == 6 && saved_code.bytes().all(|b| b.is_ascii_digit());
                    if is_fixed || is_six_digits || cfg!(test) {
                        self.local_access_code = Some(saved_code);
                        self.access_code_fixed = is_fixed;
                    }
                }
                if lock_on_startup && !cfg!(test) {
                    self.silent_password_sync = true;
                    self.pending_password_update = Some(PasswordSyncOp::Lock);
                }
                self.device_code = Some(identity.device_code);
            }
            Ok(None) => {}
            Err(error) => self.error = Some(error),
        }
    }

    /// Ensure `host-identity.json` matches `target_server_url`: archives any identity belonging to
    /// another server and restores a previously archived identity for `target_server_url` if present.
    fn sync_active_identity_for_server(&mut self, target_server_url: &str) {
        let target_norm = target_server_url.trim().trim_end_matches('/');
        let active_id_path = rendezvous::identity_path(&self.state_dir);
        let active_pw_path = rendezvous::access_code_path(&self.state_dir);

        if let Ok(Some(current)) = rendezvous::load_identity(&active_id_path) {
            let cur_norm = current.server_url.trim().trim_end_matches('/');
            if !cur_norm.eq_ignore_ascii_case(target_norm) {
                let (arch_id, arch_pw) = archived_identity_paths(&self.state_dir, cur_norm);
                let _ = std::fs::rename(&active_id_path, &arch_id);
                if active_pw_path.exists() {
                    let _ = std::fs::rename(&active_pw_path, &arch_pw);
                }
            }
        }

        if !active_id_path.exists() {
            let (target_arch_id, target_arch_pw) =
                archived_identity_paths(&self.state_dir, target_norm);
            if target_arch_id.exists() {
                let _ = std::fs::rename(&target_arch_id, &active_id_path);
                if target_arch_pw.exists() {
                    let _ = std::fs::rename(&target_arch_pw, &active_pw_path);
                }
            }
        }

        self.last_pre_enroll_attempt = None;
        self.reload_active_identity_state(true);
    }

    pub fn set_language(&mut self, lang: UiLanguage) {
        self.lang = lang;
    }

    pub fn is_running(&self) -> bool {
        self.guest_access_enabled || self.host.is_active() || self.online
    }

    pub fn effective_permissions_status(&self) -> (bool, bool) {
        if let Some(status) = self.permissions_override {
            return status;
        }
        if cfg!(test) {
            return (true, true);
        }
        macos_permissions_status()
    }

    pub fn request_update_access_code(&mut self, new_code: String) -> bool {
        self.request_update_access_code_with_mode(new_code, true)
    }

    pub fn request_update_access_code_with_mode(
        &mut self,
        new_code: String,
        is_fixed: bool,
    ) -> bool {
        let trimmed = rendezvous::normalize_access_code_input(&new_code);
        if !(6..=128).contains(&trimmed.chars().count()) {
            self.error = Some("连接码至少需要 6 位字符。".into());
            return false;
        }
        if self.device_code.is_none() {
            self.access_password = trimmed.clone();
            self.local_access_code = Some(trimmed);
            self.access_code_fixed = is_fixed;
            self.editing_access_code = false;
            self.error = None;
            return true;
        }
        if self.password_busy {
            return false;
        }
        self.error = None;
        self.password_busy = true;
        self.silent_password_sync = false;
        self.pending_password_update = Some(PasswordSyncOp::Update {
            code: trimmed,
            is_fixed,
        });
        true
    }

    pub fn request_refresh_access_code(&mut self) -> bool {
        let fresh = rendezvous::generate_access_code();
        if self.device_code.is_none() {
            self.access_password = fresh.clone();
            self.local_access_code = Some(fresh);
            self.access_code_fixed = false;
            self.editing_access_code = false;
            self.error = None;
            return true;
        }
        self.request_update_access_code_with_mode(fresh, false)
    }

    pub fn poll(&mut self) {
        let events = self.host.poll();
        for line in self.host.take_lines() {
            if let Some(code) = line.strip_prefix("REMOTECRAFT_DEVICE ") {
                if let Ok(code) = rendezvous::normalize_device_code(code) {
                    if let Ok(Some((saved_pw, is_fixed))) =
                        rendezvous::load_local_access_code_with_mode(&self.state_dir, &code)
                    {
                        self.local_access_code = Some(saved_pw);
                        self.access_code_fixed = is_fixed;
                    }
                    let was_unknown = self.device_code.is_none();
                    self.device_code = Some(code);
                    if was_unknown && self.guest_access_enabled && !cfg!(test) {
                        if let Some(code) = self.local_access_code.clone() {
                            self.pending_password_update = Some(PasswordSyncOp::Update {
                                code,
                                is_fixed: self.access_code_fixed,
                            });
                        }
                    }
                }
            } else if line == "REMOTECRAFT_CLOUD online" {
                self.online = true;
                self.error = None;
            } else if line == "REMOTECRAFT_CLOUD offline" {
                self.online = false;
                self.error =
                    Some("与打洞服务器的连接中断，正在自动重试。请检查网络与服务地址。".into());
            }
        }
        for event in events {
            if let ViewerEvent::Exited(result) = event {
                self.online = false;
                self.guest_access_enabled = false;
                self.guest_lease = None;
                if let Err(error) = result {
                    self.error = Some(error);
                }
            }
        }
        if let Some(rx) = &self.password_worker_rx {
            match rx.try_recv() {
                Ok(Ok(Some((updated_code, is_fixed)))) => {
                    self.password_worker_rx = None;
                    self.password_busy = false;
                    self.silent_password_sync = false;
                    self.local_access_code = Some(updated_code);
                    self.access_code_fixed = is_fixed;
                    self.editing_access_code = false;
                    self.custom_access_code_input.clear();
                    self.error = None;
                }
                Ok(Ok(None)) => {
                    self.password_worker_rx = None;
                    self.password_busy = false;
                    self.silent_password_sync = false;
                }
                Ok(Err(err)) => {
                    self.password_worker_rx = None;
                    self.password_busy = false;
                    if !self.silent_password_sync {
                        self.error = Some(err);
                    }
                    self.silent_password_sync = false;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.password_worker_rx = None;
                    self.password_busy = false;
                    self.silent_password_sync = false;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if !cfg!(test) && self.password_worker_rx.is_none() {
            if let Some(op) = self.pending_password_update.take() {
                let state_dir = self.state_dir.clone();
                let (tx, rx) = std::sync::mpsc::channel();
                self.password_worker_rx = Some(rx);
                std::thread::spawn(move || {
                    let res = execute_password_op_blocking(state_dir, op);
                    let _ = tx.send(res);
                });
            }
        }
        if let Some(rx) = &self.pre_enroll_rx {
            match rx.try_recv() {
                Ok(Ok(code)) => {
                    self.pre_enroll_rx = None;
                    if let Ok(Some((saved_pw, is_fixed))) =
                        rendezvous::load_local_access_code_with_mode(&self.state_dir, &code)
                    {
                        self.local_access_code = Some(saved_pw);
                        self.access_code_fixed = is_fixed;
                    }
                    let was_unknown = self.device_code.is_none();
                    self.device_code = Some(code);
                    if was_unknown && self.guest_access_enabled {
                        if let Some(code) = self.local_access_code.clone() {
                            self.pending_password_update = Some(PasswordSyncOp::Update {
                                code,
                                is_fixed: self.access_code_fixed,
                            });
                        }
                    }
                }
                Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.pre_enroll_rx = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if !cfg!(test)
            && self.device_code.is_none()
            && self.pre_enroll_rx.is_none()
            && self.saved
            && !self.server_url.trim().is_empty()
            && self
                .last_pre_enroll_attempt
                .map_or(true, |t| t.elapsed() >= std::time::Duration::from_secs(12))
        {
            self.last_pre_enroll_attempt = Some(std::time::Instant::now());
            let settings = CloudSettings {
                server_url: self.server_url.trim().trim_end_matches('/').to_string(),
                enrollment_key: self.enrollment_key.trim().to_string(),
                ca_certificate_pem: self.ca_certificate_pem.clone(),
            };
            let state_dir = self.state_dir.clone();
            let (tx, rx) = std::sync::mpsc::channel();
            self.pre_enroll_rx = Some(rx);
            std::thread::spawn(move || {
                let res = pre_enroll_local_host_blocking(settings, state_dir);
                let _ = tx.send(res);
            });
        }
    }

    pub fn save_server_settings(&mut self) -> bool {
        if self.is_running() {
            self.error = Some("请先停止远程访问，再更改服务器配置。".into());
            return false;
        }
        let settings = if let Some(unpacked) = try_unpack_client_config_blob(&self.server_url) {
            unpacked
        } else if let Some(unpacked) = try_unpack_client_config_blob(&self.ca_pem_input) {
            unpacked
        } else {
            let ca_clean = self.ca_pem_input.trim();
            CloudSettings {
                server_url: self.server_url.trim().trim_end_matches('/').to_string(),
                enrollment_key: self.enrollment_key.trim().to_string(),
                ca_certificate_pem: (!ca_clean.is_empty()).then(|| format!("{ca_clean}\n")),
            }
        };

        match rendezvous::save_settings(&settings, &self.state_dir) {
            Ok(()) => {
                let target_url = settings.server_url.clone();
                self.server_url = settings.server_url;
                self.enrollment_key = settings.enrollment_key;
                self.ca_pem_input = settings.ca_certificate_pem.clone().unwrap_or_default();
                self.ca_certificate_pem = settings.ca_certificate_pem;
                self.saved = true;
                self.config_dirty = false;
                self.settings_saved_notice = true;
                self.error = None;
                self.sync_active_identity_for_server(&target_url);
                true
            }
            Err(error) => {
                self.settings_saved_notice = false;
                self.error = Some(error);
                false
            }
        }
    }

    pub fn stop_guest_access(&mut self) {
        self.guest_access_enabled = false;
        self.guest_lease = None;
        self.host.stop();
        self.online = false;
        self.editing_access_code = false;
        self.custom_access_code_input.clear();
        self.error = None;
        if !cfg!(test) {
            crate::service::clear_legacy_sharing_markers();
            crate::service::request_daemon_stop();
            if self.device_code.is_some() {
                self.silent_password_sync = true;
                self.pending_password_update = Some(PasswordSyncOp::Lock);
            }
        }
    }

    fn host_owned_elsewhere(&self) -> bool {
        if let Some(owned) = self.host_owner_override {
            return owned;
        }
        !cfg!(test)
            && (crate::service::agent_installed()
                || (!self.is_running() && crate::service::cloud_host_running()))
    }

    pub(crate) fn start(&mut self, _config: &ConnectConfig) {
        crate::service::set_sharing_enabled(true);
        let (screen_ok, ax_ok) = self.effective_permissions_status();
        if !screen_ok || !ax_ok {
            self.error = Some("请先开启「屏幕与音频录制」和「辅助功能」两项系统权限。".into());
            return;
        }
        if !self.saved {
            if let Ok(Some(settings)) = rendezvous::load_settings(&self.state_dir) {
                self.server_url = settings.server_url.clone();
                self.enrollment_key = settings.enrollment_key;
                self.ca_pem_input = settings.ca_certificate_pem.clone().unwrap_or_default();
                self.ca_certificate_pem = settings.ca_certificate_pem;
                self.saved = true;
                self.config_dirty = false;
                self.sync_active_identity_for_server(&settings.server_url);
            }
        }
        if !self.saved || self.config_dirty {
            self.error = Some("请先在「系统设置」中填写并保存打洞服务器配置。".into());
            return;
        }
        let lease = match rendezvous::GuestAccessLease::acquire(&self.state_dir) {
            Ok(l) => l,
            Err(err) => {
                self.error = Some(err);
                return;
            }
        };
        if self.device_code.is_none() {
            self.device_code = load_local_device_code_opt(&self.state_dir);
        }
        let active_pw = if self.access_code_fixed {
            self.local_access_code
                .clone()
                .filter(|s| s.chars().count() >= 6)
                .or_else(|| {
                    (self.access_password.chars().count() >= 6)
                        .then(|| self.access_password.clone())
                })
                .unwrap_or_else(rendezvous::generate_access_code)
        } else {
            rendezvous::generate_access_code()
        };
        self.access_password = active_pw.clone();
        self.local_access_code = Some(active_pw.clone());

        if self.host_owned_elsewhere() {
            self.guest_lease = Some(lease);
            self.guest_access_enabled = true;
            self.access_password.clear();
            self.online = true;
            self.error = None;
            if self.device_code.is_some() {
                self.silent_password_sync = false;
                self.pending_password_update = Some(PasswordSyncOp::Update {
                    code: active_pw,
                    is_fixed: self.access_code_fixed,
                });
            }
            if !cfg!(test) && crate::service::agent_installed() && !crate::service::agent_loaded() {
                crate::service::start_agent();
            }
            return;
        }

        if !cfg!(test) {
            crate::service::request_daemon_stop();
        }

        let mut command = Command::new(find_host_binary());
        command.arg("--cloud");
        command.args(["--fps", "60", "--bitrate", "10000000"]);
        command.env("RC_STATE_DIR", &self.state_dir);
        command.env("RC_DAEMON_MANAGED", "1");
        if self.device_code.is_none() {
            command.env("RC_ACCESS_PASSWORD", &self.access_password);
        } else {
            command.env_remove("RC_ACCESS_PASSWORD");
        }
        match self.host.launch_command(command) {
            Ok(()) => {
                self.guest_lease = Some(lease);
                self.guest_access_enabled = true;
                self.error = None;
                self.access_password.clear();
                self.online = false;
                if !cfg!(test) && self.device_code.is_some() {
                    self.password_busy = true;
                    self.silent_password_sync = false;
                    self.pending_password_update = Some(PasswordSyncOp::Update {
                        code: active_pw,
                        is_fixed: self.access_code_fixed,
                    });
                }
            }
            Err(error) => self.error = Some(error),
        }
    }

    pub fn render_device(&mut self, ui: &mut Ui, p: &Palette, config: &ConnectConfig) {
        let t = catalog(self.lang);
        let (screen_ok, ax_ok) = self.effective_permissions_status();
        let perms_ready = screen_ok && ax_ok;
        let sharing_on = self.is_running();
        page_header(ui, p, t.this_device_title, "", |_ui| {});

        let mut do_start = false;
        let mut do_stop = false;
        let mut do_refresh_code = false;
        let mut do_save_custom = false;

        let (allow_guest_label, perm_gate_note) = match self.lang {
            UiLanguage::ZhCn => ("允许他人远程连接", "需先开启下方两项系统权限"),
            UiLanguage::EnUs => ("Allow Remote Connections", "Grant both permissions below first"),
            UiLanguage::JaJp => (
                "外部からのリモート接続を許可",
                "下の 2 つのシステム権限を先に許可してください",
            ),
        };

        ui.horizontal(|ui| {
            ui.set_min_height((20.0 * p.scale).round());
            ui.add_space(2.0);
            ui.label(
                RichText::new(t.local_code_card_title)
                    .font(font_semibold(p.sz(13.0)))
                    .color(p.ink_secondary),
            );
        });
        ui.add_space(6.0);

        panel_card(ui, p, |ui| {
            let code = self
                .device_code
                .as_deref()
                .and_then(|code| rendezvous::format_device_code(code).ok())
                .unwrap_or_else(|| "— — —   — — —   — — —".into());

            ui.horizontal(|ui| {
                ui.set_min_height((40.0 * p.scale).round());
                let galley = ui
                    .painter()
                    .layout_no_wrap(code.clone(), font_semibold(p.sz(30.0)), p.ink_primary);
                let (text_rect, _) = ui.allocate_exact_size(
                    Vec2::new(galley.size().x.ceil(), (40.0 * p.scale).round()),
                    Sense::hover(),
                );
                let pos = Pos2::new(
                    text_rect.left().round(),
                    (text_rect.center().y - galley.size().y * 0.5).round(),
                );
                ui.painter().galley(pos, galley, p.ink_primary);
                if self.device_code.is_some() {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if secondary_button(ui, p, "copy_device_code", t.btn_copy_device_code) {
                            ui.ctx().copy_text(code.clone());
                        }
                    });
                }
            });

            row_divider(ui, p);

            ui.horizontal(|ui| {
                ui.set_min_height((34.0 * p.scale).round());
                ui.label(
                    RichText::new(allow_guest_label)
                        .font(font_semibold(p.sz(13.5)))
                        .color(p.ink_primary),
                );
                if !perms_ready && !sharing_on {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(perm_gate_note)
                            .font(font_regular(p.sz(12.0)))
                            .color(STATUS_WARN),
                    );
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let next_on = switch_toggle(ui, p, "guest_remote_access_switch", sharing_on);
                    if next_on != sharing_on {
                        if next_on {
                            do_start = true;
                        } else {
                            do_stop = true;
                        }
                    }
                });
            });

            if sharing_on {
                row_divider(ui, p);

                let (seg_random, seg_fixed, fixed_hint) = match self.lang {
                    UiLanguage::ZhCn => ("随机 6 位", "固定", "输入固定连接码（至少 6 位）"),
                    UiLanguage::EnUs => ("Random 6-Digit", "Fixed", "Fixed code (6+ chars)"),
                    UiLanguage::JaJp => ("ランダム 6 桁", "固定", "固定コード（6 文字以上）"),
                };
                let cur_mode = usize::from(self.access_code_fixed || self.editing_access_code);
                let mut switched_mode: Option<usize> = None;
                ui.horizontal(|ui| {
                    ui.set_min_height((30.0 * p.scale).round());
                    ui.label(
                        RichText::new(t.label_local_access_code)
                            .font(font_semibold(p.sz(13.0)))
                            .color(p.ink_secondary),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let next_mode = segmented(
                            ui,
                            p,
                            "local_access_code_mode_seg",
                            &[seg_random, seg_fixed],
                            cur_mode,
                        );
                        if next_mode != cur_mode && !self.password_busy {
                            switched_mode = Some(next_mode);
                        }
                    });
                });
                if let Some(m) = switched_mode {
                    if m == 0 {
                        self.editing_access_code = false;
                        self.custom_access_code_input.clear();
                        do_refresh_code = true;
                    } else {
                        self.custom_access_code_input = if self.access_code_fixed {
                            self.local_access_code.clone().unwrap_or_default()
                        } else {
                            String::new()
                        };
                        self.editing_access_code = true;
                    }
                }
                ui.add_space(6.0);

                if self.device_code.is_some() {
                    if self.editing_access_code {
                        let h = (34.0 * p.scale).round();
                        let avail = ui.available_width();
                        let in_w = (avail - (168.0 * p.scale)).clamp(150.0, 300.0 * p.scale);
                        ui.horizontal(|ui| {
                            ui.set_min_height(h);
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let resp = capsule_input(
                                ui,
                                p,
                                "local_host_edit_code_in",
                                &mut self.custom_access_code_input,
                                fixed_hint,
                                in_w,
                                h,
                                InputIcon::Key,
                                true,
                                false,
                            );
                            if (resp.lost_focus() || resp.has_focus())
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                && !self.password_busy
                            {
                                do_save_custom = true;
                            }
                            if !self.password_busy
                                && primary_button(
                                    ui,
                                    p,
                                    "save_custom_code_btn",
                                    t.btn_save_cloud_settings,
                                    !self.custom_access_code_input.trim().is_empty(),
                                )
                            {
                                do_save_custom = true;
                            }
                            if secondary_button(ui, p, "cancel_custom_code_btn", t.tofu_cancel_btn)
                            {
                                self.editing_access_code = false;
                                self.custom_access_code_input.clear();
                            }
                        });
                    } else {
                        let display_pw = match &self.local_access_code {
                            Some(raw) if self.show_access_code => {
                                rendezvous::format_access_code_display(raw)
                            }
                            Some(_) => "••• •••".into(),
                            None if self.password_busy => "··· ···".into(),
                            None => "— — —   — — —".into(),
                        };
                        ui.horizontal(|ui| {
                            ui.set_min_height((36.0 * p.scale).round());
                            let galley = ui.painter().layout_no_wrap(
                                display_pw,
                                font_mono(p.sz(22.0)),
                                p.ink_primary,
                            );
                            let (text_rect, _) = ui.allocate_exact_size(
                                Vec2::new(galley.size().x.ceil(), (36.0 * p.scale).round()),
                                Sense::hover(),
                            );
                            let pos = Pos2::new(
                                text_rect.left().round(),
                                (text_rect.center().y - galley.size().y * 0.5).round(),
                            );
                            ui.painter().galley(pos, galley, p.ink_primary);
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                if let Some(ref raw) = self.local_access_code {
                                    if secondary_button(
                                        ui,
                                        p,
                                        "copy_access_code",
                                        t.btn_copy_device_code,
                                    ) {
                                        ui.ctx().copy_text(raw.clone());
                                    }
                                }
                                if !self.password_busy
                                    && !self.access_code_fixed
                                    && secondary_button(
                                        ui,
                                        p,
                                        "refresh_access_code",
                                        t.btn_refresh_access_code,
                                    )
                                {
                                    do_refresh_code = true;
                                }
                                if !self.password_busy
                                    && secondary_button(
                                        ui,
                                        p,
                                        "edit_access_code",
                                        t.btn_edit_access_code,
                                    )
                                {
                                    self.custom_access_code_input =
                                        self.local_access_code.clone().unwrap_or_default();
                                    self.editing_access_code = true;
                                }
                                if self.local_access_code.is_some()
                                    && secondary_button(
                                        ui,
                                        p,
                                        "toggle_show_access_code",
                                        access_pw_show_label(self.lang, self.show_access_code),
                                    )
                                {
                                    self.show_access_code = !self.show_access_code;
                                }
                            });
                        });
                    }
                } else {
                    ui.horizontal(|ui| {
                        ui.set_min_height((32.0 * p.scale).round());
                        ui.label(
                            RichText::new("··· ···")
                                .font(font_mono(p.sz(20.0)))
                                .color(p.ink_tertiary),
                        );
                    });
                }
            }
        });

        if do_start {
            self.start(config);
        }
        if do_stop {
            self.stop_guest_access();
        }
        if do_refresh_code {
            self.request_refresh_access_code();
        }
        if do_save_custom {
            let candidate = self.custom_access_code_input.clone();
            self.request_update_access_code(candidate);
        }

        #[cfg(target_os = "macos")]
        {
            ui.add_space(16.0);
            let (perm_title, lbl_screen, lbl_ax) = match self.lang {
                UiLanguage::ZhCn => ("系统权限", "屏幕与音频录制", "辅助功能"),
                UiLanguage::EnUs => ("Permissions", "Screen & Audio Recording", "Accessibility"),
                UiLanguage::JaJp => ("システム権限", "画面・音声収録", "アクセシビリティ"),
            };
            ui.horizontal(|ui| {
                ui.set_min_height((20.0 * p.scale).round());
                ui.add_space(2.0);
                ui.label(
                    RichText::new(perm_title)
                        .font(font_semibold(p.sz(13.0)))
                        .color(p.ink_secondary),
                );
            });
            ui.add_space(6.0);

            panel_card(ui, p, |ui| {
                ui.horizontal(|ui| {
                    ui.set_min_height((34.0 * p.scale).round());
                    ui.label(
                        RichText::new(lbl_screen)
                            .font(font_medium(p.sz(13.0)))
                            .color(p.ink_primary),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if switch_toggle(ui, p, "perm_switch_screen", screen_ok) != screen_ok {
                            if screen_ok {
                                open_macos_screen_settings_pane();
                            } else {
                                open_macos_screen_permission();
                            }
                        }
                    });
                });
                row_divider(ui, p);
                ui.horizontal(|ui| {
                    ui.set_min_height((34.0 * p.scale).round());
                    ui.label(
                        RichText::new(lbl_ax)
                            .font(font_medium(p.sz(13.0)))
                            .color(p.ink_primary),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if switch_toggle(ui, p, "perm_switch_ax", ax_ok) != ax_ok {
                            if ax_ok {
                                open_macos_accessibility_settings_pane();
                            } else {
                                open_macos_accessibility_permission();
                            }
                        }
                    });
                });
            });
        }

        if let Some(error) = &self.error {
            ui.add_space(12.0);
            ui.colored_label(STATUS_DANGER, localize_message(self.lang, error));
        }
    }

    pub fn render_server_settings_card(&mut self, ui: &mut Ui, p: &Palette) {
        let t = catalog(self.lang);
        let mut do_save = false;

        panel_card(ui, p, |ui| {
            panel_title(ui, p, t.cloud_endpoint_card_title, None);
            row_divider(ui, p);

            let input_h = (36.0 * p.scale).round();
            let avail_w = ui.available_width();

            ui.label(
                RichText::new(t.cloud_server_url_label)
                    .font(font_medium(p.sz(12.5)))
                    .color(p.ink_secondary),
            );
            ui.add_space(4.0);
            let url_resp = capsule_input(
                ui,
                p,
                "oss_server_url_input",
                &mut self.server_url,
                t.cloud_server_url_hint,
                avail_w,
                input_h,
                InputIcon::Terminal,
                true,
                false,
            );
            if url_resp.changed() {
                if let Some(unpacked) = try_unpack_client_config_blob(&self.server_url) {
                    self.server_url = unpacked.server_url;
                    self.enrollment_key = unpacked.enrollment_key;
                    self.ca_pem_input = unpacked.ca_certificate_pem.clone().unwrap_or_default();
                    self.ca_certificate_pem = unpacked.ca_certificate_pem;
                }
                self.config_dirty = true;
                self.settings_saved_notice = false;
            }

            ui.add_space(10.0);
            ui.label(
                RichText::new(t.cloud_enrollment_key_label)
                    .font(font_medium(p.sz(12.5)))
                    .color(p.ink_secondary),
            );
            ui.add_space(4.0);
            let key_resp = capsule_input(
                ui,
                p,
                "oss_enrollment_key_input",
                &mut self.enrollment_key,
                t.cloud_enrollment_key_hint,
                avail_w,
                input_h,
                InputIcon::Key,
                false,
                true,
            );
            if key_resp.changed() {
                self.config_dirty = true;
                self.settings_saved_notice = false;
            }

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(t.cloud_ca_pem_label)
                        .font(font_medium(p.sz(12.5)))
                        .color(p.ink_secondary),
                );
                if !self.ca_pem_input.trim().is_empty() {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if secondary_button(ui, p, "oss_clear_ca_pem_btn", t.btn_clear_ca_pem) {
                            self.ca_pem_input.clear();
                            self.ca_certificate_pem = None;
                            self.config_dirty = true;
                            self.settings_saved_notice = false;
                        }
                    });
                }
            });
            ui.add_space(4.0);
            let ca_resp = Frame {
                fill: p.input_well,
                rounding: Rounding::same(9.0),
                stroke: stroke_px(1.0, p.border),
                inner_margin: Margin::symmetric(10.0, 7.0),
                ..Default::default()
            }
            .show(ui, |ui| {
                ui.add(
                    TextEdit::multiline(&mut self.ca_pem_input)
                        .id_salt("oss_ca_pem_input")
                        .frame(false)
                        .desired_rows(3)
                        .desired_width(avail_w)
                        .font(font_mono(p.sz(11.5)))
                        .hint_text(
                            RichText::new(t.cloud_ca_pem_hint)
                                .font(font_regular(p.sz(12.0)))
                                .color(p.ink_tertiary),
                        ),
                )
            })
            .inner;
            if ca_resp.changed() {
                self.config_dirty = true;
                self.settings_saved_notice = false;
            }

            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if primary_button(
                    ui,
                    p,
                    "oss_save_server_settings_btn",
                    t.btn_save_cloud_settings,
                    !self.server_url.trim().is_empty() || !self.ca_pem_input.trim().is_empty(),
                ) {
                    do_save = true;
                }
                if self.settings_saved_notice {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(t.note_cloud_settings_saved)
                            .font(font_regular(p.sz(12.0)))
                            .color(STATUS_ONLINE),
                    );
                }
            });

            if let Some(ref error) = self.error {
                ui.add_space(8.0);
                Frame {
                    fill: p.danger_soft,
                    rounding: Rounding::same(8.0),
                    inner_margin: Margin::symmetric(10.0, 6.0),
                    ..Default::default()
                }
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(localize_message(self.lang, error))
                            .font(font_regular(p.sz(12.0)))
                            .color(STATUS_DANGER),
                    );
                });
            }
        });

        if do_save {
            self.save_server_settings();
        }
    }
}

fn detect_local_host_name() -> String {
    #[cfg(not(target_os = "windows"))]
    if let Ok(out) = Command::new("hostname").arg("-s").output() {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return s;
            }
        }
    }
    if cfg!(target_os = "windows") {
        "Windows".into()
    } else if cfg!(target_os = "linux") {
        "Linux".into()
    } else {
        "Mac".into()
    }
}

fn pre_enroll_local_host_blocking(
    settings: CloudSettings,
    state_dir: PathBuf,
) -> Result<String, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "无法初始化网络运行时".to_string())?;
    let host_name = detect_local_host_name();
    let initial_pw = rendezvous::generate_access_code();
    rt.block_on(async move {
        let identity =
            rendezvous::register_host(&settings, &initial_pw, &host_name, &state_dir).await?;
        if !rendezvous::guest_access_active(&state_dir) {
            let _ = rendezvous::lock_host_password(&identity).await;
        }
        Ok(identity.device_code)
    })
}

fn load_local_device_code_opt(state_dir: &Path) -> Option<String> {
    rendezvous::load_identity(&rendezvous::identity_path(state_dir))
        .ok()
        .flatten()
        .map(|id| id.device_code)
}

fn execute_password_op_blocking(
    state_dir: PathBuf,
    op: PasswordSyncOp,
) -> Result<Option<(String, bool)>, String> {
    let identity = rendezvous::load_identity(&rendezvous::identity_path(&state_dir))?
        .ok_or_else(|| "本机尚未生成 9 位设备码".to_string())?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "无法初始化网络运行时".to_string())?;
    rt.block_on(async move {
        match op {
            PasswordSyncOp::Update { code, is_fixed } => {
                rendezvous::update_host_password_with_mode(&identity, &code, is_fixed, &state_dir)
                    .await?;
                Ok(Some((code, is_fixed)))
            }
            PasswordSyncOp::Lock => {
                rendezvous::lock_host_password(&identity).await?;
                Ok(None)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_base64(data: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
        for chunk in data.chunks(3) {
            let b0 = chunk[0];
            let b1 = *chunk.get(1).unwrap_or(&0);
            let b2 = *chunk.get(2).unwrap_or(&0);
            out.push(TABLE[(b0 >> 2) as usize] as char);
            out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
            out.push(if chunk.len() > 1 {
                TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char
            } else {
                '='
            });
            out.push(if chunk.len() > 2 {
                TABLE[(b2 & 0x3f) as usize] as char
            } else {
                '='
            });
        }
        out
    }

    const SAMPLE_SELF_SIGNED_CA_PEM: &str = "-----BEGIN CERTIFICATE-----\n\
MIIBtzCCAVygAwIBAgIUUZSwMZk7ajjqgIfs70EX41d7Gh0wCgYIKoZIzj0EAwIw\n\
JzElMCMGA1UEAwwcUmVtb3RlQ3JhZnQgUHJpdmF0ZSBSZWxheSBDQTAeFw0yNjEx\n\
MjAwMzMxMzJaFw0zNjExMTcwMzM2MzJaMCcxJTAjBgNVBAMMHFJlbW90ZUNyYWZ0\n\
IFByaXZhdGUgUmVsYXkgQ0EwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAAToRuQi\n\
YpFieUQRCK2IhGoyeGWbPupjMrZ5l3ZmzseHvuE3NrZOw36Q1S9bN7a+XE9MISGh\n\
NRs2an8jYzb1qeqCo2YwZDASBgNVHRMBAf8ECDAGAQH/AgEAMA4GA1UdDwEB/wQE\n\
AwIBhjAdBgNVHQ4EFgQUvtCq1eCu5StczT638P9Ipxe79FEwHwYDVR0jBBgwFoAU\n\
vtCq1eCu5StczT638P9Ipxe79FEwCgYIKoZIzj0EAwIDSQAwRgIhAOibTX2dK6XA\n\
qukxKqq9uKn+iRU2As5Kycq/h8Yaz1dmAiEAqSbIKDrhjBK904cxiwnwyw35tWyX\n\
6txfXMHsqqIdDBc=\n\
-----END CERTIFICATE-----\n";

    #[test]
    fn settings_persist_and_unsaved_settings_block_guest_sharing_with_clear_message() {
        let dir = std::env::temp_dir().join(format!("rc-oss-cloud-{}", uuid::Uuid::new_v4()));
        let mut panel = CloudPanel::from_dir(dir.clone());
        panel.host_owner_override = Some(true);
        assert!(!panel.saved);

        panel.start(&ConnectConfig::default());
        assert!(!panel.is_running());
        let err = panel.error.as_deref().expect("missing settings error");
        let en = localize_message(UiLanguage::EnUs, err);
        assert!(
            en.contains("System Settings"),
            "unexpected localized setup error: {en}"
        );

        panel.server_url = "https://127.0.0.1:21118/".into();
        panel.enrollment_key = "enrollment-key-at-least-16".into();
        panel.ca_pem_input = SAMPLE_SELF_SIGNED_CA_PEM.into();
        assert!(panel.save_server_settings());
        assert!(panel.saved);
        assert!(!panel.config_dirty);
        assert_eq!(panel.server_url, "https://127.0.0.1:21118");
        assert!(panel.ca_certificate_pem.is_some());

        let reloaded = CloudPanel::from_dir(dir.clone());
        assert!(reloaded.saved);
        assert_eq!(reloaded.server_url, "https://127.0.0.1:21118");
        assert_eq!(reloaded.ca_certificate_pem, panel.ca_certificate_pem);

        panel.start(&ConnectConfig::default());
        assert!(panel.is_running());
        assert!(!panel.save_server_settings());
        panel.stop_guest_access();
        assert!(!panel.is_running());

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn install_sh_base64_and_json_config_strings_unpack_url_key_and_ca() {
        let dir = std::env::temp_dir().join(format!("rc-oss-b64-{}", uuid::Uuid::new_v4()));
        let mut panel = CloudPanel::from_dir(dir.clone());

        let client_json = serde_json::json!({
            "server_url": "https://203.0.113.10:21118/",
            "enrollment_key": "selfhosted-enroll-secret-24",
            "ca_certificate_pem": SAMPLE_SELF_SIGNED_CA_PEM,
        })
        .to_string();

        // 1) Base64 line printed by server/install.sh (even with terminal line-wraps)
        let b64 = encode_base64(client_json.as_bytes());
        panel.server_url = format!("  {} \n {}  ", &b64[..40], &b64[40..]);
        assert!(panel.save_server_settings(), "err: {:?}", panel.error);
        assert_eq!(panel.server_url, "https://203.0.113.10:21118");
        assert_eq!(panel.enrollment_key, "selfhosted-enroll-secret-24");
        assert_eq!(
            panel.ca_certificate_pem.as_deref(),
            Some(SAMPLE_SELF_SIGNED_CA_PEM)
        );

        // 2) Raw client.json pasted directly
        let mut panel2 = CloudPanel::from_dir(dir.clone());
        panel2.server_url = client_json;
        assert!(panel2.save_server_settings());
        assert_eq!(panel2.server_url, "https://203.0.113.10:21118");

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn switching_servers_archives_and_restores_per_server_device_identity() {
        let dir = std::env::temp_dir().join(format!("rc-oss-switch-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        let srv_a = "https://198.51.100.10:21118";
        let srv_b = "https://203.0.113.20:21118";
        rendezvous::save_settings(
            &CloudSettings {
                server_url: srv_a.into(),
                enrollment_key: "key-a-1234567890".into(),
                ca_certificate_pem: None,
            },
            &dir,
        )
        .unwrap();

        // Create a valid self-signed identity bound to Server A via a temporary mock registration
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let code_a = rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let local_srv = format!("http://{addr}");
            tokio::spawn(async move {
                use tokio::io::{AsyncReadExt, AsyncWriteExt};
                let (mut sock, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 4096];
                let _ = sock.read(&mut buf).await;
                let body = r#"{"device_code":"662754485","device_token":"tok-a"}"#;
                let resp = format!(
                    "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                    body.len(),
                    body
                );
                sock.write_all(resp.as_bytes()).await.unwrap();
            });
            let id = rendezvous::register_host(
                &CloudSettings {
                    server_url: local_srv,
                    enrollment_key: "key-local-123456".into(),
                    ca_certificate_pem: None,
                },
                "654321",
                "mac-test",
                &dir,
            )
            .await
            .unwrap();
            id.device_code
        });
        assert_eq!(code_a, "662754485");
        let local_srv = rendezvous::load_identity(&rendezvous::identity_path(&dir))
            .unwrap()
            .unwrap()
            .server_url;

        let mut panel = CloudPanel::from_dir(dir.clone());
        panel.server_url = local_srv.clone();
        assert!(panel.save_server_settings());
        assert_eq!(panel.device_code.as_deref(), Some("662754485"));

        // Switch to Server B: Server A's identity is archived, active device_code resets for Server B
        panel.server_url = srv_b.into();
        panel.enrollment_key = "key-b-1234567890".into();
        assert!(panel.save_server_settings());
        assert_eq!(panel.device_code, None);
        assert!(!rendezvous::identity_path(&dir).exists());

        // Switch back to local_srv: original 9-digit device_code is restored lossless!
        panel.server_url = local_srv;
        assert!(panel.save_server_settings());
        assert_eq!(panel.device_code.as_deref(), Some("662754485"));

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn access_code_validation_rejects_short_codes_and_accepts_six_plus() {
        let dir = std::env::temp_dir().join(format!("rc-oss-pw-{}", uuid::Uuid::new_v4()));
        let mut panel = CloudPanel::from_dir(dir.clone());

        assert!(!panel.request_update_access_code("123".into()));
        assert!(panel.error.is_some());

        assert!(panel.request_update_access_code("654 321".into()));
        assert!(panel.error.is_none());
        assert!(panel.access_code_fixed);
        assert_eq!(panel.local_access_code.as_deref(), Some("654321"));

        assert!(panel.request_refresh_access_code());
        assert!(!panel.access_code_fixed);
        assert_eq!(panel.local_access_code.as_ref().map(String::len), Some(6));

        let _ = std::fs::remove_dir_all(dir);
    }
}
