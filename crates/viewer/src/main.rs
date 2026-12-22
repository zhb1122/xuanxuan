//! Baseline desktop viewer (`rc-viewer`) for the UDP hole-punching edition.
//!
//! Connects to a nine-digit device ID via the rendezvous server, establishes a direct
//! QUIC + TLS 1.3 stream over punched UDP, decodes baseline H.264 video frames, and
//! presents them in a standard `eframe` window without super-resolution or shader sharpening.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod decoder_basic;
mod keymap_basic;

use clap::Parser;
use decoder_basic::BasicH264Decoder;
use egui::{Color32, ColorImage, CentralPanel, Context, Event, PointerButton, Sense, TextureHandle, TextureOptions};
use keymap_basic::{egui_key_to_vk, fit_aspect_rect, modifiers_mask};
use remotecraft_cloud::rendezvous::{
    default_state_dir, load_settings, normalize_device_code, open_viewer_stream_with_peer,
};
use remotecraft_core::{clipboard, read_frame, write_frame, InputEvent, Message};
use std::io::BufRead;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

static NEXT_FILE_ID: AtomicU32 = AtomicU32::new(1);

fn send_file_to_remote(
    out_tx: &tokio::sync::mpsc::UnboundedSender<Message>,
    status: &Arc<Mutex<String>>,
    path: PathBuf,
) {
    let id = NEXT_FILE_ID.fetch_add(1, Ordering::Relaxed);
    let tx = out_tx.clone();
    let status = status.clone();
    std::thread::spawn(move || {
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "file.bin".into());
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(e) => {
                if let Ok(mut g) = status.lock() {
                    *g = format!("发送失败：{e}");
                }
                return;
            }
        };
        if !meta.is_file() {
            if let Ok(mut g) = status.lock() {
                *g = "仅支持发送单个文件（不支持文件夹）".to_string();
            }
            return;
        }
        let size = meta.len();
        if tx
            .send(Message::FileBegin {
                id,
                name: name.clone(),
                size,
            })
            .is_err()
        {
            return;
        }
        let mut file = match std::fs::File::open(&path) {
            Ok(f) => f,
            Err(e) => {
                let _ = tx.send(Message::FileCancel {
                    id,
                    reason: e.to_string(),
                });
                if let Ok(mut g) = status.lock() {
                    *g = format!("发送失败：{e}");
                }
                return;
            }
        };
        let mut buf = vec![0u8; 64 * 1024];
        let mut sent = 0u64;
        loop {
            match std::io::Read::read(&mut file, &mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx
                        .send(Message::FileChunk {
                            id,
                            data: buf[..n].to_vec(),
                        })
                        .is_err()
                    {
                        return;
                    }
                    sent += n as u64;
                    if let Ok(mut g) = status.lock() {
                        *g = format!(
                            "正在发送 {}（{:.1} / {:.1} MB）",
                            name,
                            sent as f64 / 1_048_576.0,
                            size as f64 / 1_048_576.0
                        );
                    }
                }
                Err(e) => {
                    let _ = tx.send(Message::FileCancel {
                        id,
                        reason: e.to_string(),
                    });
                    if let Ok(mut g) = status.lock() {
                        *g = format!("发送失败：{e}");
                    }
                    return;
                }
            }
        }
        let _ = tx.send(Message::FileEnd { id });
        if let Ok(mut g) = status.lock() {
            *g = format!("已发送 {}（{:.1} MB）", name, size as f64 / 1_048_576.0);
        }
    });
}

#[derive(Parser, Debug)]
#[command(name = "rc-viewer", about = "璇璇 viewer (hole-punching edition)")]
struct Cli {
    #[arg(long)]
    control_stdin: bool,
    #[arg(long, default_value_t = true, action = clap::ArgAction::Set)]
    input: bool,
    #[arg(value_name = "DEVICE_ID")]
    target: String,
}

