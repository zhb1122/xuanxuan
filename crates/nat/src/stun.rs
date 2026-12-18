//! STUN client — RFC 5389 Binding Request/Response.
//!
//! Discovers the server-reflexive address (public IP:port as seen by STUN server).
//! Used for NAT type detection and ICE candidate gathering.

use std::net::SocketAddr;
use tokio::net::UdpSocket;

/// STUN message types
const BINDING_REQUEST: u16 = 0x0001;
const BINDING_RESPONSE: u16 = 0x0101;
const BINDING_ERROR_RESPONSE: u16 = 0x0111;

/// STUN attributes
const ATTR_MAPPED_ADDRESS: u16 = 0x0001;
const ATTR_XOR_MAPPED_ADDRESS: u16 = 0x0020;

/// STUN magic cookie
const MAGIC_COOKIE: u32 = 0x2112_A442;

/// Detected NAT type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NatType {
    /// No NAT — public IP directly assigned.
    Open,
    /// Full Cone NAT — any external host can reach inbound.
    FullCone,
    /// Restricted Cone NAT — only hosts that received outbound can send inbound.
    RestrictedCone,
    /// Port-Restricted Cone — like restricted but also port-restricted.
    PortRestrictedCone,
    /// Symmetric NAT — different port for each destination.
    Symmetric,
    /// UDP blocked entirely.
    Blocked,
    /// Unknown — could not determine.
    Unknown,
}

impl NatType {
    pub fn is_p2p_possible(&self) -> bool {
        matches!(self, NatType::Open | NatType::FullCone | NatType::RestrictedCone | NatType::PortRestrictedCone)
    }

    pub fn needs_relay(&self) -> bool {
        matches!(self, NatType::Symmetric | NatType::Blocked | NatType::Unknown)
    }

    pub fn description(&self) -> &'static str {
        match self {
            NatType::Open => "No NAT (open Internet)",
            NatType::FullCone => "Full Cone NAT (P2P OK)",
            NatType::RestrictedCone => "Restricted Cone NAT (P2P OK)",
            NatType::PortRestrictedCone => "Port-Restricted Cone NAT (P2P OK)",
            NatType::Symmetric => "Symmetric NAT (needs relay)",
            NatType::Blocked => "UDP blocked (needs relay/TCP)",
            NatType::Unknown => "Unknown NAT type",
        }
    }
}

/// Result of a STUN binding request.
#[derive(Debug, Clone)]
pub struct StunBinding {
    /// The server-reflexive address (our public IP:port as seen by the STUN server).
    pub reflexive_addr: SocketAddr,
    /// The local address we sent from.
    pub local_addr: SocketAddr,
}

/// STUN client for NAT discovery.
pub struct StunClient {
    timeout: std::time::Duration,
}

impl StunClient {
    pub fn new() -> Self {
        Self {
            timeout: std::time::Duration::from_secs(3),
        }
    }

    pub fn with_timeout(timeout: std::time::Duration) -> Self {
        Self { timeout }
    }

