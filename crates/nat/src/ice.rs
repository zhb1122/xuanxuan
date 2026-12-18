//! ICE (Interactive Connectivity Establishment) — RFC 8445 + Direct P2P TCP Handshake.
//!
//! Gathers candidates (host, server-reflexive, relay), exchanges them
//! via signaling, and performs authenticated direct TCP connectivity races.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
#[cfg(unix)]
use std::net::Ipv6Addr;
use std::time::Duration;
use serde::{Deserialize, Serialize};

use crate::stun::StunClient;

pub const MAX_GATHERED_CANDIDATES: usize = 16;

/// NAT traversal & path selection policy (`RC_NAT_POLICY`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum NatPolicy {
    /// Try direct LAN + STUN server-reflexive P2P first, fall back to encrypted relay.
    #[default]
    Auto,
    /// Only try private/LAN (RFC1918, ULA, CGNAT/Tailscale `100.64.0.0/10`, loopback) direct paths; fall back to relay.
    LanOnly,
    /// Skip direct P2P gathering and probing completely; connect straight to encrypted relay.
    RelayOnly,
}

impl NatPolicy {
    /// Parse `RC_NAT_POLICY` from environment (`"auto"` default, `"lan_only"`, `"relay_only"`).
    pub fn from_env() -> Self {
        match std::env::var("RC_NAT_POLICY") {
            Ok(val) => Self::parse(&val),
            Err(_) => Self::Auto,
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "lan_only" | "lan-only" | "lan" => Self::LanOnly,
            "relay_only" | "relay-only" | "relay" => Self::RelayOnly,
            _ => Self::Auto,
        }
    }
}

/// Returns true if `ip` belongs to private RFC1918, loopback, IPv6 ULA (`fc00::/7`),
/// or Tailscale / CGNAT (`100.64.0.0/10`).
pub fn is_lan_or_private_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || (octets[0] == 100 && (octets[1] & 0b1100_0000) == 64)
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_lan_or_private_ip(IpAddr::V4(mapped));
            }
            v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00
        }
    }
}

/// Returns true ONLY for genuine physical/local LAN (RFC1918) or loopback addresses,
/// explicitly excluding Tailscale/CGNAT (`100.64.0.0/10`) and overlay ULA (`fc00::/7`)
/// which may route through high-latency overseas DERP relays.
pub fn is_physical_lan_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback(),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_physical_lan_ip(IpAddr::V4(mapped));
            }
            v6.is_loopback()
        }
    }
}

/// Returns true for virtual overlay / CGNAT / fake-IP tunnel ranges (`100.64.0.0/10` Tailscale/CGNAT,
/// `198.18.0.0/15` Clash/Surge fake-IP TUN, and `fd7a:115c:a1e0::/48` Tailscale IPv6 ULA).
pub fn is_virtual_tunnel_or_cgnat_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let octets = v4.octets();
            (octets[0] == 100 && (octets[1] & 0b1100_0000) == 64)
                || (octets[0] == 198 && (octets[1] == 18 || octets[1] == 19))
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_virtual_tunnel_or_cgnat_ip(IpAddr::V4(mapped));
            }
            let s = v6.segments();
            s[0] == 0xfd7a && s[1] == 0x115c && s[2] == 0xa1e0
        }
    }
}

#[cfg(unix)]
fn is_virtual_tunnel_ifname(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("utun")
        || lower.starts_with("tun")
        || lower.starts_with("tap")
        || lower.starts_with("ppp")
        || lower.starts_with("ipsec")
        || lower.starts_with("wg")
        || lower.starts_with("tailscale")
        || lower.starts_with("zt")
}


/// Type of ICE candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CandidateType {
    /// Direct local address.
    Host,
    /// Public address discovered via STUN.
    ServerReflexive,
    /// Address allocated on a TURN relay.
    Relay,
}

/// An ICE candidate — a potential network path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IceCandidate {
    pub candidate_type: CandidateType,
    pub address: SocketAddr,
    /// Related address (the local address for srflx, relay addr for relay).
    pub related_address: Option<SocketAddr>,
    pub priority: u32,
}

