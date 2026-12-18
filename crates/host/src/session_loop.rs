//! Baseline screen-sharing stream loop over an established QUIC/TLS channel.

use crate::capture::{displays, main_display_id, screen_size, Capturer};
use crate::encoder_basic::{clamp_even_dimensions, BasicH264Encoder};
use crate::input::{default_input_backend, GestureInjector};
use remotecraft_core::{
    clipboard, read_frame, write_frame, Hello, Message, VideoCodec, VideoConfig, VideoFrame,
    DISPLAY_CAPABILITY,
};
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncWrite};

pub struct ShareParams {
    pub host_name: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
    pub synthetic: bool,
}

pub async fn serve_stream<S>(stream: S, params: ShareParams) -> anyhow::Result<()>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut reader, mut writer) = tokio::io::split(stream);
    let disp_list = displays().unwrap_or_default();
    let mut display_id = main_display_id();
    let (raw_w, raw_h) = if params.width > 0 && params.height > 0 {
        (params.width, params.height)
    } else {
        screen_size()
    };
    let (mut enc_w, mut enc_h) = clamp_even_dimensions(raw_w, raw_h);
    let fps = params.fps.clamp(1, 30);
    let bitrate = if params.bitrate > 0 {
        params.bitrate
    } else {
        2_500_000
    };

    let hello = Message::Hello(Hello {
        version: 1,
        host_name: params.host_name.clone(),
        screen_width: enc_w,
        screen_height: enc_h,
        capabilities: vec![DISPLAY_CAPABILITY.into(), clipboard::CAPABILITY.into()],
        displays: disp_list,
        selected_display: display_id,
    });
    write_frame(&mut writer, &hello).await?;

    let vcfg = Message::VideoConfig(VideoConfig {
        width: enc_w,
        height: enc_h,
        fps,
        codec: VideoCodec::H264,
        sps: Vec::new(),
        pps: Vec::new(),
        bitrate,
        display_epoch: 0,
    });
    write_frame(&mut writer, &vcfg).await?;

    let (msg_tx, mut msg_rx) = tokio::sync::mpsc::channel::<Message>(64);
    let write_task = tokio::spawn(async move {
        while let Some(msg) = msg_rx.recv().await {
            if write_frame(&mut writer, &msg).await.is_err() {
                break;
            }
        }
    });

    let (switch_tx, mut switch_rx) = tokio::sync::mpsc::unbounded_channel::<u32>();
    let pong_tx = msg_tx.clone();
    let read_task = tokio::spawn(async move {
        let backend = default_input_backend();
        let mut gestures = GestureInjector::new();
        let mut clip_sync = clipboard::ClipboardSync::general().ok();
        while let Ok(msg) = read_frame(&mut reader).await {
            match msg {
                Message::Input(ev) => {
                    backend.inject_on_display(&ev, enc_w, enc_h, display_id);
                }
                Message::Gesture(g) => {
                    backend.inject_gesture(&mut gestures, &g);
                }
                Message::ClipboardUpdate(cb) => {
                    if let Some(ref mut cs) = clip_sync {
                        let _ = cs.apply(&cb);
                    }
                }
                Message::SwitchDisplay { display_id: next } => {
                    let _ = switch_tx.send(next);
                }
                Message::Ping { nonce } => {
                    let _ = pong_tx.send(Message::Pong { nonce }).await;
                }
                Message::Bye => break,
                _ => {}
            }
        }
    });

    let synthetic = params.synthetic;
    let cap_tx = msg_tx;
    let capture_handle = tokio::task::spawn_blocking(move || {
        let mut capturer = Capturer::with_display(raw_w, raw_h, synthetic, display_id);
        let mut encoder = match BasicH264Encoder::new(enc_w, enc_h, fps, bitrate) {
            Ok(e) => e,
            Err(err) => {
                tracing::error!("{err}");
                return;
            }
        };
        let frame_interval = Duration::from_millis((1000 / u64::from(fps)).max(16));
        let start = Instant::now();
        let mut epoch = 0u64;

        loop {
            let tick_start = Instant::now();
            while let Ok(next_disp) = switch_rx.try_recv() {
                display_id = next_disp;
                capturer = Capturer::with_display(0, 0, synthetic, display_id);
                let (nw, nh) = screen_size();
                let (ew, eh) = clamp_even_dimensions(nw, nh);
                if let Ok(new_enc) = BasicH264Encoder::new(ew, eh, fps, bitrate) {
                    enc_w = ew;
                    enc_h = eh;
                    encoder = new_enc;
                    encoder.force_intra_frame();
                    epoch = epoch.wrapping_add(1);
                    let _ = cap_tx.blocking_send(Message::DisplayChanged {
                        display_id,
                        width: enc_w,
                        height: enc_h,
                        epoch,
                    });
                }
            }

            if let Ok(rgb) = capturer.capture() {
                let (cw, ch) = capturer_dimensions(&rgb, raw_w, raw_h);
                if let Ok((data, is_keyframe)) = encoder.encode_rgb(&rgb, cw, ch) {
                    let vf = Message::VideoFrame(VideoFrame {
                        data,
                        pts: start.elapsed().as_millis() as i64,
                        is_keyframe,
                        width: enc_w,
                        height: enc_h,
                        display_epoch: epoch,
                    });
                    if cap_tx.blocking_send(vf).is_err() {
                        break;
                    }
                }
            }

            let spent = tick_start.elapsed();
            if spent < frame_interval {
                std::thread::sleep(frame_interval - spent);
            }
        }
    });

    let _ = read_task.await;
    capture_handle.abort();
    write_task.abort();
    Ok(())
}

fn capturer_dimensions(rgb: &[u8], fallback_w: u32, fallback_h: u32) -> (u32, u32) {
    let expected = (fallback_w as usize) * (fallback_h as usize) * 3;
    if expected > 0 && rgb.len() == expected {
        return (fallback_w, fallback_h);
    }
    let (sw, sh) = screen_size();
    if (sw as usize) * (sh as usize) * 3 == rgb.len() {
        return (sw, sh);
    }
    (fallback_w.max(2), fallback_h.max(2))
}
