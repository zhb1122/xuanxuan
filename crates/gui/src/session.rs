//! Open-source session management — tracks nine-digit device-ID sessions and viewer subprocesses.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;

#[derive(Debug, Clone, PartialEq)]
pub enum SessionState {
    Disconnected,
    Connecting,
    Connected {
        host_name: String,
        width: u32,
        height: u32,
        fps: u32,
    },
    Error(String),
}

#[derive(Clone, Debug, Default)]
pub struct ConnectConfig {
    pub host: String,
    pub access_password: String,
    pub trust_new_fingerprint: bool,
    pub view_only: bool,
}

impl ConnectConfig {
    pub fn viewer_args(&self) -> Result<Vec<String>, String> {
        let code = remotecraft_cloud::rendezvous::normalize_device_code(self.host.trim())?;
        Ok(vec![
            "--input".into(),
            (!self.view_only).to_string(),
            "--".into(),
            code,
        ])
    }
}

#[derive(Default, Clone, Debug)]
pub struct ConnectionStats {
    pub fps: f64,
    pub rtt_ms: Option<u32>,
    pub frames_received: u64,
    pub bytes_received: u64,
    pub updated_at: Option<Instant>,
}

/// Independent remote desktop session managed by the GUI shell.
pub struct ManagedSession {
    pub id: u64,
    pub connect_started: Instant,
    pub target: String,
    pub config: ConnectConfig,
    pub state: SessionState,
    pub viewer: ViewerProcess,
    pub stats: ConnectionStats,
    pub connection_path: Option<(String, String)>,
    pub handshake_connected: bool,
    pub fingerprint: Option<(String, String)>,
    pub tofu_mismatch: bool,
    pub attempted_access_password: Option<String>,
    pub used_cached_password: bool,
}