impl IceCandidate {
    /// Compute ICE priority per RFC 8445.
    /// priority = (2^24 * type_pref) + (2^8 * local_pref) + (256 - component)
    pub fn priority(&self) -> u32 {
        let type_pref = match self.candidate_type {
            CandidateType::Host => 126,
            CandidateType::ServerReflexive => 100,
            CandidateType::Relay => 0,
        };
        let local_pref = 65535u32; // single interface
        let component = 1u32;
        (1u32 << 24) * type_pref + (1u32 << 8) * local_pref + (256 - component)
    }

    pub fn host(addr: SocketAddr) -> Self {
        let local_pref = match addr.ip() {
            IpAddr::V4(v4) if v4.is_loopback() || v4.is_private() => 65535u32,
            IpAddr::V4(v4)
                if v4.octets()[0] == 100 && (v4.octets()[1] & 0b1100_0000) == 64 =>
            {
                65520u32
            }
            IpAddr::V4(_) => 65500u32,
            IpAddr::V6(v6) if v6.is_loopback() || (v6.segments()[0] & 0xfe00) == 0xfc00 => {
                65510u32
            }
            IpAddr::V6(_) => 65490u32,
        };
        let priority = (1u32 << 24) * 126u32 + (1u32 << 8) * local_pref + (256 - 1);
        Self {
            candidate_type: CandidateType::Host,
            address: addr,
            related_address: None,
            priority,
        }
    }

    pub fn srflx(reflexive: SocketAddr, local: SocketAddr) -> Self {
        Self {
            candidate_type: CandidateType::ServerReflexive,
            address: reflexive,
            related_address: Some(local),
            priority: Self {
                candidate_type: CandidateType::ServerReflexive,
                address: reflexive,
                related_address: None,
                priority: 0,
            }
            .priority(),
        }
    }

    pub fn relay(addr: SocketAddr) -> Self {
        Self {
            candidate_type: CandidateType::Relay,
            address: addr,
            related_address: None,
            priority: (1u32 << 8) * 65535 + 255,
        }
    }
}

