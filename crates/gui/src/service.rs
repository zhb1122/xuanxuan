//! Per-user background service (LaunchAgent) that keeps this Mac reachable after the window
//! is closed.
//!
//! `rc-daemon` owns the cloud host process: it starts it at login when sharing is enabled and
//! republishes `~/.remotecraft/daemon-state.json` so the app can show what the service is doing
//! instead of spawning a second host.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) const DAEMON_IPC_PORT: u16 = 19527;

const LABEL: &str = "com.ddremote.daemon";

/// Where the agent plist lives for the current user.
fn agent_path(home: &Path) -> PathBuf {
    home.join("Library/LaunchAgents").join(format!("{LABEL}.plist"))
}

fn xml_escape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn plist_contents(app_root: &Path, home: &Path) -> String {
    let daemon = xml_escape(&app_root.join("Contents/MacOS/rc-daemon").to_string_lossy());
    let host = xml_escape(&app_root.join("Contents/MacOS/rc-host").to_string_lossy());
    let socket = xml_escape(&home.join(".remotecraft/daemon.sock").to_string_lossy());
    let log = xml_escape(&home.join(".remotecraft/daemon.log").to_string_lossy());
    // rc-host's (much larger) output, kept to a bounded size by rc-daemon itself.
    let host_log = xml_escape(&home.join(".remotecraft/host.log").to_string_lossy());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{}</string>
        <string>--socket</string>
        <string>{}</string>
        <string>--host-bin</string>
        <string>{}</string>
        <string>--log</string>
        <string>{}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>KeepAlive</key>
    <true/>
    <key>ProcessType</key>
    <string>Interactive</string>
    <key>AssociatedBundleIdentifiers</key>
    <array>
        <string>com.ddremote.app</string>
    </array>
    <key>StandardErrorPath</key>
    <string>{}</string>
    <key>StandardOutPath</key>
    <string>{}</string>
</dict>
</plist>
"#,
        daemon,
        socket,
        host,
        host_log,
        log,
        log
    )
}

fn run(args: &[&str]) -> bool {
    // `launchctl print` lists the inherited environment, proxy passwords included.
    Command::new("/bin/launchctl")
        .args(args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

/// Resolve the running bundle root (`…/DDRemote.app`) — `None` when running from `target/`.
fn bundle_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let macos = exe.parent()?;
    if macos.file_name()?.to_str()? != "MacOS" {
        return None;
    }
    let contents = macos.parent()?;
    if contents.file_name()?.to_str()? != "Contents" {
        return None;
    }
    contents.parent().map(Path::to_path_buf)
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

/// Identifies the installed background binaries. The version alone is not enough: a rebuilt
/// package with the same version must also replace the running service.
#[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
fn build_id(dir: &Path) -> String {
    let mut id = env!("CARGO_PKG_VERSION").to_string();
    for name in ["rc-daemon", "rc-host"] {
        let path = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        if let Ok(meta) = std::fs::metadata(path) {
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            id += &format!(" {}:{modified}", meta.len());
        }
    }
    id
}

#[cfg(windows)]
fn daemon_log() -> Option<std::fs::File> {
    let path = home_dir()?.join(".remotecraft").join("daemon.log");
    std::fs::create_dir_all(path.parent()?).ok()?;
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 5_000_000) {
        let _ = std::fs::rename(&path, path.with_extension("old.log"));
    }
    std::fs::OpenOptions::new().create(true).append(true).open(path).ok()
}

pub(crate) fn resolve_sibling_windows_daemon(exe_path: &Path) -> Result<(PathBuf, PathBuf), String> {
    let dir = exe_path
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| format!("executable has no parent directory: {}", exe_path.display()))?;
    let daemon_exe = dir.join("rc-daemon.exe");
    if !daemon_exe.is_file() {
        return Err(format!(
            "missing required background service binary rc-daemon.exe beside executable (expected {})",
            daemon_exe.display()
        ));
    }
    Ok((dir, daemon_exe))
}

