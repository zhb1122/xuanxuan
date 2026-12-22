//! Open-source DDRemote desktop client frontend (egui/eframe).

use crate::cloud_panel::{macos_permissions_status, CloudPanel};
use crate::device::DeviceList;
use crate::i18n::{
    access_pw_min_len_error, access_pw_modal_title, access_pw_show_label, catalog,
    default_saved_host_name, duplicate_session_notice, load_ui_prefs, localize_message,
    max_sessions_notice, readonly_devices_error, received_frames_mb, save_devices_error,
    save_ui_prefs, tofu_warning_title, AppearancePref, UiLanguage, UiPrefs,
};
use crate::session::{ConnectConfig, ManagedSession, SessionState, ViewerEvent, ViewerProcess};
use crate::theme::*;
use crate::updater::{UpdateStatus, Updater};
use remotecraft_cloud::update::UPDATE_PAGE;
use egui::{
    epaint::Shadow, Align, Area, CentralPanel, Color32, Context, CursorIcon, Frame, Id, Key,
    Layout, Margin, Order, Pos2, Rect, RichText, Rounding, ScrollArea, Sense, SidePanel, TextEdit,
    TopBottomPanel, Ui, UiBuilder, Vec2,
};
use remotecraft_cloud::rendezvous::{format_device_code, normalize_device_code};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const MAX_CONCURRENT_SESSIONS: usize = 8;

#[derive(Debug, Clone)]
pub struct AccessPasswordModal {
    pub target_code: String,
    pub password: String,
    pub show_password: bool,
    pub error: Option<String>,
    pub needs_focus: bool,
}

#[derive(Debug, Clone)]
struct ConnectStatusCard {
    target: String,
    error_raw: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppTab {
    Connect,
    Pairing,
    Settings,
    About,
}

pub type AppearanceMode = AppearancePref;

fn format_host_display(raw: &str) -> String {
    let trimmed = raw.trim();
    format_device_code(trimmed).unwrap_or_else(|_| trimmed.to_string())
}

pub struct RemoteCraftApp {
    state_dir: PathBuf,
    lang: UiLanguage,
    devices: DeviceList,
    config: ConnectConfig,
    sessions: Vec<ManagedSession>,
    active_session_id: Option<u64>,
    next_session_id: u64,
    composing_new_session: bool,
    config_path: String,
    pub ui_error: Option<String>,
    storage_read_only: bool,
    pub cloud: CloudPanel,
    pub active_tab: AppTab,
    accent_color_idx: usize,
    pub appearance: AppearanceMode,
    pub text_scale: usize,
    theme_cache: ThemeCache,
    auto_start_sharing: bool,
    cloud_auto_started: bool,
    background_service_checked: bool,
    saved_window_pos: Option<[i32; 2]>,
    saved_window_size: Option<[i32; 2]>,
    last_window_geometry_check: Instant,
    pub password_modal: Option<AccessPasswordModal>,
    last_viewport_title: Option<&'static str>,
    perm_cache: Option<(Instant, bool, bool)>,
    dismissed_recent: Vec<String>,
    connect_notice: Option<ConnectStatusCard>,
    updater: Updater,
    /// Handle to the system-tray icon; alive for as long as the app runs.
    #[allow(dead_code)]
    tray: Option<tray_icon::TrayIcon>,
    tray_show_id: Option<tray_icon::menu::MenuId>,
    tray_quit_id: Option<tray_icon::menu::MenuId>,
    /// Set by the tray "退出" item so the next close request really terminates the app.
    really_quit: bool,
    ctx: Context,
}

/// Build the tray icon + menu. Failure is non-fatal (the app simply runs without a tray).
fn build_tray() -> Option<(tray_icon::TrayIcon, tray_icon::menu::MenuId, tray_icon::menu::MenuId)> {
    use tray_icon::menu::{Menu, MenuItem};
    use tray_icon::{Icon, TrayIconBuilder};
    let rgba: &[u8] = include_bytes!("../../../assets/icon_128.rgba");
    let icon = Icon::from_rgba(rgba.to_vec(), 128, 128).ok()?;
    let menu = Menu::new();
    let show = MenuItem::new("显示主窗口", true, None);
    let quit = MenuItem::new("退出璇璇", true, None);
    menu.append(&show).ok()?;
    menu.append(&quit).ok()?;
    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("璇璇远程")
        .with_icon(icon)
        .build()
        .ok()?;
    Some((tray, show.id().clone(), quit.id().clone()))
}

impl RemoteCraftApp {
    /// Tray menu / double-click handling; call once per frame.
    fn poll_tray_events(&mut self) {
        if self.tray_show_id.is_none() && self.tray_quit_id.is_none() {
            return;
        }
        if let Ok(event) = tray_icon::menu::MenuEvent::receiver().try_recv() {
            if Some(&event.id) == self.tray_show_id.as_ref() {
                self.show_main_window();
            } else if Some(&event.id) == self.tray_quit_id.as_ref() {
                self.really_quit = true;
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        // Left-click on the tray icon brings the window back too.
        if let Ok(tray_icon::TrayIconEvent::Click {
            button: tray_icon::MouseButton::Left,
            ..
        }) = tray_icon::TrayIconEvent::receiver().try_recv()
        {
            self.show_main_window();
        }
    }

    fn show_main_window(&self) {
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }
}

impl RemoteCraftApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let state_dir = remotecraft_cloud::rendezvous::default_state_dir();
        let ui_prefs = load_ui_prefs(&state_dir);

        let config_path = state_dir.join("devices.json").to_string_lossy().to_string();
        let (devices, load_error) = match DeviceList::load(&config_path) {
            Ok(devices) => (devices, None),
            Err(error) => (DeviceList::default(), Some(error)),
        };
        let storage_read_only = load_error.is_some();

        load_macos_fonts(&cc.egui_ctx);

        let initial_palette = Palette::light(ACCENT_SWATCHES[0].1, 1.0);
        let mut theme_cache = ThemeCache::default();
        theme_cache.apply_if_changed(&cc.egui_ctx, &initial_palette);

        let mut config = ConnectConfig::default();
        if let Some(first) = devices.devices.first() {
            config.host = format_host_display(&first.address);
        }

        let mut cloud = CloudPanel::new();
        cloud.set_language(ui_prefs.language);

        let mut app = Self {
            state_dir,
            lang: ui_prefs.language,
            devices,
            config,
            sessions: Vec::new(),
            active_session_id: None,
            next_session_id: 1,
            composing_new_session: false,
            config_path,
            ui_error: load_error,
            storage_read_only,
            cloud,
            active_tab: AppTab::Connect,
            accent_color_idx: ui_prefs.accent_color_idx,
            appearance: ui_prefs.appearance,
            text_scale: ui_prefs.text_scale,
            theme_cache,
            auto_start_sharing: ui_prefs.auto_start_sharing,
            cloud_auto_started: false,
            background_service_checked: false,
            saved_window_pos: ui_prefs.window_pos,
            saved_window_size: ui_prefs.window_size,
            last_window_geometry_check: Instant::now(),
            password_modal: None,
            last_viewport_title: None,
            perm_cache: None,
            dismissed_recent: ui_prefs.dismissed_recent,
            connect_notice: None,
            updater: Updater::new(),
            ctx: cc.egui_ctx.clone(),
            really_quit: false,
            tray_show_id: None,
            tray_quit_id: None,
            tray: None,
        };
        if !cfg!(test) {
            if let Some((tray, show_id, quit_id)) = build_tray() {
                app.tray = Some(tray);
                app.tray_show_id = Some(show_id);
                app.tray_quit_id = Some(quit_id);
            }
            app.updater.start_check(env!("CARGO_PKG_VERSION"));
        }
        app
    }

    pub fn set_language(&mut self, lang: UiLanguage) {
        self.lang = lang;
        self.cloud.set_language(lang);
        if !self.state_dir.as_os_str().is_empty() {
            if let Err(err) = self.save_current_ui_prefs() {
                self.ui_error = Some(err);
            }
        }
    }

    pub fn active_session(&self) -> Option<&ManagedSession> {
        let active_id = self.active_session_id?;
        self.sessions.iter().find(|s| s.id == active_id)
    }

    pub fn active_session_count(&self) -> usize {
        self.sessions
            .iter()
            .filter(|s| matches!(s.state, SessionState::Connecting | SessionState::Connected { .. }))
            .count()
    }

    pub fn focus_session(&mut self, id: u64) {
        if self.sessions.iter().any(|s| s.id == id) {
            self.active_session_id = Some(id);
            self.composing_new_session = false;
        }
    }

    pub fn close_session(&mut self, id: u64) {
        if let Some(pos) = self.sessions.iter().position(|s| s.id == id) {
            let mut removed = self.sessions.remove(pos);
            removed.config.access_password.clear();
            removed.viewer.stop();
            if self.active_session_id == Some(id) {
                self.active_session_id = self.sessions.last().map(|s| s.id);
            }
        }
        if self.sessions.is_empty() {
            self.composing_new_session = false;
        }
    }

    fn current_palette(&self, ctx: &Context) -> Palette {
        let accent = ACCENT_SWATCHES
            .get(self.accent_color_idx)
            .map(|(_, c)| *c)
            .unwrap_or(ACCENT_SWATCHES[0].1);
        let scale = match self.text_scale {
            1 => 1.08,
            2 => 1.16,
            _ => 1.0,
        };
        let dark = match self.appearance {
            AppearanceMode::Light => false,
            AppearanceMode::Dark => true,
            AppearanceMode::FollowSystem => {
                ctx.input(|i| i.raw.system_theme) == Some(egui::Theme::Dark)
            }
        };
        if dark {
            Palette::dark(accent, scale)
        } else {
            Palette::light(accent, scale)
        }
    }

    fn display_name_for_target(&self, target: &str) -> String {
        let norm = normalize_device_code(target).unwrap_or_else(|_| target.to_string());
        if let Some(dev) = self.devices.devices.iter().find(|d| {
            let d_norm = normalize_device_code(&d.address).unwrap_or_else(|_| d.address.clone());
            d_norm == norm
        }) {
            if !dev.name.trim().is_empty() && dev.name.trim() != norm {
                return dev.name.clone();
            }
        }
        format_host_display(&norm)
    }

