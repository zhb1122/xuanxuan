//! Baseline desktop host (`rc-host`) for the UDP hole-punching edition.
//!
//! Registers with the configured self-hosted rendezvous server, exchanges STUN/UDP
//! hole-punching candidates, accepts direct QUIC + TLS 1.3 streams, and serves
//! unoptimized fixed-rate baseline H.264 screen frames.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[allow(dead_code)]
mod capture;
mod encoder_basic;
#[allow(dead_code)]
mod input;
mod session_loop;

use clap::Parser;
use remotecraft_cloud::rendezvous::{
    default_state_dir, generate_access_code, guest_access_active, heartbeat_with_mode,
    identity_path, load_identity, load_local_access_code_with_mode, load_settings,
    open_host_stream_with_peer, pending, register_host, update_host_password_with_mode,
    DeviceIdentity,
};
use session_loop::{serve_stream, ShareParams};
use std::time::{Duration, Instant};

#[derive(Parser, Debug)]
#[command(name = "rc-host", about = "璇璇 host (hole-punching edition)")]
struct Cli {
    #[arg(long)]
    cloud: bool,
    #[arg(long, default_value_t = 0)]
    width: u32,
    #[arg(long, default_value_t = 0)]
    height: u32,
    #[arg(long, default_value_t = 60)]
    fps: u32,
    #[arg(long, default_value_t = 10_000_000)]
    bitrate: u32,
    #[arg(long)]
    synthetic: bool,
}

fn local_host_name() -> String {
    #[cfg(unix)]
    if let Ok(out) = std::process::Command::new("hostname").arg("-s").output() {
        if out.status.success() {
            let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !name.is_empty() {
                return name;
            }
        }
    }
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| "璇璇-Host".into())
}

async fn ensure_identity() -> anyhow::Result<DeviceIdentity> {
    let state_dir = default_state_dir();
    let settings = load_settings(&state_dir)
        .map_err(anyhow::Error::msg)?
        .ok_or_else(|| anyhow::anyhow!("尚未配置打洞服务器（cloud.json）"))?;

    if let Some(id) = load_identity(&identity_path(&state_dir)).map_err(anyhow::Error::msg)? {
        return Ok(id);
    }

    let initial_pw = std::env::var("RC_ACCESS_PASSWORD")
        .ok()
        .filter(|s| s.trim().chars().count() >= 6)
        .unwrap_or_else(generate_access_code);
    let host_name = local_host_name();
    let id = register_host(&settings, &initial_pw, &host_name, &state_dir)
        .await
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let _ = update_host_password_with_mode(&id, &initial_pw, false, &state_dir).await;
    Ok(id)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("rc_host=info")
        .try_init();
    let cli = Cli::parse();
    if !cli.cloud {
        anyhow::bail!("打洞版被控端需通过 --cloud 连接打洞服务器运行");
    }

    let state_dir = default_state_dir();
    let identity = ensure_identity().await?;
    if let Ok(Some((saved_code, is_fixed))) =
        load_local_access_code_with_mode(&state_dir, &identity.device_code)
    {
        if guest_access_active(&state_dir) {
            let _ = update_host_password_with_mode(&identity, &saved_code, is_fixed, &state_dir).await;
        }
    }

    println!("REMOTECRAFT_DEVICE {}", identity.device_code);
    let host_name = local_host_name();
    let mut last_hb = Instant::now() - Duration::from_secs(60);
    let mut hb_interval = Duration::from_secs(15);
    let mut hb_fails = 0u32;
    let mut online_reported = false;

    loop {
        let accept = guest_access_active(&state_dir) || std::env::var("RC_DAEMON_MANAGED").is_err();
        if last_hb.elapsed() >= hb_interval {
            if heartbeat_with_mode(&identity, accept).await.is_ok() {
                last_hb = Instant::now();
                hb_interval = Duration::from_secs(15);
                hb_fails = 0;
                if !online_reported {
                    online_reported = true;
                    println!("REMOTECRAFT_ONLINE true");
                }
            } else {
                // Transient failure: exponential backoff (2s -> 4s -> ... -> 30s max) instead
                // of hammering the server every poll tick.
                hb_fails = (hb_fails + 1).min(5);
                hb_interval = Duration::from_secs((1u64 << hb_fails).min(30));
                last_hb = Instant::now();
            }
        }

        if let Ok(tickets) = pending(&identity).await {
            for ticket in tickets {
                let id_clone = identity.clone();
                let hname = host_name.clone();
                let (w, h, fps, br, syn) =
                    (cli.width, cli.height, cli.fps, cli.bitrate, cli.synthetic);
                tokio::spawn(async move {
                    match open_host_stream_with_peer(&id_clone, &ticket).await {
                        Ok((stream, peer, _)) => {
                            // The public-cloud relay path is bottlenecked by the server's
                            // uplink (a few Mbps): cap the encoder there so a 10 Mbps stream
                            // never congests the tunnel into stalls. Direct paths keep the
                            // full quality setting.
                            let via_relay = peer.is_none();
                            let mut effective_br = br;
                            if via_relay {
                                let default_br = if br > 0 { br } else { 10_000_000 };
                                effective_br = default_br.min(4_000_000);
                                tracing::info!(
                                    "经中转分享，码率调整至 {} bps（直连可保持高码率）",
                                    effective_br
                                );
                            }
                            let _ = serve_stream(
                                stream,
                                ShareParams {
                                    host_name: hname,
                                    width: w,
                                    height: h,
                                    fps,
                                    bitrate: effective_br,
                                    synthetic: syn,
                                },
                            )
                            .await;
                        }
                        Err(err) => tracing::warn!("打洞握手未完成: {err}"),
                    }
                });
            }
        }

        // 250ms pickup latency for incoming sessions (was 800ms).
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}
