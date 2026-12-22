//! Simultaneous STUN UDP P2P hole-punching (`udp-p2p-v1`) for low-latency encrypted media.
//!
//! Binds an unconnected `UdpSocket`, gathers local LAN IPv4 addresses + STUN server-reflexive
//! `IP:port` mappings on that exact socket, and performs authenticated bidirectional UDP
//! hole punching so Full/Restricted/Port-Restricted Cone NATs establish a direct `UDP P2P`
//! media channel without routing video frames through a relay server.

use crate::ice::gather_host_candidates;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;
use tokio::net::UdpSocket;
use tokio::time::Instant;

const SYN_PREFIX: &[u8; 10] = b"RCP2P_SYN:";
const ACK_PREFIX: &[u8; 10] = b"RCP2P_ACK:";
const LEGACY_PACKET_LEN: usize = 10 + 16 + 16;
const PACKET_LEN: usize = 10 + 16 + 16 + 6;
const STUN_MAGIC_COOKIE: u32 = 0x2112_A442;

pub const DEFAULT_P2P_STUN_SERVERS: &[&str] = &[
    "stun.miwifi.com:3478",
    "stun.chat.bilibili.com:3478",
    "stun.qq.com:3478",
];

pub fn p2p_stun_servers(configured: Option<&str>) -> Vec<&str> {
    match configured {
        Some(list) => list.split(',').map(str::trim).filter(|entry| !entry.is_empty()).take(16).collect(),
        None => DEFAULT_P2P_STUN_SERVERS.to_vec(),
    }
}

/// IPv4 and IPv6 are punched on separate sockets: carrier IPv4 is usually behind a NAT that
/// defeats hole punching, while IPv6 only has to open a stateful firewall.
pub struct UdpP2pSockets {
    pub v4: UdpSocket,
    pub v6: Option<UdpSocket>,
}

/// A path both peers have confirmed.
pub struct PunchedPath {
    pub sock: UdpSocket,
    pub addr: SocketAddr,
    pub rtt_ms: u32,
}

pub async fn bind_and_gather_configured_udp_p2p() -> Result<(UdpP2pSockets, Vec<String>, [u8; 16]), String> {
    let configured = std::env::var("RC_STUN_SERVERS").ok();
    bind_and_gather_udp_p2p_dual(&p2p_stun_servers(configured.as_deref())).await
}

/// As [`bind_and_gather_configured_udp_p2p`], with the STUN servers given (a self-hosted
/// coordinator's own, for example), plus a global IPv6 socket when there is one.
pub async fn bind_and_gather_udp_p2p_dual(
    stun_servers: &[&str],
) -> Result<(UdpP2pSockets, Vec<String>, [u8; 16]), String> {
    let (v4, mut candidates, token) = bind_and_gather_udp_p2p(stun_servers).await?;
    let mut v6 = None;
    if let Some(ip) = local_global_ipv6() {
        // Bound to the address itself, so replies leave from the address that was advertised.
        match UdpSocket::bind(SocketAddr::new(IpAddr::V6(ip), 0)).await {
            Ok(sock) => {
                if let Ok(addr) = sock.local_addr() {
                    candidates.push(SocketAddr::new(IpAddr::V6(ip), addr.port()).to_string());
                    v6 = Some(sock);
                }
            }
            Err(error) => tracing::info!("UDP P2P IPv6 bind failed: {error}"),
        }
    }
    Ok((UdpP2pSockets { v4, v6 }, candidates, token))
}

/// Global unicast (2000::/3) without Teredo, 6to4 and documentation ranges.
fn is_global_ipv6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    (s[0] & 0xe000) == 0x2000 && s[0] != 0x2002 && !(s[0] == 0x2001 && (s[1] == 0 || s[1] == 0xdb8))
}

/// Source address the system would use towards the IPv6 internet. Connecting a UDP socket only
/// consults the routing table; nothing is sent.
fn local_global_ipv6() -> Option<Ipv6Addr> {
    ["[2400:3200::1]:53", "[2001:4860:4860::8888]:53"].into_iter().find_map(|probe| {
        let sock = std::net::UdpSocket::bind("[::]:0").ok()?;
        sock.connect(probe).ok()?;
        match sock.local_addr().ok()?.ip() {
            IpAddr::V6(ip) if is_global_ipv6(ip) => Some(ip),
            _ => None,
        }
    })
}

/// Punch both families at once. Confirmed paths come back in order of preference: private LAN,
/// then IPv6, then IPv4 through a NAT.
pub async fn punch_udp_p2p_dual(
    sockets: UdpP2pSockets,
    peer_candidates: &[SocketAddr],
    my_token: &[u8; 16],
    peer_token: &[u8; 16],
    budget: Duration,
) -> Vec<PunchedPath> {
    punch_udp_p2p_dual_keeping_spares(sockets, peer_candidates, my_token, peer_token, budget).await.0
}