    fn save_devices(&mut self, candidate: DeviceList) -> bool {
        if self.storage_read_only {
            self.ui_error = Some(readonly_devices_error(self.lang, &self.config_path));
            return false;
        }
        match candidate.save(&self.config_path) {
            Ok(()) => {
                self.devices = candidate;
                self.ui_error = None;
                true
            }
            Err(error) => {
                self.ui_error = Some(save_devices_error(self.lang, &error));
                false
            }
        }
    }

    pub fn trigger_connect(&mut self, host_override: Option<String>) {
        self.active_tab = AppTab::Connect;
        let raw_target = host_override
            .as_deref()
            .unwrap_or(&self.config.host)
            .trim()
            .to_string();
        if raw_target.is_empty() {
            return;
        }
        let normalized_target = match normalize_device_code(&raw_target) {
            Ok(code) => code,
            Err(error) => {
                if let Some(h) = host_override {
                    self.config.host = group_device_digits_by_3(&h);
                }
                self.ui_error = Some(localize_message(self.lang, &error));
                return;
            }
        };

        if let Some(existing) = self.sessions.iter().find(|s| {
            s.target == normalized_target
                && matches!(
                    s.state,
                    SessionState::Connecting | SessionState::Connected { .. }
                )
        }) {
            self.active_session_id = Some(existing.id);
            self.composing_new_session = false;
            self.ui_error = Some(duplicate_session_notice(self.lang, &normalized_target));
            return;
        }

        if self.active_session_count() >= MAX_CONCURRENT_SESSIONS {
            self.ui_error = Some(max_sessions_notice(self.lang, MAX_CONCURRENT_SESSIONS));
            return;
        }

        self.config.host = format_host_display(&normalized_target);
        let mut used_cached_password = false;
        if self.config.access_password.is_empty() && !self.state_dir.as_os_str().is_empty() {
            if let Ok(Some(cached_pw)) = remotecraft_cloud::rendezvous::load_peer_access_code(
                &self.state_dir,
                &normalized_target,
            ) {
                self.config.access_password = cached_pw;
                used_cached_password = true;
            }
        }
        if self.config.access_password.is_empty() {
            self.ui_error = None;
            self.password_modal = Some(AccessPasswordModal {
                target_code: normalized_target,
                password: String::new(),
                show_password: false,
                error: None,
                needs_focus: true,
            });
            return;
        }

        let mut session_cfg = self.config.clone();
        session_cfg.host = normalized_target.clone();

        self.sessions.retain(|s| {
            !(s.target == normalized_target
                && matches!(s.state, SessionState::Disconnected | SessionState::Error(_)))
        });

        let attempted_pw = (!session_cfg.access_password.is_empty())
            .then(|| session_cfg.access_password.clone());

        let mut viewer = ViewerProcess::new();
        let launch_result = viewer.launch(&session_cfg);
        self.config.trust_new_fingerprint = false;
        session_cfg.trust_new_fingerprint = false;
        self.config.access_password.clear();

        let id = self.next_session_id;
        self.next_session_id += 1;

        let state = match launch_result {
            Ok(()) => {
                self.ui_error = None;
                self.connect_notice = None;
                SessionState::Connecting
            }
            Err(e) => {
                if e.contains("[TOFU_MISMATCH]") {
                    SessionState::Error(e)
                } else {
                    self.connect_notice = Some(ConnectStatusCard {
                        target: normalized_target,
                        error_raw: e,
                    });
                    self.composing_new_session = false;
                    return;
                }
            }
        };

        let mut managed = ManagedSession::new(id, normalized_target, session_cfg, state, viewer);
        managed.attempted_access_password = attempted_pw;
        managed.used_cached_password = used_cached_password;
        self.sessions.push(managed);
        self.active_session_id = Some(id);
        self.composing_new_session = false;
    }

    pub fn submit_access_password_modal(&mut self) -> bool {
        let (target_code, normalized_pw) = {
            let Some(modal) = self.password_modal.as_mut() else {
                return false;
            };
            let clean =
                remotecraft_cloud::rendezvous::normalize_access_code_input(&modal.password);
            if clean.chars().count() < 6 {
                modal.error = Some(access_pw_min_len_error(self.lang));
                return false;
            }
            (modal.target_code.clone(), clean)
        };
        self.password_modal = None;
        self.config.access_password = normalized_pw;
        self.trigger_connect(Some(target_code));
        true
    }

    pub fn poll_sessions(&mut self) {
        let mut exited_cleanly_ids: Vec<u64> = Vec::new();
        let mut notices: Vec<String> = Vec::new();
        let mut connected_recent_targets: Vec<(String, Option<String>)> = Vec::new();
        let mut pending_connect_notice: Option<ConnectStatusCard> = None;

        for session in &mut self.sessions {
            for event in session.viewer.poll() {
                match event {
                    ViewerEvent::Connected => {
                        session.handshake_connected = true;
                    }
                    ViewerEvent::FirstFrame => {
                        let (width, height, fps) = session.viewer.stream_config;
                        session.state = SessionState::Connected {
                            host_name: session.target.clone(),
                            width,
                            height,
                            fps,
                        };
                        connected_recent_targets.push((
                            session.target.clone(),
                            session.attempted_access_password.take(),
                        ));
                    }
                    ViewerEvent::Config(width, height, fps) => {
                        if matches!(session.state, SessionState::Connected { .. }) {
                            session.state = SessionState::Connected {
                                host_name: session.target.clone(),
                                width,
                                height,
                                fps,
                            };
                        }
                    }
                    ViewerEvent::Stats(s) => {
                        session.stats.fps = s.fps;
                        session.stats.rtt_ms = s.rtt_ms;
                        session.stats.frames_received = s.frames_received;
                        session.stats.bytes_received = s.bytes_received;
                        session.stats.updated_at = Some(Instant::now());
                    }
                    ViewerEvent::Notice(msg) => notices.push(msg),
                    ViewerEvent::Path { mode, detail } => {
                        session.connection_path = Some((mode, detail));
                    }
                    ViewerEvent::Fingerprint {
                        fingerprint,
                        status,
                    } => {
                        session.fingerprint = Some((fingerprint, status));
                    }
                    ViewerEvent::Disconnected => {
                        session.state = SessionState::Disconnected;
                    }
                    ViewerEvent::Exited(Ok(())) => {
                        exited_cleanly_ids.push(session.id);
                    }
                    ViewerEvent::Exited(Err(err)) => {
                        if err.contains("connection denied")
                            || err.contains("连接码错误")
                            || err.contains("401")
                        {
                            if session.used_cached_password && !self.state_dir.as_os_str().is_empty()
                            {
                                let _ = remotecraft_cloud::rendezvous::clear_peer_access_code(
                                    &self.state_dir,
                                    &session.target,
                                );
                            }
                        }
                        if err.contains("[TOFU_MISMATCH]") {
                            session.tofu_mismatch = true;
                            session.state = SessionState::Error(err);
                        } else {
                            exited_cleanly_ids.push(session.id);
                            pending_connect_notice = Some(ConnectStatusCard {
                                target: session.target.clone(),
                                error_raw: err,
                            });
                        }
                    }
                }
            }
        }

        for id in exited_cleanly_ids {
            self.close_session(id);
        }
        if let Some(card) = pending_connect_notice {
            self.connect_notice = Some(card);
        }
        if let Some(last_notice) = notices.pop() {
            self.ui_error = Some(last_notice);
        }
        for (target, pw_opt) in connected_recent_targets {
            if let Some(pw) = pw_opt {
                if !self.state_dir.as_os_str().is_empty() {
                    let _ = remotecraft_cloud::rendezvous::save_peer_access_code(
                        &self.state_dir,
                        &target,
                        &pw,
                    );
                }
            }
            let now_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let mut candidate = self.devices.clone();
            candidate.upsert_recent(&target, &target, now_secs);
            if !self.config_path.is_empty() {
                let _ = self.save_devices(candidate);
            } else {
                self.devices = candidate;
            }
        }
    }

    fn save_current_ui_prefs(&self) -> Result<(), String> {
        save_ui_prefs(
            &self.state_dir,
            &UiPrefs {
                language: self.lang,
                auto_start_sharing: self.auto_start_sharing,
                window_pos: self.saved_window_pos,
                window_size: self.saved_window_size,
                dismissed_recent: self.dismissed_recent.clone(),
                appearance: self.appearance,
                accent_color_idx: self.accent_color_idx,
                text_scale: self.text_scale,
            },
        )
    }

    fn persist_ui_prefs(&mut self) {
        if !self.state_dir.as_os_str().is_empty() {
            let _ = self.save_current_ui_prefs();
        }
    }

    pub fn remove_recent_target(&mut self, addr: &str) {
        let trimmed = addr.trim();
        if trimmed.is_empty() {
            return;
        }
        let norm = normalize_device_code(trimmed).unwrap_or_else(|_| trimmed.to_string());
        if !self.dismissed_recent.iter().any(|d| d == &norm) {
            self.dismissed_recent.push(norm.clone());
            if self.dismissed_recent.len() > 64 {
                self.dismissed_recent.remove(0);
            }
            if !self.state_dir.as_os_str().is_empty() {
                self.persist_ui_prefs();
            }
        }
        if let Ok(code) = normalize_device_code(trimmed) {
            if !self.state_dir.as_os_str().is_empty() {
                let _ =
                    remotecraft_cloud::rendezvous::clear_peer_access_code(&self.state_dir, &code);
            }
        }
        let before_len = self.devices.devices.len();
        let mut candidate = self.devices.clone();
        candidate.devices.retain(|d| {
            let d_norm = normalize_device_code(&d.address).unwrap_or_else(|_| d.address.clone());
            d.address != trimmed && d_norm != norm
        });
        if candidate.devices.len() != before_len {
            if self.config_path.is_empty() {
                self.devices = candidate;
            } else {
                let _ = self.save_devices(candidate);
            }
        }
        let current_norm = normalize_device_code(self.config.host.trim())
            .unwrap_or_else(|_| self.config.host.trim().to_string());
        if current_norm == norm {
            if let Some(first) = self.devices.devices.first() {
                self.config.host = format_host_display(&first.address);
            } else {
                self.config.host.clear();
            }
        }
    }

