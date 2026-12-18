//! Baseline background daemon supervising `rc-host --cloud` (hole-punching edition).

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use clap::Parser;
use remotecraft_daemon::{
    encode_msg, host_log::RotatingLog, load_or_create_ipc_token, read_msg, verify_ipc_token,
    DaemonCommand, DaemonResponse, IPC_PORT, SOCKET_PATH,
};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Instant;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
#[cfg(unix)]
use tokio::net::UnixListener;
use tokio::sync::Mutex;

#[derive(Parser, Debug)]
#[command(name = "rc-daemon", about = "璇璇 background host supervisor (hole-punching edition)")]
struct Cli {
    #[arg(long, default_value = SOCKET_PATH)]
    socket: String,
    #[arg(long, default_value_t = IPC_PORT)]
    ipc_port: u16,
    #[arg(long, default_value = "./target/release/rc-host")]
    host_bin: String,
    #[arg(long)]
    log: Option<PathBuf>,
}

struct DaemonState {
    host_child: Option<tokio::process::Child>,
    start_time: Instant,
    host_bin: String,
    log_path: Option<PathBuf>,
}

impl DaemonState {
    fn is_running(&mut self) -> bool {
        if let Some(child) = &mut self.host_child {
            if matches!(child.try_wait(), Ok(None)) {
                return true;
            }
        }
        self.host_child = None;
        false
    }

    async fn start_host(
        &mut self,
        width: u32,
        height: u32,
        fps: u32,
        bitrate: u64,
    ) -> anyhow::Result<u32> {
        if self.is_running() {
            if let Some(pid) = self.host_child.as_ref().and_then(|c| c.id()) {
                return Ok(pid);
            }
        }
        let mut cmd = tokio::process::Command::new(&self.host_bin);
        cmd.arg("--cloud");
        if width > 0 {
            cmd.args(["--width", &width.to_string()]);
        }
        if height > 0 {
            cmd.args(["--height", &height.to_string()]);
        }
        if fps > 0 {
            cmd.args(["--fps", &fps.to_string()]);
        }
        if bitrate > 0 {
            cmd.args(["--bitrate", &bitrate.to_string()]);
        }
        cmd.env("RC_DAEMON_MANAGED", "1");
        if self.log_path.is_some() {
            cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        }
        let mut child = cmd.spawn()?;
        let pid = child.id().unwrap_or(0);
        if let Some(ref log_file) = self.log_path {
            let log = Arc::new(std::sync::Mutex::new(RotatingLog::open(
                log_file,
                5 * 1024 * 1024,
            )));
            if let Some(out) = child.stdout.take() {
                let l = log.clone();
                tokio::spawn(async move {
                    let mut lines = BufReader::new(out).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if let Ok(mut g) = l.lock() {
                            g.line(&line);
                        }
                    }
                });
            }
            if let Some(err) = child.stderr.take() {
                let l = log;
                tokio::spawn(async move {
                    let mut lines = BufReader::new(err).lines();
                    while let Ok(Some(line)) = lines.next_line().await {
                        if let Ok(mut g) = l.lock() {
                            g.line(&line);
                        }
                    }
                });
            }
        }
        self.host_child = Some(child);
        Ok(pid)
    }

    async fn stop_host(&mut self) -> anyhow::Result<()> {
        if let Some(mut child) = self.host_child.take() {
            let _ = child.kill().await;
        }
        Ok(())
    }
}

