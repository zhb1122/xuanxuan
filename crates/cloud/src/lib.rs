//! Rendezvous client: device registration, sessions and the punched control channel.

/// Nine-digit device rendezvous with end-to-end TLS over a punched UDP path.
pub mod rendezvous;

/// Control channel over a punched UDP path (QUIC), for coordinators without a relay.
pub mod udp_control;

/// GitHub release update checking.
pub mod update;
