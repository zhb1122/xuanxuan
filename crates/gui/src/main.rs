//! 璇璇 GUI — Native workstation shell built with egui/eframe.

#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod app;
mod cloud_panel;
mod device;
mod i18n;
mod launch;
mod icons;
mod service;
mod session;
mod theme;
mod updater;

#[cfg(target_os = "windows")]
fn win32_alert_and_log(state_dir: &std::path::Path, detail: &str) {
    let log_path = state_dir.join("gui-startup.log");
    // The supervisor usually wrote it already; not when it failed before its first attempt.
    let _ = std::fs::create_dir_all(state_dir);
    if !std::fs::read_to_string(&log_path).is_ok_and(|text| text.contains(detail.trim())) {
        let _ = std::fs::write(&log_path, detail);
    }

    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            hwnd: isize,
            text: *const u16,
            caption: *const u16,
            utype: u32,
        ) -> i32;
    }

    let msg = format!(
        "璇璇启动图形界面失败：\n{detail}\n\n诊断日志已保存至：\n{}",
        log_path.display()
    );
    let title = "璇璇";
    let msg_w: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
    let title_w: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = MessageBoxW(0, msg_w.as_ptr(), title_w.as_ptr(), 0x0000_0010);
    }
}

/// Seed `%USERPROFILE%\.remotecraft\cloud.json` from `DDRemote\cloud.json` beside the executable
/// when launching a portable Windows/Linux folder for the first time.
fn seed_portable_cloud_config(state_dir: &std::path::Path) {
    let dst = state_dir.join("cloud.json");
    if dst.exists() {
        return;
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let src = dir.join("cloud.json");
            if src.is_file() {
                let _ = std::fs::create_dir_all(state_dir);
                let _ = std::fs::copy(&src, &dst);
            }
        }
    }
}

fn build_viewport(prefs: &i18n::UiPrefs, brand_title: &str) -> egui::ViewportBuilder {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title(brand_title)
        .with_icon(std::sync::Arc::new(theme::app_window_icon()))
        .with_inner_size(
            prefs
                .window_size
                .map(|[w, h]| [(w as f32).clamp(880.0, 7680.0), (h as f32).clamp(600.0, 4320.0)])
                .unwrap_or([1040.0, 740.0]),
        )
        .with_min_inner_size([880.0, 600.0]);
    if cfg!(target_os = "macos") {
        viewport = viewport
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false)
            .with_titlebar_buttons_shown(true);
    }
    if let Some([x, y]) = prefs.window_pos {
        #[cfg(target_os = "windows")]
        let reachable = launch::windows::position_visible([x, y]);
        #[cfg(not(target_os = "windows"))]
        let reachable = true;
        if reachable && (-100..=16_000).contains(&x) && (-100..=16_000).contains(&y) {
            viewport = viewport.with_position([x as f32, y as f32]);
        }
    }
    viewport
}

#[cfg(target_os = "windows")]
fn configure_windows_renderer(options: &mut eframe::NativeOptions, renderer: &str) {
    options.hardware_acceleration = eframe::HardwareAcceleration::Preferred;
    if renderer == "gl" || renderer == "gl-soft" {
        options.renderer = eframe::Renderer::Glow;
        if renderer == "gl-soft" {
            options.hardware_acceleration = eframe::HardwareAcceleration::Off;
        }
        return;
    }
    options.renderer = eframe::Renderer::Wgpu;
    options.wgpu_options = egui_wgpu::WgpuConfiguration {
        supported_backends: if renderer == "dx12" {
            // Includes the WARP software rasteriser on machines without a GPU.
            wgpu::Backends::DX12
        } else {
            wgpu::Backends::DX12 | wgpu::Backends::VULKAN | wgpu::Backends::GL
        },
        power_preference: wgpu::PowerPreference::LowPower,
        device_descriptor: std::sync::Arc::new(|adapter| {
            let base_limits = if adapter.get_info().backend == wgpu::Backend::Gl {
                wgpu::Limits::downlevel_webgl2_defaults()
            } else {
                wgpu::Limits::downlevel_defaults()
            };
            wgpu::DeviceDescriptor {
                label: Some("ddremote-egui-device"),
                required_features: wgpu::Features::empty(),
                required_limits: base_limits.using_resolution(adapter.limits()),
                memory_hints: wgpu::MemoryHints::MemoryUsage,
            }
        }),
        ..Default::default()
    };
}


/// Append panics to a log we can read after a crash: a GUI app has no terminal attached.
fn install_panic_log() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Not $HOME: Windows does not set it.
        let dir = remotecraft_cloud::rendezvous::default_state_dir();
        let _ = std::fs::create_dir_all(&dir);
        let line = format!(
            "{} {}\n",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            info
        );
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join("panic.log"))
        {
            let _ = f.write_all(line.as_bytes());
        }
        default_hook(info);
    }));
}

fn main() -> eframe::Result<()> {
    install_panic_log();
    let state_dir = remotecraft_cloud::rendezvous::default_state_dir();
    #[cfg(target_os = "windows")]
    let Some(renderer) = launch::windows::child_renderer() else {
        if let Err(report) = launch::windows::supervise(&state_dir) {
            win32_alert_and_log(&state_dir, &report);
        }
        return Ok(());
    };
    seed_portable_cloud_config(&state_dir);

    let _ = tracing_subscriber::fmt()
        .with_env_filter("rc_gui=info")
        .try_init();

    let prefs = i18n::load_ui_prefs(&state_dir);
    let initial_lang = prefs.language;
    let brand_title = i18n::catalog(initial_lang).app_brand_name;

    #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
    let mut options = eframe::NativeOptions {
        viewport: build_viewport(&prefs, brand_title),
        multisampling: 0,
        ..Default::default()
    };

    #[cfg(target_os = "windows")]
    {
        configure_windows_renderer(&mut options, &renderer);
        // An error becomes a non-zero exit code; the supervisor then tries the next renderer.
        if let Err(error) = eframe::run_native(
            brand_title,
            options,
            Box::new(|cc| Ok(Box::new(app::RemoteCraftApp::new(cc)))),
        ) {
            let _ = std::fs::write(
                state_dir.join(format!("gui-error-{renderer}.log")),
                format!("{error}\n"),
            );
            return Err(error);
        }
        Ok(())
    }

    #[cfg(not(target_os = "windows"))]
    eframe::run_native(
        brand_title,
        options,
        Box::new(|cc| Ok(Box::new(app::RemoteCraftApp::new(cc)))),
    )
}
