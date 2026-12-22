//! Baseline screen-sharing stream loop over an established QUIC/TLS channel.

use crate::capture::{displays, main_display_id, screen_size, Capturer};
use crate::encoder_basic::{clamp_even_dimensions, BasicH264Encoder};
use crate::input::{default_input_backend, GestureInjector};
use remotecraft_core::{
    clipboard, read_frame, write_frame, Hello, Message, VideoCodec, VideoConfig, VideoFrame,
    DISPLAY_CAPABILITY, FILE_TRANSFER_CAPABILITY, UNICODE_INPUT_CAPABILITY,
};
use std::collections::HashMap;
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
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

struct FileSink {
    file: std::fs::File,
    part_path: PathBuf,
    final_path: PathBuf,
    written: u64,
    size: u64,
}

fn sanitize_file_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect();
    let trimmed = cleaned.trim().trim_end_matches(['.', ' ']);
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "file.bin".to_string()
    } else {
        trimmed.chars().take(180).collect()
    }
}

fn receive_dir() -> PathBuf {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let base = if home.join("Downloads").is_dir() {
        home.join("Downloads")
    } else {
        home
    };
    base.join("璇璇接收")
}

fn unique_path(dir: &PathBuf, name: &str) -> PathBuf {
    let candidate = dir.join(name);
    let part = |p: &PathBuf| PathBuf::from(format!("{}.part", p.to_string_lossy()));
    if !candidate.exists() && !part(&candidate).exists() {
        return candidate;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    for n in 1..10000 {
        let c = dir.join(format!("{stem} ({n}){ext}"));
        if !c.exists() && !part(&c).exists() {
            return c;
        }
    }
    dir.join(format!("{stem}-{}{ext}", std::process::id()))
}

fn handle_file_message(
    msg: Message,
    sinks: &mut HashMap<u32, FileSink>,
    msg_tx: &tokio::sync::mpsc::Sender<Message>,
) {
    use Message::*;
    match msg {
        FileBegin { id, name, size } => {
            let dir = receive_dir();
            if let Err(e) = std::fs::create_dir_all(&dir) {
                let _ = msg_tx.try_send(FileReceived {
                    id,
                    ok: false,
                    message: format!("无法创建接收目录：{e}"),
                });
                return;
            }
            let safe = sanitize_file_name(&name);
            let final_path = unique_path(&dir, &safe);
            let part_path = PathBuf::from(format!("{}.part", final_path.to_string_lossy()));
            match std::fs::File::create(&part_path) {
                Ok(file) => {
                    tracing::info!("receiving file {name} -> {}", final_path.display());
                    sinks.insert(
                        id,
                        FileSink {
                            file,
                            part_path,
                            final_path,
                            written: 0,
                            size,
                        },
                    );
                }
                Err(e) => {
                    let _ = msg_tx.try_send(FileReceived {
                        id,
                        ok: false,
                        message: format!("无法创建文件：{e}"),
                    });
                }
            }
        }
        FileChunk { id, data } => {
            let mut failed = None;
            if let Some(sink) = sinks.get_mut(&id) {
                if sink.written.saturating_add(data.len() as u64) > sink.size.saturating_add(64 * 1024 * 1024) {
                    failed = Some("文件超过声明大小".to_string());
                } else if let Err(e) = sink.file.write_all(&data) {
                    failed = Some(format!("写入文件失败：{e}"));
                } else {
                    sink.written += data.len() as u64;
                }
            }
            if let Some(reason) = failed {
                if let Some(sink) = sinks.remove(&id) {
                    let _ = std::fs::remove_file(&sink.part_path);
                }
                let _ = msg_tx.try_send(FileReceived {
                    id,
                    ok: false,
                    message: reason,
                });
            }
        }
        FileEnd { id } => {
            if let Some(sink) = sinks.remove(&id) {
                let mut file = sink.file;
                let _ = file.flush();
                drop(file);
                match std::fs::rename(&sink.part_path, &sink.final_path) {
                    Ok(()) => {
                        let path_text = sink.final_path.to_string_lossy().to_string();
                        tracing::info!("file received: {path_text}");
                        println!("REMOTECRAFT_FILE_RECEIVED {path_text}");
                        let _ = msg_tx.try_send(FileReceived {
                            id,
                            ok: true,
                            message: path_text,
                        });
                    }
                    Err(e) => {
                        let _ = std::fs::remove_file(&sink.part_path);
                        let _ = msg_tx.try_send(FileReceived {
                            id,
                            ok: false,
                            message: format!("保存文件失败：{e}"),
                        });
                    }
                }
            }
        }
        FileCancel { id, .. } => {
            if let Some(sink) = sinks.remove(&id) {
                let _ = std::fs::remove_file(&sink.part_path);
            }
        }
        _ => {}
    }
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
    let fps = params.fps.clamp(1, 60);
    let bitrate = if params.bitrate > 0 {
        params.bitrate
    } else {
        10_000_000
    };

    let hello = Message::Hello(Hello {
        version: 1,
        host_name: params.host_name.clone(),
        screen_width: enc_w,
        screen_height: enc_h,
        capabilities: vec![
            DISPLAY_CAPABILITY.into(),
            clipboard::CAPABILITY.into(),
            FILE_TRANSFER_CAPABILITY.into(),
            UNICODE_INPUT_CAPABILITY.into(),
        ],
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

    // Separate control messages from video so input/pong/clipboard replies never queue behind
    // video frames. Video uses a latest-only watch slot: slow network drops stale unsent frames
    // instead of building a multi-second backlog, and dropped P-frames trigger a forced IDR.
    let (ctrl_tx, mut ctrl_rx) = tokio::sync::mpsc::channel::<Message>(128);
    let (vid_tx, mut vid_rx) = tokio::sync::watch::channel::<Option<(u64, Arc<Message>)>>(None);
    let need_keyframe = Arc::new(AtomicBool::new(true));
    let stop_flag = Arc::new(AtomicBool::new(false));

    let writer_need_key = need_keyframe.clone();
    let write_task = tokio::spawn(async move {
        let mut last_vid_seq = 0u64;
        loop {
            tokio::select! {
                biased;
                m = ctrl_rx.recv() => {
                    match m {
                        Some(msg) => {
                            if write_frame(&mut writer, &msg).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    }
                }
                res = vid_rx.changed() => {
                    if res.is_err() {
                        break;
                    }
                    let item = vid_rx.borrow_and_update().clone();
                    if let Some((seq, msg)) = item {
                        if last_vid_seq != 0 && seq != last_vid_seq.wrapping_add(1) {
                            writer_need_key.store(true, Ordering::Relaxed);
                        }
                        last_vid_seq = seq;
                        if write_frame(&mut writer, msg.as_ref()).await.is_err() {
                            break;
                        }
                    }
                }
            }
        }
    });

    let clip_sync = Arc::new(parking_lot::Mutex::new(
        clipboard::ClipboardSync::general().ok(),
    ));

    let (switch_tx, mut switch_rx) = tokio::sync::mpsc::unbounded_channel::<u32>();
    let pong_tx = ctrl_tx.clone();
    let ack_tx = ctrl_tx.clone();
    let read_clip = clip_sync.clone();
    let read_task = tokio::spawn(async move {
        let backend = default_input_backend();
        let mut gestures = GestureInjector::new();
        let mut file_sinks: HashMap<u32, FileSink> = HashMap::new();
        while let Ok(msg) = read_frame(&mut reader).await {
            match msg {
                Message::Input(ev) => {
                    backend.inject_on_display(&ev, enc_w, enc_h, display_id);
                }
                Message::Text { text } => {
                    backend.inject_text(&text);
                }
                Message::Gesture(g) => {
                    backend.inject_gesture(&mut gestures, &g);
                }
                Message::ClipboardUpdate(cb) => {
                    if let Some(cs) = read_clip.lock().as_mut() {
                        let _ = cs.apply(&cb);
                    }
                }
                m @ (Message::FileBegin { .. }
                | Message::FileChunk { .. }
                | Message::FileEnd { .. }
                | Message::FileCancel { .. }) => {
                    handle_file_message(m, &mut file_sinks, &ack_tx);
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
        for (_, sink) in file_sinks.drain() {
            let _ = std::fs::remove_file(&sink.part_path);
        }
        // The viewer can disappear while modifiers are held; release them so
        // Ctrl/Shift/Alt/Win can never stick down on the shared desktop.
        backend.inject_on_display(&remotecraft_core::InputEvent::modifiers(0), enc_w, enc_h, display_id);
    });

    let synthetic = params.synthetic;
    let cap_clip = clip_sync.clone();
    let cap_ctrl_tx = ctrl_tx;
    let cap_need_key = need_keyframe;
    let cap_stop = stop_flag.clone();
    let capture_handle = tokio::task::spawn_blocking(move || {
        // Capture directly at encoder dimensions: DXGI/GDI scaler does bilinear scaling in
        // BGRA and hands us `(bgra, is_static)` without a second RGB nearest resize.
        let mut capturer = Capturer::with_display(enc_w, enc_h, synthetic, display_id);
        let mut encoder = match BasicH264Encoder::new(enc_w, enc_h, fps, bitrate) {
            Ok(e) => e,
            Err(err) => {
                tracing::error!("{err}");
                return;
            }
        };
        let frame_interval = Duration::from_micros((1_000_000u64 / u64::from(fps.max(1))).max(4000));
        let start = Instant::now();
        let mut epoch = 0u64;
        let mut seq = 1u64;
        let mut last_sent = Instant::now() - Duration::from_secs(3);
        let mut last_clip_poll = Instant::now() - Duration::from_secs(1);

        loop {
            if cap_stop.load(Ordering::Relaxed) {
                break;
            }
            let tick_start = Instant::now();
            while let Ok(next_disp) = switch_rx.try_recv() {
                display_id = next_disp;
                let (nw, nh) = screen_size();
                let (ew, eh) = clamp_even_dimensions(nw, nh);
                if let Ok(new_enc) = BasicH264Encoder::new(ew, eh, fps, bitrate) {
                    enc_w = ew;
                    enc_h = eh;
                    encoder = new_enc;
                    encoder.force_intra_frame();
                    epoch = epoch.wrapping_add(1);
                    capturer = Capturer::with_display(enc_w, enc_h, synthetic, display_id);
                    let _ = cap_ctrl_tx.blocking_send(Message::DisplayChanged {
                        display_id,
                        width: enc_w,
                        height: enc_h,
                        epoch,
                    });
                    last_sent = Instant::now() - Duration::from_secs(3);
                }
            }

            if last_clip_poll.elapsed() >= Duration::from_millis(250) {
                last_clip_poll = Instant::now();
                let update = cap_clip
                    .lock()
                    .as_mut()
                    .and_then(|cs| cs.poll().ok().flatten());
                if let Some(update) = update {
                    if cap_ctrl_tx
                        .blocking_send(Message::ClipboardUpdate(update))
                        .is_err()
                    {
                        break;
                    }
                }
            }

            #[cfg(target_os = "windows")]
            let encoded = match capturer.capture_bgra_scaled(enc_w, enc_h) {
                Ok((bgra, is_static)) => {
                    let want_key = cap_need_key.load(Ordering::Relaxed);
                    // Skip unchanged frames (saves CPU and uplink on idle desktop); send a
                    // refresh at least every 2s, and immediately when a keyframe is needed.
                    if is_static && !want_key && last_sent.elapsed() < Duration::from_secs(2) {
                        None
                    } else {
                        if cap_need_key.swap(false, Ordering::Relaxed) {
                            encoder.force_intra_frame();
                        }
                        encoder
                            .encode_bgra(&bgra, enc_w, enc_h)
                            .ok()
                    }
                }
                Err(err) => {
                    tracing::debug!("capture: {err}");
                    None
                }
            };
            #[cfg(not(target_os = "windows"))]
            let encoded = match capturer.capture() {
                Ok(rgb) => {
                    let (cw, ch) = capturer_dimensions(&rgb, enc_w, enc_h);
                    if cap_need_key.swap(false, Ordering::Relaxed) {
                        encoder.force_intra_frame();
                    }
                    encoder.encode_rgb(&rgb, cw, ch).ok()
                }
                Err(_) => None,
            };

            if let Some((data, is_keyframe)) = encoded {
                let vf = Message::VideoFrame(VideoFrame {
                    data,
                    pts: start.elapsed().as_millis() as i64,
                    is_keyframe,
                    width: enc_w,
                    height: enc_h,
                    display_epoch: epoch,
                });
                if vid_tx.send(Some((seq, Arc::new(vf)))).is_err() {
                    break;
                }
                seq = seq.wrapping_add(1);
                last_sent = Instant::now();
            }

            let spent = tick_start.elapsed();
            if spent < frame_interval {
                std::thread::sleep(frame_interval - spent);
            }
        }
    });

    let _ = read_task.await;
    stop_flag.store(true, Ordering::Relaxed);
    capture_handle.abort();
    write_task.abort();
    Ok(())
}

#[cfg(not(target_os = "windows"))]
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