impl ManagedSession {
    pub fn new(
        id: u64,
        target: String,
        config: ConnectConfig,
        state: SessionState,
        viewer: ViewerProcess,
    ) -> Self {
        let tofu_mismatch =
            matches!(&state, SessionState::Error(e) if e.contains("[TOFU_MISMATCH]"));
        Self {
            id,
            connect_started: Instant::now(),
            target,
            config,
            state,
            viewer,
            stats: ConnectionStats::default(),
            connection_path: None,
            handshake_connected: false,
            fingerprint: None,
            tofu_mismatch,
            attempted_access_password: None,
            used_cached_password: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct ViewerStats {
    pub fps: f64,
    #[serde(default)]
    pub rtt_ms: Option<u32>,
    #[serde(default)]
    pub frames_received: u64,
    #[serde(default)]
    pub bytes_received: u64,
}

impl ViewerStats {
    fn valid(&self) -> bool {
        self.fps.is_finite() && (0.0..=1000.0).contains(&self.fps)
    }
}

#[derive(Debug, PartialEq)]
pub enum ViewerEvent {
    Connected,
    FirstFrame,
    Config(u32, u32, u32),
    Stats(ViewerStats),
    Notice(String),
    Path { mode: String, detail: String },
    Fingerprint { fingerprint: String, status: String },
    Disconnected,
    Exited(Result<(), String>),
}

pub(crate) fn parse_viewer_event(line: &str) -> Option<ViewerEvent> {
    if let Some(json) = line.strip_prefix("REMOTECRAFT_NOTICE ") {
        if json.len() > 2048 {
            return None;
        }
        let value: serde_json::Value = serde_json::from_str(json).ok()?;
        return value
            .get("message")
            .and_then(|v| v.as_str())
            .map(|v| ViewerEvent::Notice(v.chars().take(500).collect()));
    }
    if let Some(json) = line.strip_prefix("REMOTECRAFT_STATS ") {
        if json.len() > 4096 {
            return None;
        }
        let stats: ViewerStats = serde_json::from_str(json).ok()?;
        return stats.valid().then_some(ViewerEvent::Stats(stats));
    }
    if let Some(rest) = line.strip_prefix("REMOTECRAFT_PATH ") {
        if rest.len() > 512 {
            return None;
        }
        let rest = rest.trim();
        let (mode, detail) = match rest.split_once(char::is_whitespace) {
            Some((m, d)) => (m.trim(), d.trim()),
            None if !rest.is_empty() => (rest, ""),
            None => return None,
        };
        if mode.is_empty() || mode.len() > 64 {
            return None;
        }
        return Some(ViewerEvent::Path {
            mode: mode.to_string(),
            detail: detail.to_string(),
        });
    }
    if let Some(rest) = line.strip_prefix("REMOTECRAFT_FINGERPRINT ") {
        if rest.len() > 512 {
            return None;
        }
        let rest = rest.trim();
        let (fp, status) = rest.split_once(char::is_whitespace)?;
        let fp = fp.trim();
        let status = status.trim();
        if fp.is_empty() || status.is_empty() || fp.len() > 256 || status.len() > 64 {
            return None;
        }
        return Some(ViewerEvent::Fingerprint {
            fingerprint: fp.to_string(),
            status: status.to_string(),
        });
    }
    match line.trim() {
        "REMOTECRAFT_EVENT connected" => Some(ViewerEvent::Connected),
        "REMOTECRAFT_EVENT first_frame" => Some(ViewerEvent::FirstFrame),
        "REMOTECRAFT_EVENT disconnected" => Some(ViewerEvent::Disconnected),
        trimmed => {
            let fields: Vec<_> = trimmed.split_whitespace().collect();
            if fields.len() == 4 && fields[0] == "REMOTECRAFT_CONFIG" {
                Some(ViewerEvent::Config(
                    fields[1].parse().ok()?,
                    fields[2].parse().ok()?,
                    fields[3].parse().ok()?,
                ))
            } else {
                None
            }
        }
    }
}

pub struct ViewerProcess {
    role_name: &'static str,
    child: Option<Child>,
    events: Option<mpsc::Receiver<ViewerEvent>>,
    readers: Vec<std::thread::JoinHandle<()>>,
    lines: Arc<Mutex<VecDeque<String>>>,
    errors: Arc<Mutex<VecDeque<String>>>,
    pub stream_config: (u32, u32, u32),
}

impl ViewerProcess {
    pub fn new() -> Self {
        Self::with_role("主控端")
    }

    pub fn new_host() -> Self {
        Self::with_role("被控端服务")
    }

    #[cfg(test)]
    pub fn mock_for_test(width: u32, height: u32, fps: u32) -> Self {
        let mut proc = Self::new();
        proc.stream_config = (width, height, fps);
        proc
    }

    fn with_role(role_name: &'static str) -> Self {
        Self {
            role_name,
            child: None,
            events: None,
            readers: vec![],
            lines: Arc::new(Mutex::new(VecDeque::new())),
            errors: Arc::new(Mutex::new(VecDeque::new())),
            stream_config: (0, 0, 0),
        }
    }

    pub fn launch(&mut self, config: &ConnectConfig) -> Result<(), String> {
        let args = config.viewer_args()?;
        let mut cmd = Command::new(find_viewer_binary());
        cmd.arg("--control-stdin").args(args);
        if !config.access_password.is_empty() {
            cmd.env("RC_ACCESS_PASSWORD", &config.access_password);
        } else {
            cmd.env_remove("RC_ACCESS_PASSWORD");
        }
        if config.trust_new_fingerprint {
            cmd.env("RC_TRUST_NEW_FINGERPRINT", "1");
        } else {
            cmd.env_remove("RC_TRUST_NEW_FINGERPRINT");
        }
        self.launch_command(cmd)
    }

    pub(crate) fn launch_command(&mut self, mut cmd: Command) -> Result<(), String> {
        if self.child.is_some() {
            return Err("已有会话正在运行，请先断开".into());
        }
        self.errors.lock().unwrap().clear();
        self.lines.lock().unwrap().clear();
        self.stream_config = (0, 0, 0);
        let role = self.role_name;
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("无法启动{role}：{e}"))?;
        let stdout = child.stdout.take().unwrap();
        let stderr = child.stderr.take().unwrap();
        let (tx, rx) = mpsc::channel();
        let lines = self.lines.clone();
        self.readers.push(std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(event) = parse_viewer_event(&line) {
                    let _ = tx.send(event);
                } else {
                    let mut tail = lines.lock().unwrap();
                    if tail.len() >= 32 {
                        tail.pop_front();
                    }
                    tail.push_back(line.chars().take(1000).collect());
                }
            }
        }));
        let errors = self.errors.clone();
        let mut log = (role == "主控端")
            .then(|| remotecraft_cloud::rendezvous::default_state_dir().join("viewer.log"))
            .and_then(|path| open_viewer_log(&path, child.id()));
        self.readers.push(std::thread::spawn(move || {
            let mut written = 0u64;
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if let Some(file) = log.as_mut().filter(|_| written < VIEWER_LOG_LIMIT) {
                    use std::io::Write;
                    written += line.len() as u64 + 1;
                    let _ = writeln!(file, "{line}");
                }
                let mut tail = errors.lock().unwrap();
                if tail.len() >= 8 {
                    tail.pop_front();
                }
                tail.push_back(line.chars().take(1000).collect());
            }
        }));
        self.events = Some(rx);
        self.child = Some(child);
        Ok(())
    }

    pub fn poll(&mut self) -> Vec<ViewerEvent> {
        let role = self.role_name;
        let exit = self.child.as_mut().and_then(|child| match child.try_wait() {
            Ok(Some(status)) => {
                #[cfg(unix)]
                let clean_signal = {
                    use std::os::unix::process::ExitStatusExt;
                    matches!(status.signal(), Some(2 | 15))
                };
                #[cfg(not(unix))]
                let clean_signal = false;
                Some(if status.success() || clean_signal {
                    Ok(())
                } else {
                    Err(format!("{role}退出：{status}"))
                })
            }
            Ok(None) => None,
            Err(e) => Some(Err(format!("无法读取{role}状态：{e}"))),
        });
        if exit.is_some() {
            self.child.take();
            for reader in self.readers.drain(..) {
                let _ = reader.join();
            }
        }
        let mut events: Vec<_> = self
            .events
            .as_ref()
            .map(|rx| rx.try_iter().collect())
            .unwrap_or_default();
        for event in &events {
            if let ViewerEvent::Config(w, h, fps) = event {
                self.stream_config = (*w, *h, *fps);
            }
        }
        if let Some(result) = exit {
            let result = result.map_err(|msg| {
                let details = self
                    .errors
                    .lock()
                    .unwrap()
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n");
                if details.is_empty() {
                    msg
                } else {
                    format!("{msg}\n{details}")
                }
            });
            events.push(ViewerEvent::Exited(result));
            self.events = None;
        }
        events
    }

    pub(crate) fn is_active(&self) -> bool {
        self.child.is_some()
    }

    pub(crate) fn take_lines(&mut self) -> Vec<String> {
        self.lines.lock().unwrap().drain(..).collect()
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        for reader in self.readers.drain(..) {
            let _ = reader.join();
        }
        self.events = None;
    }
}