/// Enumerate active local interface addresses using `getifaddrs` (max 16 candidates).
/// Excludes link-local (`169.254.x.x`, `fe80::/10`), multicast, and unspecified addresses;
/// excludes loopback unless `include_loopback` is `true`.
pub fn gather_host_candidates(port: u16, include_loopback: bool) -> Vec<IceCandidate> {
    let mut non_loopback_v4: Vec<SocketAddr> = Vec::new();
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut non_loopback_v6: Vec<SocketAddr> = Vec::new();
    let mut loopback_addrs: Vec<SocketAddr> = Vec::new();
    let mut seen: HashSet<SocketAddr> = HashSet::new();

    #[cfg(unix)]
    unsafe {
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifap) == 0 && !ifap.is_null() {
            struct Guard(*mut libc::ifaddrs);
            impl Drop for Guard {
                fn drop(&mut self) {
                    unsafe { libc::freeifaddrs(self.0) };
                }
            }
            let _guard = Guard(ifap);

            let mut cur = ifap;
            while !cur.is_null() {
                let ifa = &*cur;
                cur = ifa.ifa_next;
                if ifa.ifa_addr.is_null() {
                    continue;
                }
                let flags = ifa.ifa_flags as libc::c_int;
                if (flags & libc::IFF_UP) == 0 || (flags & libc::IFF_RUNNING) == 0 {
                    continue;
                }
                if !ifa.ifa_name.is_null() {
                    let ifname = std::ffi::CStr::from_ptr(ifa.ifa_name).to_string_lossy();
                    if is_virtual_tunnel_ifname(&ifname) {
                        continue;
                    }
                }
                let is_ptp = (flags & libc::IFF_POINTOPOINT) != 0;
                let family = (*ifa.ifa_addr).sa_family as libc::c_int;
                if family == libc::AF_INET {
                    let sin = std::ptr::read_unaligned(ifa.ifa_addr as *const libc::sockaddr_in);
                    let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                    if ip.is_unspecified()
                        || ip.is_broadcast()
                        || ip.is_multicast()
                        || ip.is_link_local()
                        || (is_ptp && !ip.is_loopback())
                        // Exclude Tailscale/CGNAT (100.64.0.0/10) & Clash/Surge fake-IP TUN (198.18.0.0/15)
                        // so overseas DERP tunnels never hijack fast domestic relays or real STUN P2P.
                        || is_virtual_tunnel_or_cgnat_ip(IpAddr::V4(ip))
                    {
                        continue;
                    }
                    if ip.is_loopback() && !include_loopback {
                        continue;
                    }
                    let sock = SocketAddr::new(IpAddr::V4(ip), port);
                    if seen.insert(sock) {
                        if ip.is_loopback() {
                            loopback_addrs.push(sock);
                        } else {
                            non_loopback_v4.push(sock);
                        }
                    }
                } else if family == libc::AF_INET6 {
                    let sin6 = std::ptr::read_unaligned(ifa.ifa_addr as *const libc::sockaddr_in6);
                    let ip = Ipv6Addr::from(sin6.sin6_addr.s6_addr);
                    if ip.is_unspecified()
                        || ip.is_multicast()
                        || (is_ptp && !ip.is_loopback())
                        || is_virtual_tunnel_or_cgnat_ip(IpAddr::V6(ip))
                    {
                        continue;
                    }
                    // Exclude IPv6 link-local fe80::/10
                    if (ip.segments()[0] & 0xffc0) == 0xfe80 {
                        continue;
                    }
                    if ip.is_loopback() && !include_loopback {
                        continue;
                    }
                    let sock = SocketAddr::new(IpAddr::V6(ip), port);
                    if seen.insert(sock) {
                        if ip.is_loopback() {
                            loopback_addrs.push(sock);
                        } else {
                            non_loopback_v6.push(sock);
                        }
                    }
                }
            }
        }
    }

    #[cfg(not(unix))]
    {
        for probe in [
            "192.168.1.1:9",
            "10.0.0.1:9",
            "10.88.88.1:9",
            "172.16.0.1:9",
            "223.5.5.5:80",
        ] {
            if let Ok(sock_udp) = std::net::UdpSocket::bind("0.0.0.0:0") {
                if sock_udp.connect(probe).is_ok() {
                    if let Ok(local) = sock_udp.local_addr() {
                        if let IpAddr::V4(ip) = local.ip() {
                            if !ip.is_unspecified()
                                && !ip.is_loopback()
                                && !ip.is_link_local()
                                && !is_virtual_tunnel_or_cgnat_ip(IpAddr::V4(ip))
                            {
                                let sock = SocketAddr::new(IpAddr::V4(ip), port);
                                if seen.insert(sock) {
                                    non_loopback_v4.push(sock);
                                }
                            }
                        }
                    }
                }
            }
        }
        if include_loopback {
            let sock = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
            if seen.insert(sock) {
                loopback_addrs.push(sock);
            }
        }
    }

    // Prefer RFC1918 LAN IPv4 first (rank 0), then CGNAT/Tailscale (rank 1), then public IPv4 (rank 2), then IPv6.
    non_loopback_v4.sort_by_key(|a| match a.ip() {
        IpAddr::V4(v4) if v4.is_private() => 0u8,
        IpAddr::V4(v4) if is_lan_or_private_ip(IpAddr::V4(v4)) => 1u8,
        _ => 2u8,
    });
    loopback_addrs.sort_by_key(|a| if a.is_ipv4() { 0u8 } else { 1u8 });

    let reserved_loopback = if include_loopback {
        loopback_addrs.len().min(2)
    } else {
        0
    };
    let non_loopback_cap = MAX_GATHERED_CANDIDATES.saturating_sub(reserved_loopback);

    let mut ordered: Vec<SocketAddr> = Vec::with_capacity(MAX_GATHERED_CANDIDATES);
    for addr in non_loopback_v4.into_iter().chain(non_loopback_v6) {
        if ordered.len() >= non_loopback_cap {
            break;
        }
        ordered.push(addr);
    }
    for addr in loopback_addrs {
        if ordered.len() >= MAX_GATHERED_CANDIDATES {
            break;
        }
        ordered.push(addr);
    }

    ordered.into_iter().map(IceCandidate::host).collect()
}