    fn visible_recent_rows(&self) -> Vec<(String, String)> {
        let is_dismissed = |addr: &str| -> bool {
            let norm = normalize_device_code(addr).unwrap_or_else(|_| addr.to_string());
            self.dismissed_recent
                .iter()
                .any(|d| d == addr || d == &norm)
        };
        let mut rows = Vec::new();
        for sd in &self.devices.devices {
            if is_dismissed(&sd.address) {
                continue;
            }
            let norm_sd =
                normalize_device_code(&sd.address).unwrap_or_else(|_| sd.address.clone());
            if !rows.iter().any(|(_, addr)| addr == &norm_sd) {
                rows.push((sd.name.clone(), norm_sd));
            }
        }
        rows
    }

    fn handle_shortcuts(&mut self, ctx: &Context) {
        use egui::Modifiers;
        let mut tab = None;
        if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Num1)) {
            tab = Some(AppTab::Connect);
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Num2)) {
            tab = Some(AppTab::Pairing);
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Num3)) {
            tab = Some(AppTab::Settings);
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::Num4)) {
            tab = Some(AppTab::About);
        } else if ctx.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::N)) {
            tab = Some(AppTab::Connect);
            self.composing_new_session = true;
        }
        if let Some(next) = tab {
            self.active_tab = next;
        }
    }

    fn remember_window_geometry(&mut self, ctx: &Context) {
        if cfg!(test) || self.last_window_geometry_check.elapsed() < Duration::from_secs(2) {
            return;
        }
        self.last_window_geometry_check = Instant::now();
        let outer = ctx
            .input(|i| i.viewport().outer_rect.or(i.viewport().inner_rect));
        let rect = outer.unwrap_or_else(|| ctx.screen_rect());
        let pos = [rect.min.x.round() as i32, rect.min.y.round() as i32];
        let size = [rect.width().round() as i32, rect.height().round() as i32];
        if size[0] < 320 || size[1] < 240 {
            return;
        }
        if self.saved_window_pos == Some(pos) && self.saved_window_size == Some(size) {
            return;
        }
        self.saved_window_pos = Some(pos);
        self.saved_window_size = Some(size);
        self.persist_ui_prefs();
    }

    fn cached_permissions_status(&mut self) -> (bool, bool) {
        if let Some((at, s_ok, a_ok)) = self.perm_cache {
            if at.elapsed() < Duration::from_millis(900) {
                return (s_ok, a_ok);
            }
        }
        let status = if cfg!(test) {
            (true, true)
        } else {
            macos_permissions_status()
        };
        self.perm_cache = Some((Instant::now(), status.0, status.1));
        status
    }

    fn render_sidebar(&mut self, ui: &mut Ui, p: &Palette) {
        let t = catalog(self.lang);
        window_drag_strip(ui, 38.0);

        ui.horizontal(|ui| {
            ui.add_space(4.0);
            let (mark_rect, _) =
                ui.allocate_exact_size(Vec2::splat((28.0 * p.scale).round()), Sense::hover());
            draw_brand_mark(ui.painter(), mark_rect, p.accent);
            ui.add_space(6.0);
            ui.label(
                RichText::new(t.app_brand_name)
                    .font(font_semibold(p.sz(15.0)))
                    .color(p.ink_primary),
            );
        });
        ui.add_space(16.0);

        let active_sessions = self.active_session_count();
        let active_badge = (active_sessions > 0).then(|| active_sessions.to_string());

        sidebar_section_label(ui, p, t.nav_group_workspace);
        ui.spacing_mut().item_spacing.y = 3.0;
        if sidebar_nav_item(
            ui,
            p,
            NavIcon::Connect,
            t.nav_connect,
            active_badge.as_deref(),
            self.active_tab == AppTab::Connect,
        ) {
            self.active_tab = AppTab::Connect;
        }
        if sidebar_nav_item(
            ui,
            p,
            NavIcon::Pairing,
            t.nav_this_device,
            None,
            self.active_tab == AppTab::Pairing,
        ) {
            self.active_tab = AppTab::Pairing;
        }

        ui.add_space(6.0);
        sidebar_section_label(ui, p, t.nav_group_system);
        if sidebar_nav_item(
            ui,
            p,
            NavIcon::Settings,
            t.nav_settings,
            None,
            self.active_tab == AppTab::Settings,
        ) {
            self.active_tab = AppTab::Settings;
        }
        if sidebar_nav_item(
            ui,
            p,
            NavIcon::About,
            t.nav_about,
            None,
            self.active_tab == AppTab::About,
        ) {
            self.active_tab = AppTab::About;
        }

        let (perm_screen_ok, perm_ax_ok) = self.cached_permissions_status();
        let all_perms_ok = perm_screen_ok && perm_ax_ok;
        let mut jump_to_pairing = false;

        TopBottomPanel::bottom("rail_status_pod")
            .min_height((50.0 * p.scale).round())
            .frame(Frame::none())
            .show_separator_line(false)
            .show_inside(ui, |ui| {
                ui.add_space(6.0);
                let resp = Frame {
                    fill: p.panel_bg,
                    rounding: Rounding::same(10.0),
                    stroke: stroke_px(1.0, p.border),
                    inner_margin: Margin::symmetric(10.0, 8.0),
                    ..Default::default()
                }
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let (dot_col, status_txt) = if !all_perms_ok {
                        (
                            STATUS_WARN,
                            match self.lang {
                                UiLanguage::ZhCn => "系统权限待开启",
                                UiLanguage::EnUs => "Permissions Needed",
                                UiLanguage::JaJp => "権限が必要です",
                            },
                        )
                    } else if self.cloud.is_running() {
                        (STATUS_ONLINE, t.host_status_online)
                    } else {
                        (p.ink_tertiary, t.pod_idle)
                    };
                    ui.horizontal(|ui| {
                        status_dot(ui, dot_col);
                        ui.add(
                            egui::Label::new(
                                RichText::new(status_txt)
                                    .font(font_medium(p.sz(12.0)))
                                    .color(p.ink_primary),
                            )
                            .truncate(),
                        );
                    });
                })
                .response;
                if ui
                    .interact(resp.rect, ui.make_persistent_id("rail_pod_click"), Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .clicked()
                {
                    jump_to_pairing = true;
                }
            });

        if jump_to_pairing {
            self.active_tab = AppTab::Pairing;
        }
    }

    pub(crate) fn render_workspace(&mut self, ui: &mut Ui, p: &Palette) {
        self.handle_shortcuts(ui.ctx());
        self.remember_window_geometry(ui.ctx());
        if !self.background_service_checked {
            self.background_service_checked = true;
            if !cfg!(test) {
                let _ = crate::service::ensure_background_service();
            }
        }

        window_drag_strip(ui, 22.0);
        ui.add_space(4.0);

        {
            let scroll = &mut ui.spacing_mut().scroll;
            scroll.floating_allocated_width = scroll.bar_outer_margin + scroll.bar_width + 12.0;
        }
        ScrollArea::vertical()
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if let Some(error) = self.ui_error.clone() {
                    let mut clear_ui_err = false;
                    Frame {
                        fill: p.panel_bg,
                        rounding: Rounding::same(10.0),
                        stroke: stroke_px(1.0, p.border),
                        inner_margin: Margin::symmetric(12.0, 8.0),
                        ..Default::default()
                    }
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            status_dot(ui, STATUS_WARN);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(localize_message(self.lang, &error))
                                        .font(font_medium(p.sz(12.5)))
                                        .color(p.ink_primary),
                                )
                                .truncate(),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                let sz = (22.0 * p.scale).round();
                                let (r, _) =
                                    ui.allocate_exact_size(Vec2::splat(sz), Sense::hover());
                                let resp = ui
                                    .interact(
                                        r,
                                        ui.make_persistent_id("dismiss_ui_error"),
                                        Sense::click(),
                                    )
                                    .on_hover_cursor(CursorIcon::PointingHand);
                                draw_row_delete_icon(
                                    ui.painter(),
                                    r.center(),
                                    (11.0 * p.scale).round(),
                                    if resp.hovered() {
                                        p.ink_primary
                                    } else {
                                        p.ink_tertiary
                                    },
                                );
                                if resp.clicked() {
                                    clear_ui_err = true;
                                }
                            });
                        });
                    });
                    if clear_ui_err {
                        self.ui_error = None;
                    }
                    ui.add_space(10.0);
                }

                if matches!(
                    self.updater.status(),
                    UpdateStatus::Checking | UpdateStatus::Downloading(_) | UpdateStatus::Installing
                ) {
                    ui.ctx().request_repaint_after(Duration::from_millis(400));
                }
                if let UpdateStatus::Available(info) = self.updater.status() {
                    let zh = matches!(self.lang, UiLanguage::ZhCn);
                    let ja = matches!(self.lang, UiLanguage::JaJp);
                    let mut do_update = false;
                    Frame {
                        fill: p.panel_bg,
                        rounding: Rounding::same(10.0),
                        stroke: stroke_px(1.0, p.accent),
                        inner_margin: Margin::symmetric(12.0, 8.0),
                        ..Default::default()
                    }
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(if zh {
                                    format!("发现新版本 v{}，点击更新", info.version)
                                } else if ja {
                                    format!("新バージョン v{} があります", info.version)
                                } else {
                                    format!("New version v{} available", info.version)
                                })
                                .font(font_medium(p.sz(12.5)))
                                .color(p.ink_primary),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui
                                    .button(if zh {
                                        "立即更新"
                                    } else if ja {
                                        "今すぐ更新"
                                    } else {
                                        "Update now"
                                    })
                                    .clicked()
                                {
                                    do_update = true;
                                }
                            });
                        });
                    });
                    if do_update {
                        self.updater.start_install(info);
                    }
                    ui.add_space(10.0);
                }

                match self.active_tab {
                    AppTab::Connect => self.render_connect_tab(ui, p),
                    AppTab::Pairing => self.cloud.render_device(ui, p, &self.config),
                    AppTab::Settings => self.render_settings_tab(ui, p),
                    AppTab::About => self.render_about_tab(ui, p),
                }
                ui.add_space(24.0);
            });
    }

    fn render_session_switcher_bar(&mut self, ui: &mut Ui, p: &Palette) {
        if self.sessions.is_empty() {
            return;
        }
        let t = catalog(self.lang);
        let pills: Vec<(u64, String, Color32, String, bool)> = self
            .sessions
            .iter()
            .map(|s| {
                let title = self.display_name_for_target(&s.target);
                let (dot_col, sub) = match &s.state {
                    SessionState::Connecting => (STATUS_WARN, t.state_handshaking.to_string()),
                    SessionState::Connected { fps, .. } => {
                        let fresh = s
                            .stats
                            .updated_at
                            .is_some_and(|at| at.elapsed() < Duration::from_secs(3));
                        let fps_txt = if fresh {
                            format!("{:.0} fps", s.stats.fps)
                        } else {
                            format!("{fps} fps")
                        };
                        (STATUS_ONLINE, fps_txt)
                    }
                    SessionState::Error(_) => (STATUS_DANGER, t.state_error_short.to_string()),
                    SessionState::Disconnected => {
                        (p.ink_tertiary, t.state_disconnected.to_string())
                    }
                };
                let focused = !self.composing_new_session && self.active_session_id == Some(s.id);
                (s.id, title, dot_col, sub, focused)
            })
            .collect();

        let mut focus_target: Option<u64> = None;
        let mut close_target: Option<u64> = None;
        let mut toggle_new = false;

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            let chip_h = (38.0 * p.scale).round();

            for (id, title, dot_col, sub, focused) in pills {
                let name_font = if focused {
                    font_semibold(p.sz(12.5))
                } else {
                    font_medium(p.sz(12.5))
                };
                let name_col = if focused { p.accent } else { p.ink_primary };
                let name = ui.painter().layout_no_wrap(title, name_font, name_col);
                let sub_line =
                    ui.painter()
                        .layout_no_wrap(sub, font_regular(p.sz(10.5)), p.ink_tertiary);
                let close_zone_w = (26.0 * p.scale).round();
                let left_pad = (20.0 * p.scale).round();
                let gap = (8.0 * p.scale).round();
                let text_w = name.size().x.max(sub_line.size().x);
                let pill_w = (left_pad + text_w + gap + close_zone_w)
                    .min(210.0 * p.scale)
                    .max(132.0 * p.scale);

                let (chip_rect, _) =
                    ui.allocate_exact_size(Vec2::new(pill_w, chip_h), Sense::hover());
                let bg = if focused { p.accent_soft } else { p.panel_bg };
                let border = if focused {
                    stroke_px(1.5, p.accent)
                } else {
                    stroke_px(1.0, p.border)
                };
                ui.painter()
                    .rect(chip_rect, Rounding::same(9.5), bg, border);

                let close_rect = Rect::from_min_max(
                    Pos2::new(chip_rect.right() - close_zone_w, chip_rect.top()),
                    chip_rect.max,
                );
                let focus_rect = Rect::from_min_max(
                    chip_rect.min,
                    Pos2::new(close_rect.left(), chip_rect.bottom()),
                );

                if ui
                    .interact(
                        focus_rect,
                        ui.make_persistent_id(("oss_sw_pill_focus", id)),
                        Sense::click(),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .clicked()
                {
                    focus_target = Some(id);
                }
                let close_resp = ui
                    .interact(
                        close_rect,
                        ui.make_persistent_id(("oss_sw_pill_close", id)),
                        Sense::click(),
                    )
                    .on_hover_cursor(CursorIcon::PointingHand)
                    .on_hover_text(t.switcher_close_hover);
                if close_resp.clicked() {
                    close_target = Some(id);
                }

                let text_left = chip_rect.left() + left_pad;
                let line_gap = 1.5;
                let name_h = name.size().y;
                let block_h = name_h + line_gap + sub_line.size().y;
                let line_top = chip_rect.center().y - block_h * 0.5;
                let clip = Rect::from_min_max(
                    Pos2::new(text_left, chip_rect.top()),
                    Pos2::new(
                        (close_rect.left() - 4.0).max(text_left + 8.0),
                        chip_rect.bottom(),
                    ),
                );
                let painter = ui.painter().with_clip_rect(clip);
                painter.galley(Pos2::new(text_left, line_top), name, name_col);
                painter.galley(
                    Pos2::new(text_left, line_top + name_h + line_gap),
                    sub_line,
                    p.ink_tertiary,
                );
                ui.painter().circle_filled(
                    Pos2::new(chip_rect.left() + 10.5 * p.scale, line_top + name_h * 0.5),
                    3.2,
                    dot_col,
                );
                if close_resp.hovered() {
                    let hit = Rect::from_center_size(
                        close_rect.center(),
                        Vec2::splat((20.0 * p.scale).round()),
                    );
                    ui.painter()
                        .rect_filled(hit, Rounding::same(6.0), p.danger_soft);
                }
                draw_row_delete_icon(
                    ui.painter(),
                    close_rect.center(),
                    (11.0 * p.scale).round(),
                    if close_resp.hovered() {
                        STATUS_DANGER
                    } else {
                        p.ink_tertiary
                    },
                );
            }

            let new_label = if self.composing_new_session {
                t.switcher_back_current
            } else {
                t.switcher_new_session
            };
            if secondary_button(ui, p, "oss_switcher_toggle_new", new_label) {
                toggle_new = true;
            }
        });

        if let Some(id) = close_target {
            self.close_session(id);
        } else if let Some(id) = focus_target {
            self.focus_session(id);
        } else if toggle_new {
            self.composing_new_session = !self.composing_new_session;
        }
        ui.add_space(10.0);
    }

    fn render_connect_tab(&mut self, ui: &mut Ui, p: &Palette) {
        if !self.composing_new_session {
            if let Some(session) = self.active_session() {
                if matches!(session.state, SessionState::Connecting) {
                    let id = session.id;
                    let display_target = self.display_name_for_target(&session.target);
                    let started = session.connect_started;
                    let has_path = session.connection_path.is_some();
                    let handshake_connected = session.handshake_connected;
                    let mut cancel = false;
                    let stage = ui.available_rect_before_wrap();
                    ui.allocate_new_ui(UiBuilder::new().max_rect(stage), |ui| {
                        ui.vertical_centered(|ui| {
                            ui.add_space((stage.height() * 0.30).max(40.0));
                            let elapsed = started.elapsed().as_secs_f32();
                            let cap = if handshake_connected { 0.97 } else { 0.95 };
                            let progress = (1.0 - (-elapsed * 0.45).exp()).min(cap);
                            let (ring_rect, _) = ui.allocate_exact_size(
                                Vec2::splat((92.0 * p.scale).round()),
                                Sense::hover(),
                            );
                            crate::icons::paint_progress_ring(
                                ui.painter(),
                                ring_rect,
                                progress,
                                (5.0 * p.scale).max(3.0),
                                p.control_track,
                                p.accent,
                            );
                            let pct = ui.painter().layout_no_wrap(
                                format!("{:.0}%", progress * 100.0),
                                font_semibold(p.sz(17.0)),
                                p.ink_primary,
                            );
                            ui.painter().galley(
                                ring_rect.center() - pct.size() * 0.5,
                                pct,
                                p.ink_primary,
                            );
                            ui.add_space(16.0);
                            ui.label(
                                RichText::new(match self.lang {
                                    UiLanguage::ZhCn => format!("正在连接 {display_target}"),
                                    UiLanguage::EnUs => format!("Connecting to {display_target}"),
                                    UiLanguage::JaJp => format!("{display_target} に接続中"),
                                })
                                .font(font_semibold(p.sz(16.0)))
                                .color(p.ink_primary),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(connecting_step_label(
                                    self.lang,
                                    elapsed,
                                    has_path,
                                    handshake_connected,
                                ))
                                .font(font_regular(p.sz(13.0)))
                                .color(p.ink_secondary),
                            );
                            ui.add_space(22.0);
                            if secondary_button(
                                ui,
                                p,
                                "cancel_connecting_session",
                                catalog(self.lang).tofu_cancel_btn,
                            ) {
                                cancel = true;
                            }
                        });
                    });
                    ui.ctx().request_repaint();
                    if cancel {
                        self.close_session(id);
                    }
                    return;
                }
            }
        }

        let t = catalog(self.lang);
        let has_running = self.active_session_count() > 0;
        page_header(ui, p, t.connect_title, "", |_ui| {});
        self.render_session_switcher_bar(ui, p);

        let mut trigger_now = false;

        if !has_running || self.composing_new_session {
            ui.horizontal(|ui| {
                ui.set_min_height((22.0 * p.scale).round());
                ui.add_space(2.0);
                ui.label(
                    RichText::new(if has_running {
                        t.hero_new_connect_label
                    } else {
                        t.hero_device_code_label
                    })
                    .font(font_semibold(p.sz(13.0)))
                    .color(p.ink_secondary),
                );
            });
            ui.add_space(6.0);

            let full_w = ui.available_width();
            let cap_h = (48.0 * p.scale).round();
            let host_edit_id = ui.make_persistent_id("hero_host_input");
            let has_focus = ui.ctx().memory(|m| m.has_focus(host_edit_id));
            let (outer_cap, _) = ui.allocate_exact_size(Vec2::new(full_w, cap_h), Sense::hover());
            let cap_rect = Rect::from_min_max(
                Pos2::new(outer_cap.left() + 1.0, outer_cap.top()),
                Pos2::new(outer_cap.right() - 1.0, outer_cap.bottom()),
            );

            if has_focus {
                ui.painter()
                    .rect_filled(cap_rect.expand(3.0), Rounding::same(14.0), p.accent_halo);
            }
            ui.painter()
                .add(p.card_shadow.as_shape(cap_rect, Rounding::same(11.5)));
            let cap_border = if has_focus {
                stroke_px(1.5, p.accent)
            } else {
                stroke_px(1.0, p.border)
            };
            ui.painter()
                .rect(cap_rect, Rounding::same(11.5), p.panel_bg, cap_border);

            draw_input_icon(
                ui.painter(),
                Pos2::new(cap_rect.left() + 20.0, cap_rect.center().y),
                InputIcon::Terminal,
                if has_focus { p.accent } else { p.ink_secondary },
            );

            let trimmed_host = normalize_device_code(self.config.host.trim())
                .unwrap_or_else(|_| self.config.host.trim().to_string());
            let can_connect = !trimmed_host.is_empty();
            let already_saved = trimmed_host.is_empty()
                || self.devices.devices.iter().any(|d| d.address == trimmed_host);

            let inner_pad = 6.0;
            let btn_h = cap_h - inner_pad * 2.0;
            let actions_rect = Rect::from_min_max(
                Pos2::new(cap_rect.left() + 140.0, cap_rect.top() + inner_pad),
                Pos2::new(cap_rect.right() - inner_pad, cap_rect.bottom() - inner_pad),
            );
            let mut act_ui = ui.new_child(
                UiBuilder::new()
                    .max_rect(actions_rect)
                    .layout(Layout::right_to_left(Align::Center)),
            );
            act_ui.spacing_mut().item_spacing.x = 6.0;

            if primary_button_sized(
                &mut act_ui,
                p,
                "cmd_connect_btn",
                t.btn_connect_now,
                btn_h,
                true,
                can_connect,
            ) {
                trigger_now = true;
            }
            if !already_saved
                && normalize_device_code(&trimmed_host).is_ok()
                && secondary_button(&mut act_ui, p, "cmd_save_host_btn", t.btn_bookmark)
            {
                let label = default_saved_host_name(self.lang, self.devices.devices.len() + 1);
                let mut candidate = self.devices.clone();
                candidate.add(&label, &trimmed_host);
                self.save_devices(candidate);
            }

            let right_buttons_left = act_ui.min_rect().left() - 8.0;
            let text_rect = Rect::from_min_max(
                Pos2::new(cap_rect.left() + 38.0, cap_rect.top() + 4.0),
                Pos2::new(
                    right_buttons_left.max(cap_rect.left() + 80.0),
                    cap_rect.bottom() - 4.0,
                ),
            );
            let mut text_ui = ui.new_child(
                UiBuilder::new()
                    .max_rect(text_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            let resp = text_ui.add(
                TextEdit::singleline(&mut self.config.host)
                    .id(host_edit_id)
                    .frame(false)
                    .font(font_mono(p.sz(15.5)))
                    .desired_width(text_rect.width())
                    .hint_text(
                        RichText::new(t.hero_input_hint)
                            .font(font_regular(p.sz(13.5)))
                            .color(p.ink_tertiary),
                    ),
            );
            if resp.changed() {
                self.connect_notice = None;
                sync_grouped_device_input(ui.ctx(), host_edit_id, &mut self.config.host);
            }
            if resp.lost_focus()
                && ui.input(|i| i.key_pressed(Key::Enter))
                && can_connect
                && self.password_modal.is_none()
            {
                trigger_now = true;
            }
        }

        if trigger_now {
            self.trigger_connect(None);
        }

        if let Some(card) = self.connect_notice.clone() {
            let mut dismiss = false;
            ui.add_space(12.0);
            panel_card(ui, p, |ui| {
                let pretty = format_host_display(&card.target);
                panel_title(ui, p, &pretty, Some(t.state_error_short));
                ui.label(
                    RichText::new(localize_message(self.lang, &card.error_raw))
                        .font(font_regular(p.sz(12.5)))
                        .color(p.ink_secondary),
                );
                ui.add_space(8.0);
                if secondary_button(ui, p, "dismiss_connect_notice", t.btn_dismiss_error) {
                    dismiss = true;
                }
            });
            if dismiss {
                self.connect_notice = None;
            }
        }

        let focused_snapshot = (!self.composing_new_session).then(|| {
            self.active_session().map(|s| {
                (
                    s.id,
                    s.target.clone(),
                    s.state.clone(),
                    s.tofu_mismatch,
                    s.connection_path.clone(),
                    s.fingerprint.clone(),
                    s.stats.clone(),
                )
            })
        }).flatten();

        if let Some((sess_id, sess_target, state, is_tofu, path, fp, stats)) = focused_snapshot {
            ui.add_space(12.0);
            match state {
                SessionState::Error(err_msg) if is_tofu || err_msg.contains("[TOFU_MISMATCH]") => {
                    let mut dismiss = false;
                    let mut trust_relaunch = false;
                    Frame {
                        fill: p.danger_soft,
                        rounding: Rounding::same(11.0),
                        stroke: stroke_px(1.5, STATUS_DANGER),
                        inner_margin: Margin::symmetric(16.0, 13.0),
                        ..Default::default()
                    }
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(
                            RichText::new(tofu_warning_title(self.lang, &sess_target))
                                .font(font_semibold(p.sz(14.0)))
                                .color(STATUS_DANGER),
                        );
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(t.tofu_body)
                                .font(font_regular(p.sz(12.5)))
                                .color(p.ink_primary),
                        );
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            if danger_button(
                                ui,
                                p,
                                "tofu_trust_btn",
                                t.tofu_trust_relaunch_btn,
                                true,
                            ) {
                                trust_relaunch = true;
                            }
                            if secondary_button(ui, p, "tofu_cancel_btn", t.tofu_cancel_btn) {
                                dismiss = true;
                            }
                        });
                    });
                    if dismiss {
                        self.close_session(sess_id);
                    } else if trust_relaunch {
                        self.close_session(sess_id);
                        self.config.trust_new_fingerprint = true;
                        self.trigger_connect(Some(sess_target));
                    }
                }
                SessionState::Connected {
                    width, height, fps, ..
                } => {
                    let mut disconnect = false;
                    panel_card(ui, p, |ui| {
                        let pretty = self.display_name_for_target(&sess_target);
                        panel_title(ui, p, &pretty, Some(t.state_stream_established));
                        row_divider(ui, p);
                        if width > 0 && height > 0 {
                            setting_row(
                                ui,
                                p,
                                t.metric_frame_size,
                                Some(&format!("{width} × {height} · {fps} fps")),
                                |_ui| {},
                            );
                        }
                        if let Some((mode, detail)) = path {
                            let label = if detail.is_empty() {
                                mode
                            } else {
                                format!("{mode} ({detail})")
                            };
                            setting_row(ui, p, t.metric_conn_path, Some(&label), |_ui| {});
                        }
                        if let Some(rtt) = stats.rtt_ms {
                            setting_row(ui, p, t.metric_rtt, Some(&format!("{rtt} ms")), |_ui| {});
                        }
                        if stats.frames_received > 0 {
                            let mb = stats.bytes_received as f64 / (1024.0 * 1024.0);
                            let summary = received_frames_mb(self.lang, stats.frames_received, mb);
                            setting_row(ui, p, t.metric_rx_totals, Some(&summary), |_ui| {});
                        }
                        if let Some((fingerprint, _)) = fp {
                            setting_row(
                                ui,
                                p,
                                t.metric_cert_fingerprint,
                                Some(&fingerprint),
                                |_ui| {},
                            );
                        }
                        ui.add_space(8.0);
                        if danger_button(
                            ui,
                            p,
                            "disconnect_active_session",
                            t.btn_disconnect_session,
                            false,
                        ) {
                            disconnect = true;
                        }
                    });
                    if disconnect {
                        self.close_session(sess_id);
                    }
                }
                _ => {}
            }
        }

        let recent_rows = self.visible_recent_rows();
        if !recent_rows.is_empty() {
            ui.add_space(18.0);
            ui.horizontal(|ui| {
                ui.add_space(2.0);
                ui.label(
                    RichText::new(t.quick_targets_title)
                        .font(font_semibold(p.sz(13.0)))
                        .color(p.ink_secondary),
                );
            });
            ui.add_space(6.0);

            let mut connect_code: Option<String> = None;
            let mut remove_code: Option<String> = None;
            panel_card(ui, p, |ui| {
                for (idx, (name, addr)) in recent_rows.iter().enumerate() {
                    if idx > 0 {
                        row_divider(ui, p);
                    }
                    let pretty = format_host_display(addr);
                    let sub = (name.trim() != addr && name.trim() != pretty)
                        .then_some(pretty.as_str());
                    let title = if sub.is_some() {
                        name.as_str()
                    } else {
                        pretty.as_str()
                    };
                    setting_row(ui, p, title, sub, |ui| {
                        if secondary_button(
                            ui,
                            p,
                            &format!("recent_remove_{idx}"),
                            t.btn_remove,
                        ) {
                            remove_code = Some(addr.clone());
                        }
                        if primary_button(
                            ui,
                            p,
                            &format!("recent_connect_{idx}"),
                            t.btn_connect_now,
                            true,
                        ) {
                            connect_code = Some(addr.clone());
                        }
                    });
                }
            });
            if let Some(code) = remove_code {
                self.remove_recent_target(&code);
            } else if let Some(code) = connect_code {
                self.trigger_connect(Some(code));
            }
        }
    }

    fn render_settings_tab(&mut self, ui: &mut Ui, p: &Palette) {
        let t = catalog(self.lang);
        self.cloud.set_language(self.lang);
        let mut next_lang_choice: Option<UiLanguage> = None;
        let mut visual_prefs_changed = false;

        page_header(ui, p, t.settings_title, "", |_ui| {});

        panel_card(ui, p, |ui| {
            panel_title(ui, p, t.visual_card_title, None);
            row_divider(ui, p);

            setting_row(ui, p, t.row_language_title, None, |ui| {
                let cur = self.lang.index().min(1);
                let next = segmented(ui, p, "set_ui_language", &UiLanguage::SEGMENT_LABELS, cur);
                if next != cur {
                    next_lang_choice = Some(match next {
                        0 => UiLanguage::ZhCn,
                        _ => UiLanguage::EnUs,
                    });
                }
            });
            row_divider(ui, p);

            setting_row(ui, p, t.row_appearance_title, None, |ui| {
                let cur = match self.appearance {
                    AppearanceMode::FollowSystem => 0,
                    AppearanceMode::Light => 1,
                    AppearanceMode::Dark => 2,
                };
                let next = segmented(ui, p, "set_theme_mode", &t.appearance_segments, cur);
                let next_mode = match next {
                    0 => AppearanceMode::FollowSystem,
                    1 => AppearanceMode::Light,
                    _ => AppearanceMode::Dark,
                };
                if next_mode != self.appearance {
                    self.appearance = next_mode;
                    visual_prefs_changed = true;
                }
            });
            row_divider(ui, p);

            setting_row(ui, p, t.row_accent_title, None, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    for (i, (_, swatch)) in ACCENT_SWATCHES.iter().enumerate().rev() {
                        let is_sel = self.accent_color_idx == i;
                        let (rect, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
                        let resp = ui
                            .interact(
                                rect,
                                ui.make_persistent_id(("swatch", i)),
                                Sense::click(),
                            )
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .on_hover_text(t.accent_swatch_names[i]);

                        ui.painter().circle_filled(rect.center(), 9.5, *swatch);
                        if is_sel {
                            ui.painter()
                                .circle_stroke(rect.center(), 11.8, stroke_px(2.0, *swatch));
                        } else if resp.hovered() {
                            ui.painter().circle_stroke(
                                rect.center(),
                                11.2,
                                stroke_px(1.2, p.border_strong),
                            );
                        }
                        if resp.clicked() && self.accent_color_idx != i {
                            self.accent_color_idx = i;
                            visual_prefs_changed = true;
                        }
                    }
                });
            });
            row_divider(ui, p);

            setting_row(ui, p, t.row_scale_title, None, |ui| {
                let next_scale = segmented(
                    ui,
                    p,
                    "set_text_scale",
                    &t.scale_segments,
                    self.text_scale,
                );
                if next_scale != self.text_scale {
                    self.text_scale = next_scale;
                    visual_prefs_changed = true;
                }
            });
        });

        ui.add_space(14.0);
        self.cloud.render_server_settings_card(ui, p);

        if let Some(lang) = next_lang_choice {
            self.set_language(lang);
        } else if visual_prefs_changed {
            self.persist_ui_prefs();
        }
    }

    fn render_about_tab(&mut self, ui: &mut Ui, p: &Palette) {
        let t = catalog(self.lang);
        page_header(ui, p, t.about_title, "", |_ui| {});

        panel_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.set_min_height((48.0 * p.scale).round());
                let (icon_rect, _) =
                    ui.allocate_exact_size(Vec2::splat((44.0 * p.scale).round()), Sense::hover());
                draw_brand_mark(ui.painter(), icon_rect, p.accent);
                ui.add_space(12.0);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(
                        RichText::new(t.app_brand_name)
                            .font(font_semibold(p.sz(18.0)))
                            .color(p.ink_primary),
                    );
                    ui.label(
                        RichText::new(t.about_hero_tagline)
                            .font(font_regular(p.sz(12.0)))
                            .color(p.ink_secondary),
                    );
                });
            });
            row_divider(ui, p);
            ui.label(
                RichText::new(format!("v{}", env!("CARGO_PKG_VERSION")))
                    .font(font_regular(p.sz(12.0)))
                    .color(p.ink_tertiary),
            );
        });

        // GitHub repository link (no official website).
        ui.add_space(10.0);
        panel_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("GitHub")
                        .font(font_medium(p.sz(13.5)))
                        .color(p.ink_primary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let resp = ui
                        .add(egui::Label::new(
                            RichText::new("zhb1122/xuanxuan")
                                .font(font_medium(p.sz(13.0)))
                                .color(p.accent),
                        ).sense(Sense::click()))
                        .on_hover_cursor(CursorIcon::PointingHand);
                    if resp.clicked() {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(UPDATE_PAGE));
                    }
                });
            });
        });

        // Update check / install section.
        ui.add_space(10.0);
        self.render_update_section(ui, p);
    }

    fn render_update_section(&mut self, ui: &mut Ui, p: &Palette) {
        let zh = matches!(self.lang, UiLanguage::ZhCn);
        let ja = matches!(self.lang, UiLanguage::JaJp);
        let status = self.updater.status();
        let mut do_check = false;
        let mut do_install = None;
        panel_card(ui, p, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(if zh { "软件更新" } else if ja { "ソフトウェア更新" } else { "Software Updates" })
                        .font(font_medium(p.sz(13.5)))
                        .color(p.ink_primary),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| match &status {
                    UpdateStatus::Idle => {
                        if ui.button(if zh { "检查更新" } else if ja { "更新を確認" } else { "Check for updates" }).clicked() {
                            do_check = true;
                        }
                    }
                    UpdateStatus::Checking => {
                        ui.label(RichText::new(if zh { "正在检查更新…" } else if ja { "確認中…" } else { "Checking…" }).color(p.ink_secondary));
                        ui.ctx().request_repaint_after(Duration::from_millis(300));
                    }
                    UpdateStatus::UpToDate => {
                        ui.label(RichText::new(if zh { "已是最新版本" } else if ja { "最新です" } else { "Up to date" }).color(p.ink_secondary));
                        if ui.button(if zh { "重新检查" } else if ja { "再確認" } else { "Re-check" }).clicked() {
                            do_check = true;
                        }
                    }
                    UpdateStatus::Available(info) => {
                        if ui.button(if zh { "立即更新" } else if ja { "今すぐ更新" } else { "Update now" }).clicked() {
                            do_install = Some(info.clone());
                        }
                        ui.label(
                            RichText::new(if zh {
                                format!("发现新版本 v{}", info.version)
                            } else if ja {
                                format!("新バージョン v{} があります", info.version)
                            } else {
                                format!("New version v{} available", info.version)
                            })
                            .color(p.accent),
                        );
                    }
                    UpdateStatus::Downloading(info) => {
                        ui.label(RichText::new(if zh {
                            format!("正在下载更新 v{}…", info.version)
                        } else if ja {
                            format!("v{} をダウンロード中…", info.version)
                        } else {
                            format!("Downloading v{}…", info.version)
                        }).color(p.ink_secondary));
                        ui.ctx().request_repaint_after(Duration::from_millis(300));
                    }
                    UpdateStatus::Installing => {
                        ui.label(RichText::new(if zh { "正在安装更新…" } else if ja { "インストール中…" } else { "Installing…" }).color(p.ink_secondary));
                        ui.ctx().request_repaint_after(Duration::from_millis(300));
                    }
                    UpdateStatus::Error(err) => {
                        if ui.button(if zh { "重试" } else if ja { "再試行" } else { "Retry" }).clicked() {
                            do_check = true;
                        }
                        ui.label(
                            RichText::new(format!(
                                "{}{}",
                                if zh { "检查失败：" } else if ja { "確認失敗: " } else { "Check failed: " },
                                err
                            ))
                            .color(p.ink_secondary),
                        );
                    }
                });
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "{} v{}",
                    if zh { "当前版本" } else if ja { "現在のバージョン" } else { "Current version" },
                    env!("CARGO_PKG_VERSION")
                ))
                .font(font_regular(p.sz(12.0)))
                .color(p.ink_tertiary),
            );
        });
        if do_check {
            self.updater.start_check(env!("CARGO_PKG_VERSION"));
        }
        if let Some(info) = do_install {
            self.updater.start_install(info);
        }
    }

    pub fn render_access_password_modal(&mut self, ctx: &Context, p: &Palette) {
        if self.password_modal.is_none() {
            return;
        }
        let t = catalog(self.lang);
        let screen = ctx.screen_rect();

        let mut close_modal = ctx.input(|i| i.key_pressed(Key::Escape));
        let mut submit_modal = false;

        Area::new(Id::new("rc_access_pw_scrim"))
            .order(Order::Middle)
            .fixed_pos(screen.min)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
                ui.painter()
                    .rect_filled(rect, Rounding::ZERO, Color32::from_black_alpha(120));
                if resp.clicked() {
                    close_modal = true;
                }
            });

        let modal_w = (390.0 * p.scale).clamp(330.0, (screen.width() - 40.0).max(300.0));
        let modal_pos = Pos2::new(
            (screen.center().x - modal_w * 0.5).round(),
            (screen.center().y - 108.0 * p.scale).max(36.0).round(),
        );
        let modal_shadow = Shadow {
            offset: Vec2::new(0.0, 10.0),
            blur: 28.0,
            spread: 0.0,
            color: Color32::from_black_alpha(if p.dark { 130 } else { 45 }),
        };

        Area::new(Id::new("rc_access_pw_dialog"))
            .order(Order::Foreground)
            .fixed_pos(modal_pos)
            .show(ctx, |ui| {
                Frame {
                    fill: p.panel_bg,
                    rounding: Rounding::same(14.0),
                    stroke: stroke_px(1.0, p.border_strong),
                    shadow: modal_shadow,
                    inner_margin: Margin::symmetric(22.0, 20.0),
                    ..Default::default()
                }
                .show(ui, |ui| {
                    let inner_w = (modal_w - 44.0).max(240.0);
                    ui.set_width(inner_w);

                    if let Some(modal) = self.password_modal.as_mut() {
                        let formatted_code = format_device_code(&modal.target_code)
                            .unwrap_or_else(|_| modal.target_code.clone());
                        panel_title(
                            ui,
                            p,
                            access_pw_modal_title(self.lang),
                            Some(&formatted_code),
                        );

                        let input_h = (38.0 * p.scale).round();
                        let toggle_lbl = access_pw_show_label(self.lang, modal.show_password);
                        let toggle_reserve = (66.0 * p.scale).ceil();
                        let pw_w = (inner_w - toggle_reserve - 8.0).max(150.0);

                        ui.horizontal(|ui| {
                            ui.set_min_height(input_h);
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let resp = capsule_input(
                                ui,
                                p,
                                "modal_access_pw_input",
                                &mut modal.password,
                                t.hint_access_password,
                                pw_w,
                                input_h,
                                InputIcon::Lock,
                                false,
                                !modal.show_password,
                            );
                            if modal.needs_focus {
                                resp.request_focus();
                                modal.needs_focus = false;
                            }
                            if resp.changed() {
                                modal.error = None;
                            }
                            if (resp.lost_focus() || resp.has_focus())
                                && ui.input(|i| i.key_pressed(Key::Enter))
                            {
                                submit_modal = true;
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if secondary_button(ui, p, "modal_pw_toggle_vis", toggle_lbl) {
                                    modal.show_password = !modal.show_password;
                                }
                            });
                        });

                        if let Some(ref err) = modal.error {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(err)
                                    .font(font_regular(p.sz(12.0)))
                                    .color(STATUS_DANGER),
                            );
                        }

                        ui.add_space(16.0);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            if primary_button(
                                ui,
                                p,
                                "modal_pw_confirm_btn",
                                t.btn_connect_now,
                                true,
                            ) {
                                submit_modal = true;
                            }
                            if secondary_button(
                                ui,
                                p,
                                "modal_pw_cancel_btn",
                                t.btn_cancel_connect,
                            ) {
                                close_modal = true;
                            }
                        });
                    }
                });
            });

        if close_modal {
            self.password_modal = None;
            return;
        }
        if submit_modal {
            self.submit_access_password_modal();
        }
    }
}