async fn handle_stream<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    mut stream: S,
    state: Arc<Mutex<DaemonState>>,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    expected_token: Arc<String>,
    mut authenticated: bool,
) {
    while let Ok(cmd) = read_msg::<DaemonCommand>(&mut stream).await {
        if let DaemonCommand::Authenticate { ref token } = cmd {
            if verify_ipc_token(token, &expected_token) {
                authenticated = true;
                if let Ok(bytes) = encode_msg(&DaemonResponse::Ok) {
                    if stream.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
                continue;
            }
            if let Ok(bytes) = encode_msg(&DaemonResponse::Error("unauthorized".into())) {
                let _ = stream.write_all(&bytes).await;
            }
            break;
        }
        if !authenticated {
            if let Ok(bytes) = encode_msg(&DaemonResponse::Error("unauthorized".into())) {
                let _ = stream.write_all(&bytes).await;
            }
            break;
        }
        let mut st = state.lock().await;
        let resp = match cmd {
            DaemonCommand::Authenticate { .. } => DaemonResponse::Ok,
            DaemonCommand::Status => {
                let running = st.is_running();
                DaemonResponse::Status {
                    running,
                    host_pid: st.host_child.as_ref().and_then(|c| c.id()),
                    uptime_secs: st.start_time.elapsed().as_secs(),
                }
            }
            DaemonCommand::IsRunning => {
                if st.is_running() {
                    DaemonResponse::HostRunning {
                        pid: st.host_child.as_ref().and_then(|c| c.id()).unwrap_or(0),
                    }
                } else {
                    DaemonResponse::HostNotRunning
                }
            }
            DaemonCommand::StartHost {
                width,
                height,
                fps,
                bitrate,
            } => match st.start_host(width, height, fps, bitrate).await {
                Ok(pid) => DaemonResponse::HostStarted { pid },
                Err(e) => DaemonResponse::Error(e.to_string()),
            },
            DaemonCommand::StopHost => match st.stop_host().await {
                Ok(()) => DaemonResponse::HostStopped,
                Err(e) => DaemonResponse::Error(e.to_string()),
            },
            DaemonCommand::Shutdown => {
                let _ = st.stop_host().await;
                let _ = shutdown_tx.send(true);
                DaemonResponse::Ok
            }
        };
        drop(st);
        if let Ok(bytes) = encode_msg(&resp) {
            if stream.write_all(&bytes).await.is_err() {
                break;
            }
        }
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("rc_daemon=info")
        .try_init();
    let cli = Cli::parse();
    let state = Arc::new(Mutex::new(DaemonState {
        host_child: None,
        start_time: Instant::now(),
        host_bin: cli.host_bin,
        log_path: cli.log,
    }));
    let state_dir = std::env::var_os("RC_STATE_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")).map(|h| PathBuf::from(h).join(".remotecraft")))
        .unwrap_or_else(|| PathBuf::from(".remotecraft"));
    let ipc_token = Arc::new(load_or_create_ipc_token(&state_dir)?);
    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);

    #[cfg(unix)]
    let unix_listener = {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::remove_file(&cli.socket);
        let ul = UnixListener::bind(&cli.socket).ok();
        if ul.is_some() {
            let _ = std::fs::set_permissions(&cli.socket, std::fs::Permissions::from_mode(0o600));
        }
        ul
    };

    let tcp_listener = TcpListener::bind(("127.0.0.1", cli.ipc_port)).await.ok();

    loop {
        #[cfg(unix)]
        if let Some(ref ul) = unix_listener {
            tokio::select! {
                _ = shutdown_rx.changed() => break,
                Ok((mut s, _)) = ul.accept() => {
                    extern "C" { fn geteuid() -> u32; }
                    let ok = s.peer_cred().ok().map(|c| c.uid()) == Some(unsafe { geteuid() });
                    if ok {
                        tokio::spawn(handle_stream(s, state.clone(), shutdown_tx.clone(), ipc_token.clone(), true));
                    } else if let Ok(bytes) = encode_msg(&DaemonResponse::Error("unauthorized".into())) {
                        let _ = s.write_all(&bytes).await;
                    }
                }
                Ok((s, _)) = async {
                    match &tcp_listener {
                        Some(tl) => tl.accept().await,
                        None => std::future::pending().await,
                    }
                } => {
                    tokio::spawn(handle_stream(s, state.clone(), shutdown_tx.clone(), ipc_token.clone(), false));
                }
            }
            continue;
        }

        tokio::select! {
            _ = shutdown_rx.changed() => break,
            Ok((s, _)) = async {
                match &tcp_listener {
                    Some(tl) => tl.accept().await,
                    None => std::future::pending().await,
                }
            } => {
                tokio::spawn(handle_stream(s, state.clone(), shutdown_tx.clone(), ipc_token.clone(), false));
            }
        }
    }
    Ok(())
}