    /// Send a STUN Binding Request to the given server and return our reflexive address.
    pub async fn query(&self, server: &str) -> std::io::Result<StunBinding> {
        // Resolve hostname to SocketAddr (handles both IP:port and host:port)
        let server_addrs: Vec<SocketAddr> = tokio::net::lookup_host(server).await?
            .collect();
        let server_addr = server_addrs.into_iter().next()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "DNS resolved no addresses"))?;

        let sock = UdpSocket::bind(if server_addr.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).await?;
        // A connected UDP socket filters unrelated sources and exposes the routed
        // local address rather than the wildcard bind address.
        sock.connect(server_addr).await?;
        let local_addr = sock.local_addr()?;

        let transaction_id = rand::random::<[u8; 12]>();
        let request = build_binding_request(&transaction_id);

        sock.send(&request).await?;

        let mut buf = vec![0u8; 1024];
        let n = tokio::time::timeout(self.timeout, sock.recv(&mut buf)).await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "STUN query timed out"))??; 

        let reflexive = parse_binding_response(&buf[..n], &transaction_id)?;

        Ok(StunBinding {
            reflexive_addr: reflexive,
            local_addr,
        })
    }

    /// Query a STUN server on an existing **unconnected** `UdpSocket` (`send_to` / `recv_from`)
    /// so Cone NATs preserve the exact external port mapping for subsequent P2P hole punching.
    pub async fn query_on_socket(&self, sock: &UdpSocket, server: &str) -> std::io::Result<SocketAddr> {
        let server_addr = tokio::net::lookup_host(server)
            .await?
            .find(|a| a.is_ipv4())
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no IPv4 STUN addr"))?;
        let tx_id = rand::random::<[u8; 12]>();
        let req = build_binding_request(&tx_id);
        sock.send_to(&req, server_addr).await?;
        let mut buf = [0u8; 512];
        let deadline = tokio::time::Instant::now() + self.timeout;
        loop {
            let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
            if rem.is_zero() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "STUN socket query timed out",
                ));
            }
            let (n, _from) = tokio::time::timeout(rem, sock.recv_from(&mut buf))
                .await
                .map_err(|_| {
                    std::io::Error::new(std::io::ErrorKind::TimedOut, "STUN socket query timed out")
                })??;
            if let Ok(reflexive) = parse_binding_response(&buf[..n], &tx_id) {
                return Ok(reflexive);
            }
        }
    }

    /// Detect NAT type by querying two STUN servers from the same socket.
    pub async fn detect_nat_type(&self, server1: &str, server2: &str) -> NatType {
        let sock = match UdpSocket::bind("0.0.0.0:0").await {
            Ok(s) => s,
            Err(_) => return NatType::Blocked,
        };
        let s1 = match tokio::net::lookup_host(server1).await {
            Ok(mut addresses) => match addresses.find(|address| address.is_ipv4()) {
                Some(address) => address,
                None => return NatType::Unknown,
            },
            Err(_) => return NatType::Unknown,
        };
        let s2 = match tokio::net::lookup_host(server2).await {
            Ok(mut addresses) => match addresses.find(|address| address.is_ipv4()) {
                Some(address) => address,
                None => return NatType::Unknown,
            },
            Err(_) => return NatType::Unknown,
        };
        if sock.connect(s1).await.is_err() { return NatType::Unknown; }
        let local_addr = match sock.local_addr() {
            Ok(address) => address,
            Err(_) => return NatType::Unknown,
        };

        let tx_id1 = rand::random::<[u8; 12]>();
        let req1 = build_binding_request(&tx_id1);
        if sock.send(&req1).await.is_err() {
            return NatType::Blocked;
        }
        let mut buf = vec![0u8; 1024];
        let reflexive1 = match tokio::time::timeout(self.timeout, sock.recv(&mut buf)).await {
            Ok(Ok(n)) => match parse_binding_response(&buf[..n], &tx_id1) {
                Ok(addr) => addr,
                Err(_) => return NatType::Unknown,
            },
            _ => return NatType::Blocked,
        };
        tracing::info!("STUN binding 1: reflexive={} (from {})", reflexive1, s1);

        if sock.connect(s2).await.is_err() { return NatType::Unknown; }
        let tx_id2 = rand::random::<[u8; 12]>();
        let req2 = build_binding_request(&tx_id2);
        if sock.send(&req2).await.is_err() {
            return NatType::Unknown;
        }
        let reflexive2 = match tokio::time::timeout(self.timeout, sock.recv(&mut buf)).await {
            Ok(Ok(n)) => match parse_binding_response(&buf[..n], &tx_id2) {
                Ok(addr) => addr,
                Err(_) => return NatType::Unknown,
            },
            _ => return NatType::Unknown,
        };
        tracing::info!("STUN binding 2: reflexive={} (from {})", reflexive2, s2);

        if reflexive1 == reflexive2 {
            if reflexive1 == local_addr {
                NatType::Open
            } else {
                // Two ordinary binding responses prove endpoint-independent mapping,
                // but do not distinguish full/restricted/port-restricted filtering.
                NatType::Unknown
            }
        } else {
            NatType::Symmetric
        }
    }
}

impl Default for StunClient {
    fn default() -> Self {
        Self::new()
    }
}

// ── STUN message construction/parsing ──

fn build_binding_request(transaction_id: &[u8; 12]) -> Vec<u8> {
    let mut msg = Vec::with_capacity(20);
    // Message type: Binding Request
    msg.extend_from_slice(&BINDING_REQUEST.to_be_bytes());
    // Message length: 0 (no attributes)
    msg.extend_from_slice(&0u16.to_be_bytes());
    // Magic cookie
    msg.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
    // Transaction ID
    msg.extend_from_slice(transaction_id);
    msg
}

