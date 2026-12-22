//! Control channel over a punched UDP path (`udp-control-v1`).
//!
//! Both peers gather UDP candidates (LAN addresses, STUN reflexive mappings, global IPv6),
//! swap them through the coordinator (`/v1/sessions/{id}/udp`), punch simultaneously, and run
//! QUIC on the punched socket. The host is the QUIC server with its device identity, the viewer
//! pins that certificate exactly as on the TCP paths, so the coordinator never holds a key to
//! the stream. A home router that drops inbound TCP usually still lets this through.
//!
//! The QUIC handshake is open to whoever reaches the socket, so the viewer's first bytes on the
//! stream are its punch token (sent to the host by the coordinator); the host drops any
//! connection without it.

use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use remotecraft_nat::udp_p2p::{
    bind_and_gather_udp_p2p_dual, parse_udp_p2p_candidates, punch_udp_p2p_dual,
    punch_udp_p2p_dual_keeping_spares, UdpP2pSockets,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::rendezvous::CloudError;

/// Distinct from anything else on the socket, so a stray QUIC client of another protocol fails
/// the handshake instead of reaching the control stream.
const ALPN: &[u8] = b"ddr-ctl/1";
/// Both sides punch for this long; a pair of cone NATs answers within a few round trips.
pub(crate) const PUNCH_BUDGET: Duration = Duration::from_millis(3000);
const QUIC_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(6);
const PREAMBLE_TIMEOUT: Duration = Duration::from_secs(5);
/// Keeps the NAT mapping open while nobody types or moves the pointer.
const KEEP_ALIVE: Duration = Duration::from_secs(5);
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// What each side posts to the coordinator and reads back from it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct UdpOffer {
    pub candidates: Vec<String>,
    /// 32 hex digits: this side's punch token.
    pub token: String,
}

#[derive(Debug, Deserialize)]
pub(crate) struct UdpPeerResponse {
    #[serde(default)]
    pub ready: bool,
    #[serde(default)]
    pub candidates: Vec<String>,
    #[serde(default)]
    pub token: Option<String>,
}