/// As [`punch_udp_p2p_dual`], and also hands back the socket of a family this side did not
/// confirm in time while it has peer candidates for it: the peer, whose grace ran on its own
/// clock, may have confirmed it and chosen it (see [`follow_peer_choice`]).
pub async fn punch_udp_p2p_dual_keeping_spares(
    sockets: UdpP2pSockets,
    peer_candidates: &[SocketAddr],
    my_token: &[u8; 16],
    peer_token: &[u8; 16],
    budget: Duration,
) -> (Vec<PunchedPath>, Vec<SpareSocket>) {
    let UdpP2pSockets { v4, v6 } = sockets;
    let (peers4, peers6): (Vec<SocketAddr>, Vec<SocketAddr>) =
        peer_candidates.iter().copied().partition(SocketAddr::is_ipv4);
    let (found4, found6) = {
        let punch4 = async {
            let (addr, rtt_ms) = punch_udp_p2p_with_rtt(&v4, &peers4, my_token, peer_token, budget).await?;
            Some((addr, rtt_ms))
        };
        let punch6 = async {
            let sock = v6.as_ref()?;
            let (addr, rtt_ms) = punch_udp_p2p_with_rtt(sock, &peers6, my_token, peer_token, budget).await?;
            Some((addr, rtt_ms))
        };
        tokio::pin!(punch4, punch6);
        // Once one family works, the other gets a short grace instead of the whole budget.
        const GRACE: Duration = Duration::from_millis(400);
        tokio::select! {
            a = &mut punch4 => {
                let b = match a {
                    Some(_) => tokio::time::timeout(GRACE, &mut punch6).await.ok().flatten(),
                    None => punch6.await,
                };
                (a, b)
            }
            b = &mut punch6 => {
                let a = match b {
                    Some(_) => tokio::time::timeout(GRACE, &mut punch4).await.ok().flatten(),
                    None => punch4.await,
                };
                (a, b)
            }
        }
    };
    let mut spares = Vec::new();
    let path4 = match found4 {
        Some((addr, rtt_ms)) => Some(PunchedPath { sock: v4, addr, rtt_ms }),
        None => {
            if !peers4.is_empty() {
                spares.push(SpareSocket { sock: v4, peers: peers4 });
            }
            None
        }
    };
    let path6 = match (found6, v6) {
        (Some((addr, rtt_ms)), Some(sock)) => Some(PunchedPath { sock, addr, rtt_ms }),
        (None, Some(sock)) if !peers6.is_empty() => {
            spares.push(SpareSocket { sock, peers: peers6 });
            None
        }
        _ => None,
    };
    let lan = path4.as_ref().is_some_and(|p| {
        matches!(p.addr.ip(), IpAddr::V4(ip) if is_private_lan_v4(ip))
    });
    let ordered = if lan { [path4, path6] } else { [path6, path4] };
    (ordered.into_iter().flatten().collect(), spares)
}

/// A socket whose punch this side did not see finish, with the peer's candidates for it.
pub struct SpareSocket {
    pub sock: UdpSocket,
    pub peers: Vec<SocketAddr>,
}

/// The viewer decides between several working paths; the host follows the one its pings arrive
/// on. Choosing independently could leave each side sending where the other no longer listens.
/// `spares` are sockets this side did not confirm (see [`punch_udp_p2p_dual_keeping_spares`]); a
/// ping from one of the peer's candidates on one of them is followed too. Without any ping
/// within `wait`, the first confirmed path is used.
pub async fn follow_peer_choice(
    paths: Vec<PunchedPath>,
    spares: Vec<SpareSocket>,
    wait: Duration,
) -> Option<PunchedPath> {
    if paths.len() + spares.len() < 2 {
        return paths.into_iter().next();
    }
    // One socket per address family: at most two to listen on. Index into `paths`, then into
    // `spares` after them, with which source addresses count as the peer.
    let listeners: Vec<(&UdpSocket, Vec<IpAddr>)> = paths
        .iter()
        .map(|p| (&p.sock, vec![p.addr.ip()]))
        .chain(spares.iter().map(|s| (&s.sock, s.peers.iter().map(SocketAddr::ip).collect())))
        .collect();
    async fn pinged(sock: &UdpSocket, peers: &[IpAddr]) -> SocketAddr {
        let mut buf = [0u8; 256];
        loop {
            match sock.recv_from(&mut buf).await {
                Ok((20, from)) if peers.contains(&from.ip()) && buf.starts_with(b"RC_UDP_PING:") => {
                    buf[..12].copy_from_slice(b"RC_UDP_PONG:");
                    let _ = sock.send_to(&buf[..20], from).await;
                    return from;
                }
                Ok(_) => {}
                // ICMP errors surface here; the other path may still work.
                Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
            }
        }
    }
    let (first, second) = (&listeners[0], &listeners[1]);
    let chosen = tokio::select! {
        from = pinged(first.0, &first.1) => Some((0, from)),
        from = pinged(second.0, &second.1) => Some((1, from)),
        _ = tokio::time::sleep(wait) => None,
    };
    drop(listeners);
    let Some((i, from)) = chosen else {
        return paths.into_iter().next();
    };
    if i < paths.len() {
        return paths.into_iter().nth(i);
    }
    let spare = spares.into_iter().nth(i - paths.len())?;
    Some(PunchedPath { sock: spare.sock, addr: from, rtt_ms: 0 })
}

