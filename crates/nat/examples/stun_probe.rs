//! STUN probe example — query public STUN servers to discover NAT type.

use remotecraft_nat::StunClient;

#[tokio::main]
async fn main() {
    let client = StunClient::new();
    let server1 = "stun.l.google.com:19302";
    let server2 = "stun1.l.google.com:19302";

    println!("Querying STUN server 1: {server1}");
    match client.query(server1).await {
        Ok(binding) => {
            println!("  Reflexive address: {}", binding.reflexive_addr);
            println!("  Local address:     {}", binding.local_addr);
        }
        Err(e) => {
            println!("  Query failed: {e}");
            println!("  (likely no network or firewall blocking UDP)");
            return;
        }
    }

    println!("\nDetecting NAT type...");
    let nat_type = client.detect_nat_type(server1, server2).await;
    println!("  NAT type: {nat_type:?}");
    println!("  {}", nat_type.description());
    println!("  P2P possible: {}", nat_type.is_p2p_possible());
    println!("  Needs relay:  {}", nat_type.needs_relay());
}