impl Default for ViewerProcess {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ViewerProcess {
    fn drop(&mut self) {
        self.stop();
    }
}

fn find_viewer_binary() -> String {
    let bin_name = if cfg!(windows) { "rc-viewer.exe" } else { "rc-viewer" };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join(bin_name);
            if candidate.exists() {
                return candidate.to_string_lossy().to_string();
            }
        }
    }
    #[cfg(target_os = "macos")]
    for app_bin in [
        "/Applications/DDRemote.app/Contents/MacOS/rc-viewer",
        "/Applications/RemoteCraft.app/Contents/MacOS/rc-viewer",
    ] {
        if std::path::Path::new(app_bin).exists() {
            return app_bin.to_string();
        }
    }
    bin_name.to_string()
}

pub(crate) fn find_host_binary() -> String {
    let bin_name = if cfg!(windows) { "rc-host.exe" } else { "rc-host" };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join(bin_name);
            if candidate.exists() {
                return candidate.to_string_lossy().to_string();
            }
        }
    }
    #[cfg(target_os = "macos")]
    for app_bin in [
        "/Applications/DDRemote.app/Contents/MacOS/rc-host",
        "/Applications/RemoteCraft.app/Contents/MacOS/rc-host",
    ] {
        if std::path::Path::new(app_bin).exists() {
            return app_bin.to_string();
        }
    }
    bin_name.to_string()
}