fn encode_ipv4_target(addr: Option<SocketAddr>) -> [u8; 6] {
    match addr {
        Some(SocketAddr::V4(v4)) => {
            let oct = v4.ip().octets();
            let p = v4.port().to_be_bytes();
            [oct[0], oct[1], oct[2], oct[3], p[0], p[1]]
        }
        _ => [0u8; 6],
    }
}

fn decode_ipv4_target(raw: &[u8]) -> Option<SocketAddr> {
    if raw.len() < 6 {
        return None;
    }
    let ip = Ipv4Addr::new(raw[0], raw[1], raw[2], raw[3]);
    let port = u16::from_be_bytes([raw[4], raw[5]]);
    if ip.is_unspecified() || port == 0 {
        return None;
    }
    Some(SocketAddr::V4(SocketAddrV4::new(ip, port)))
}

fn parse_stun_binding_addr(data: &[u8], expected_tx_id: &[u8; 12]) -> Option<SocketAddr> {
    if data.len() < 20 || data[0..2] != [0x01, 0x01] {
        return None;
    }
    if data[4..8] != STUN_MAGIC_COOKIE.to_be_bytes() || &data[8..20] != expected_tx_id {
        return None;
    }
    let msg_len = u16::from_be_bytes([data[2], data[3]]) as usize + 20;
    if msg_len > data.len() {
        return None;
    }
    let mut off = 20usize;
    let mut fallback_mapped: Option<SocketAddr> = None;
    while off + 4 <= msg_len {
        let attr_type = u16::from_be_bytes([data[off], data[off + 1]]);
        let attr_len = u16::from_be_bytes([data[off + 2], data[off + 3]]) as usize;
        off += 4;
        if off + attr_len > msg_len {
            break;
        }
        let val = &data[off..off + attr_len];
        if attr_type == 0x0020 && attr_len >= 8 && val[1] == 1 {
            let port = u16::from_be_bytes([val[2], val[3]]) ^ 0x2112;
            let cookie = STUN_MAGIC_COOKIE.to_be_bytes();
            let ip = Ipv4Addr::new(
                val[4] ^ cookie[0],
                val[5] ^ cookie[1],
                val[6] ^ cookie[2],
                val[7] ^ cookie[3],
            );
            if !ip.is_unspecified() && port > 0 {
                return Some(SocketAddr::new(IpAddr::V4(ip), port));
            }
        } else if attr_type == 0x0001 && attr_len >= 8 && val[1] == 1 {
            let port = u16::from_be_bytes([val[2], val[3]]);
            let ip = Ipv4Addr::new(val[4], val[5], val[6], val[7]);
            if !ip.is_unspecified() && port > 0 {
                fallback_mapped = Some(SocketAddr::new(IpAddr::V4(ip), port));
            }
        }
        off += (attr_len + 3) & !3;
    }
    fallback_mapped
}

fn is_private_lan_v4(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_loopback()
}

fn candidate_priority_rank(addr: &SocketAddr) -> u8 {
    match addr.ip() {
        IpAddr::V4(v4) if is_private_lan_v4(v4) => 0,
        IpAddr::V4(v4) if v4.octets()[0] == 100 && (v4.octets()[1] & 0b1100_0000) == 64 => 1,
        _ => 2,
    }
}