pub(crate) fn token_hex(token: &[u8; 16]) -> String {
    token.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn parse_token(hex: &str) -> Option<[u8; 16]> {
    if hex.len() != 32 || !hex.is_ascii() {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, chunk) in hex.as_bytes().chunks(2).enumerate() {
        let s = std::str::from_utf8(chunk).ok()?;
        out[i] = u8::from_str_radix(s, 16).ok()?;
    }
    Some(out)
}

/// This side's sockets and what it tells the peer about them.
pub(crate) struct Gathered {
    pub sockets: UdpP2pSockets,
    pub offer: UdpOffer,
    pub token: [u8; 16],
}

pub(crate) async fn gather(stun_servers: &[&str]) -> Result<Gathered, CloudError> {
    let (sockets, candidates, token) = bind_and_gather_udp_p2p_dual(stun_servers).await?;
    if candidates.is_empty() {
        return Err("没有可用于打洞的 UDP 地址".to_string().into());
    }
    let offer = UdpOffer { candidates, token: token_hex(&token) };
    Ok(Gathered { sockets, offer, token })
}

/// The peer's offer as punch input.
pub(crate) fn peer_input(peer: &UdpOffer) -> Option<(Vec<SocketAddr>, [u8; 16])> {
    let addrs = parse_udp_p2p_candidates(&peer.candidates);
    let token = parse_token(&peer.token)?;
    (!addrs.is_empty()).then_some((addrs, token))
}

fn transport_config() -> Arc<quinn::TransportConfig> {
    let mut t = quinn::TransportConfig::default();
    t.keep_alive_interval(Some(KEEP_ALIVE));
    t.max_idle_timeout(Some(IDLE_TIMEOUT.try_into().expect("idle timeout fits")));
    // Room for a screen's worth of frames in flight when the media falls back to this stream.
    t.stream_receive_window(quinn::VarInt::from_u32(8 * 1024 * 1024));
    t.receive_window(quinn::VarInt::from_u32(16 * 1024 * 1024));
    t.send_window(16 * 1024 * 1024);
    // BBR keeps real-time video flowing without Cubic's sawtooth buffer-filling spikes;
    // a 1MB initial congestion window avoids slow-start ramping stalls on keyframe bursts.
    let mut bbr = quinn::congestion::BbrConfig::default();
    bbr.initial_window(1024 * 1024);
    t.congestion_controller_factory(Arc::new(bbr));
    t.max_concurrent_uni_streams(quinn::VarInt::from_u32(0));
    t.max_concurrent_bidi_streams(quinn::VarInt::from_u32(1));
    Arc::new(t)
}

pub(crate) fn quic_server_config(
    mut tls: rustls::ServerConfig,
) -> Result<quinn::ServerConfig, CloudError> {
    tls.alpn_protocols = vec![ALPN.to_vec()];
    tls.max_early_data_size = 0;
    let crypto = quinn::crypto::rustls::QuicServerConfig::try_from(tls)
        .map_err(|e| format!("QUIC 服务端配置失败：{e}"))?;
    let mut cfg = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    cfg.transport_config(transport_config());
    Ok(cfg)
}

pub(crate) fn quic_client_config(
    mut tls: rustls::ClientConfig,
) -> Result<quinn::ClientConfig, CloudError> {
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let crypto = quinn::crypto::rustls::QuicClientConfig::try_from(tls)
        .map_err(|e| format!("QUIC 客户端配置失败：{e}"))?;
    let mut cfg = quinn::ClientConfig::new(Arc::new(crypto));
    cfg.transport_config(transport_config());
    Ok(cfg)
}

#[cfg(unix)]
fn tune_quic_udp_socket_buffers(sock: &std::net::UdpSocket) {
    use std::os::fd::AsRawFd;
    let fd = sock.as_raw_fd();
    for target in [4 * 1024 * 1024i32, 2 * 1024 * 1024, 1024 * 1024] {
        let len = std::mem::size_of::<i32>() as libc::socklen_t;
        let ptr = (&target as *const i32).cast::<libc::c_void>();
        unsafe {
            let r1 = libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_RCVBUF, ptr, len);
            let r2 = libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_SNDBUF, ptr, len);
            if r1 == 0 && r2 == 0 {
                break;
            }
        }
    }
}

#[cfg(windows)]
fn tune_quic_udp_socket_buffers(sock: &std::net::UdpSocket) {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{setsockopt, SO_RCVBUF, SO_SNDBUF, SOL_SOCKET};
    let raw = sock.as_raw_socket() as _;
    for target in [8 * 1024 * 1024i32, 4 * 1024 * 1024, 2 * 1024 * 1024] {
        let ptr = (&target as *const i32).cast::<u8>();
        let len = std::mem::size_of::<i32>() as i32;
        unsafe {
            let r1 = setsockopt(raw, SOL_SOCKET, SO_RCVBUF, ptr, len);
            let r2 = setsockopt(raw, SOL_SOCKET, SO_SNDBUF, ptr, len);
            if r1 == 0 && r2 == 0 {
                break;
            }
        }
    }
}

#[cfg(not(any(unix, windows)))]
fn tune_quic_udp_socket_buffers(_sock: &std::net::UdpSocket) {}

fn endpoint_on(
    sock: tokio::net::UdpSocket,
    server: Option<quinn::ServerConfig>,
) -> Result<quinn::Endpoint, CloudError> {
    let std_sock = sock.into_std().map_err(|e| format!("UDP 套接字转换失败：{e}"))?;
    tune_quic_udp_socket_buffers(&std_sock);
    // 1380 leaves headroom for PPPoE (1492) and common VPN encapsulations so large UDP
    // datagrams never trigger IP fragmentation or PMTU blackholes.
    let mut ep_cfg = quinn::EndpointConfig::default();
    let _ = ep_cfg.max_udp_payload_size(1380);
    quinn::Endpoint::new(
        ep_cfg,
        server,
        std_sock,
        Arc::new(quinn::TokioRuntime),
    )
    .map_err(|e| format!("QUIC 端点创建失败：{e}").into())
}