/// Install or repair the LaunchAgent (macOS) or ensure `rc-daemon.exe` is running (Windows).
#[cfg_attr(windows, allow(unreachable_code))]
pub fn ensure_background_service() -> Result<String, String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let current_exe = std::env::current_exe()
            .map_err(|e| format!("failed to locate current executable: {e}"))?;
        let (dir, daemon_exe) = resolve_sibling_windows_daemon(&current_exe)?;
        let current_version = build_id(&dir);
        let version_marker = home_dir().map(|h| h.join(".remotecraft/daemon-version"));
        let marker_matches = version_marker
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|v| v.trim() == current_version)
            .unwrap_or(false);
        let addr = format!("127.0.0.1:{DAEMON_IPC_PORT}");
        if marker_matches {
            if let Ok(sock) = addr.parse::<std::net::SocketAddr>() {
                if std::net::TcpStream::connect_timeout(&sock, std::time::Duration::from_millis(80)).is_ok() {
                    return Ok("Windows rc-daemon already running".into());
                }
            }
        } else {
            // Stop any stale older-version rc-daemon.exe / rc-host.exe before launching the upgraded daemon
            let _ = request_daemon_stop();
            let _ = Command::new("taskkill")
                .args(["/F", "/IM", "rc-daemon.exe", "/IM", "rc-host.exe"])
                .creation_flags(0x0800_0000)
                .status();
        }
        let host_exe = dir.join("rc-host.exe");
        let mut cmd = Command::new(&daemon_exe);
        if host_exe.exists() {
            cmd.arg("--host-bin").arg(&host_exe);
        }
        // rc-host's output goes there, rotated by rc-daemon; this log keeps the
        // daemon's own lines only.
        if let Some(home) = home_dir() {
            cmd.arg("--log").arg(home.join(".remotecraft/host.log"));
        }
        cmd.creation_flags(0x0800_0000);
        if let Some(log) = daemon_log() {
            if let Ok(copy) = log.try_clone() {
                cmd.stdout(log).stderr(copy);
            }
        }
        if cmd.spawn().is_ok() {
            if let Some(ref vm) = version_marker {
                if let Some(parent) = vm.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(vm, &current_version);
            }
        }
        return Ok("Windows rc-daemon spawned".into());
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let current_version = build_id(dir);
                let version_marker = home_dir().map(|h| h.join(".remotecraft/daemon-version"));
                let marker_matches = version_marker
                    .as_ref()
                    .and_then(|p| std::fs::read_to_string(p).ok())
                    .map(|v| v.trim() == current_version)
                    .unwrap_or(false);
                let addr = format!("127.0.0.1:{DAEMON_IPC_PORT}");
                if marker_matches {
                    if let Ok(sock) = addr.parse::<std::net::SocketAddr>() {
                        if std::net::TcpStream::connect_timeout(
                            &sock,
                            std::time::Duration::from_millis(80),
                        )
                        .is_ok()
                        {
                            return Ok("Linux rc-daemon already running".into());
                        }
                    }
                } else {
                    let _ = request_daemon_stop();
                }
                let daemon_bin = dir.join("rc-daemon");
                let host_bin = dir.join("rc-host");
                if daemon_bin.exists() {
                    let mut cmd = Command::new(&daemon_bin);
                    if let Some(home) = home_dir() {
                        let sock_path = home.join(".remotecraft/daemon.sock");
                        let _ = std::fs::create_dir_all(home.join(".remotecraft"));
                        cmd.arg("--socket").arg(sock_path);
                    }
                    if host_bin.exists() {
                        cmd.arg("--host-bin").arg(&host_bin);
                    }
                    cmd.stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null());
                    if cmd.spawn().is_ok() {
                        if let Some(ref vm) = version_marker {
                            if let Some(parent) = vm.parent() {
                                let _ = std::fs::create_dir_all(parent);
                            }
                            let _ = std::fs::write(vm, &current_version);
                        }
                    }
                    return Ok("Linux rc-daemon spawned".into());
                }
            }
        }
        return Ok("skipped: rc-daemon not beside executable".into());
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        return Ok("background service not needed on this platform".into());
    }
    #[cfg(target_os = "macos")]
    {
        let Some(app_root) = bundle_root() else {
            return Ok("skipped: not running from an app bundle".into());
        };
        let Some(home) = home_dir() else {
            return Err("cannot resolve HOME".into());
        };
        let path = agent_path(&home);
        let wanted = plist_contents(&app_root, &home);
        let existing = std::fs::read_to_string(&path).ok();
        let uid = Command::new("/usr/bin/id")
            .arg("-u")
            .output()
            .ok()
            .and_then(|out| String::from_utf8(out.stdout).ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "cannot resolve uid".to_string())?;
        let domain = format!("gui/{uid}/{LABEL}");

        // A running agent keeps its old binary (and old host) after the app is replaced, so both the
        // plist and the version marker must match before it can be left alone.
        let version_marker = home.join(".remotecraft/daemon-version");
        let current_version = build_id(&app_root.join("Contents/MacOS"));
        let marker_matches = std::fs::read_to_string(&version_marker)
            .map(|v| v.trim() == current_version)
            .unwrap_or(false);
        let already_loaded = run(&["print", &domain]);
        if existing.as_deref() == Some(wanted.as_str()) && already_loaded {
            if marker_matches {
                return Ok("background service already installed".into());
            }
            // Binary upgraded with identical plist: atomically restart in-place via `kickstart -k`
            // to avoid the asynchronous `bootout` -> `bootstrap` teardown race in launchd.
            if run(&["kickstart", "-k", &domain]) {
                let _ = std::fs::write(&version_marker, &current_version);
                return Ok("background service upgraded".into());
            }
        }

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("create LaunchAgents: {e}"))?;
        }
        std::fs::write(&path, &wanted).map_err(|e| format!("write agent plist: {e}"))?;

        if already_loaded {
            let _ = run(&["bootout", &domain]);
            for _ in 0..15 {
                if !run(&["print", &domain]) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
        if run(&["bootstrap", &format!("gui/{uid}"), path.to_str().unwrap_or_default()]) {
            let _ = run(&["kickstart", "-k", &domain]);
            let _ = std::fs::write(&version_marker, &current_version);
            return Ok("background service installed".into());
        }
        // Older launchctl on some systems still accepts `load -w`.
        if run(&["load", "-w", path.to_str().unwrap_or_default()]) {
            let _ = run(&["kickstart", "-k", &domain]);
            let _ = std::fs::write(&version_marker, &current_version);
            return Ok("background service loaded".into());
        }
        Err("launchctl refused to load the background service".into())
    }
}

