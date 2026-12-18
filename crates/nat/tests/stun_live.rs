//! Asks a running STUN server for this socket's address: RC_STUN_LIVE=host:port cargo test -p remotecraft-nat --test stun_live

#[tokio::test]
async fn stun_server_answers_with_our_address() {
    let Ok(server) = std::env::var("RC_STUN_LIVE") else {
        eprintln!("RC_STUN_LIVE not set; skipped");
        return;
    };
    let binding = remotecraft_nat::StunClient::with_timeout(std::time::Duration::from_secs(3))
        .query(&server)
        .await
        .expect("STUN binding");
    eprintln!("STUN says {binding:?}");
}