/// One bidirectional QUIC stream as a byte stream. Holds the connection and endpoint, so the
/// path stays up for as long as the stream is in use.
pub struct QuicControlStream {
    send: quinn::SendStream,
    recv: quinn::RecvStream,
    _conn: quinn::Connection,
    _endpoint: quinn::Endpoint,
}

impl AsyncRead for QuicControlStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.recv).poll_read(cx, buf)
    }
}

impl AsyncWrite for QuicControlStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        AsyncWrite::poll_write(Pin::new(&mut self.send), cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_flush(Pin::new(&mut self.send), cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        AsyncWrite::poll_shutdown(Pin::new(&mut self.send), cx)
    }
}

/// Host side: punch towards the viewer, then wait for its QUIC connection on any socket that
/// may have been punched (the viewer picks the path). Returns the viewer's address.
pub(crate) async fn host_accept(
    mine: Gathered,
    peer: &UdpOffer,
    tls: rustls::ServerConfig,
    wait: Duration,
) -> Result<(QuicControlStream, SocketAddr), CloudError> {
    let (peer_addrs, peer_token) = peer_input(peer).ok_or_else(|| "对端打洞地址无效".to_string())?;
    let (paths, spares) = punch_udp_p2p_dual_keeping_spares(
        mine.sockets,
        &peer_addrs,
        &mine.token,
        &peer_token,
        PUNCH_BUDGET,
    )
    .await;
    let socks: Vec<tokio::net::UdpSocket> =
        paths.into_iter().map(|p| p.sock).chain(spares.into_iter().map(|s| s.sock)).collect();
    if socks.is_empty() {
        return Err("UDP 打洞失败".to_string().into());
    }
    let server = quic_server_config(tls)?;
    let mut tasks = tokio::task::JoinSet::new();
    for sock in socks {
        let endpoint = endpoint_on(sock, Some(server.clone()))?;
        tasks.spawn(async move {
            let mut handshakes = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    maybe_inc = endpoint.accept(), if handshakes.len() < 8 => {
                        let Some(incoming) = maybe_inc else {
                            if handshakes.is_empty() {
                                break;
                            }
                            if let Some(Ok(Some(found))) = handshakes.join_next().await {
                                return Some(found);
                            }
                            continue;
                        };
                        let ep_clone = endpoint.clone();
                        handshakes.spawn(async move {
                            let remote = incoming.remote_address();
                            let Ok(Ok(conn)) = tokio::time::timeout(QUIC_HANDSHAKE_TIMEOUT, incoming).await
                            else {
                                return None;
                            };
                            let accepted = tokio::time::timeout(PREAMBLE_TIMEOUT, async {
                                let (send, mut recv) = conn.accept_bi().await.ok()?;
                                let mut preamble = [0u8; 16];
                                recv.read_exact(&mut preamble).await.ok()?;
                                Some((send, recv, preamble))
                            })
                            .await;
                            match accepted {
                                Ok(Some((send, recv, preamble)))
                                    if constant_time_eq(&preamble, &peer_token) =>
                                {
                                    Some((
                                        QuicControlStream {
                                            send,
                                            recv,
                                            _conn: conn,
                                            _endpoint: ep_clone,
                                        },
                                        remote,
                                    ))
                                }
                                _ => {
                                    tracing::warn!("UDP control: dropped a connection from {remote} without the session token");
                                    conn.close(quinn::VarInt::from_u32(1), b"denied");
                                    None
                                }
                            }
                        });
                    }
                    Some(joined) = handshakes.join_next(), if !handshakes.is_empty() => {
                        if let Ok(Some(found)) = joined {
                            return Some(found);
                        }
                    }
                    else => break,
                }
            }
            None
        });
    }
    let result = tokio::time::timeout(wait, async {
        while let Some(joined) = tasks.join_next().await {
            if let Ok(Some(found)) = joined {
                return Some(found);
            }
        }
        None
    })
    .await;
    tasks.abort_all();
    match result {
        Ok(Some(found)) => Ok(found),
        Ok(None) => Err("UDP 打洞通道没有建立".to_string().into()),
        Err(_) => Err("等待主控端经 UDP 连接超时".to_string().into()),
    }
}

