//! Minimal RFC 6455 WebSocket client over an existing TLS stream — no external dependency.
//!
//! Purpose-built for the relay byte-pipe multiplexed onto the coordinator's main HTTPS
//! port: the same `sid\n tok\n` authentication and pairing run over `/relay-ws`, so the
//! encrypted relay fallback works through firewalls/security groups that only allow the
//! primary port. Only what the relay needs: the HTTP Upgrade handshake and binary frame
//! encode/decode with ping/pong keepalive.

use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{ready, Context, Poll};

use base64::Engine as _;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// xorshift64 seed; the WebSocket mask defeats intermediary caching only — it does not
/// need cryptographic strength.
static MASK_COUNTER: AtomicU64 = AtomicU64::new(0x2545_F491_4F6C_DD1D);

fn next_mask() -> [u8; 4] {
    let mut x = MASK_COUNTER.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed)
        ^ std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| (d.subsec_nanos() as u64) ^ ((d.as_secs() as u64) << 32))
            .unwrap_or(0xA5A5_A5A5_A5A5_A5A5);
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    (x as u32).to_be_bytes()
}

/// Hard cap for a single inbound frame: the relay pumps 256 KiB chunks, the coordinator
/// accepts at most 512 KiB per message — anything larger is garbage from a broken peer.
const MAX_FRAME: usize = 8 * 1024 * 1024;

fn encode_frame(opcode: u8, payload: &[u8], mask: &[u8; 4]) -> Vec<u8> {
    let mut v = Vec::with_capacity(payload.len() + 14);
    v.push(0x80 | opcode);
    let mask_bit = 0x80u8;
    match payload.len() {
        n if n < 126 => v.push(mask_bit | n as u8),
        n if n <= 0xFFFF => {
            v.push(mask_bit | 126);
            v.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            v.push(mask_bit | 127);
            v.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    v.extend_from_slice(mask);
    for (i, b) in payload.iter().enumerate() {
        v.push(b ^ mask[i & 3]);
    }
    v
}

fn poll_write_all<S: AsyncWrite + Unpin>(
    inner: &mut S,
    cx: &mut Context<'_>,
    data: &mut Vec<u8>,
) -> Poll<std::io::Result<()>> {
    while !data.is_empty() {
        match Pin::new(&mut *inner).poll_write(cx, data) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(Ok(0)) => {
                return Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "relay-ws underlying stream closed",
                )))
            }
            Poll::Ready(Ok(n)) => {
                data.drain(..n);
            }
            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
        }
    }
    Poll::Ready(Ok(()))
}

/// Byte-pipe view of an established WebSocket: `poll_read` yields application payload
/// bytes, `poll_write` frames them as binary messages. Frame boundaries are irrelevant
/// to the relay protocol, which is a plain octet stream.
pub struct WsRelay<S> {
    inner: S,
    app_buf: Vec<u8>,
    raw_buf: Vec<u8>,
    pong_pending: Vec<u8>,
    write_frame: Vec<u8>,
    write_len: usize,
    peer_closed: bool,
}