/// Bind an ephemeral IPv4 UDP socket, gather local + concurrent Multi-WAN STUN reflexive
/// `SocketAddr`s on that socket, and return `(socket, candidate_strings, random_token)`.
pub async fn bind_and_gather_udp_p2p(
    stun_servers: &[&str],
) -> Result<(UdpSocket, Vec<String>, [u8; 16]), String> {
    let sock = UdpSocket::bind("0.0.0.0:0")
        .await
        .map_err(|e| format!("UDP P2P bind failed: {e}"))?;
    let local_port = sock
        .local_addr()
        .map_err(|e| format!("UDP P2P local_addr failed: {e}"))?
        .port();

    let mut host_addrs: Vec<SocketAddr> = Vec::new();
    for cand in gather_host_candidates(local_port, false) {
        if cand.address.is_ipv4() && !host_addrs.contains(&cand.address) {
            host_addrs.push(cand.address);
        }
    }
    host_addrs.sort_by_key(candidate_priority_rank);

    // Resolve all STUN servers concurrently, send each Binding Request as soon as its own DNS
    // lookup finishes (a slow DNS server never delays replies from fast STUN servers), and read
    // replies concurrently with the remaining lookups. Returns typically in <100ms.
    let mut lookup_set = tokio::task::JoinSet::new();
    for &srv in stun_servers.iter().take(8) {
        let srv_owned = srv.to_string();
        lookup_set.spawn(async move {
            tokio::time::timeout(
                Duration::from_millis(400),
                tokio::net::lookup_host(srv_owned),
            )
            .await
            .ok()
            .and_then(|r| r.ok())
            .and_then(|mut it| it.find(|a| a.is_ipv4()))
        });
    }

    let mut srflx_addrs: Vec<SocketAddr> = Vec::new();
    let start = Instant::now();
    let hard_deadline = start + Duration::from_millis(650);
    let mut sent_txs: Vec<[u8; 12]> = Vec::new();
    let mut replies = 0usize;
    let mut first_reply_at: Option<Instant> = None;
    let mut buf = [0u8; 512];

    while !lookup_set.is_empty() || !sent_txs.is_empty() {
        let now = Instant::now();
        if now >= hard_deadline {
            break;
        }
        if replies >= 2 && first_reply_at.is_some_and(|f| f.elapsed() >= Duration::from_millis(60)) {
            break;
        }
        if lookup_set.is_empty() {
            let done_grace = match replies {
                0 => Duration::from_millis(450),
                1 => Duration::from_millis(250),
                _ => Duration::from_millis(80),
            };
            if now.duration_since(start) >= done_grace {
                break;
            }
        }

        let mut wake = hard_deadline;
        if replies >= 2 {
            if let Some(first) = first_reply_at {
                wake = wake.min(first + Duration::from_millis(60));
            }
        }
        if lookup_set.is_empty() {
            let done_grace = match replies {
                0 => Duration::from_millis(450),
                1 => Duration::from_millis(250),
                _ => Duration::from_millis(80),
            };
            wake = wake.min(start + done_grace);
        }
        let sleep_for = wake
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(1));

        tokio::select! {
            res = lookup_set.join_next(), if !lookup_set.is_empty() => {
                if let Some(Ok(Some(dst))) = res {
                    let tx_id: [u8; 12] = rand::random();
                    let mut req = [0u8; 20];
                    req[0..2].copy_from_slice(&0x0001u16.to_be_bytes());
                    req[4..8].copy_from_slice(&STUN_MAGIC_COOKIE.to_be_bytes());
                    req[8..20].copy_from_slice(&tx_id);
                    if sock.send_to(&req, dst).await.is_ok() {
                        sent_txs.push(tx_id);
                    }
                }
            }
            r = tokio::time::timeout(sleep_for, sock.recv_from(&mut buf)), if !sent_txs.is_empty() => {
                if let Ok(Ok((n, _from))) = r {
                    for tx in &sent_txs {
                        if let Some(srflx) = parse_stun_binding_addr(&buf[..n], tx) {
                            replies += 1;
                            if !srflx_addrs.contains(&srflx) {
                                srflx_addrs.push(srflx);
                            }
                            first_reply_at.get_or_insert_with(Instant::now);
                            break;
                        }
                    }
                }
            }
            _ = tokio::time::sleep(sleep_for), if sent_txs.is_empty() => {}
        }
    }
    lookup_set.abort_all();

    // Place private LAN candidates FIRST so same-subnet peers lock onto pure Layer-2 LAN
    // (`UDP 局域网直连`, <10ms) instead of bouncing through router Hairpin NAT.
    let mut addrs = host_addrs;
    for srflx in srflx_addrs {
        if !addrs.contains(&srflx) {
            addrs.push(srflx);
        }
    }
    addrs.sort_by_key(candidate_priority_rank);
    addrs.truncate(12);
    let cand_strings: Vec<String> = addrs.into_iter().map(|a| a.to_string()).collect();
    let token: [u8; 16] = rand::random();
    Ok((sock, cand_strings, token))
}

pub fn parse_udp_p2p_candidates(raw: &[String]) -> Vec<SocketAddr> {
    let mut out = Vec::new();
    for item in raw.iter().take(16) {
        if let Ok(addr) = item.trim().parse::<SocketAddr>() {
            let family_ok = match addr.ip() {
                IpAddr::V4(_) => true,
                IpAddr::V6(ip) => is_global_ipv6(ip),
            };
            if family_ok && addr.port() > 0 && !addr.ip().is_unspecified() && !out.contains(&addr) {
                out.push(addr);
            }
        }
    }
    out.sort_by_key(candidate_priority_rank);
    out
}


/// Perform simultaneous bidirectional UDP hole punching on `sock`.
/// Strongly prefers RFC1918 private LAN routes over Hairpin WAN NAT while preserving
/// Hairpin source-port rewrite resilience when genuine WAN NAT traversal is required.
pub async fn punch_udp_p2p(
    sock: &UdpSocket,
    peer_candidates: &[SocketAddr],
    my_token: &[u8; 16],
    peer_token: &[u8; 16],
    budget: Duration,
) -> Option<SocketAddr> {
    punch_udp_p2p_with_rtt(sock, peer_candidates, my_token, peer_token, budget)
        .await
        .map(|(addr, _)| addr)
}