/// Viewer side: punch towards the host, then connect over the best confirmed path, pinning the
/// host's certificate. Returns the host's address.
pub(crate) async fn viewer_connect(
    mine: Gathered,
    peer: &UdpOffer,
    tls: rustls::ClientConfig,
) -> Result<(QuicControlStream, SocketAddr), CloudError> {
    let (peer_addrs, peer_token) = peer_input(peer).ok_or_else(|| "对端打洞地址无效".to_string())?;
    let paths =
        punch_udp_p2p_dual(mine.sockets, &peer_addrs, &mine.token, &peer_token, PUNCH_BUDGET).await;
    if paths.is_empty() {
        return Err("UDP 打洞失败".to_string().into());
    }
    let client = quic_client_config(tls)?;
    // Race all punched paths (LAN, IPv6, IPv4 WAN) concurrently: the lowest-RTT working path
    // wins in ~1 RTT instead of paying a full handshake timeout per failed candidate in series.
    let token = mine.token;
    let mut tasks = tokio::task::JoinSet::new();
    for path in paths {
        let addr = path.addr;
        let client = client.clone();
        tasks.spawn(async move {
            let endpoint = endpoint_on(path.sock, None)?;
            let connecting = endpoint
                .connect_with(client, addr, "remotecraft")
                .map_err(|e| format!("QUIC 连接失败：{e}"))?;
            let conn = tokio::time::timeout(QUIC_HANDSHAKE_TIMEOUT, connecting)
                .await
                .map_err(|_| "QUIC 握手超时".to_string())?
                .map_err(|e| format!("设备证书校验或 QUIC 握手失败：{e}"))?;
            let (mut send, recv) = conn
                .open_bi()
                .await
                .map_err(|e| format!("QUIC 打开数据流失败：{e}"))?;
            // Proves this connection is the session's viewer (see the module comment).
            send.write_all(&token)
                .await
                .map_err(|e| format!("QUIC 发送失败：{e}"))?;
            Ok::<_, CloudError>((QuicControlStream { send, recv, _conn: conn, _endpoint: endpoint }, addr))
        });
    }
    let mut last_error: CloudError = "UDP 打洞通道没有建立".to_string().into();
    let result = tokio::time::timeout(
        QUIC_HANDSHAKE_TIMEOUT + Duration::from_secs(2),
        async {
            while let Some(joined) = tasks.join_next().await {
                match joined {
                    Ok(Ok(found)) => return Some(found),
                    Ok(Err(e)) => last_error = e,
                    Err(e) => last_error = format!("QUIC 任务异常：{e}"),
                }
            }
            None
        },
    )
    .await;
    tasks.abort_all();
    match result {
        Ok(Some(found)) => Ok(found),
        Ok(None) => Err(last_error),
        Err(_) => Err("等待 UDP 打洞通道建立超时".to_string().into()),
    }
}