/// Disable and unload the background LaunchAgent (macOS) or stop `rc-daemon.exe` (Windows)
/// when the user turns off `auto_start_sharing` in Settings.
pub fn disable_background_service() -> Result<String, String> {
    let _ = request_daemon_stop();
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = home_dir() {
            let path = agent_path(&home);
            if let Some(uid) = Command::new("/usr/bin/id")
                .arg("-u")
                .output()
                .ok()
                .and_then(|out| String::from_utf8(out.stdout).ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                let _ = run(&["bootout", &format!("gui/{uid}/{LABEL}")]);
            }
            let _ = std::fs::remove_file(&path);
        }
        return Ok("background service disabled".into());
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = Command::new("taskkill")
            .args(["/F", "/IM", "rc-daemon.exe", "/IM", "rc-host.exe"])
            .creation_flags(0x0800_0000)
            .status();
        return Ok("Windows background service stopped".into());
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        Ok("background service not installed on this platform".into())
    }
}

/// Whether an `rc-host --cloud` holds the kernel lock for `state_dir`.
pub fn cloud_host_running_in(state_dir: &Path) -> bool {
    remotecraft_cloud::rendezvous::cloud_host_active(state_dir)
}

/// Whether any `rc-host --cloud` is already serving the current default state directory.
#[allow(dead_code)]
pub fn cloud_host_running() -> bool {
    let dir = std::env::var_os("RC_STATE_DIR")
        .map(PathBuf::from)
        .or_else(|| home_dir().map(|h| h.join(".remotecraft")));
    dir.as_deref().is_some_and(cloud_host_running_in)
}

/// Whether the agent plist is installed for this user (it may still be starting).
pub fn agent_installed() -> bool {
    home_dir()
        .map(|home| agent_path(&home).exists())
        .unwrap_or(false)
}

/// Whether the installed LaunchAgent manages `state_dir` (i.e. `state_dir == ~/.remotecraft`).
pub fn agent_installed_for(state_dir: &Path) -> bool {
    agent_installed()
        && home_dir().is_some_and(|home| home.join(".remotecraft") == state_dir)
}

