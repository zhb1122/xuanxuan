//! NAT traversal: STUN client, candidate gathering and UDP hole punching.
//!
//! - STUN binding requests to discover public reflexive addresses
//! - NAT type detection (Full Cone, Restricted, Port-Restricted, Symmetric)
//! - Simultaneous UDP hole punching between two peers (`udp_p2p`)

pub mod stun;
pub mod ice;
pub mod udp_p2p;

pub use stun::{StunClient, StunBinding, NatType};
pub use ice::{
    IceCandidate, IceAgent, CandidateType, NatPolicy,
    gather_host_candidates, gather_candidates,
    is_lan_or_private_ip, is_physical_lan_ip, is_virtual_tunnel_or_cgnat_ip,
};