/// Gather local host candidates according to `policy` and optionally probe STUN (`400ms` timeout)
/// when `policy == NatPolicy::Auto` and `stun_servers` is non-empty.
pub async fn gather_candidates(
    port: u16,
    policy: NatPolicy,
    stun_servers: &[&str],
    include_loopback: bool,
) -> Vec<IceCandidate> {
    if policy == NatPolicy::RelayOnly {
        return Vec::new();
    }
    let mut candidates = gather_host_candidates(port, include_loopback);
    if policy == NatPolicy::LanOnly {
        candidates.retain(|c| is_lan_or_private_ip(c.address.ip()));
        return candidates;
    }

    if !stun_servers.is_empty() {
        let has_rfc1918 = candidates
            .iter()
            .any(|c| matches!(c.address.ip(), IpAddr::V4(v4) if v4.is_private()));
        let stun_budget = if candidates.is_empty() {
            Duration::from_millis(400)
        } else if has_rfc1918 {
            Duration::from_millis(100)
        } else {
            Duration::from_millis(180)
        };
        let probe = tokio::time::timeout(stun_budget, async {
            let clean_servers: Vec<String> = stun_servers
                .iter()
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect();
            if clean_servers.is_empty() {
                return None;
            }
            // Race up to the top 3 geo-nearest uncongested STUN servers concurrently;
            // stagger by 8ms so the #1 nearest server wins cleanly when reachable.
            let primary_count = clean_servers.len().min(3);
            let mut set = tokio::task::JoinSet::new();
            for (idx, srv) in clean_servers[..primary_count].iter().cloned().enumerate() {
                let b = stun_budget;
                set.spawn(async move {
                    if idx > 0 {
                        tokio::time::sleep(Duration::from_millis((idx as u64) * 8)).await;
                    }
                    StunClient::with_timeout(b).query(&srv).await.ok()
                });
            }
            while let Some(joined) = set.join_next().await {
                if let Ok(Some(binding)) = joined {
                    set.abort_all();
                    return Some(binding);
                }
            }
            let client = StunClient::with_timeout(stun_budget);
            for srv in &clean_servers[primary_count..] {
                if let Ok(binding) = client.query(srv).await {
                    return Some(binding);
                }
            }
            None
        })
        .await;

        if let Ok(Some(binding)) = probe {
            let reflexive_ip = binding.reflexive_addr.ip();
            if !reflexive_ip.is_unspecified()
                && !reflexive_ip.is_multicast()
                && (!reflexive_ip.is_loopback() || include_loopback)
            {
                let target_port = if port != 0 {
                    port
                } else {
                    binding.reflexive_addr.port()
                };
                let srflx_addr = SocketAddr::new(reflexive_ip, target_port);
                let local_addr = SocketAddr::new(binding.local_addr.ip(), target_port);
                if !candidates.iter().any(|c| c.address == srflx_addr) {
                    if candidates.len() >= MAX_GATHERED_CANDIDATES {
                        candidates.pop();
                    }
                    candidates.push(IceCandidate::srflx(srflx_addr, local_addr));
                }
            }
        }
    }

    candidates
}

/// ICE Agent — manages candidate gathering, exchange, and connectivity checks.
pub struct IceAgent {
    pub local_candidates: Vec<IceCandidate>,
    pub remote_candidates: Vec<IceCandidate>,
    pub selected_pair: Option<(IceCandidate, IceCandidate)>,
}

impl IceAgent {
    pub fn new() -> Self {
        Self {
            local_candidates: Vec::new(),
            remote_candidates: Vec::new(),
            selected_pair: None,
        }
    }