struct FrameUpdate {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

struct ViewerWindowApp {
    title_done: bool,
    window_title: String,
    allow_input: bool,
    frame_slot: Arc<Mutex<Option<FrameUpdate>>>,
    free_bufs_tx: tokio::sync::mpsc::Sender<Vec<u8>>,
    out_tx: tokio::sync::mpsc::UnboundedSender<Message>,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
    texture: Option<TextureHandle>,
    video_size: (u32, u32),
    last_norm_pos: (f64, f64),
    last_modifiers: u32,
    clipboard: Arc<Mutex<Option<clipboard::ClipboardSync>>>,
    last_clipboard_poll: Instant,
    had_focus: bool,
    transfer_status: Arc<Mutex<String>>,
    /// Set once the host's Hello advertises `unicode-input-v1`; gates `Message::Text`
    /// so legacy hosts (which would reject the unknown variant) never receive it.
    host_text_capable: Arc<AtomicBool>,
    /// When true, paint the remote frame at 1:1 device pixels (centered, cropped) instead
    /// of fitting the window — text stays razor sharp at the cost of a cropped viewport.
    actual_pixels: bool,
}

impl eframe::App for ViewerWindowApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        if !self.title_done {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(self.window_title.clone()));
            self.title_done = true;
        }
        if *self.shutdown_rx.borrow() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        // When the viewer window loses focus, release any held remote modifiers so
        // keys cannot stick on the remote machine.
        let focused_now = ctx.input(|i| i.focused);
        if !focused_now && self.last_modifiers != 0 {
            self.last_modifiers = 0;
            let _ = self.out_tx.send(Message::Input(InputEvent::modifiers(0)));
        }

        // Clipboard sync: only upload local clipboard changes while the viewer window has
        // focus, and rebaseline on focus regain so background clipboard content is never sent.
        let focused = ctx.input(|i| i.focused);
        if focused && !self.had_focus {
            if let Ok(mut guard) = self.clipboard.lock() {
                if let Some(cs) = guard.as_mut() {
                    let _ = cs.rebaseline();
                }
            }
        }
        self.had_focus = focused;
        if focused && self.last_clipboard_poll.elapsed() >= Duration::from_millis(250) {
            self.last_clipboard_poll = Instant::now();
            let update = self
                .clipboard
                .lock()
                .ok()
                .and_then(|mut guard| guard.as_mut().and_then(|cs| cs.poll().ok().flatten()));
            if let Some(update) = update {
                let _ = self.out_tx.send(Message::ClipboardUpdate(update));
            }
        }

        // File transfer: dropping files onto the viewer window sends them to the remote host.
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        for path in dropped {
            send_file_to_remote(&self.out_tx, &self.transfer_status, path);
        }

        let status_text = self
            .transfer_status
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();

        let latest = self.frame_slot.lock().ok().and_then(|mut g| g.take());
        if let Some(f) = latest {
            self.video_size = (f.width, f.height);
            let image = ColorImage::from_rgba_unmultiplied(
                [f.width as usize, f.height as usize],
                &f.rgba,
            );
            match &mut self.texture {
                Some(tex) => tex.set(image, TextureOptions::LINEAR),
                None => {
                    self.texture = Some(ctx.load_texture("remote_screen", image, TextureOptions::LINEAR));
                }
            }
            // Hand the decoded buffer back to the decoder pool for reuse (zero page faults).
            let _ = self.free_bufs_tx.try_send(f.rgba);
        }

        CentralPanel::default()
            .frame(egui::Frame::none().fill(Color32::from_rgb(16, 18, 22)))
            .show(ctx, |ui| {
                let avail = ui.max_rect();
                let resp = ui.allocate_rect(avail, Sense::click_and_drag());
                let target_rect = if self.actual_pixels {
                    // 1:1 device pixels: keep every encoded pixel mapped 1:1 to the screen so
                    // scaled-down text stays crisp; the viewport is cropped when the frame is
                    // larger than the window.
                    egui::Rect::from_center_size(
                        avail.center(),
                        egui::vec2(self.video_size.0 as f32, self.video_size.1 as f32),
                    )
                } else {
                    fit_aspect_rect(avail, self.video_size.0, self.video_size.1)
                };

                // Zoom toggle chip, top-right of the window.
                let chip_label = if self.actual_pixels { "100% · 点击适配窗口" } else { "适配 · 点击原始尺寸" };
                let chip_font = egui::FontId::proportional(12.0);
                let chip_size = ui.painter().layout_no_wrap(chip_label.to_string(), chip_font.clone(), Color32::WHITE);
                let chip_rect = egui::Rect::from_min_size(
                    egui::pos2(avail.right() - chip_size.size().x - 18.0, avail.top() + 8.0),
                    chip_size.size() + egui::vec2(14.0, 8.0),
                );
                let chip_resp = ui.interact(chip_rect, egui::Id::new("rc_zoom_chip"), Sense::click());
                if chip_resp.clicked() {
                    self.actual_pixels = !self.actual_pixels;
                }
                ui.painter().rect_filled(
                    chip_rect,
                    6.0,
                    Color32::from_rgba_unmultiplied(20, 22, 28, if chip_resp.hovered() { 230 } else { 190 }),
                );
                ui.painter().text(
                    chip_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    chip_label,
                    chip_font,
                    Color32::from_gray(225),
                );

                if let Some(ref tex) = self.texture {
                    ui.painter().image(
                        tex.id(),
                        target_rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        Color32::WHITE,
                    );
                } else {
                    ui.painter().text(
                        avail.center(),
                        egui::Align2::CENTER_CENTER,
                        "正在等待画面…",
                        egui::FontId::proportional(15.0),
                        Color32::from_gray(180),
                    );
                }

                if !status_text.is_empty() {
                    ui.painter().text(
                        egui::pos2(avail.left() + 12.0, avail.top() + 12.0),
                        egui::Align2::LEFT_TOP,
                        &status_text,
                        egui::FontId::proportional(13.0),
                        Color32::from_rgb(225, 230, 238),
                    );
                }

                if self.allow_input && target_rect.width() > 1.0 && target_rect.height() > 1.0 {
                    self.forward_ui_events(ctx, &resp, target_rect);
                }
            });

        // Fallback UI tick for input forwarding (125Hz) when the remote screen is idle;
        // active frames trigger request_repaint() immediately on arrival from the network task.
        ctx.request_repaint_after(Duration::from_millis(8));
    }
}