impl eframe::App for RemoteCraftApp {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.poll_tray_events();
        // Intercept the window-close request: X hides the GUI to the system tray while the
        // background service keeps running; only the tray "退出" item really terminates.
        if !self.really_quit && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
        crate::launch::mark_frame(ctx);
        let desired_title = catalog(self.lang).app_brand_name;
        if self.last_viewport_title != Some(desired_title) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(desired_title.to_string()));
            self.last_viewport_title = Some(desired_title);
        }
        self.cloud.set_language(self.lang);
        self.cloud.poll();
        // Auto-resume sharing across restarts: a cold start schedules a password Lock,
        // which would otherwise leave the device unconnectable (401) until the user
        // manually opens the window and starts sharing again. When the user left
        // sharing enabled, mirror the start button once so the saved access code is
        // pushed back to the coordinator.
        if !self.cloud_auto_started
            && self.auto_start_sharing
            && crate::service::sharing_enabled()
        {
            self.cloud_auto_started = true;
            self.cloud.start(&crate::session::ConnectConfig::default());
        }
        if self.cloud.is_running() || self.cloud.password_busy {
            ctx.request_repaint_after(Duration::from_millis(200));
        }

        self.poll_sessions();
        if self.active_session_count() > 0 {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else {
            let (screen_ok, ax_ok) = self.cached_permissions_status();
            if !(screen_ok && ax_ok) || self.active_tab == AppTab::Pairing {
                ctx.request_repaint_after(Duration::from_millis(1000));
            }
        }

        let p = self.current_palette(ctx);
        self.theme_cache.apply_if_changed(ctx, &p);

        SidePanel::left("remotecraft_rail")
            .exact_width((214.0 * p.scale).round())
            .resizable(false)
            .frame(Frame {
                fill: p.rail_bg,
                stroke: stroke_px(1.0, p.rail_border),
                inner_margin: Margin {
                    left: 13.0,
                    right: 13.0,
                    top: 0.0,
                    bottom: 14.0,
                },
                ..Default::default()
            })
            .show(ctx, |ui| {
                self.render_sidebar(ui, &p);
            });

        CentralPanel::default()
            .frame(Frame {
                fill: p.canvas_bg,
                inner_margin: Margin {
                    left: 28.0,
                    right: 28.0,
                    top: 0.0,
                    bottom: 20.0,
                },
                ..Default::default()
            })
            .show(ctx, |ui| self.render_workspace(ui, &p));

        self.render_access_password_modal(ctx, &p);
        if self.password_modal.is_some() {
            ctx.request_repaint();
        }
    }
}

