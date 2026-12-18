use remotecraft_nat::udp_p2p::bind_and_gather_udp_p2p_dual;

#[tokio::main]
async fn main() {
    let servers = ["stun.miwifi.com:3478", "stun.qq.com:3478", "stun.cloudflare.com:3478"];
    match bind_and_gather_udp_p2p_dual(&servers).await {
        Ok((_socks, cands, _tok)) => {
            println!("candidates ({}):", cands.len());
            for c in cands { println!("  {c}"); }
        }
        Err(e) => println!("ERR: {e}"),
    }
}