fn parse_binding_response(data: &[u8], expected_tx_id: &[u8; 12]) -> std::io::Result<SocketAddr> {
    if data.len() < 20 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "STUN response too short"));
    }

    let msg_type = u16::from_be_bytes([data[0], data[1]]);
    if msg_type == BINDING_ERROR_RESPONSE {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "STUN server returned a binding error"));
    }
    if msg_type != BINDING_RESPONSE {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("unexpected STUN msg type: 0x{msg_type:04x}")));
    }

    if data[4..8] != MAGIC_COOKIE.to_be_bytes() {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid STUN magic cookie"));
    }
    let msg_len = u16::from_be_bytes([data[2], data[3]]) as usize + 20;
    if msg_len != data.len() || (msg_len - 20) % 4 != 0 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid STUN message length"));
    }

    // Verify transaction ID
    let tx_id = &data[8..20];
    if tx_id != expected_tx_id {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "transaction ID mismatch"));
    }

    // Parse attributes
    let mut offset = 20;

    while offset + 4 <= msg_len {
        let attr_type = u16::from_be_bytes([data[offset], data[offset + 1]]);
        let attr_len = u16::from_be_bytes([data[offset + 2], data[offset + 3]]) as usize;
        offset += 4;

        if offset + attr_len > data.len() {
            break;
        }

        let attr_data = &data[offset..offset + attr_len];

        match attr_type {
            ATTR_XOR_MAPPED_ADDRESS => {
                if let Ok(addr) = parse_xor_mapped_address(attr_data, expected_tx_id) {
                    return Ok(addr);
                }
            }
            ATTR_MAPPED_ADDRESS => {
                if let Ok(addr) = parse_mapped_address(attr_data) {
                    return Ok(addr);
                }
            }
            _ => {}
        }

        // Pad to 4-byte boundary
        offset += attr_len + ((4 - (attr_len % 4)) % 4);
    }

    Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no mapped address in STUN response"))
}

fn parse_xor_mapped_address(data: &[u8], transaction_id: &[u8; 12]) -> std::io::Result<SocketAddr> {
    if data.len() < 4 { return Err(std::io::ErrorKind::InvalidData.into()); }
    let mut decoded = data.to_vec();
    let port = u16::from_be_bytes([data[2], data[3]]) ^ (MAGIC_COOKIE >> 16) as u16;
    decoded[2..4].copy_from_slice(&port.to_be_bytes());
    let mut mask = [0u8; 16];
    mask[..4].copy_from_slice(&MAGIC_COOKIE.to_be_bytes());
    mask[4..].copy_from_slice(transaction_id);
    for (byte, key) in decoded[4..].iter_mut().zip(mask) { *byte ^= key; }
    parse_mapped_address(&decoded)
}