    /// Add a local candidate.
    pub fn add_local(&mut self, candidate: IceCandidate) {
        tracing::info!("ICE local candidate: {:?} {}", candidate.candidate_type, candidate.address);
        self.local_candidates.push(candidate);
    }

    /// Add remote candidates received from signaling.
    pub fn add_remote(&mut self, candidate: IceCandidate) {
        tracing::info!("ICE remote candidate: {:?} {}", candidate.candidate_type, candidate.address);
        self.remote_candidates.push(candidate);
    }

    /// Serialize local candidates for signaling exchange.
    pub fn export_local(&self) -> String {
        serde_json::to_string(&self.local_candidates).unwrap_or_default()
    }

    /// Import remote candidates from signaling.
    pub fn import_remote(&mut self, json: &str) -> Result<(), String> {
        let candidates: Vec<IceCandidate> = serde_json::from_str(json)
            .map_err(|e| format!("parse remote candidates: {e}"))?;
        for c in candidates {
            self.add_remote(c);
        }
        Ok(())
    }

    /// Get all candidate pairs sorted by priority (highest first).
    pub fn candidate_pairs(&self) -> Vec<(&IceCandidate, &IceCandidate)> {
        let mut pairs: Vec<_> = self.local_candidates
            .iter()
            .flat_map(|local| {
                self.remote_candidates.iter().map(move |remote| (local, remote))
            })
            .collect();
        // Sort by combined priority descending
        pairs.sort_by(|a, b| {
            (b.0.priority as u64 + b.1.priority as u64)
                .cmp(&(a.0.priority as u64 + a.1.priority as u64))
        });
        pairs
    }
}

impl Default for IceAgent {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UdpSocket;

    #[test]
    fn test_priority_ordering() {
        let host = IceCandidate::host("127.0.0.1:9001".parse().unwrap());
        let srflx = IceCandidate::srflx(
            "1.2.3.4:9001".parse().unwrap(),
            "192.168.1.100:9001".parse().unwrap(),
        );
        assert!(host.priority > srflx.priority);
        assert_eq!(host.priority, 2_130_706_431);
        assert_eq!(srflx.priority, 1_694_498_815);
        let relay = IceCandidate::relay("192.0.2.10:3478".parse().unwrap());
        assert_eq!(relay.priority, relay.priority());
        assert_eq!(relay.priority, 16_777_215);
    }

    #[test]
    fn test_candidate_pairs() {
        let mut agent = IceAgent::new();
        agent.add_local(IceCandidate::host("127.0.0.1:9001".parse().unwrap()));
        agent.add_remote(IceCandidate::host("127.0.0.1:9002".parse().unwrap()));
        let pairs = agent.candidate_pairs();
        assert_eq!(pairs.len(), 1);
    }

    #[test]
    fn test_export_import() {
        let mut agent = IceAgent::new();
        agent.add_local(IceCandidate::host("127.0.0.1:9001".parse().unwrap()));
        let exported = agent.export_local();

        let mut agent2 = IceAgent::new();
        agent2.import_remote(&exported).unwrap();
        assert_eq!(agent2.remote_candidates.len(), 1);
    }

    #[test]
    fn test_nat_policy_and_lan_ip_classification() {
        assert_eq!(NatPolicy::parse("auto"), NatPolicy::Auto);
        assert_eq!(NatPolicy::parse(""), NatPolicy::Auto);
        assert_eq!(NatPolicy::parse("lan_only"), NatPolicy::LanOnly);
        assert_eq!(NatPolicy::parse("relay_only"), NatPolicy::RelayOnly);

        for lan in [
            "127.0.0.1",
            "10.0.0.5",
            "172.16.5.4",
            "192.168.1.20",
            "100.64.0.1",
            "100.100.50.25",
            "100.127.255.254",
            "::1",
            "fd7a:115c:a1e0::1",
        ] {
            assert!(is_lan_or_private_ip(lan.parse().unwrap()), "{lan} must be LAN/private");
        }
        for wan in ["8.8.8.8", "100.63.255.255", "100.128.0.1", "2001:4860:4860::8888"] {
            assert!(!is_lan_or_private_ip(wan.parse().unwrap()), "{wan} must not be LAN/private");
        }
    }