pub(crate) fn connecting_step_label(
    lang: UiLanguage,
    elapsed_secs: f32,
    has_path: bool,
    handshake_connected: bool,
) -> &'static str {
    match lang {
        UiLanguage::ZhCn => {
            if handshake_connected || elapsed_secs >= 2.6 {
                "正在准备远程桌面画面"
            } else if has_path || elapsed_secs >= 1.2 {
                "正在建立端到端加密通道"
            } else {
                "正在经打洞服务器交换地址"
            }
        }
        UiLanguage::EnUs => {
            if handshake_connected || elapsed_secs >= 2.6 {
                "Preparing remote desktop"
            } else if has_path || elapsed_secs >= 1.2 {
                "Establishing encrypted QUIC channel"
            } else {
                "Exchanging hole-punching candidates"
            }
        }
        UiLanguage::JaJp => {
            if handshake_connected || elapsed_secs >= 2.6 {
                "リモート画面を準備中"
            } else if has_path || elapsed_secs >= 1.2 {
                "暗号化チャネルを確立中"
            } else {
                "ホールパンチング候補を交換中"
            }
        }
    }
}

fn find_pingfang_ttc() -> Option<String> {
    let direct = "/System/Library/Fonts/PingFang.ttc";
    if std::path::Path::new(direct).exists() {
        return Some(direct.to_string());
    }
    let assets_root = std::path::Path::new("/System/Library/AssetsV2");
    if let Ok(entries) = std::fs::read_dir(assets_root) {
        for entry in entries.flatten() {
            if entry
                .file_name()
                .to_string_lossy()
                .starts_with("com_apple_MobileAsset_Font")
            {
                if let Ok(sub_entries) = std::fs::read_dir(entry.path()) {
                    for asset_dir in sub_entries.flatten() {
                        let candidate = asset_dir.path().join("AssetData/PingFang.ttc");
                        if candidate.exists() {
                            return Some(candidate.to_string_lossy().to_string());
                        }
                    }
                }
            }
        }
    }
    None
}