impl<S> WsRelay<S> {
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            app_buf: Vec::new(),
            raw_buf: Vec::new(),
            pong_pending: Vec::new(),
            write_frame: Vec::new(),
            write_len: 0,
            peer_closed: false,
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> WsRelay<S> {
    /// Parse every complete frame currently buffered. Binary payloads land in
    /// `app_buf`, pings queue an encoded pong, close frames flip `peer_closed`.
    fn drain_frames(&mut self) {
        loop {
            if self.raw_buf.len() < 2 {
                return;
            }
            let opcode = self.raw_buf[0] & 0x0F;
            let masked = self.raw_buf[1] & 0x80 != 0;
            let len7 = self.raw_buf[1] & 0x7F;
            let mut idx = 2usize;
            let payload_len = match len7 {
                126 => {
                    if self.raw_buf.len() < idx + 2 {
                        return;
                    }
                    let n = u16::from_be_bytes([self.raw_buf[2], self.raw_buf[3]]) as usize;
                    idx += 2;
                    n
                }
                127 => {
                    if self.raw_buf.len() < idx + 8 {
                        return;
                    }
                    let n = u64::from_be_bytes(self.raw_buf[2..10].try_into().unwrap()) as usize;
                    idx += 8;
                    n
                }
                n => n as usize,
            };
            if payload_len > MAX_FRAME {
                self.peer_closed = true;
                return;
            }
            let mask_len = if masked { 4 } else { 0 };
            if self.raw_buf.len() < idx + mask_len + payload_len {
                return;
            }
            let frame_end = idx + mask_len + payload_len;
            let payload: Vec<u8> = if masked {
                let key = [
                    self.raw_buf[idx],
                    self.raw_buf[idx + 1],
                    self.raw_buf[idx + 2],
                    self.raw_buf[idx + 3],
                ];
                self.raw_buf[idx + 4..frame_end]
                    .iter()
                    .enumerate()
                    .map(|(i, b)| b ^ key[i & 3])
                    .collect()
            } else {
                self.raw_buf[idx..frame_end].to_vec()
            };
            self.raw_buf.drain(..frame_end);
            match opcode {
                0x0 | 0x2 => self.app_buf.extend_from_slice(&payload),
                0x8 => self.peer_closed = true,
                0x9 => self
                    .pong_pending
                    .extend_from_slice(&encode_frame(0xA, &payload, &next_mask())),
                _ => {}
            }
            if self.peer_closed {
                return;
            }
        }
    }
}

/// Perform the HTTP Upgrade handshake over an already-established TLS stream and return
/// the ready WebSocket byte-pipe. `path_and_query` must carry the relay credentials.
pub async fn client_handshake<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    host_header: &str,
    path_and_query: &str,
) -> Result<WsRelay<S>, String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    // RFC 6455: the Sec-WebSocket-Key must be a base64-encoded 16-byte nonce — shorter
    // values are rejected by strict servers (aiohttp answers 400).
    let mut nonce = [0u8; 16];
    for (i, chunk) in nonce.chunks_mut(4).enumerate() {
        let mask = next_mask();
        let seed = mask.iter().zip([(i * 31) as u8, 0xA7, 0x3C, 0xE1]).map(|(a, b)| a ^ b);
        for (dst, s) in chunk.iter_mut().zip(seed) {
            *dst = s;
        }
    }
    let key = base64::engine::general_purpose::STANDARD.encode(nonce);
    let request = format!(
        "GET {path_and_query} HTTP/1.1\r\n\
         Host: {host_header}\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Key: {key}\r\n\
         Sec-WebSocket-Version: 13\r\n\r\n"
    );
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|e| format!("relay-ws 握手发送失败：{e}"))?;
    stream
        .flush()
        .await
        .map_err(|e| format!("relay-ws 握手刷新失败：{e}"))?;
    let mut response = Vec::with_capacity(512);
    let mut byte = [0u8; 1];
    while !response.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = tokio::time::timeout(std::time::Duration::from_secs(4), stream.read(&mut byte))
            .await
            .map_err(|_| "relay-ws 握手超时".to_string())?
            .map_err(|e| format!("relay-ws 握手读取失败：{e}"))?;
        if n == 0 {
            return Err("relay-ws 握手被对端关闭".to_string());
        }
        response.push(byte[0]);
        if response.len() > 8192 {
            return Err("relay-ws 握手响应异常".to_string());
        }
    }
    let head = String::from_utf8_lossy(&response);
    let status_line = head.lines().next().unwrap_or("");
    if !status_line.contains(" 101") {
        return Err(format!("relay-ws 握手被拒绝：{status_line}"));
    }
    Ok(WsRelay::new(stream))
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncRead for WsRelay<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        loop {
            let this = &mut *self;
            // Dispatch a queued pong BEFORE waiting on more reads. The heartbeat peer
            // (aiohttp) closes the connection after a single unanswered ping interval;
            // an idle session (static screen, still mouse) otherwise never calls
            // poll_write, so the pong would sit here until the connection is dead.
            // poll_write_all registers the write waker when the TLS sink is full, so a
            // Pending return here still gets re-polled once writable.
            if !this.pong_pending.is_empty() {
                match poll_write_all(&mut this.inner, cx, &mut this.pong_pending) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                    Poll::Ready(Ok(())) => {}
                }
            }
            if !this.app_buf.is_empty() {
                let n = buf.remaining().min(this.app_buf.len());
                buf.put_slice(&this.app_buf[..n]);
                this.app_buf.drain(..n);
                return Poll::Ready(Ok(()));
            }
            if this.peer_closed {
                return Poll::Ready(Ok(()));
            }
            if buf.remaining() == 0 {
                return Poll::Ready(Ok(()));
            }
            let mut tmp = vec![0u8; 16 * 1024];
            let mut tmp_buf = ReadBuf::new(&mut tmp);
            match Pin::new(&mut this.inner).poll_read(cx, &mut tmp_buf) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(())) => {
                    let n = tmp_buf.filled().len();
                    if n == 0 {
                        this.peer_closed = true;
                        continue;
                    }
                    this.raw_buf.extend_from_slice(&tmp[..n]);
                    this.drain_frames();
                }
            }
        }
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for WsRelay<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let this = &mut *self;
        // Keepalive answers jump ahead of queued application data; the queue preserves
        // ordering, and the heartbeat interval is far longer than any interleave.
        if !this.pong_pending.is_empty() {
            match poll_write_all(&mut this.inner, cx, &mut this.pong_pending) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(())) => {}
            }
        }
        if this.write_frame.is_empty() {
            if buf.is_empty() {
                return Poll::Ready(Ok(0));
            }
            this.write_frame = encode_frame(0x2, buf, &next_mask());
            this.write_len = buf.len();
        }
        match poll_write_all(&mut this.inner, cx, &mut this.write_frame) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Err(e)) => Poll::Ready(Err(e)),
            Poll::Ready(Ok(())) => {
                this.write_frame.clear();
                Poll::Ready(Ok(this.write_len))
            }
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        let this = &mut *self;
        if !this.pong_pending.is_empty() {
            ready!(poll_write_all(&mut this.inner, cx, &mut this.pong_pending))?;
        }
        Pin::new(&mut this.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = &mut *self;
        if !this.write_frame.is_empty() {
            match poll_write_all(&mut this.inner, cx, &mut this.write_frame) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(())) => this.write_frame.clear(),
            }
        }
        if !this.peer_closed {
            let mut pending = encode_frame(0x8, b"", &next_mask());
            match poll_write_all(&mut this.inner, cx, &mut pending) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(())) => {}
            }
            this.peer_closed = true;
        }
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_short_medium_and_long_frames() {
        let mask = [0x11, 0x22, 0x33, 0x44];
        let short = encode_frame(0x2, b"hi", &mask);
        assert_eq!(short[0], 0x82);
        assert_eq!(short[1], 0x80 | 2);
        assert_eq!(short.len(), 2 + 4 + 2);
        assert_eq!(short[6] ^ 0x11, b'h');

        let medium = encode_frame(0x2, &[0xAA; 300], &mask);
        assert_eq!(medium[1], 0x80 | 126);
        assert_eq!(u16::from_be_bytes([medium[2], medium[3]]) as usize, 300);

        let long = encode_frame(0x2, &[0xBB; 70_000], &mask);
        assert_eq!(long[1], 0x80 | 127);
        assert_eq!(
            u64::from_be_bytes(long[2..10].try_into().unwrap()) as usize,
            70_000
        );
    }

    #[tokio::test]
    async fn parses_fragmented_and_control_frames() {
        let mask = [1u8, 2, 3, 4];
        let mut stream = WsRelay::new(tokio::io:: duplex(4096).0);
        // Binary message split across two chunks of raw network data.
        let f1 = encode_frame(0x2, b"hello", &mask);
        let cut = 3;
        stream.raw_buf.extend_from_slice(&f1[..cut]);
        stream.drain_frames();
        assert!(stream.app_buf.is_empty());
        stream.raw_buf.extend_from_slice(&f1[cut..]);
        // Interleave a ping between two binary messages.
        let ping = encode_frame(0x9, b"pi", &mask);
        let f2 = encode_frame(0x2, b"world", &mask);
        stream.raw_buf.extend_from_slice(&ping);
        stream.raw_buf.extend_from_slice(&f2);
        stream.drain_frames();
        assert_eq!(stream.app_buf, b"helloworld");
        // Pong queued with payload echoed.
        assert!(!stream.pong_pending.is_empty());
        assert!(stream.pong_pending[0] & 0x0F == 0xA);
    }

    #[tokio::test]
    async fn close_frame_signals_eof() {
        let mask = [9u8; 4];
        let mut stream = WsRelay::new(tokio::io::duplex(64).0);
        stream.raw_buf.extend_from_slice(&encode_frame(0x8, b"", &mask));
        stream.drain_frames();
        assert!(stream.peer_closed);
    }
}
