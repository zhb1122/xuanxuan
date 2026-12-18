# XuanXuan

Self-hosted remote desktop client with a UDP hole-punching rendezvous server. Deploy the coordinator on any Linux machine with a public IP, and connect peers directly over end-to-end encrypted QUIC + TLS 1.3.

## Deploy the rendezvous server

As root, from the repository directory:

```bash
sudo bash server/install.sh --host <public-ip-or-domain>
```

Default ports: `21118/tcp` (HTTPS) and `3478/udp` (STUN); use `--port` and `--stun-port` to change them. The client configuration is written to `/etc/ddremote-server/client.json`.

## Build the client

Requires Rust 1.89+, a C/C++ toolchain and Python 3.9+:

```bash
cargo build --release --workspace
```

Binaries in `target/release/`: `rc-gui`, `rc-host`, `rc-viewer`, `rc-daemon`.

## Configure the client

Copy `/etc/ddremote-server/client.json` to:

| OS | Config path |
|---|---|
| macOS / Linux | `~/.remotecraft/cloud.json` |
| Windows | `%USERPROFILE%\.remotecraft\cloud.json` |

Or paste the config string in the client's Settings.

## License

[GNU Affero General Public License v3.0](LICENSE)