fn parse_mapped_address(data: &[u8]) -> std::io::Result<SocketAddr> {
    if data.len() < 4 || data[0] != 0 { return Err(std::io::ErrorKind::InvalidData.into()); }
    let port = u16::from_be_bytes([data[2], data[3]]);
    let ip = match (data[1], data.len()) {
        (1, 8) => std::net::IpAddr::V4(std::net::Ipv4Addr::new(data[4], data[5], data[6], data[7])),
        (2, 20) => {
            let octets: [u8; 16] = data[4..20].try_into().unwrap();
            std::net::IpAddr::V6(std::net::Ipv6Addr::from(octets))
        }
        _ => return Err(std::io::ErrorKind::InvalidData.into()),
    };
    Ok(SocketAddr::new(ip, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_build_binding_request() {
        let tx_id = [1u8; 12];
        let req = build_binding_request(&tx_id);
        assert_eq!(req.len(), 20);
        assert_eq!(&req[0..2], &BINDING_REQUEST.to_be_bytes());
        assert_eq!(&req[4..8], &MAGIC_COOKIE.to_be_bytes());
        assert_eq!(&req[8..20], &tx_id);
    }

    #[test]
    fn test_nat_type_p2p() {
        assert!(NatType::FullCone.is_p2p_possible());
        assert!(!NatType::Symmetric.is_p2p_possible());
        assert!(NatType::Symmetric.needs_relay());
    }

    fn response_for(addr: SocketAddr, tx: &[u8; 12]) -> Vec<u8> {
        let mut attr = vec![0, if addr.is_ipv4() { 1 } else { 2 }];
        attr.extend_from_slice(&(addr.port() ^ (MAGIC_COOKIE >> 16) as u16).to_be_bytes());
        let mut mask = MAGIC_COOKIE.to_be_bytes().to_vec();
        mask.extend_from_slice(tx);
        let octets = match addr.ip() {
            std::net::IpAddr::V4(ip) => ip.octets().to_vec(),
            std::net::IpAddr::V6(ip) => ip.octets().to_vec(),
        };
        attr.extend(octets.iter().zip(mask).map(|(byte, key)| byte ^ key));
        let mut message = build_binding_request(tx);
        message[..2].copy_from_slice(&BINDING_RESPONSE.to_be_bytes());
        message[2..4].copy_from_slice(&((4 + attr.len()) as u16).to_be_bytes());
        message.extend_from_slice(&ATTR_XOR_MAPPED_ADDRESS.to_be_bytes());
        message.extend_from_slice(&(attr.len() as u16).to_be_bytes());
        message.extend_from_slice(&attr);
        message
    }

    #[test]
    fn test_stun_response_ipv4_ipv6_and_invalid_framing() {
        let tx = [11; 12];
        for address in ["192.0.2.42:54321", "[2001:db8::42]:54321"] {
            let addr = address.parse().unwrap();
            let response = response_for(addr, &tx);
            assert_eq!(parse_binding_response(&response, &tx).unwrap(), addr);
            assert!(parse_binding_response(&response, &[12; 12]).is_err());
            for offset in [0, 2, 4, 8, 25] {
                let mut bad = response.clone();
                bad[offset] ^= 0x80;
                assert!(parse_binding_response(&bad, &tx).is_err(), "offset {offset}");
            }
            assert!(parse_binding_response(&response[..response.len() - 1], &tx).is_err());
            let mut error = response.clone();
            error[..2].copy_from_slice(&BINDING_ERROR_RESPONSE.to_be_bytes());
            assert!(parse_binding_response(&error, &tx).is_err());
        }
    }

    #[tokio::test]
    async fn test_stun_local_ipv4_and_ipv6_server() {
        for bind in ["127.0.0.1:0", "[::1]:0"] {
            let server = UdpSocket::bind(bind).await.unwrap();
            let addr = server.local_addr().unwrap();
            let responder = tokio::spawn(async move {
                let mut bytes = [0; 64];
                let (n, peer) = server.recv_from(&mut bytes).await.unwrap();
                assert_eq!(n, 20);
                let tx: [u8; 12] = bytes[8..20].try_into().unwrap();
                server.send_to(&response_for(peer, &tx), peer).await.unwrap();
            });
            let binding = StunClient::with_timeout(std::time::Duration::from_secs(1))
                .query(&addr.to_string()).await.unwrap();
            assert_eq!(binding.reflexive_addr, binding.local_addr);
            assert!(!binding.local_addr.ip().is_unspecified());
            responder.await.unwrap();
        }
    }


    #[tokio::test]
    async fn test_nat_detection_does_not_claim_cone_filtering_from_two_bindings() {
        for advertised in [None, Some("192.0.2.25:34567".parse::<SocketAddr>().unwrap())] {
            let mut servers = Vec::new();
            let mut tasks = Vec::new();
            for _ in 0..2 {
                let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
                servers.push(socket.local_addr().unwrap().to_string());
                tasks.push(tokio::spawn(async move {
                    let mut bytes = [0; 64];
                    let (_, peer) = socket.recv_from(&mut bytes).await.unwrap();
                    let tx: [u8; 12] = bytes[8..20].try_into().unwrap();
                    socket.send_to(&response_for(advertised.unwrap_or(peer), &tx), peer).await.unwrap();
                }));
            }
            let actual = StunClient::with_timeout(std::time::Duration::from_secs(1))
                .detect_nat_type(&servers[0], &servers[1]).await;
            assert_eq!(actual, if advertised.is_some() { NatType::Unknown } else { NatType::Open });
            for task in tasks { task.await.unwrap(); }
        }
    }

}