impl ViewerWindowApp {
    /// egui-winit converts Ctrl+C/X/V — plus Ctrl+Insert / Shift+Insert / Shift+Delete
    /// and the dedicated Copy/Cut/Paste keys — into `Event::Copy/Cut/Paste` and NEVER
    /// emits the underlying `Event::Key`. Re-emit the combo here, keyed on the current
    /// modifier snapshot, so copy/cut/paste shortcuts actually reach the remote machine.
    fn send_remote_combo(&self, vk: u16, mods: u32) {
        if std::env::var_os("RC_INPUT_DEBUG").is_some() {
            eprintln!("RC_INPUT_DEBUG combo vk={vk:#06x} mods={mods:#04x}");
        }
        let _ = self
            .out_tx
            .send(Message::Input(InputEvent::key_with_modifiers(vk, true, mods)));
        let _ = self
            .out_tx
            .send(Message::Input(InputEvent::key_with_modifiers(vk, false, mods)));
    }

    fn forward_ui_events(&mut self, ctx: &Context, _resp: &egui::Response, rect: egui::Rect) {
        let vw = self.video_size.0.max(1) as f64;
        let mods_now = ctx.input(|i| modifiers_mask(i.modifiers));
        if mods_now != self.last_modifiers {
            self.last_modifiers = mods_now;
            let _ = self
                .out_tx
                .send(Message::Input(InputEvent::modifiers(mods_now)));
        }
        let vh = self.video_size.1.max(1) as f64;
        ctx.input(|i| {
            if let Some(pos) = i.pointer.latest_pos() {
                if rect.contains(pos) {
                    let nx = ((pos.x - rect.min.x) / rect.width()).clamp(0.0, 1.0) as f64;
                    let ny = ((pos.y - rect.min.y) / rect.height()).clamp(0.0, 1.0) as f64;
                    if (nx - self.last_norm_pos.0).abs() > 0.0005
                        || (ny - self.last_norm_pos.1).abs() > 0.0005
                    {
                        self.last_norm_pos = (nx, ny);
                        let _ = self
                            .out_tx
                            .send(Message::Input(InputEvent::mouse_move(nx * vw, ny * vh)));
                    }
                }
            }

            let (cx, cy) = self.last_norm_pos;
            // Snapshot of currently-held modifiers, captured alongside the event batch:
            // copy/cut/paste events carry no modifier field of their own.
            let mods = modifiers_mask(i.modifiers);
            let host_text_capable = self.host_text_capable.load(Ordering::Relaxed);
            for ev in &i.events {
                match ev {
                    // egui-winit swallows these before they ever become Event::Key.
                    Event::Copy => self.send_remote_combo(0x08, mods), // C
                    Event::Cut => self.send_remote_combo(0x07, mods),  // X
                    Event::Paste(_) => self.send_remote_combo(0x09, mods), // V
                    Event::Text(text) => {
                        // ASCII text rides along with ordinary Key events; only forward
                        // non-ASCII (IME composition results, emoji) as unicode text,
                        // and only to hosts that advertised support for it.
                        if host_text_capable && text.chars().any(|c| !c.is_ascii()) {
                            if std::env::var_os("RC_INPUT_DEBUG").is_some() {
                                eprintln!("RC_INPUT_DEBUG text len={}", text.chars().count());
                            }
                            let _ = self.out_tx.send(Message::Text { text: text.clone() });
                        }
                    }
                    Event::PointerButton {
                        button,
                        pressed,
                        pos,
                        ..
                    } if rect.contains(*pos) => {
                        let btn = match button {
                            PointerButton::Primary => 0,
                            PointerButton::Secondary => 1,
                            PointerButton::Middle => 2,
                            _ => continue,
                        };
                        let nx = ((pos.x - rect.min.x) / rect.width()).clamp(0.0, 1.0) as f64;
                        let ny = ((pos.y - rect.min.y) / rect.height()).clamp(0.0, 1.0) as f64;
                        self.last_norm_pos = (nx, ny);
                        if std::env::var_os("RC_INPUT_DEBUG").is_some() {
                            eprintln!(
                                "RC_INPUT_DEBUG mouse btn={btn} pressed={pressed} at=({nx:.3},{ny:.3})"
                            );
                        }
                        let _ = self.out_tx.send(Message::Input(InputEvent::mouse(
                            btn,
                            *pressed,
                            nx * vw,
                            ny * vh,
                        )));
                    }
                    Event::MouseWheel { delta, .. } => {
                        if delta.x.abs() > 0.01 || delta.y.abs() > 0.01 {
                            let _ = self.out_tx.send(Message::Input(InputEvent::scroll(
                                delta.y as f64,
                                delta.x as f64,
                                cy,
                            )));
                        }
                    }
                    Event::Key {
                        key,
                        pressed,
                        repeat: false,
                        modifiers,
                        ..
                    } => {
                        if let Some(vk) = egui_key_to_vk(*key) {
                            if std::env::var_os("RC_INPUT_DEBUG").is_some() {
                                eprintln!(
                                    "RC_INPUT_DEBUG key vk={vk:#06x} pressed={pressed} mods={:#04x}",
                                    modifiers_mask(*modifiers)
                                );
                            }
                            let _ = self.out_tx.send(Message::Input(
                                InputEvent::key_with_modifiers(
                                    vk,
                                    *pressed,
                                    modifiers_mask(*modifiers),
                                ),
                            ));
                        }
                    }
                    _ => {}
                }
            }
            let _ = cx;
        });
    }
}

