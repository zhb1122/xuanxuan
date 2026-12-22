//! P2P-first + relay fallback coordination end-to-end tests.
//!
//! Skips unless RC_E2E_SERVER (and optionally RC_E2E_CA, RC_E2E_ENROLLMENT_KEY) point at a
//! running coordinator, e.g. a local server/ddr_server.py instance with TLS enabled:
//! RC_E2E_SERVER=https://127.0.0.1:... cargo test -p remotecraft-cloud --test p2p_race_e2e -- --nocapture

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use remotecraft_cloud::rendezvous::{
    open_host_stream_with_peer, open_host_stream_with_policy, open_viewer_stream_with_peer,
    open_viewer_stream_with_policy, pending, register_host, set_state_dir_override, CloudSettings,
};
use remotecraft_nat::NatPolicy;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

static NEXT_DIR: AtomicU32 = AtomicU32::new(1);
static TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn setup() -> Option<(CloudSettings, PathBuf, PathBuf)> {
    let server = std::env::var("RC_E2E_SERVER").ok()?;
    let settings = CloudSettings {
        server_url: server,
        enrollment_key: std::env::var("RC_E2E_ENROLLMENT_KEY").unwrap_or_default(),
        ca_certificate_pem: std::env::var("RC_E2E_CA").ok().map(|f| std::fs::read_to_string(f).unwrap()),
    };
    let base = std::env::temp_dir().join(format!(
        "rc-race-e2e-{}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    let (h, v) = (base.join("host"), base.join("viewer"));
    std::fs::create_dir_all(&h).unwrap();
    std::fs::create_dir_all(&v).unwrap();
    Some((settings, h, v))
}

/// New host + new viewer on a punchable network must land on direct UDP P2P.
#[tokio::test]
async fn auto_policy_prefers_punched_udp_over_relay() {
    let Some((settings, hd, vd)) = setup().await else {
        eprintln!("RC_E2E_SERVER not set; skipped");
        return;
    };
    let _guard = TEST_LOCK.lock().await;
    let identity = register_host(&settings, "race-pass-123", "race host", &hd).await.unwrap();
    let code = identity.device_code.clone();

    let host = tokio::spawn(async move {
        let session = loop {
            if let Some(s) = pending(&identity).await.unwrap().into_iter().next() {
                break s;
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        };
        open_host_stream_with_peer(&identity, &session).await.unwrap()
    });

    set_state_dir_override(vd);
    let (mut viewer, vpeer, _) =
        open_viewer_stream_with_peer(&settings, &code, "race-pass-123").await.unwrap();
    let (mut host_stream, hpeer, _) = tokio::time::timeout(Duration::from_secs(15), host).await.unwrap().unwrap();
    assert!(vpeer.is_some(), "viewer should pick direct UDP P2P");
    assert!(hpeer.is_some(), "host should pick direct UDP P2P");

    viewer.write_all(b"ping").await.unwrap();
    viewer.flush().await.unwrap();
    let mut buf = [0u8; 4];
    tokio::time::timeout(Duration::from_secs(3), host_stream.read_exact(&mut buf)).await.unwrap().unwrap();
    assert_eq!(&buf, b"ping");
    host_stream.write_all(b"pong").await.unwrap();
    host_stream.flush().await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), viewer.read_exact(&mut buf)).await.unwrap().unwrap();
    assert_eq!(&buf, b"pong");
}

/// New host talking to an old (relay-first, never sends first) viewer falls back to relay.
#[tokio::test]
async fn legacy_relay_viewer_falls_back_on_new_host() {
    let Some((settings, hd, vd)) = setup().await else {
        eprintln!("RC_E2E_SERVER not set; skipped");
        return;
    };
    let _guard = TEST_LOCK.lock().await;
    let identity = register_host(&settings, "race-pass-123", "race host", &hd).await.unwrap();
    let code = identity.device_code.clone();

    let host = tokio::spawn(async move {
        let session = loop {
            if let Some(s) = pending(&identity).await.unwrap().into_iter().next() {
                break s;
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        };
        open_host_stream_with_policy(&identity, &session, NatPolicy::Auto).await.unwrap()
    });

    set_state_dir_override(vd);
    // RelayOnly behaves like a legacy relay-first viewer: connects relay and sends nothing first.
    let (mut viewer, vpeer) =
        open_viewer_stream_with_policy(&settings, &code, "race-pass-123", NatPolicy::RelayOnly).await.unwrap();
    assert!(vpeer.is_none());
    let started = Instant::now();
    let (mut host_stream, hpeer) = tokio::time::timeout(Duration::from_secs(12), host).await.unwrap().unwrap();
    assert!(hpeer.is_none(), "host should fall back to relay for a relay-only viewer");
    eprintln!("legacy viewer fallback took {:?}", started.elapsed());

    viewer.write_all(b"ping").await.unwrap();
    viewer.flush().await.unwrap();
    let mut buf = [0u8; 4];
    tokio::time::timeout(Duration::from_secs(3), host_stream.read_exact(&mut buf)).await.unwrap().unwrap();
    assert_eq!(&buf, b"ping");
    host_stream.write_all(b"pong").await.unwrap();
    host_stream.flush().await.unwrap();
    tokio::time::timeout(Duration::from_secs(3), viewer.read_exact(&mut buf)).await.unwrap().unwrap();
    assert_eq!(&buf, b"pong");
}

/// New viewer talking to an old (relay-first, speaks Hello first) host uses that relay immediately
/// and must read the host's first bytes intact through the peek wrapper.
#[tokio::test]
async fn legacy_host_first_bytes_are_preserved_by_peek() {
    let Some((settings, hd, vd)) = setup().await else {
        eprintln!("RC_E2E_SERVER not set; skipped");
        return;
    };
    let _guard = TEST_LOCK.lock().await;
    let identity = register_host(&settings, "race-pass-123", "race host", &hd).await.unwrap();
    let code = identity.device_code.clone();

    let host = tokio::spawn(async move {
        let session = loop {
            if let Some(s) = pending(&identity).await.unwrap().into_iter().next() {
                break s;
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
        };
        // RelayOnly host connects relay and returns immediately without peeking.
        let (mut stream, _) = open_host_stream_with_policy(&identity, &session, NatPolicy::RelayOnly).await.unwrap();
        // Old host writes Hello/VideoConfig first (simulate with a byte marker).
        stream.write_all(b"HELLO-MARKER").await.unwrap();
        stream.flush().await.unwrap();
        let mut ack = [0u8; 4];
        tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut ack)).await.unwrap().unwrap();
        assert_eq!(&ack, b"ACK!");
    });

    set_state_dir_override(vd);
    let t0 = Instant::now();
    let (mut viewer, vpeer) = open_viewer_stream_with_policy(&settings, &code, "race-pass-123", NatPolicy::Auto).await.unwrap();
    assert!(vpeer.is_none(), "should be on relay");
    assert!(t0.elapsed() < Duration::from_secs(3), "legacy host relay should be picked quickly, took {:?}", t0.elapsed());

    let mut marker = vec![0u8; 12];
    tokio::time::timeout(Duration::from_secs(5), viewer.read_exact(&mut marker)).await.unwrap().unwrap();
    assert_eq!(&marker, b"HELLO-MARKER");
    viewer.write_all(b"ACK!").await.unwrap();
    viewer.flush().await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), host).await.unwrap().unwrap();
}