pub(crate) fn find_ttc_face_index(ttc: &[u8], postscript_name: &str) -> Option<u32> {
    let read_u16 = |off: usize| -> Option<u16> {
        Some(u16::from_be_bytes(ttc.get(off..off + 2)?.try_into().ok()?))
    };
    let read_u32 = |off: usize| -> Option<u32> {
        Some(u32::from_be_bytes(ttc.get(off..off + 4)?.try_into().ok()?))
    };
    if ttc.get(0..4)? != b"ttcf" {
        return None;
    }
    let num_fonts = read_u32(8)?.min(64);
    for idx in 0..num_fonts {
        let sfnt_off = read_u32(12 + (idx as usize) * 4)? as usize;
        let num_tables = read_u16(sfnt_off + 4)?.min(128) as usize;
        let mut name_table_off = None;
        for t in 0..num_tables {
            let rec = sfnt_off + 12 + t * 16;
            if ttc.get(rec..rec + 4)? == b"name" {
                name_table_off = Some(read_u32(rec + 8)? as usize);
                break;
            }
        }
        let Some(nt) = name_table_off else {
            continue;
        };
        let count = read_u16(nt + 2)?.min(512) as usize;
        let str_storage = nt.checked_add(read_u16(nt + 4)? as usize)?;
        for n in 0..count {
            let rec = nt + 6 + n * 12;
            let pid = read_u16(rec)?;
            let eid = read_u16(rec + 2)?;
            let nid = read_u16(rec + 6)?;
            if nid != 6 {
                continue;
            }
            let len = read_u16(rec + 8)? as usize;
            let roff = read_u16(rec + 10)? as usize;
            let start = str_storage.checked_add(roff)?;
            let slice = ttc.get(start..start.checked_add(len)?)?;
            if pid == 3 && len % 2 == 0 {
                let decoded: String = slice
                    .chunks_exact(2)
                    .map(|b| u16::from_be_bytes([b[0], b[1]]))
                    .scan((), |_, u| {
                        Some(char::from_u32(u as u32).unwrap_or('\u{FFFD}'))
                    })
                    .collect();
                if decoded == postscript_name {
                    return Some(idx);
                }
            } else if pid == 1 && eid == 0 && slice == postscript_name.as_bytes() {
                return Some(idx);
            }
        }
    }
    None
}