const VIEWER_LOG_LIMIT: u64 = 20 * 1024 * 1024;

fn open_viewer_log(path: &std::path::Path, viewer_pid: u32) -> Option<std::fs::File> {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > VIEWER_LOG_LIMIT) {
        let _ = std::fs::rename(path, path.with_extension("log.1"));
    }
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).ok()?;
    use std::io::Write;
    let _ = writeln!(file, "--- viewer {viewer_pid} ---");
    Some(file)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_args_require_nine_digit_device_code_and_reject_direct_addresses() {
        let ok = ConnectConfig {
            host: " 662 754 485 ".into(),
            view_only: false,
            ..Default::default()
        };
        assert_eq!(
            ok.viewer_args().unwrap(),
            ["--input", "true", "--", "662754485"]
        );

        let ro = ConnectConfig {
            host: "662-754-485".into(),
            view_only: true,
            ..Default::default()
        };
        assert_eq!(
            ro.viewer_args().unwrap(),
            ["--input", "false", "--", "662754485"]
        );

        for invalid in ["", "12345", "127.0.0.1:9001", "[::1]:9001"] {
            let bad = ConnectConfig {
                host: invalid.into(),
                ..Default::default()
            };
            assert!(bad.viewer_args().is_err(), "accepted {invalid:?}");
        }
    }

    #[test]
    fn parse_viewer_event_handles_valid_and_bounded_inputs() {
        assert_eq!(
            parse_viewer_event("REMOTECRAFT_EVENT connected"),
            Some(ViewerEvent::Connected)
        );
        assert_eq!(
            parse_viewer_event("REMOTECRAFT_EVENT first_frame"),
            Some(ViewerEvent::FirstFrame)
        );
        assert_eq!(
            parse_viewer_event("REMOTECRAFT_CONFIG 1920 1080 60"),
            Some(ViewerEvent::Config(1920, 1080, 60))
        );
        assert_eq!(
            parse_viewer_event("REMOTECRAFT_PATH udp 198.51.100.8:54321"),
            Some(ViewerEvent::Path {
                mode: "udp".into(),
                detail: "198.51.100.8:54321".into(),
            })
        );
        assert_eq!(
            parse_viewer_event("REMOTECRAFT_FINGERPRINT sha256:abcd verified"),
            Some(ViewerEvent::Fingerprint {
                fingerprint: "sha256:abcd".into(),
                status: "verified".into(),
            })
        );
        assert_eq!(
            parse_viewer_event(r#"REMOTECRAFT_STATS {"fps":60.0,"rtt_ms":18,"frames_received":120}"#),
            Some(ViewerEvent::Stats(ViewerStats {
                fps: 60.0,
                rtt_ms: Some(18),
                frames_received: 120,
                bytes_received: 0,
            }))
        );
        assert_eq!(
            parse_viewer_event(r#"REMOTECRAFT_STATS {"fps":-1.0}"#),
            None
        );
        assert_eq!(parse_viewer_event("REMOTECRAFT_PATH   "), None);
        assert_eq!(parse_viewer_event("unrelated log line"), None);
    }

    #[test]
    fn managed_session_flags_tofu_mismatch_errors() {
        let sess = ManagedSession::new(
            1,
            "662754485".into(),
            ConnectConfig::default(),
            SessionState::Error("[TOFU_MISMATCH] certificate changed".into()),
            ViewerProcess::mock_for_test(1920, 1080, 60),
        );
        assert!(sess.tofu_mismatch);
    }
}