    #[test]
    fn test_gather_host_candidates_filters_loopback_and_link_local() {
        let without_lo = gather_host_candidates(44555, false);
        assert!(without_lo.len() <= MAX_GATHERED_CANDIDATES);
        for c in &without_lo {
            assert!(!c.address.ip().is_loopback());
            assert!(!c.address.ip().is_unspecified());
            assert!(
                !is_virtual_tunnel_or_cgnat_ip(c.address.ip()),
                "virtual tunnel/Tailscale CGNAT {} must not leak into auto host candidates",
                c.address
            );
            if let IpAddr::V4(v4) = c.address.ip() {
                assert!(!v4.is_link_local());
            } else if let IpAddr::V6(v6) = c.address.ip() {
                assert_ne!(v6.segments()[0] & 0xffc0, 0xfe80);
            }
        }
        assert!(is_physical_lan_ip("192.168.1.20".parse().unwrap()));
        assert!(!is_physical_lan_ip("100.100.7.24".parse().unwrap()));
        assert!(is_virtual_tunnel_or_cgnat_ip("100.100.7.24".parse().unwrap()));
        assert!(is_virtual_tunnel_or_cgnat_ip("fd7a:115c:a1e0::1".parse().unwrap()));

        let with_lo = gather_host_candidates(44555, true);
        assert!(with_lo.len() <= MAX_GATHERED_CANDIDATES);
        assert!(
            with_lo
                .iter()
                .any(|c| c.address == "127.0.0.1:44555".parse().unwrap()),
            "include_loopback=true must include 127.0.0.1"
        );
    }

    #[tokio::test]
    async fn test_gather_candidates_appends_stun_srflx_when_auto() {
        let stun_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let stun_addr = stun_sock.local_addr().unwrap();
        let responder = tokio::spawn(async move {
            let mut buf = [0u8; 64];
            let (n, peer) = stun_sock.recv_from(&mut buf).await.unwrap();
            assert_eq!(n, 20);
            let tx: [u8; 12] = buf[8..20].try_into().unwrap();
            // Return XOR-MAPPED-ADDRESS 198.51.100.77:55000
            let reflexive: SocketAddr = "198.51.100.77:55000".parse().unwrap();
            let cookie: u32 = 0x2112_A442;
            let mut attr = vec![0u8, 1u8];
            attr.extend_from_slice(&(reflexive.port() ^ (cookie >> 16) as u16).to_be_bytes());
            if let IpAddr::V4(v4) = reflexive.ip() {
                for (b, k) in v4.octets().into_iter().zip(cookie.to_be_bytes()) {
                    attr.push(b ^ k);
                }
            }
            let mut resp = Vec::new();
            resp.extend_from_slice(&0x0101u16.to_be_bytes());
            resp.extend_from_slice(&((4 + attr.len()) as u16).to_be_bytes());
            resp.extend_from_slice(&cookie.to_be_bytes());
            resp.extend_from_slice(&tx);
            resp.extend_from_slice(&0x0020u16.to_be_bytes());
            resp.extend_from_slice(&(attr.len() as u16).to_be_bytes());
            resp.extend_from_slice(&attr);
            stun_sock.send_to(&resp, peer).await.unwrap();
        });

        let server_str = stun_addr.to_string();
        let gathered = gather_candidates(47777, NatPolicy::Auto, &[&server_str], true).await;
        responder.await.unwrap();

        assert!(gathered.iter().any(|c| {
            c.candidate_type == CandidateType::ServerReflexive
                && c.address == "198.51.100.77:47777".parse().unwrap()
        }));

        let relay_only = gather_candidates(47777, NatPolicy::RelayOnly, &[&server_str], true).await;
        assert!(relay_only.is_empty());
    }

}