struct NativeFontBytes {
    pingfang: Option<Vec<u8>>,
    hiragino: Option<Vec<u8>>,
    fallback: Option<Vec<u8>>,
    fallback_bold: Option<Vec<u8>>,
    mono: Option<Vec<u8>>,
}

fn native_font_bytes() -> &'static NativeFontBytes {
    static FONTS: std::sync::OnceLock<NativeFontBytes> = std::sync::OnceLock::new();
    FONTS.get_or_init(|| {
        let pingfang = find_pingfang_ttc().and_then(|path| std::fs::read(&path).ok());
        let hiragino = std::fs::read("/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc").ok();
        let fallback = if pingfang.is_none() {
            let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string());
            let win_cjk = [
                format!(r"{windir}\Fonts\msyh.ttc"),
                format!(r"{windir}\Fonts\msyh.ttf"),
                format!(r"{windir}\Fonts\simsun.ttc"),
                format!(r"{windir}\Fonts\simhei.ttf"),
                format!(r"{windir}\Fonts\Deng.ttf"),
            ];
            MACOS_JA_CJK_FONT_CANDIDATES
                .iter()
                .find_map(|path| std::fs::read(path).ok())
                .or_else(|| win_cjk.iter().find_map(|path| std::fs::read(path).ok()))
        } else {
            None
        };
        let fallback_bold = if pingfang.is_none() {
            let windir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string());
            let win_bold = [
                format!(r"{windir}\Fonts\msyhbd.ttc"),
                format!(r"{windir}\Fonts\msyhbd.ttf"),
                format!(r"{windir}\Fonts\Dengb.ttf"),
            ];
            win_bold.iter().find_map(|path| std::fs::read(path).ok())
        } else {
            None
        };
        let windir_mono = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".to_string());
        let win_consolas = format!(r"{windir_mono}\Fonts\consola.ttf");
        let mono = [
            "/System/Library/Fonts/Menlo.ttc",
            "/System/Library/Fonts/SFNSMono.ttf",
            "/System/Library/Fonts/Monaco.ttf",
            win_consolas.as_str(),
        ]
        .iter()
        .find_map(|path| std::fs::read(path).ok());
        NativeFontBytes {
            pingfang,
            hiragino,
            fallback,
            fallback_bold,
            mono,
        }
    })
}

