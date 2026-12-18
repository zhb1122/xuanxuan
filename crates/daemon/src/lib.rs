//! Baseline local IPC protocol between `rc-gui` and `rc-daemon` (hole-punching edition).

pub mod host_log;

use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};

pub const SOCKET_PATH: &str = "/tmp/remotecraft-daemon.sock";
pub const IPC_PORT: u16 = 19527;
pub const IPC_TOKEN_FILE: &str = "daemon-ipc.token";

#[derive(Clone, Serialize, Deserialize)]
pub enum DaemonCommand {
    Authenticate {
        token: String,
    },
    Status,
    StartHost {
        #[serde(default)]
        width: u32,
        #[serde(default)]
        height: u32,
        #[serde(default)]
        fps: u32,
        #[serde(default)]
        bitrate: u64,
    },
    StopHost,
    IsRunning,
    Shutdown,
}

impl fmt::Debug for DaemonCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Authenticate { .. } => f
                .debug_struct("Authenticate")
                .field("token", &"[REDACTED]")
                .finish(),
            Self::Status => f.write_str("Status"),
            Self::StartHost {
                width,
                height,
                fps,
                bitrate,
            } => f
                .debug_struct("StartHost")
                .field("width", width)
                .field("height", height)
                .field("fps", fps)
                .field("bitrate", bitrate)
                .finish(),
            Self::StopHost => f.write_str("StopHost"),
            Self::IsRunning => f.write_str("IsRunning"),
            Self::Shutdown => f.write_str("Shutdown"),
        }
    }
}

pub fn verify_ipc_token(presented: &str, expected: &str) -> bool {
    let a = presented.trim().as_bytes();
    let b = expected.trim().as_bytes();
    if a.len() != b.len() || a.len() < 32 {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn load_or_create_ipc_token(state_dir: &Path) -> anyhow::Result<String> {
    std::fs::create_dir_all(state_dir)?;
    let path: PathBuf = state_dir.join(IPC_TOKEN_FILE);
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let t = existing.trim().to_string();
        if t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit()) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
            }
            return Ok(t);
        }
    }
    let mut raw = [0u8; 32];
    #[cfg(unix)]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")?.read_exact(&mut raw)?;
    }
    #[cfg(windows)]
    {
        #[link(name = "advapi32")]
        extern "system" {
            fn SystemFunction036(buffer: *mut u8, len: u32) -> u8;
        }
        anyhow::ensure!(unsafe { SystemFunction036(raw.as_mut_ptr(), 32) } != 0);
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut token = String::with_capacity(64);
    for &b in &raw {
        token.push(HEX[(b >> 4) as usize] as char);
        token.push(HEX[(b & 0x0F) as usize] as char);
    }
    let tmp = state_dir.join(format!(".daemon-ipc.token.tmp.{}", std::process::id()));
    {
        use std::io::Write;
        #[cfg(unix)]
        let mut f = {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&tmp)?
        };
        #[cfg(not(unix))]
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(token.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &path)?;
    Ok(token)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DaemonResponse {
    Pong,
    Status {
        running: bool,
        host_pid: Option<u32>,
        uptime_secs: u64,
    },
    HostStarted { pid: u32 },
    HostStopped,
    HostRunning { pid: u32 },
    HostNotRunning,
    Error(String),
    Ok,
}

pub fn encode_msg<T: Serialize>(msg: &T) -> anyhow::Result<Vec<u8>> {
    let json = serde_json::to_vec(msg)?;
    let len = json.len() as u32;
    let mut frame = len.to_be_bytes().to_vec();
    frame.extend_from_slice(&json);
    Ok(frame)
}

pub async fn read_msg<T: for<'de> Deserialize<'de>>(
    reader: &mut (impl tokio::io::AsyncRead + Unpin),
) -> anyhow::Result<T> {
    use tokio::io::AsyncReadExt;
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > 1024 * 1024 {
        anyhow::bail!("IPC message size out of bounds: {len}");
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(serde_json::from_slice(&buf)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[tokio::test]
    async fn daemon_ipc_roundtrip() {
        let encoded = encode_msg(&DaemonCommand::StopHost).unwrap();
        let mut cur = Cursor::new(encoded);
        let decoded: DaemonCommand = read_msg(&mut cur).await.unwrap();
        assert!(matches!(decoded, DaemonCommand::StopHost));
    }
}
