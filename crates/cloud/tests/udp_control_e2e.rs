//! Host and viewer through a real coordinator, over the UDP control channel.
//!
//! Needs a running cloud-service with RC_UDP_CONTROL=1 (see scripts/test-udp-control.sh):
//! RC_E2E_SERVER=http://127.0.0.1:19780 RC_E2E_ENROLLMENT_KEY=... RC_TCP_DIRECT=0
//! cargo test -p remotecraft-cloud --test udp_control_e2e -- --nocapture

use std::time::Duration;

use remotecraft_cloud::rendezvous::{
    open_host_stream_with_peer, open_viewer_stream_with_peer, pending, register_host,
    set_state_dir_override, CloudSettings,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

#[tokio::test]
async fn host_and_viewer_meet_over_udp_through_the_coordinator() {
    let Ok(server) = std::env::var("RC_E2E_SERVER") else {
        eprintln!("RC_E2E_SERVER not set; skipped");
        return;
    };
    let expect_udp = std::env::var("RC_TCP_DIRECT").is_ok_and(|v| v == "0")
        || std::env::var("RC_E2E_EXPECT_UDP").is_ok_and(|v| v == "1");
    let settings = CloudSettings {
        server_url: server,
        enrollment_key: std::env::var("RC_E2E_ENROLLMENT_KEY").unwrap_or_default(),
        ca_certificate_pem: std::env::var("RC_E2E_CA").ok().map(|f| std::fs::read_to_string(f).unwrap()),
    };
    let dirs = tempdir_pair();
    let identity = register_host(&settings, "e2e-access-123", "e2e host", &dirs.0).await.unwrap();
    let code = identity.device_code.clone();

    let host = tokio::spawn(async move {
        let session = loop {
            if let Some(s) = pending(&identity).await.unwrap().into_iter().next() {
                break s;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        let (mut stream, peer, relay) = open_host_stream_with_peer(&identity, &session).await.unwrap();
        let mut buf = [0u8; 4];
        stream.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");
        stream.write_all(b"pong").await.unwrap();
        stream.flush().await.unwrap();
        let mut end = [0u8; 1];
        let _ = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut end)).await;
        (peer, relay.is_some())
    });

    set_state_dir_override(dirs.1.clone());
    let (mut viewer, peer, relay) =
        open_viewer_stream_with_peer(&settings, &code, "e2e-access-123").await.unwrap();
    viewer.write_all(b"ping").await.unwrap();
    viewer.flush().await.unwrap();
    let mut buf = [0u8; 4];
    viewer.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"pong");
    viewer.shutdown().await.ok();
    drop(viewer);
    let (host_peer, host_relay) = tokio::time::timeout(Duration::from_secs(15), host).await.unwrap().unwrap();
    eprintln!("viewer: peer {peer:?} relay {}; host: peer {host_peer:?} relay {host_relay}", relay.is_some());
    if expect_udp {
        assert!(relay.is_none() && peer.is_some(), "viewer did not take the UDP path");
        assert!(!host_relay && host_peer.is_some(), "host did not take the UDP path");
    }
}

fn tempdir_pair() -> (std::path::PathBuf, std::path::PathBuf) {
    let base = std::env::temp_dir().join(format!("rc-udp-e2e-{}", std::process::id()));
    let (a, b) = (base.join("host"), base.join("viewer"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    (a, b)
}