fn spawn_stdin_watcher(shutdown_tx: tokio::sync::watch::Sender<bool>) {
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines().map_while(Result::ok) {
            if line.trim() == "disconnect" {
                let _ = shutdown_tx.send(true);
                return;
            }
        }
        let _ = shutdown_tx.send(true);
    });
}

fn main() -> anyhow::Result<()> {
    let _ = tracing_subscriber::fmt()
        .with_env_filter("rc_viewer=info")
        .try_init();
    let cli = Cli::parse();
    let code = normalize_device_code(&cli.target).map_err(anyhow::Error::msg)?;
    let state_dir = default_state_dir();
    let settings = load_settings(&state_dir)
        .map_err(anyhow::Error::msg)?
        .ok_or_else(|| anyhow::anyhow!("尚未配置打洞服务器（cloud.json）"))?;
    let password = std::env::var("RC_ACCESS_PASSWORD").unwrap_or_default();
    if password.trim().is_empty() {
        anyhow::bail!("缺少连接码");
    }

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let (stream, peer, _) = rt
        .block_on(open_viewer_stream_with_peer(&settings, &code, &password))
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    if let Some(addr) = peer {
        println!("REMOTECRAFT_PATH udp-p2p {addr}");
    }
    println!("REMOTECRAFT_EVENT connected");

    // Latest-only decoded frame slot: every received H.264 frame is decoded in order (so the
    // reference chain never breaks -> no smearing), while the UI only ever presents the newest
    // decoded picture. Replaced buffers are recycled straight back to the decoder.
    let frame_slot: Arc<Mutex<Option<FrameUpdate>>> = Arc::new(Mutex::new(None));
    let (free_bufs_tx, free_bufs_rx) = tokio::sync::mpsc::channel::<Vec<u8>>(8);
    // Pre-seed the pool so even the very first frame decodes into preallocated memory.
    let _ = free_bufs_tx.try_send(vec![0u8; 1920 * 1080 * 4]);
    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<Message>();
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let clip_sync = Arc::new(Mutex::new(clipboard::ClipboardSync::general().ok()));
    let host_text_capable = Arc::new(AtomicBool::new(false));
    let transfer_status = Arc::new(Mutex::new(String::new()));

    if cli.control_stdin {
        spawn_stdin_watcher(shutdown_tx.clone());
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(format!("璇璇 · {code}"))
            .with_icon(std::sync::Arc::new(egui::IconData {
                rgba: include_bytes!("../../../assets/icon_128.rgba").to_vec(),
                width: 128,
                height: 128,
            }))
            .with_inner_size([1120.0, 720.0])
            .with_min_inner_size([640.0, 400.0]),
        ..Default::default()
    };
    let title = format!("璇璇 · {code}");
    let app_name = title.clone();
    let app_clip = clip_sync.clone();
    let app_status = transfer_status.clone();
    let app_text_capable = host_text_capable.clone();
    let net_text_capable = host_text_capable.clone();
    let rt_handle = rt.handle().clone();
    let shutdown_tx_after = shutdown_tx.clone();
    let _ = eframe::run_native(
        &app_name,
        options,
        Box::new(move |cc| {
            let egui_ctx = cc.egui_ctx.clone();
            let mut net_shutdown_rx = shutdown_rx.clone();
            let net_shutdown_tx = shutdown_tx.clone();
            let net_clip = app_clip.clone();
            let net_status = app_status.clone();
            let net_slot = frame_slot.clone();
            let net_free_tx = free_bufs_tx.clone();
            let mut net_free_rx = free_bufs_rx;
            rt_handle.spawn(async move {
                let (mut reader, mut writer) = tokio::io::split(stream);
                let writer_task = tokio::spawn(async move {
                    let mut ping_tick = tokio::time::interval(Duration::from_secs(5));
                    let mut nonce = 1u64;
                    loop {
                        tokio::select! {
                            Some(msg) = out_rx.recv() => {
                                if write_frame(&mut writer, &msg).await.is_err() {
                                    break;
                                }
                            }
                            _ = ping_tick.tick() => {
                                nonce = nonce.wrapping_add(1);
                                if write_frame(&mut writer, &Message::Ping { nonce }).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                });

                let mut decoder = match BasicH264Decoder::new() {
                    Ok(d) => d,
                    Err(e) => {
                        eprintln!("{e}");
                        let _ = net_shutdown_tx.send(true);
                        return;
                    }
                };
                let mut first_frame_emitted = false;
                let mut frames_received = 0u64;
                let mut bytes_received = 0u64;
                let mut window_frames = 0u32;
                let mut stats_mark = Instant::now();

                loop {
                    tokio::select! {
                        _ = net_shutdown_rx.changed() => break,
                        res = read_frame(&mut reader) => {
                            let msg = match res {
                                Ok(m) => m,
                                Err(e) => {
                                    if std::env::var_os("RC_NET_DEBUG").is_some() {
                                        eprintln!("RC_NET_DEBUG read_frame error: {e}");
                                    }
                                    break;
                                }
                            };
                            match msg {
                                Message::Hello(h) => {
                                    println!("REMOTECRAFT_CONFIG {} {} 60", h.screen_width, h.screen_height);
                                    net_text_capable.store(
                                        h.capabilities
                                            .iter()
                                            .any(|c| c == remotecraft_core::UNICODE_INPUT_CAPABILITY),
                                        Ordering::Relaxed,
                                    );
                                }
                                Message::VideoConfig(cfg) => {
                                    println!("REMOTECRAFT_CONFIG {} {} {}", cfg.width, cfg.height, cfg.fps);
                                }
                                Message::VideoFrame(vf) => {
                                    bytes_received += vf.data.len() as u64;
                                    let mut buf = net_free_rx.try_recv().unwrap_or_default();
                                    if let Ok(Some((w, h))) = decoder.decode_into_rgba(&vf.data, &mut buf) {
                                        frames_received += 1;
                                        window_frames += 1;
                                        if !first_frame_emitted {
                                            first_frame_emitted = true;
                                            println!("REMOTECRAFT_EVENT first_frame");
                                        }
                                        let update = FrameUpdate { width: w, height: h, rgba: buf };
                                        if let Ok(mut g) = net_slot.lock() {
                                            if let Some(old) = g.replace(update) {
                                                let _ = net_free_tx.try_send(old.rgba);
                                            }
                                        } else {
                                            let _ = net_free_tx.try_send(update.rgba);
                                        }
                                        // Wake the UI right now instead of waiting for a 16ms timer.
                                        egui_ctx.request_repaint();
                                    }
                                    let elapsed = stats_mark.elapsed().as_secs_f64();
                                    if elapsed >= 1.0 {
                                        let fps = window_frames as f64 / elapsed;
                                        println!(
                                            "REMOTECRAFT_STATS {{\"fps\":{fps:.1},\"frames_received\":{frames_received},\"bytes_received\":{bytes_received}}}"
                                        );
                                        window_frames = 0;
                                        stats_mark = Instant::now();
                                    }
                                }
                                Message::Bye => break,
                                Message::ClipboardUpdate(cb) => {
                                    if let Ok(mut guard) = net_clip.lock() {
                                        if let Some(cs) = guard.as_mut() {
                                            let _ = cs.apply(&cb);
                                        }
                                    }
                                }
                                Message::FileReceived { ok, message, .. } => {
                                    if let Ok(mut g) = net_status.lock() {
                                        *g = if ok {
                                            format!("对方已收到：{message}")
                                        } else {
                                            format!("发送失败：{message}")
                                        };
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                writer_task.abort();
                println!("REMOTECRAFT_EVENT disconnected");
                let _ = net_shutdown_tx.send(true);
            });

            Ok(Box::new(ViewerWindowApp {
                title_done: false,
                window_title: title,
                allow_input: cli.input,
                frame_slot,
                free_bufs_tx,
                out_tx,
                shutdown_rx,
                texture: None,
                video_size: (1280, 720),
                last_norm_pos: (0.5, 0.5),
                last_modifiers: 0,
                clipboard: app_clip,
                last_clipboard_poll: Instant::now(),
                had_focus: false,
                transfer_status: app_status,
                host_text_capable: app_text_capable,
                actual_pixels: false,
            }))
        }),
    );
    let _ = shutdown_tx_after.send(true);
    drop(rt);
    Ok(())
}