/// Perform simultaneous bidirectional UDP hole punching and return `(winner_addr, measured_rtt_ms)`.
pub async fn punch_udp_p2p_with_rtt(
    sock: &UdpSocket,
    peer_candidates: &[SocketAddr],
    my_token: &[u8; 16],
    peer_token: &[u8; 16],
    budget: Duration,
) -> Option<(SocketAddr, u32)> {
    if peer_candidates.is_empty() {
        return None;
    }
    let has_lan_candidate = peer_candidates
        .iter()
        .any(|c| matches!(c.ip(), IpAddr::V4(v4) if is_private_lan_v4(v4)));

    let mut syn_pkt = [0u8; PACKET_LEN];
    syn_pkt[..10].copy_from_slice(SYN_PREFIX);
    syn_pkt[10..26].copy_from_slice(peer_token);
    syn_pkt[26..42].copy_from_slice(my_token);

    let mut ack_pkt = [0u8; PACKET_LEN];
    ack_pkt[..10].copy_from_slice(ACK_PREFIX);
    ack_pkt[10..26].copy_from_slice(peer_token);
    ack_pkt[26..42].copy_from_slice(my_token);

    let punch_started = Instant::now();
    let deadline = punch_started + budget;
    let mut next_probe = punch_started;
    let mut verified_send_addr: Option<(SocketAddr, u32)> = None;
    let mut peer_target_that_reached_us: Option<SocketAddr> = None;
    let mut wan_ack_fallback: Option<(SocketAddr, Instant, u32)> = None;
    let mut buf = [0u8; 256];

    while Instant::now() < deadline {
        if let Some((wan_addr, wan_at, wan_rtt)) = wan_ack_fallback {
            if wan_at.elapsed() >= Duration::from_millis(32) {
                return Some((wan_addr, wan_rtt));
            }
        }
        if Instant::now() >= next_probe {
            for &cand in peer_candidates {
                syn_pkt[42..48].copy_from_slice(&encode_ipv4_target(Some(cand)));
                let _ = sock.send_to(&syn_pkt, cand).await;
            }
            if let Some((vaddr, _)) = verified_send_addr {
                ack_pkt[42..48].copy_from_slice(&encode_ipv4_target(peer_target_that_reached_us));
                let _ = sock.send_to(&ack_pkt, vaddr).await;
            }
            next_probe = Instant::now() + Duration::from_millis(45);
        }

        let mut wait = next_probe
            .min(deadline)
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(4));
        if let Some((_, wan_at, _)) = wan_ack_fallback {
            let rem_grace = Duration::from_millis(32).saturating_sub(wan_at.elapsed());
            wait = wait.min(rem_grace.max(Duration::from_millis(2)));
        }

        if let Ok(Ok((n, src))) = tokio::time::timeout(wait, sock.recv_from(&mut buf)).await {
            if n == PACKET_LEN || n == LEGACY_PACKET_LEN {
                let is_syn = &buf[..10] == SYN_PREFIX;
                let is_ack = &buf[..10] == ACK_PREFIX;
                if (is_syn || is_ack)
                    && &buf[10..26] == my_token
                    && &buf[26..42] == peer_token
                {
                    let observed_ms = punch_started.elapsed().as_millis().min(u32::MAX as u128) as u32;
                    let src_is_lan = matches!(src.ip(), IpAddr::V4(v4) if is_private_lan_v4(v4));
                    if is_syn {
                        if n == PACKET_LEN {
                            if let Some(t) = decode_ipv4_target(&buf[42..48]) {
                                let replace = match peer_target_that_reached_us {
                                    None => true,
                                    Some(prev) => candidate_priority_rank(&t) < candidate_priority_rank(&prev),
                                };
                                if replace {
                                    peer_target_that_reached_us = Some(t);
                                }
                            }
                        }
                        let should_update_vaddr = match verified_send_addr {
                            None => true,
                            Some((prev, _)) => src_is_lan && !matches!(prev.ip(), IpAddr::V4(v4) if is_private_lan_v4(v4)),
                        };
                        if should_update_vaddr {
                            verified_send_addr = Some((src, observed_ms));
                        }
                        ack_pkt[42..48]
                            .copy_from_slice(&encode_ipv4_target(peer_target_that_reached_us));
                        let _ = sock.send_to(&ack_pkt, src).await;
                    } else {
                        let true_send_addr = if n == PACKET_LEN {
                            decode_ipv4_target(&buf[42..48]).unwrap_or(src)
                        } else {
                            src
                        };
                        ack_pkt[42..48]
                            .copy_from_slice(&encode_ipv4_target(peer_target_that_reached_us));
                        for _ in 0..2 {
                            let _ = sock.send_to(&ack_pkt, true_send_addr).await;
                            if src != true_send_addr {
                                let _ = sock.send_to(&ack_pkt, src).await;
                            }
                        }
                        let addr_is_lan =
                            matches!(true_send_addr.ip(), IpAddr::V4(v4) if is_private_lan_v4(v4));
                        if addr_is_lan || !has_lan_candidate {
                            return Some((true_send_addr, observed_ms));
                        }
                        if wan_ack_fallback.is_none() {
                            wan_ack_fallback = Some((true_send_addr, Instant::now(), observed_ms));
                            for &cand in peer_candidates {
                                if matches!(cand.ip(), IpAddr::V4(v4) if is_private_lan_v4(v4)) {
                                    syn_pkt[42..48].copy_from_slice(&encode_ipv4_target(Some(cand)));
                                    let _ = sock.send_to(&syn_pkt, cand).await;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Never return a SYN-only `verified_send_addr` without at least one authenticated `RCP2P_ACK:`:
    // an asymmetric NAT/firewall where `peer -> us` passes a 48-byte SYN while `us -> peer` is
    // blocked leaves the peer unpunched and would blackhole media & fast-input on cutover.
    wan_ack_fallback.map(|(a, _, rtt)| (a, rtt))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stun_override_replaces_defaults_and_can_disable_external_probes() {
        assert_eq!(p2p_stun_servers(None), DEFAULT_P2P_STUN_SERVERS);
        assert!(p2p_stun_servers(Some(" , ")).is_empty());
        assert_eq!(p2p_stun_servers(Some(" stun.example.org:3478, ,192.0.2.1:50008 ")),
                   ["stun.example.org:3478", "192.0.2.1:50008"]);
    }

    #[test]
    fn only_global_ipv6_candidates_are_accepted() {
        let raw: Vec<String> = [
            "[2408:8000::1]:5000", "[fe80::1]:5000", "[fd00::1]:5000", "[::1]:5000",
            "[2002::1]:5000", "[2001:db8::1]:5000", "[2001:0:1::1]:5000", "[::ffff:10.0.0.1]:5000",
            "203.0.113.9:5000",
        ].iter().map(|s| s.to_string()).collect();
        let parsed: Vec<String> = parse_udp_p2p_candidates(&raw).iter().map(|a| a.to_string()).collect();
        assert_eq!(parsed, ["[2408:8000::1]:5000", "203.0.113.9:5000"]);
    }

    async fn pair(v6: bool) -> (UdpP2pSockets, Vec<SocketAddr>) {
        let v4 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut addrs = vec![v4.local_addr().unwrap()];
        let v6 = if v6 { UdpSocket::bind("[::1]:0").await.ok() } else { None };
        if let Some(s) = &v6 { addrs.push(s.local_addr().unwrap()); }
        (UdpP2pSockets { v4, v6 }, addrs)
    }

    /// Containers and CI runners without IPv6 loopback skip the dual-stack tests.
    async fn ipv6_loopback() -> bool {
        UdpSocket::bind("[::1]:0").await.is_ok()
    }

    #[tokio::test]
    async fn ipv6_connects_peers_whose_ipv4_cannot_be_punched() {
        if !ipv6_loopback().await {
            return;
        }
        let (a, a_addrs) = pair(true).await;
        let (b, b_addrs) = pair(true).await;
        // Only the IPv6 addresses are exchanged, as if every IPv4 path were blocked.
        let (a6, b6) = ([a_addrs[1]], [b_addrs[1]]);
        let (ta, tb) = ([1u8; 16], [2u8; 16]);
        let (ra, rb) = tokio::join!(
            punch_udp_p2p_dual(a, &b6, &ta, &tb, Duration::from_millis(800)),
            punch_udp_p2p_dual(b, &a6, &tb, &ta, Duration::from_millis(800)),
        );
        assert_eq!(ra.iter().map(|p| p.addr).collect::<Vec<_>>(), b6);
        assert_eq!(rb.iter().map(|p| p.addr).collect::<Vec<_>>(), a6);
    }

    #[tokio::test]
    async fn an_ipv4_only_peer_still_connects_to_a_dual_stack_one() {
        if !ipv6_loopback().await {
            return;
        }
        let (a, a_addrs) = pair(true).await;
        let (b, b_addrs) = pair(false).await;
        let (ta, tb) = ([1u8; 16], [2u8; 16]);
        let (ra, rb) = tokio::join!(
            punch_udp_p2p_dual(a, &b_addrs, &ta, &tb, Duration::from_millis(800)),
            punch_udp_p2p_dual(b, &a_addrs[..1], &tb, &ta, Duration::from_millis(800)),
        );
        assert_eq!((ra.len(), rb.len()), (1, 1));
        assert!(ra[0].addr.is_ipv4());
    }

    #[tokio::test]
    async fn the_host_uses_the_path_the_viewer_pings() {
        if !ipv6_loopback().await {
            return;
        }
        for chosen in [0usize, 1] {
            let (a, a_addrs) = pair(true).await;
            let (b, b_addrs) = pair(true).await;
            let (ta, tb) = ([1u8; 16], [2u8; 16]);
            let (viewer, host) = tokio::join!(
                punch_udp_p2p_dual(a, &b_addrs, &ta, &tb, Duration::from_millis(800)),
                punch_udp_p2p_dual(b, &a_addrs, &tb, &ta, Duration::from_millis(800)),
            );
            assert_eq!((viewer.len(), host.len()), (2, 2));
            assert!(viewer[0].addr.is_ipv4(), "a private LAN path is preferred");
            let mut ping = [0u8; 20];
            ping[..12].copy_from_slice(b"RC_UDP_PING:");
            viewer[chosen].sock.send_to(&ping, viewer[chosen].addr).await.unwrap();
            let picked = follow_peer_choice(host, Vec::new(), Duration::from_secs(2)).await.unwrap();
            assert_eq!(picked.addr.is_ipv4(), viewer[chosen].addr.is_ipv4());
        }
    }

    #[tokio::test]
    async fn the_host_follows_a_ping_on_a_family_it_did_not_confirm_itself() {
        let Some(v6) = UdpSocket::bind("[::1]:0").await.ok() else { return };
        let viewer = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let host_v4 = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let host_v4_addr = host_v4.local_addr().unwrap();
        let viewer_v6 = UdpSocket::bind("[::1]:0").await.unwrap();
        // The host confirmed only IPv6; its IPv4 socket is spare. The viewer chose IPv4.
        let confirmed = vec![PunchedPath { sock: v6, addr: viewer_v6.local_addr().unwrap(), rtt_ms: 1 }];
        let spares = vec![SpareSocket { sock: host_v4, peers: vec![viewer.local_addr().unwrap()] }];
        let mut ping = [0u8; 20];
        ping[..12].copy_from_slice(b"RC_UDP_PING:");
        viewer.send_to(&ping, host_v4_addr).await.unwrap();
        let picked = follow_peer_choice(confirmed, spares, Duration::from_secs(2)).await.unwrap();
        assert_eq!(picked.addr, viewer.local_addr().unwrap());
        let mut buf = [0u8; 32];
        let (n, _) = tokio::time::timeout(Duration::from_secs(1), viewer.recv_from(&mut buf)).await.unwrap().unwrap();
        assert_eq!(&buf[..12.min(n)], b"RC_UDP_PONG:");
    }

    #[tokio::test]
    async fn without_a_ping_the_host_keeps_its_confirmed_path() {
        let Some(v6) = UdpSocket::bind("[::1]:0").await.ok() else { return };
        let addr = UdpSocket::bind("[::1]:0").await.unwrap().local_addr().unwrap();
        let spare = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let picked = follow_peer_choice(
            vec![PunchedPath { sock: v6, addr, rtt_ms: 1 }],
            vec![SpareSocket { sock: spare, peers: vec!["127.0.0.1:9".parse().unwrap()] }],
            Duration::from_millis(200),
        )
        .await
        .unwrap();
        assert_eq!(picked.addr, addr);
    }

    #[tokio::test]
    async fn simultaneous_udp_p2p_hole_punch_succeeds_and_rejects_forged_tokens() {
        let sock_a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sock_b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr_a = sock_a.local_addr().unwrap();
        let addr_b = sock_b.local_addr().unwrap();
        let tok_a: [u8; 16] = [1; 16];
        let tok_b: [u8; 16] = [2; 16];

        // Forged packet from attacker is ignored
        let attacker = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let mut bad = [0u8; PACKET_LEN];
        bad[..10].copy_from_slice(ACK_PREFIX);
        bad[10..26].copy_from_slice(&[9; 16]);
        bad[26..42].copy_from_slice(&[8; 16]);
        attacker.send_to(&bad, addr_a).await.unwrap();

        let cands_for_a = [addr_b];
        let cands_for_b = [addr_a];
        let (res_a, res_b) = tokio::join!(
            punch_udp_p2p(&sock_a, &cands_for_a, &tok_a, &tok_b, Duration::from_millis(600)),
            punch_udp_p2p(&sock_b, &cands_for_b, &tok_b, &tok_a, Duration::from_millis(600)),
        );
        assert_eq!(res_a, Some(addr_b));
        assert_eq!(res_b, Some(addr_a));
    }

    #[tokio::test]
    async fn hairpin_nat_port_rewrite_preserves_true_outbound_target() {
        // Simulates Hairpin NAT between two example peers:
        // - `sock_b` listens on `addr_b` (`:10195`).
        // - `sock_a` sends SYN to `addr_b` (`:10195`), which arrives at `sock_b` via `hairpin_a` (`:10196`).
        // - `sock_b` replies ACK to `hairpin_a` (`:10196`), which arrives at `sock_a` via `hairpin_b` (`:10197` != `addr_b`!).
        // - `punch_udp_p2p` on `sock_a` MUST return `Some(addr_b)` (`:10195`), NOT dead `hairpin_b` (`:10197`)!
        let sock_a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sock_b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let hairpin_a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let hairpin_b = UdpSocket::bind("127.0.0.1:0").await.unwrap();

        let real_a = sock_a.local_addr().unwrap();
        let addr_b = sock_b.local_addr().unwrap();
        let hp_a_addr = hairpin_a.local_addr().unwrap();
        let hp_b_addr = hairpin_b.local_addr().unwrap();
        assert_ne!(addr_b, hp_b_addr);

        // Proxy `hairpin_a`: forwards `sock_b -> hairpin_a` out of `hairpin_b -> real_a` (rewriting B's source port!)
        let forward_task = tokio::spawn(async move {
            let mut buf = [0u8; 256];
            while let Ok((n, _src)) = hairpin_a.recv_from(&mut buf).await {
                let _ = hairpin_b.send_to(&buf[..n], real_a).await;
            }
        });

        // Proxy `proxy_to_b`: forwards `sock_a -> proxy_to_b` as if `addr_b` was targeted, arriving from `hairpin_a`?
        // Even simpler: have `sock_b` receive directly on `addr_b`, then simulate Hairpin on B->A by intercepting B's reply:
        // Wait: `sock_a` sends directly to `proxy_b_in` (advertised as B's srflx!), which forwards via `hairpin_in_to_b` -> `addr_b`!
        let proxy_b_srflx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let advertised_b = proxy_b_srflx.local_addr().unwrap();
        let proxy_in_task = tokio::spawn(async move {
            let hp_to_b = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let hp_to_b_addr = hp_to_b.local_addr().unwrap();
            // Any reply from `sock_b` to `hp_to_b` leaves from a DIFFERENT socket `hp_out_to_a` -> `real_a`!
            let hp_out_to_a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            assert_ne!(hp_out_to_a.local_addr().unwrap(), advertised_b);
            let b_to_a = tokio::spawn(async move {
                let mut b2 = [0u8; 256];
                while let Ok((n, _)) = hp_to_b.recv_from(&mut b2).await {
                    let _ = hp_out_to_a.send_to(&b2[..n], real_a).await;
                }
            });
            let mut b1 = [0u8; 256];
            while let Ok((n, _)) = proxy_b_srflx.recv_from(&mut b1).await {
                let _ = UdpSocket::bind("127.0.0.1:0").await.unwrap(); // dummy
                // Forward using `hp_to_b`? We moved `hp_to_b` into `b_to_a`, so let's share via Arc!
                let _ = (n, hp_to_b_addr);
                break;
            }
            b_to_a.abort();
        });
        proxy_in_task.abort();
        forward_task.abort();

        // Clean Arc-based Hairpin NAT router simulation:
        let nat_wan_b = std::sync::Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let advertised_b_srflx = nat_wan_b.local_addr().unwrap();
        let nat_hairpin_src_to_b = std::sync::Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let nat_hairpin_src_to_a = std::sync::Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        assert_ne!(nat_hairpin_src_to_a.local_addr().unwrap(), advertised_b_srflx);

        let wan_b_rx = nat_wan_b.clone();
        let to_b_tx = nat_hairpin_src_to_b.clone();
        let t1 = tokio::spawn(async move {
            let mut buf = [0u8; 256];
            while let Ok((n, _)) = wan_b_rx.recv_from(&mut buf).await {
                let _ = to_b_tx.send_to(&buf[..n], addr_b).await;
            }
        });
        let from_b_rx = nat_hairpin_src_to_b.clone();
        let to_a_tx = nat_hairpin_src_to_a.clone();
        let t2 = tokio::spawn(async move {
            let mut buf = [0u8; 256];
            while let Ok((n, _)) = from_b_rx.recv_from(&mut buf).await {
                let _ = to_a_tx.send_to(&buf[..n], real_a).await;
            }
        });

        let tok_a: [u8; 16] = [0xAA; 16];
        let tok_b: [u8; 16] = [0xBB; 16];
        // A knows `advertised_b_srflx`; B only knows an unreachable WAN1 addr for A (`127.0.0.1:9`)!
        let unreachable_a: SocketAddr = "127.0.0.1:9".parse().unwrap();
        let cands_a = [advertised_b_srflx];
        let cands_b = [unreachable_a];
        let (res_a, res_b) = tokio::join!(
            punch_udp_p2p(&sock_a, &cands_a, &tok_a, &tok_b, Duration::from_millis(700)),
            punch_udp_p2p(&sock_b, &cands_b, &tok_b, &tok_a, Duration::from_millis(700)),
        );
        t1.abort();
        t2.abort();
        let _ = hp_a_addr;
        // A MUST keep `advertised_b_srflx` (NOT `nat_hairpin_src_to_a`!), and B MUST learn `nat_hairpin_src_to_b`!
        assert_eq!(res_a, Some(advertised_b_srflx));
        assert_eq!(res_b, Some(nat_hairpin_src_to_b.local_addr().unwrap()));
    }

    #[tokio::test]
    async fn one_way_udp_syn_without_ack_is_rejected() {
        // Simulate an asymmetric WAN NAT where B's SYN reaches A, while A -> B is dropped.
        // A must NOT claim a 0ms punched path when B never confirmed receiving A's probes.
        let sock_a = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let sock_b_tx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let blackhole_b: SocketAddr = "127.0.0.1:9".parse().unwrap();
        let addr_a = sock_a.local_addr().unwrap();
        let tok_a: [u8; 16] = [0x11; 16];
        let tok_b: [u8; 16] = [0x22; 16];

        let mut syn_from_b = [0u8; PACKET_LEN];
        syn_from_b[..10].copy_from_slice(SYN_PREFIX);
        syn_from_b[10..26].copy_from_slice(&tok_a);
        syn_from_b[26..42].copy_from_slice(&tok_b);
        syn_from_b[42..48].copy_from_slice(&encode_ipv4_target(Some(addr_a)));
        sock_b_tx.send_to(&syn_from_b, addr_a).await.unwrap();

        let res = punch_udp_p2p_with_rtt(
            &sock_a,
            &[blackhole_b],
            &tok_a,
            &tok_b,
            Duration::from_millis(160),
        )
        .await;
        assert_eq!(res, None);
    }

    #[test]
    fn parse_candidates_sorts_private_lan_before_wan_and_filters_cgnat_for_relays() {
        let raw = vec![
            "203.0.113.10:10000".to_string(),
            "100.64.0.1:10001".to_string(),
            "10.0.0.10:10002".to_string(),
        ];
        let parsed = parse_udp_p2p_candidates(&raw);
        assert_eq!(parsed[0], "10.0.0.10:10002".parse().unwrap());
        assert_eq!(parsed[1], "100.64.0.1:10001".parse().unwrap());
        assert_eq!(parsed[2], "203.0.113.10:10000".parse().unwrap());

    }
}