fn macos_font_definitions() -> egui::FontDefinitions {
    let bytes = native_font_bytes();
    let mut fonts = egui::FontDefinitions::default();
    let mut primary_cjk_key = None;
    let has_hiragino = if let Some(hiragino) = &bytes.hiragino {
        fonts
            .font_data
            .insert("ja_hiragino".into(), egui::FontData::from_static(hiragino));
        true
    } else {
        false
    };
    if let Some(pingfang) = &bytes.pingfang {
        let reg_idx = find_ttc_face_index(pingfang, "PingFangSC-Regular").unwrap_or(3);
        let med_idx = find_ttc_face_index(pingfang, "PingFangSC-Medium").unwrap_or(7);
        let semi_idx = find_ttc_face_index(pingfang, "PingFangSC-Semibold").unwrap_or(11);
        for (name, index) in [
            ("pf_regular", reg_idx),
            ("pf_medium", med_idx),
            ("pf_semibold", semi_idx),
        ] {
            let mut face = egui::FontData::from_static(pingfang);
            face.index = index;
            fonts.font_data.insert(name.into(), face);
        }
        let prop = fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default();
        prop.insert(0, "pf_regular".into());
        if has_hiragino {
            prop.insert(1, "ja_hiragino".into());
        }
        let mut med_chain = vec!["pf_medium".into(), "pf_regular".into()];
        let mut semi_chain = vec!["pf_semibold".into(), "pf_regular".into()];
        if has_hiragino {
            med_chain.push("ja_hiragino".into());
            semi_chain.push("ja_hiragino".into());
        }
        fonts
            .families
            .insert(egui::FontFamily::Name("medium".into()), med_chain);
        fonts
            .families
            .insert(egui::FontFamily::Name("semibold".into()), semi_chain);
        primary_cjk_key = Some("pf_regular".to_owned());
    } else {
        if let Some(fallback) = &bytes.fallback {
            fonts
                .font_data
                .insert("cjk_fallback".into(), egui::FontData::from_static(fallback));
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "cjk_fallback".into());
            primary_cjk_key = Some("cjk_fallback".to_owned());
        }
        let proportional = fonts
            .families
            .get(&egui::FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();
        let mut semi_chain = proportional.clone();
        if let Some(bold) = &bytes.fallback_bold {
            fonts.font_data.insert(
                "cjk_fallback_bold".into(),
                egui::FontData::from_static(bold),
            );
            semi_chain.insert(0, "cjk_fallback_bold".into());
        }
        fonts
            .families
            .insert(egui::FontFamily::Name("medium".into()), proportional);
        fonts
            .families
            .insert(egui::FontFamily::Name("semibold".into()), semi_chain);
    }
    if let Some(mono) = &bytes.mono {
        fonts
            .font_data
            .insert("mac_mono".into(), egui::FontData::from_static(mono));
        fonts
            .families
            .entry(egui::FontFamily::Monospace)
            .or_default()
            .insert(0, "mac_mono".into());
    }
    if let Some(cjk_key) = primary_cjk_key {
        let mono_fam = fonts.families.entry(egui::FontFamily::Monospace).or_default();
        mono_fam.push(cjk_key);
        if has_hiragino {
            mono_fam.push("ja_hiragino".into());
        }
    }
    fonts
}

pub(crate) fn load_macos_fonts(ctx: &egui::Context) -> bool {
    let key = egui::Id::new("remotecraft_native_fonts_installed");
    let install = ctx.data_mut(|data| {
        if data.get_temp::<bool>(key).unwrap_or(false) {
            false
        } else {
            data.insert_temp(key, true);
            true
        }
    });
    if install {
        ctx.set_fonts(macos_font_definitions());
    }
    install
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app(state_dir: PathBuf) -> RemoteCraftApp {
        let config_path = state_dir.join("devices.json").to_string_lossy().to_string();
        let (devices, load_error) = match DeviceList::load(&config_path) {
            Ok(d) => (d, None),
            Err(e) => (DeviceList::default(), Some(e)),
        };
        let storage_read_only = load_error.is_some();
        RemoteCraftApp {
            state_dir: state_dir.clone(),
            lang: UiLanguage::ZhCn,
            devices,
            config: ConnectConfig::default(),
            sessions: Vec::new(),
            active_session_id: None,
            next_session_id: 1,
            composing_new_session: false,
            config_path,
            ui_error: load_error,
            storage_read_only,
            cloud: CloudPanel::from_dir(state_dir),
            active_tab: AppTab::Connect,
            accent_color_idx: 0,
            appearance: AppearanceMode::Light,
            text_scale: 0,
            theme_cache: ThemeCache::default(),
            auto_start_sharing: true,
            cloud_auto_started: false,
            background_service_checked: true,
            saved_window_pos: None,
            saved_window_size: None,
            last_window_geometry_check: Instant::now(),
            password_modal: None,
            last_viewport_title: None,
            perm_cache: Some((Instant::now(), true, true)),
            dismissed_recent: Vec::new(),
            connect_notice: None,
            updater: Updater::new(),
            ctx: Context::default(),
            really_quit: false,
            tray_show_id: None,
            tray_quit_id: None,
            tray: None,
        }
    }

    #[test]
    fn connect_requires_nine_digit_device_id_and_opens_password_modal() {
        let dir = std::env::temp_dir().join(format!("rc-oss-app-{}", uuid::Uuid::new_v4()));
        let mut app = test_app(dir.clone());

        // Direct IP:port is closed-source; open-source connects strictly by 9-digit device ID.
        app.trigger_connect(Some("127.0.0.1:9001".into()));
        assert!(app.password_modal.is_none());
        assert!(app.ui_error.is_some());

        // Valid 9-digit device ID opens the access password modal without spawning yet.
        app.trigger_connect(Some("662 754 485".into()));
        assert!(app.ui_error.is_none());
        let modal = app.password_modal.as_ref().expect("modal opened");
        assert_eq!(modal.target_code, "662754485");

        // Too-short access code is rejected in-modal.
        app.password_modal.as_mut().unwrap().password = "123".into();
        assert!(!app.submit_access_password_modal());
        assert!(app.password_modal.as_ref().unwrap().error.is_some());

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unreadable_devices_file_stays_read_only_and_recent_removal_clears_cached_code() {
        let dir = std::env::temp_dir().join(format!("rc-oss-ro-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let bad_file = dir.join("devices.json");
        std::fs::write(&bad_file, "{broken").unwrap();

        let mut ro_app = test_app(dir.clone());
        assert!(ro_app.storage_read_only);
        assert!(ro_app.ui_error.is_some());
        let mut candidate = DeviceList::default();
        candidate.add("Test", "662754485");
        assert!(!ro_app.save_devices(candidate));
        assert_eq!(std::fs::read_to_string(&bad_file).unwrap(), "{broken");
        let _ = std::fs::remove_dir_all(dir);

        let clean_dir =
            std::env::temp_dir().join(format!("rc-oss-recent-{}", uuid::Uuid::new_v4()));
        let mut app = test_app(clean_dir.clone());
        remotecraft_cloud::rendezvous::save_peer_access_code(
            &clean_dir,
            "000 000 102",
            "654 321",
        )
        .unwrap();
        let mut list = DeviceList::default();
        list.add("Office PC", "000000102");
        assert!(app.save_devices(list));
        assert_eq!(app.visible_recent_rows().len(), 1);

        app.remove_recent_target("000 000 102");
        assert!(app.visible_recent_rows().is_empty());
        assert_eq!(
            remotecraft_cloud::rendezvous::load_peer_access_code(&clean_dir, "000000102").unwrap(),
            None
        );
        let _ = std::fs::remove_dir_all(clean_dir);
    }

    #[test]
    fn all_open_source_tabs_and_modal_render_across_languages_and_themes() {
        let dir = std::env::temp_dir().join(format!("rc-oss-render-{}", uuid::Uuid::new_v4()));
        let mut app = test_app(dir.clone());
        app.cloud.device_code = Some("662754485".into());
        app.cloud.local_access_code = Some("123456".into());
        app.cloud.guest_access_enabled = true;

        let ctx = egui::Context::default();
        load_macos_fonts(&ctx);

        for lang in UiLanguage::ALL {
            app.set_language(lang);
            for appearance in [AppearanceMode::Light, AppearanceMode::Dark] {
                app.appearance = appearance;
                for size in [Vec2::new(880.0, 600.0), Vec2::new(1040.0, 740.0)] {
                    for tab in [
                        AppTab::Connect,
                        AppTab::Pairing,
                        AppTab::Settings,
                        AppTab::About,
                    ] {
                        app.active_tab = tab;
                        app.password_modal = (tab == AppTab::Connect).then(|| AccessPasswordModal {
                            target_code: "662754485".into(),
                            password: "123456".into(),
                            show_password: true,
                            error: None,
                            needs_focus: false,
                        });
                        let raw = egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
                            ..Default::default()
                        };
                        let output = ctx.run(raw, |ctx| {
                            let p = app.current_palette(ctx);
                            app.theme_cache.apply_if_changed(ctx, &p);
                            SidePanel::left("test_rail")
                                .exact_width(214.0)
                                .show(ctx, |ui| app.render_sidebar(ui, &p));
                            CentralPanel::default().show(ctx, |ui| app.render_workspace(ui, &p));
                            app.render_access_password_modal(ctx, &p);
                        });
                        assert!(
                            !output.shapes.is_empty(),
                            "empty frame for {lang:?} {appearance:?} {tab:?}"
                        );
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn multi_session_switcher_and_visual_prefs_persistence_work_cleanly() {
        let dir = std::env::temp_dir().join(format!("rc-oss-sw-{}", uuid::Uuid::new_v4()));
        let mut app = test_app(dir.clone());
        app.sessions.push(ManagedSession::new(
            1,
            "662754485".into(),
            ConnectConfig::default(),
            SessionState::Connected {
                host_name: "662754485".into(),
                width: 1920,
                height: 1080,
                fps: 60,
            },
            ViewerProcess::mock_for_test(1920, 1080, 60),
        ));
        app.sessions.push(ManagedSession::new(
            2,
            "890310048".into(),
            ConnectConfig::default(),
            SessionState::Connected {
                host_name: "890310048".into(),
                width: 2560,
                height: 1440,
                fps: 60,
            },
            ViewerProcess::mock_for_test(2560, 1440, 60),
        ));
        app.focus_session(2);
        assert_eq!(app.active_session_id, Some(2));
        app.composing_new_session = true;
        app.focus_session(1);
        assert_eq!(app.active_session_id, Some(1));
        assert!(!app.composing_new_session);

        let ctx = egui::Context::default();
        load_macos_fonts(&ctx);
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1040.0, 740.0))),
                ..Default::default()
            },
            |ctx| {
                let p = app.current_palette(ctx);
                CentralPanel::default().show(ctx, |ui| app.render_workspace(ui, &p));
            },
        );
        assert!(!out.shapes.is_empty());

        app.appearance = AppearanceMode::Dark;
        app.accent_color_idx = 4;
        app.text_scale = 2;
        app.persist_ui_prefs();
        let prefs = load_ui_prefs(&dir);
        assert_eq!(prefs.appearance, AppearanceMode::Dark);
        assert_eq!(prefs.accent_color_idx, 4);
        assert_eq!(prefs.text_scale, 2);

        app.close_session(1);
        assert_eq!(app.active_session_id, Some(2));
        app.close_session(2);
        assert_eq!(app.active_session_id, None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