/// Read the daemon's published state: `Some(true)` when it currently serves this Mac.
#[allow(dead_code)]
pub fn service_host_running() -> Option<bool> {
    let home = home_dir()?;
    let text = std::fs::read_to_string(home.join(".remotecraft/daemon-state.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let updated = value.get("updated_at").and_then(|v| v.as_u64()).unwrap_or(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // A stale file means the agent is not running.
    if now.saturating_sub(updated) > 30 {
        return None;
    }
    value.get("running").and_then(|v| v.as_bool())
}

/// Standing sharing: devices in the account are reachable as soon as the app has permissions.
/// The marker is what the LaunchAgent reads to keep the host up after the window closes.
pub fn set_sharing_enabled(enabled: bool) -> bool {
    let Some(home) = home_dir() else {
        return false;
    };
    let dir = home.join(".remotecraft");
    let marker = dir.join("sharing-enabled");
    if enabled {
        std::fs::create_dir_all(&dir).is_ok() && std::fs::write(&marker, b"1").is_ok()
    } else {
        let _ = std::fs::remove_file(&marker);
        true
    }
}

pub fn sharing_enabled() -> bool {
    home_dir()
        .map(|home| home.join(".remotecraft/sharing-enabled").exists())
        .unwrap_or(false)
}

/// Remove legacy permanent sharing markers so guest connection-code access never auto-resumes
/// across app restarts or machine reboots.
pub fn clear_legacy_sharing_markers() {
    let Some(home) = home_dir() else {
        return;
    };
    let dir = home.join(".remotecraft");
    let _ = std::fs::remove_file(dir.join("sharing-enabled"));
    let _ = std::fs::remove_file(dir.join("sharing-paused"));
    let _ = std::fs::remove_file(dir.join("sharing-denied"));
}

/// Ask `rc-daemon` to terminate its active `rc-host` immediately so turning off temporary guest
/// access severs any live guest session without waiting for the next poll tick.
pub fn request_daemon_stop() -> bool {
    use std::io::Write;
    let state_dir = std::env::var_os("RC_STATE_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| home_dir().map(|h| h.join(".remotecraft")));
    let addr = format!("127.0.0.1:{DAEMON_IPC_PORT}");
    let Ok(addr) = addr.parse() else {
        return false;
    };
    let Ok(mut stream) =
        std::net::TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(150))
    else {
        return false;
    };
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_millis(300)));
    let mut batch = Vec::new();
    if let Some(tok) = state_dir
        .as_ref()
        .and_then(|d| std::fs::read_to_string(d.join("daemon-ipc.token")).ok())
    {
        let clean = tok.trim();
        if clean.len() == 64 && clean.bytes().all(|b| b.is_ascii_hexdigit()) {
            let auth_json = format!("{{\"Authenticate\":{{\"token\":\"{clean}\"}}}}");
            batch.extend_from_slice(&(auth_json.len() as u32).to_be_bytes());
            batch.extend_from_slice(auth_json.as_bytes());
        }
    }
    let payload = b"\"StopHost\"";
    batch.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    batch.extend_from_slice(payload);
    stream.write_all(&batch).is_ok()
}


/// Start the agent again from the installed plist.
pub fn start_agent() -> bool {
    let Some(home) = home_dir() else {
        return false;
    };
    let path = agent_path(&home);
    if !path.exists() {
        return false;
    }
    let uid = current_uid();
    let _ = run(&["bootstrap", &format!("gui/{uid}"), path.to_str().unwrap_or_default()]);
    run(&["kickstart", "-k", &format!("gui/{uid}/com.ddremote.daemon")])
}

pub fn agent_loaded() -> bool {
    let uid = current_uid();
    run(&["print", &format!("gui/{uid}/com.ddremote.daemon")])
}

fn current_uid() -> String {
    Command::new("/usr/bin/id")
        .arg("-u")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "501".to_string())
}


#[cfg(test)]
mod build_id_tests {
    #[test]
    fn a_rebuilt_binary_with_the_same_version_is_a_different_build() {
        let dir = std::env::temp_dir().join(format!("rc-build-id-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let host = dir.join(format!("rc-host{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&host, b"one").unwrap();
        let first = super::build_id(&dir);
        assert_eq!(first, super::build_id(&dir));
        std::fs::write(&host, b"three").unwrap();
        assert_ne!(first, super::build_id(&dir));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a09_windows_daemon_lookup_fails_loudly_when_missing_beside_gui() {
        let dir = std::env::temp_dir().join(format!("rc-a09-svc-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let gui_exe = dir.join("DDRemote.exe");
        std::fs::write(&gui_exe, b"gui-stub").unwrap();

        let err = super::resolve_sibling_windows_daemon(&gui_exe)
            .expect_err("missing rc-daemon.exe must return an explicit error instead of skipping");
        assert!(err.contains("rc-daemon.exe"), "unexpected error: {err}");

        let daemon_exe = dir.join("rc-daemon.exe");
        std::fs::write(&daemon_exe, b"daemon-stub").unwrap();
        let (resolved_dir, resolved_daemon) =
            super::resolve_sibling_windows_daemon(&gui_exe).expect("sibling rc-daemon.exe resolves");
        assert_eq!(resolved_dir, dir);
        assert_eq!(resolved_daemon, daemon_exe);

        std::fs::remove_dir_all(&dir).unwrap();
    }

}