fn constant_time_eq(a: &[u8; 16], b: &[u8; 16]) -> bool {
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn identity() -> (Vec<u8>, Vec<u8>) {
        let c = rcgen::generate_simple_self_signed(vec!["remotecraft".into()]).unwrap();
        (c.cert.der().to_vec(), c.key_pair.serialize_der())
    }

    fn provider() -> Arc<rustls::crypto::CryptoProvider> {
        Arc::new(rustls::crypto::ring::default_provider())
    }

    fn server_tls(cert: &[u8], key: &[u8]) -> rustls::ServerConfig {
        rustls::ServerConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(cert.to_vec())],
                PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key.to_vec())),
            )
            .unwrap()
    }

    fn pinned_tls(cert: &[u8]) -> rustls::ClientConfig {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(CertificateDer::from(cert.to_vec())).unwrap();
        rustls::ClientConfig::builder_with_provider(provider())
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(roots)
            .with_no_client_auth()
    }

    /// No STUN: the LAN addresses of this machine are the candidates.
    async fn pair() -> (Gathered, Gathered) {
        (gather(&[]).await.unwrap(), gather(&[]).await.unwrap())
    }

    #[test]
    fn token_hex_round_trips_and_rejects_bad_input() {
        let t = [0xabu8, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 0xff];
        assert_eq!(parse_token(&token_hex(&t)), Some(t));
        assert_eq!(parse_token("00"), None);
        assert_eq!(parse_token(&"zz".repeat(16)), None);
    }

    #[tokio::test]
    async fn punched_quic_carries_bytes_both_ways_with_the_pinned_certificate() {
        let (cert, key) = identity();
        let (host, viewer) = pair().await;
        let (host_offer, viewer_offer) = (host.offer.clone(), viewer.offer.clone());
        let host_tls = server_tls(&cert, &key);
        let host_task = tokio::spawn(async move {
            let (mut s, _) = host_accept(host, &viewer_offer, host_tls, Duration::from_secs(10))
                .await
                .unwrap();
            let mut buf = [0u8; 5];
            s.read_exact(&mut buf).await.unwrap();
            assert_eq!(&buf, b"hello");
            s.write_all(b"world").await.unwrap();
            s.flush().await.unwrap();
            // Kept open until the viewer has read the reply and hung up.
            let mut end = [0u8; 1];
            let _ = s.read(&mut end).await;
        });
        let (mut v, _) = viewer_connect(viewer, &host_offer, pinned_tls(&cert)).await.unwrap();
        v.write_all(b"hello").await.unwrap();
        let mut buf = [0u8; 5];
        v.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"world");
        v.shutdown().await.unwrap();
        drop(v);
        tokio::time::timeout(Duration::from_secs(10), host_task).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn viewer_refuses_a_host_with_another_certificate() {
        let (cert, key) = identity();
        let (other_cert, _) = identity();
        let (host, viewer) = pair().await;
        let (host_offer, viewer_offer) = (host.offer.clone(), viewer.offer.clone());
        let host_tls = server_tls(&cert, &key);
        let host_task = tokio::spawn(async move {
            host_accept(host, &viewer_offer, host_tls, Duration::from_secs(4)).await.is_ok()
        });
        let res = viewer_connect(viewer, &host_offer, pinned_tls(&other_cert)).await;
        assert!(res.is_err(), "a host with another certificate must be refused");
        assert!(!host_task.await.unwrap());
    }

    #[tokio::test]
    async fn host_drops_a_connection_without_the_viewer_token() {
        let (cert, key) = identity();
        let (host, viewer) = pair().await;
        let host_offer = host.offer.clone();
        // The host expects another token than the one this viewer will send first.
        let mut expected = viewer.offer.clone();
        let mut t = viewer.token;
        t[0] ^= 0xff;
        let punch_as = UdpOffer { token: token_hex(&t), ..expected.clone() };
        expected = punch_as;
        let host_tls = server_tls(&cert, &key);
        let host_task = tokio::spawn(async move {
            host_accept(host, &expected, host_tls, Duration::from_secs(4)).await.is_ok()
        });
        // Punching itself checks tokens, so this viewer cannot even punch; either way the host
        // must not hand out a stream.
        let _ = viewer_connect(viewer, &host_offer, pinned_tls(&cert)).await;
        assert!(!host_task.await.unwrap(), "host accepted a viewer without its token");
    }
}
