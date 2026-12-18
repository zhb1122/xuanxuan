//! RemoteCraft Studio Design System — Precision macOS Workstation Craft.
//!
//! Features:
//! - GPU-blurred ambient elevation shadows (`epaint::Shadow`) & inner specular highlights
//! - Exact `Galley`-measured controls (zero hardcoded character widths or baseline hacks)
//! - Custom frameless-in-capsule inputs with live macOS focus halos
//! - Bespoke vector iconography, workstation status tiles, and 6-digit pairing keycaps

#![allow(dead_code)]

use egui::epaint::Shadow;
use egui::*;

// ── Curated Workstation Accent Swatches ──

pub const ACCENT_SWATCHES: [(&str, Color32); 6] = [
    ("电光蓝", Color32::from_rgb(37, 99, 235)),   // #2563EB Signal Cobalt
    ("靛青紫", Color32::from_rgb(79, 70, 229)),   // #4F46E5 Indigo
    ("青碧色", Color32::from_rgb(13, 148, 136)),  // #0D9488 Cyan Teal
    ("翠绿色", Color32::from_rgb(5, 150, 105)),   // #059669 Emerald
    ("琥珀橙", Color32::from_rgb(217, 119, 6)),   // #D97706 Amber
    ("石墨灰", Color32::from_rgb(51, 65, 85)),    // #334155 Slate
];

/// Ordered macOS Japanese / CJK system font candidates for Kanji, Hiragana, and Katakana fallback.
pub const MACOS_JA_CJK_FONT_CANDIDATES: [&str; 6] = [
    "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
    "/System/Library/Fonts/Hiragino Sans GB.ttc",
    "/System/Library/Fonts/AppleSDGothicNeo.ttc",
    "/System/Library/Fonts/STHeiti Medium.ttc",
    "/System/Library/Fonts/STHeiti Light.ttc",
    "/Library/Fonts/Arial Unicode.ttf",
];

pub const STATUS_ONLINE: Color32 = Color32::from_rgb(16, 185, 129);  // #10B981
pub const STATUS_WARN: Color32 = Color32::from_rgb(245, 158, 11);    // #F59E0B
pub const STATUS_DANGER: Color32 = Color32::from_rgb(225, 29, 72);   // #E11D48

/// Construct a stroke in egui logical points, without changing its intended width.
#[inline]
pub const fn stroke_px(width: f32, color: Color32) -> Stroke {
    Stroke { width, color }
}

/// Keep a hairline visible at any display density without thickening Retina strokes.
pub fn stroke_at_least_one_pixel(width: f32, color: Color32, pixels_per_point: f32) -> Stroke {
    stroke_px(width.max(1.0 / pixels_per_point), color)
}

/// Snap a logical `Rect` onto physical Retina pixel boundaries so `1.0pt` strokes never alias asymmetrically.
#[inline]
pub fn snap_rect_to_pixels(rect: Rect, ppp: f32) -> Rect {
    let s = ppp.clamp(1.0, 4.0);
    Rect::from_min_max(
        Pos2::new((rect.min.x * s).round() / s, (rect.min.y * s).round() / s),
        Pos2::new((rect.max.x * s).round() / s, (rect.max.y * s).round() / s),
    )
}

/// Tracks the palette inputs that affect egui's global style.
#[derive(Default)]
pub struct ThemeCache {
    previous: Option<(bool, Color32, u32, Option<Theme>)>,
}

impl ThemeCache {
    /// Apply changed colors/scale or a system theme transition; return whether style changed.
    /// Include the system theme even for explicit appearance: egui can switch its
    /// underlying active Style when macOS changes appearance.
    pub fn apply_if_changed(&mut self, ctx: &Context, palette: &Palette) -> bool {
        let key = (palette.dark, palette.accent, palette.scale.to_bits(),
            ctx.input(|input| input.raw.system_theme));
        if self.previous == Some(key) { return false; }
        apply_theme(ctx, palette);
        self.previous = Some(key);
        true
    }
}

/// Complete semantic color + elevation token set for Light & Dark Studio modes.
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub dark: bool,
    pub scale: f32,
    pub canvas_bg: Color32,
    pub rail_bg: Color32,
    pub rail_border: Color32,
    pub rail_active_bg: Color32,
    pub rail_hover_bg: Color32,
    pub panel_bg: Color32,
    pub panel_subtle: Color32,
    pub input_well: Color32,
    pub control_track: Color32,
    pub control_hover: Color32,
    pub seg_active_bg: Color32,
    pub border: Color32,
    pub border_subtle: Color32,
    pub border_strong: Color32,
    pub divider: Color32,
    pub ink_primary: Color32,
    pub ink_secondary: Color32,
    pub ink_tertiary: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub accent_halo: Color32,
    pub danger_soft: Color32,
    /// Reserved background token for success notices; current UI uses status pills.
    #[allow(dead_code)]
    pub success_soft: Color32,
    pub card_shadow: Shadow,
}

impl Palette {
    /// Build the light palette from an accent color and typography scale.
    pub fn light(accent: Color32, scale: f32) -> Self {
        Self {
            dark: false,
            scale,
            canvas_bg: Color32::from_rgb(255, 255, 255),     // #FFFFFF White content surface
            rail_bg: Color32::from_rgb(246, 248, 251),       // #F6F8FB Light sidebar, distinct from white content
            rail_border: Color32::from_rgb(228, 234, 242),   // #E4EAF2
            rail_active_bg: Color32::from_rgb(255, 255, 255),
            rail_hover_bg: Color32::from_rgb(236, 241, 247),
            panel_bg: Color32::from_rgb(255, 255, 255),      // #FFFFFF
            panel_subtle: Color32::from_rgb(247, 249, 252),  // #F7F9FC
            input_well: Color32::from_rgb(243, 246, 250),    // #F3F6FA
            control_track: Color32::from_rgb(232, 236, 242), // #E8ECF2
            control_hover: Color32::from_rgb(238, 242, 247), // #EEF2F7 subtle hover on white
            seg_active_bg: Color32::from_rgb(255, 255, 255),
            border: Color32::from_rgb(210, 218, 229),        // #D2DAE5
            border_subtle: Color32::from_rgb(220, 227, 236),
            border_strong: Color32::from_rgb(182, 194, 210),
            divider: Color32::from_rgb(237, 241, 247),       // #EDF1F7
            ink_primary: Color32::from_rgb(15, 23, 42),      // #0F172A
            ink_secondary: Color32::from_rgb(66, 79, 98),    // #424F62
            ink_tertiary: Color32::from_rgb(120, 132, 152),  // #788498
            accent,
            accent_soft: blend(Color32::WHITE, accent, 0.08),
            accent_halo: Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 36),
            danger_soft: Color32::from_rgb(255, 241, 242),
            success_soft: Color32::from_rgb(236, 253, 245),
            card_shadow: Shadow {
                offset: Vec2::new(0.0, 2.0),
                blur: 12.0,
                spread: 0.0,
                color: Color32::from_black_alpha(14),
            },
        }
    }

    /// Build the dark palette, lifting the accent for contrast on dark surfaces.
    pub fn dark(accent: Color32, scale: f32) -> Self {
        let lifted = blend(accent, Color32::WHITE, 0.14);
        Self {
            dark: true,
            scale,
            canvas_bg: Color32::from_rgb(12, 16, 23),        // #0C1017 Deep studio obsidian
            rail_bg: Color32::from_rgb(16, 22, 31),          // #10161F
            rail_border: Color32::from_rgb(31, 41, 56),      // #1F2938
            rail_active_bg: Color32::from_rgb(28, 37, 52),
            rail_hover_bg: Color32::from_rgb(22, 30, 42),
            panel_bg: Color32::from_rgb(20, 27, 38),         // #141B26
            panel_subtle: Color32::from_rgb(15, 21, 30),     // #0F151E
            input_well: Color32::from_rgb(13, 18, 26),       // #0D121A
            control_track: Color32::from_rgb(27, 36, 50),    // #1B2432
            control_hover: Color32::from_rgb(36, 47, 65),
            seg_active_bg: Color32::from_rgb(45, 58, 79),
            border: Color32::from_rgb(35, 46, 63),           // #232E3F
            border_subtle: Color32::from_rgb(28, 37, 52),
            border_strong: Color32::from_rgb(54, 70, 94),
            divider: Color32::from_rgb(29, 38, 53),
            ink_primary: Color32::from_rgb(241, 245, 249),   // #F1F5F9
            ink_secondary: Color32::from_rgb(148, 163, 184), // #94A3B8
            ink_tertiary: Color32::from_rgb(100, 116, 139),  // #64748B
            accent: lifted,
            accent_soft: blend(Color32::from_rgb(20, 27, 38), lifted, 0.16),
            accent_halo: Color32::from_rgba_unmultiplied(lifted.r(), lifted.g(), lifted.b(), 48),
            danger_soft: Color32::from_rgb(46, 19, 27),
            success_soft: Color32::from_rgb(14, 40, 33),
            card_shadow: Shadow {
                offset: Vec2::new(0.0, 4.0),
                blur: 14.0,
                spread: 0.0,
                color: Color32::from_black_alpha(75),
            },
        }
    }

    /// Scale logical text size and round to the existing half-point rhythm.
    #[inline]
    pub fn sz(&self, pts: f32) -> f32 {
        (pts * self.scale * 2.0).round() * 0.5
    }
}

/// Interpolate RGB channels of two colors; `t` is the tint fraction in 0..=1.
pub fn blend(base: Color32, tint: Color32, t: f32) -> Color32 {
    let inv = 1.0 - t;
    Color32::from_rgb(
        (base.r() as f32 * inv + tint.r() as f32 * t).round() as u8,
        (base.g() as f32 * inv + tint.g() as f32 * t).round() as u8,
        (base.b() as f32 * inv + tint.b() as f32 * t).round() as u8,
    )
}

// ── Typography Helpers ──

/// Create a regular proportional font at a logical point size.
#[inline]
pub fn font_regular(size: f32) -> FontId {
    FontId::proportional(size)
}

/// Select the configured medium face at a logical point size.
#[inline]
pub fn font_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}

/// Select the configured semibold face at a logical point size.
#[inline]
pub fn font_semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

/// Select the configured monospace face at a logical point size.
#[inline]
pub fn font_mono(size: f32) -> FontId {
    FontId::monospace(size)
}

/// Apply theme tokens to egui's global Style.
pub fn apply_theme(ctx: &Context, p: &Palette) {
    let mut style: Style = (*ctx.style()).clone();

    style.spacing.item_spacing = Vec2::new(8.0, 6.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    let mut scroll = style::ScrollStyle::floating();
    scroll.bar_width = 5.5;
    scroll.floating_width = 3.5;
    scroll.floating_allocated_width = 20.5;
    scroll.bar_inner_margin = 4.0;
    scroll.bar_outer_margin = 3.0;
    scroll.foreground_color = true;
    scroll.dormant_background_opacity = 0.0;
    scroll.active_background_opacity = 0.0;
    scroll.interact_background_opacity = 0.0;
    scroll.dormant_handle_opacity = 0.0;
    scroll.active_handle_opacity = if p.dark { 0.14 } else { 0.07 };
    scroll.interact_handle_opacity = if p.dark { 0.34 } else { 0.22 };
    style.spacing.scroll = scroll;

    style.text_styles.insert(TextStyle::Body, font_regular(p.sz(13.5)));
    style.text_styles.insert(TextStyle::Button, font_medium(p.sz(13.0)));
    style.text_styles.insert(TextStyle::Small, font_regular(p.sz(12.0)));
    style.text_styles.insert(TextStyle::Heading, font_semibold(p.sz(19.0)));
    style.text_styles.insert(TextStyle::Monospace, font_mono(p.sz(13.0)));

    style.visuals.dark_mode = p.dark;
    style.visuals.window_fill = p.canvas_bg;
    style.visuals.panel_fill = p.canvas_bg;
    style.visuals.extreme_bg_color = p.input_well;
    style.visuals.faint_bg_color = p.panel_subtle;
    style.visuals.override_text_color = Some(p.ink_primary);
    style.visuals.selection.bg_fill = blend(p.panel_bg, p.accent, 0.25);
    style.visuals.selection.stroke = stroke_px(1.5, p.accent);
    style.visuals.hyperlink_color = p.accent;

    style.visuals.widgets.noninteractive.bg_fill = p.panel_bg;
    style.visuals.widgets.noninteractive.fg_stroke = stroke_px(1.0, p.ink_secondary);
    style.visuals.widgets.noninteractive.bg_stroke = stroke_px(1.0, p.border);
    style.visuals.widgets.noninteractive.rounding = Rounding::same(8.0);

    style.visuals.widgets.inactive.bg_fill = p.input_well;
    style.visuals.widgets.inactive.fg_stroke = stroke_px(1.0, p.ink_primary);
    style.visuals.widgets.inactive.bg_stroke = stroke_px(1.0, p.border);
    style.visuals.widgets.inactive.rounding = Rounding::same(8.0);

    style.visuals.widgets.hovered.bg_fill = p.control_hover;
    style.visuals.widgets.hovered.fg_stroke = stroke_px(1.0, p.ink_primary);
    style.visuals.widgets.hovered.bg_stroke = stroke_px(1.0, p.border_strong);
    style.visuals.widgets.hovered.rounding = Rounding::same(8.0);

    style.visuals.widgets.active.bg_fill = p.panel_bg;
    style.visuals.widgets.active.fg_stroke = stroke_px(1.0, p.ink_primary);
    style.visuals.widgets.active.bg_stroke = stroke_px(1.5, p.accent);
    style.visuals.widgets.active.rounding = Rounding::same(8.0);

    ctx.tessellation_options_mut(|opts| {
        opts.bezier_tolerance = 0.02;
        opts.round_text_to_pixels = true;
    });

    ctx.set_style(style);
}

// ── Window Titlebar Drag Strip (macOS Fullsize Content View) ──

/// Reserve a titlebar region that drags or toggles maximization of the native window.
pub fn window_drag_strip(ui: &mut Ui, height: f32) {
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, height), Sense::hover());
    let resp = ui.interact(rect, ui.make_persistent_id("macos_drag_strip"), Sense::click_and_drag());
    if resp.drag_started() {
        ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
    }
    if resp.double_clicked() {
        let is_max = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        ui.ctx().send_viewport_cmd(ViewportCommand::Maximized(!is_max));
    }
}

// ── Elevated Card & Recessed Surface Containers ──

/// Render content in the shared elevated card surface.
pub fn panel_card(ui: &mut Ui, p: &Palette, content: impl FnOnce(&mut Ui)) {
    Frame {
        fill: p.panel_bg,
        rounding: Rounding::same(12.0),
        stroke: stroke_px(1.0, p.border),
        shadow: p.card_shadow,
        inner_margin: Margin::symmetric(16.0, 12.0),
        ..Default::default()
    }
    .show(ui, |ui| {
        let w = ui.available_width();
        ui.vertical(|ui| {
            ui.set_width(w);
            content(ui);
        });
    });
}

/// Render content in the shared recessed surface.
pub fn inset_box(ui: &mut Ui, p: &Palette, content: impl FnOnce(&mut Ui)) {
    Frame {
        fill: p.panel_subtle,
        rounding: Rounding::same(9.0),
        stroke: stroke_px(1.0, p.border_subtle),
        inner_margin: Margin::symmetric(12.0, 9.5),
        ..Default::default()
    }
    .show(ui, |ui| {
        let w = ui.available_width();
        ui.vertical(|ui| {
            ui.set_width(w);
            content(ui);
        });
    });
}

/// Dark obsidian mini-terminal well for developer CLI snippets.
#[allow(dead_code)]
pub fn terminal_well(ui: &mut Ui, cmd_text: &str, scale: f32) {
    let bg = Color32::from_rgb(13, 19, 30);
    let border = Color32::from_rgb(34, 46, 66);
    Frame {
        fill: bg,
        rounding: Rounding::same(8.5),
        stroke: stroke_px(1.0, border),
        inner_margin: Margin::symmetric(12.0, 9.0),
        ..Default::default()
    }
    .show(ui, |ui| {
        let w = ui.available_width();
        ui.horizontal(|ui| {
            ui.set_width(w);
            ui.set_min_height(18.0);
            ui.label(
                RichText::new("$")
                    .font(font_mono((12.0 * scale).round()))
                    .color(Color32::from_rgb(56, 189, 248)),
            );
            ui.add_space(2.0);
            ui.add(egui::Label::new(
                RichText::new(cmd_text)
                    .font(font_mono((11.5 * scale * 2.0).round() * 0.5))
                    .color(Color32::from_rgb(226, 232, 240)),
            ).wrap());
        });
    });
}

/// Lay out the page title, optional subtitle, and trailing status content without overlap.
pub fn page_header(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    subtitle: &str,
    right_slot: impl FnOnce(&mut Ui),
) {
    let has_sub = !subtitle.trim().is_empty();
    let row_h = (if has_sub { 48.0 } else { 34.0 } * p.scale).round();
    let full_w = ui.available_width().max(120.0);
    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(full_w, row_h), Sense::hover());

    let mut right_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(row_rect)
            .layout(Layout::right_to_left(Align::Center)),
    );
    right_slot(&mut right_ui);
    let right_min_x = if right_ui.min_rect().width() > 1.0 {
        right_ui.min_rect().left() - 12.0
    } else {
        row_rect.right()
    };

    let left_clip = Rect::from_min_max(
        row_rect.min,
        Pos2::new(right_min_x.max(row_rect.left() + 24.0), row_rect.bottom()),
    );
    let lp = ui.painter().with_clip_rect(left_clip);
    let tg = lp.layout_no_wrap(
        title.to_string(),
        font_semibold(p.sz(20.5)),
        p.ink_primary,
    );
    if has_sub {
        let sg = lp.layout_no_wrap(
            subtitle.to_string(),
            font_regular(p.sz(12.5)),
            p.ink_secondary,
        );
        let total_h = tg.size().y + 3.0 + sg.size().y;
        let top_y = row_rect.center().y - total_h * 0.5;
        lp.galley(Pos2::new(row_rect.left(), top_y), tg, p.ink_primary);
        lp.galley(
            Pos2::new(row_rect.left(), top_y + total_h - sg.size().y),
            sg,
            p.ink_secondary,
        );
    } else {
        let top_y = row_rect.center().y - tg.size().y * 0.5;
        lp.galley(Pos2::new(row_rect.left(), top_y), tg, p.ink_primary);
    }

    ui.add_space(10.0);
}

/// Render a card title with an optional trailing badge, guaranteed non-overlapping.
pub fn panel_title(ui: &mut Ui, p: &Palette, title: &str, badge_text: Option<&str>) {
    let row_h = (22.0 * p.scale).round();
    let full_w = ui.available_width().max(80.0);
    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(full_w, row_h), Sense::hover());

    let mut right_min_x = row_rect.right();
    if let Some(note) = badge_text.filter(|s| !s.trim().is_empty()) {
        let mut right_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(row_rect)
                .layout(Layout::right_to_left(Align::Center)),
        );
        micro_tag(&mut right_ui, p, note, false);
        if right_ui.min_rect().width() > 1.0 {
            right_min_x = right_ui.min_rect().left() - 10.0;
        }
    }

    let left_clip = Rect::from_min_max(
        row_rect.min,
        Pos2::new(right_min_x.max(row_rect.left() + 20.0), row_rect.bottom()),
    );
    let lp = ui.painter().with_clip_rect(left_clip);
    let tg = lp.layout_no_wrap(
        title.to_string(),
        font_semibold(p.sz(14.0)),
        p.ink_primary,
    );
    lp.galley(
        Pos2::new(row_rect.left(), row_rect.center().y - tg.size().y * 0.5),
        tg,
        p.ink_primary,
    );
    ui.add_space(6.0);
}

/// Subtle rounded technical micro-pill (`H.264`, `1280×720`, `30 FPS`).
/// Draw a compact informational label, optionally tinted with the accent.
pub fn micro_tag(ui: &mut Ui, p: &Palette, text: &str, accent_tinted: bool) {
    let (bg, fg, border) = if accent_tinted {
        (p.accent_soft, p.accent, blend(p.border, p.accent, 0.35))
    } else {
        (p.panel_subtle, p.ink_secondary, p.border_subtle)
    };
    let galley = ui.painter().layout_no_wrap(text.to_string(), font_medium(p.sz(11.0)), fg);
    let h = (21.0 * p.scale).round();
    let w = (galley.size().x + 14.0).ceil();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    ui.painter().rect(rect, Rounding::same(5.5), bg, stroke_px(1.0, border));
    ui.painter().galley(rect.center() - galley.size() * 0.5, galley, fg);
}

/// Draw the standard full-width divider between settings rows.
pub fn row_divider(ui: &mut Ui, p: &Palette) {
    ui.add_space(3.5);
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
    ui.painter().line_segment(
        [Pos2::new(rect.left(), rect.center().y), Pos2::new(rect.right(), rect.center().y)],
        stroke_px(1.0, p.divider),
    );
    ui.add_space(3.5);
}

/// Precision two-sided setting row with right-first measurement so controls NEVER overlap labels.
pub fn setting_row(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    subtitle: Option<&str>,
    right_content: impl FnOnce(&mut Ui),
) {
    let sub_clean = subtitle.map(str::trim).filter(|s| !s.is_empty());
    let row_h = (if sub_clean.is_some() { 44.0 } else { 36.0 } * p.scale).round();
    let full_w = ui.available_width().max(120.0);
    let (row_rect, _) = ui.allocate_exact_size(Vec2::new(full_w, row_h), Sense::hover());

    // Measure and draw right_content FIRST so we know its exact left boundary.
    let mut right_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(row_rect)
            .layout(Layout::right_to_left(Align::Center)),
    );
    right_content(&mut right_ui);
    let right_min_x = if right_ui.min_rect().width() > 1.0 {
        right_ui.min_rect().left() - 12.0
    } else {
        row_rect.right()
    };

    let left_max_x = right_min_x.max(row_rect.left() + 24.0);
    let left_clip = Rect::from_min_max(row_rect.min, Pos2::new(left_max_x, row_rect.bottom()));
    let lp = ui.painter().with_clip_rect(left_clip);

    let title_galley = lp.layout_no_wrap(
        title.to_string(),
        font_medium(p.sz(13.5)),
        p.ink_primary,
    );
    if let Some(sub_str) = sub_clean {
        let sg = lp.layout_no_wrap(
            sub_str.to_string(),
            font_regular(p.sz(11.5)),
            p.ink_tertiary,
        );
        let gap = 2.0;
        let total_text_h = title_galley.size().y + gap + sg.size().y;
        let start_y = row_rect.center().y - total_text_h * 0.5;
        lp.galley(Pos2::new(row_rect.left(), start_y), title_galley, p.ink_primary);
        lp.galley(
            Pos2::new(row_rect.left(), start_y + total_text_h - sg.size().y),
            sg,
            p.ink_tertiary,
        );
    } else {
        let start_y = row_rect.center().y - title_galley.size().y * 0.5;
        lp.galley(Pos2::new(row_rect.left(), start_y), title_galley, p.ink_primary);
    }
}

// ── Custom Frameless-in-Capsule Input Box ──

/// Leading vector icons available to capsule inputs.
#[derive(Clone, Copy)]
pub enum InputIcon {
    #[allow(dead_code)]
    None,
    Search,
    Terminal,
    /// Reserved for account and pairing forms that use capsule inputs.
    #[allow(dead_code)]
    User,
    /// Reserved for account and pairing forms that use capsule inputs.
    #[allow(dead_code)]
    Lock,
    /// Reserved for account and pairing forms that use capsule inputs.
    #[allow(dead_code)]
    Mail,
    /// Reserved for account and pairing forms that use capsule inputs.
    #[allow(dead_code)]
    Key,
}

/// Sculpted exact-height input capsule with pre-computed focus halo ring and leading vector icon.
pub fn capsule_input(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    text: &mut String,
    hint: &str,
    width: f32,
    height: f32,
    icon: InputIcon,
    mono: bool,
    password: bool,
) -> Response {
    let edit_id = ui.make_persistent_id(id_salt);
    let has_focus = ui.ctx().memory(|m| m.has_focus(edit_id));

    let (outer_rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let hovered = ui.rect_contains_pointer(outer_rect);

    let rounding = Rounding::same((height * 0.23).clamp(7.5, 10.5));
    if has_focus {
        ui.painter().rect_filled(outer_rect.expand(2.5), Rounding::same(rounding.nw + 2.5), p.accent_halo);
    }

    // A filled well instead of a boxed field: one surface, no double frame inside cards. The
    // border only appears as a focus ring.
    let bg = if has_focus {
        p.panel_bg
    } else if hovered {
        p.control_track
    } else {
        p.input_well
    };
    if has_focus {
        ui.painter().rect(
            outer_rect,
            rounding,
            bg,
            stroke_px(1.5, p.accent),
        );
    } else {
        ui.painter().rect_filled(outer_rect, rounding, bg);
    }

    let has_icon = !matches!(icon, InputIcon::None);
    let left_pad = if has_icon { 34.0 } else { 12.0 };
    if has_icon {
        let ic_col = if has_focus { p.accent } else { p.ink_tertiary };
        draw_input_icon(ui.painter(), Pos2::new(outer_rect.left() + 17.5, outer_rect.center().y), icon, ic_col);
    }

    let font = if mono { font_mono(p.sz(13.5)) } else { font_regular(p.sz(13.5)) };
    let inner_rect = Rect::from_min_max(
        Pos2::new(outer_rect.left() + left_pad, outer_rect.top() + 2.0),
        Pos2::new(outer_rect.right() - 10.0, outer_rect.bottom() - 2.0),
    );

    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(inner_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.set_clip_rect(inner_rect.intersect(ui.clip_rect()));
    child.add(
        TextEdit::singleline(text)
            .id(edit_id)
            .frame(false)
            .password(password)
            .font(font)
            .desired_width(inner_rect.width())
            .hint_text(RichText::new(hint).font(font_regular(p.sz(13.0))).color(p.ink_tertiary)),
    )
}

/// Crisp bordered input field (`panel_bg` + `1px` border + focus halo) for inset cards and forms
/// where an unbordered filled well would blend into `panel_subtle`.
pub fn boxed_capsule_input(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    text: &mut String,
    hint: &str,
    width: f32,
    height: f32,
    icon: InputIcon,
    mono: bool,
) -> Response {
    let edit_id = ui.make_persistent_id(id_salt);
    let has_focus = ui.ctx().memory(|m| m.has_focus(edit_id));

    let (outer_rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let hovered = ui.rect_contains_pointer(outer_rect);

    let rounding = Rounding::same((height * 0.22).clamp(7.0, 9.0));
    if has_focus {
        ui.painter().rect_filled(
            outer_rect.expand(2.5),
            Rounding::same(rounding.nw + 2.5),
            p.accent_halo,
        );
    }

    let bg = p.panel_bg;
    let border_stroke = if has_focus {
        stroke_px(1.5, p.accent)
    } else if hovered {
        stroke_px(1.0, p.border_strong)
    } else {
        stroke_px(1.0, p.border)
    };
    ui.painter().rect(outer_rect, rounding, bg, border_stroke);

    let has_icon = !matches!(icon, InputIcon::None);
    let left_pad = if has_icon { 33.0 } else { 12.0 };
    if has_icon {
        let ic_col = if has_focus { p.accent } else { p.ink_tertiary };
        draw_input_icon(
            ui.painter(),
            Pos2::new(outer_rect.left() + 16.5, outer_rect.center().y),
            icon,
            ic_col,
        );
    }

    let font = if mono {
        font_mono(p.sz(13.5))
    } else {
        font_regular(p.sz(13.5))
    };
    let inner_rect = Rect::from_min_max(
        Pos2::new(outer_rect.left() + left_pad, outer_rect.top() + 2.0),
        Pos2::new(outer_rect.right() - 10.0, outer_rect.bottom() - 2.0),
    );

    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(inner_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.set_clip_rect(inner_rect.intersect(ui.clip_rect()));
    child.add(
        TextEdit::singleline(text)
            .id(edit_id)
            .frame(false)
            .font(font)
            .desired_width(inner_rect.width())
            .hint_text(
                RichText::new(hint)
                    .font(font_regular(p.sz(13.0)))
                    .color(p.ink_tertiary),
            ),
    )
}

/// Draw a smooth vector eye visibility icon (`open` = eye + pupil, `!open` = eye + slash).
pub fn draw_eye_icon(painter: &Painter, center: Pos2, open: bool, color: Color32) {
    let icon = if open {
        crate::icons::VectorIcon::EyeOpen
    } else {
        crate::icons::VectorIcon::EyeClosed
    };
    crate::icons::paint_vector_icon(painter, center, 15.0, icon, color);
}

/// Full-width password input capsule with integrated trailing eye visibility toggle button.
pub fn capsule_password_input(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    text: &mut String,
    hint: &str,
    width: f32,
    height: f32,
    show_password: &mut bool,
) -> Response {
    let edit_id = ui.make_persistent_id(id_salt);
    let has_focus = ui.ctx().memory(|m| m.has_focus(edit_id));

    let (outer_rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let eye_w = 36.0;
    let eye_rect = Rect::from_min_max(
        Pos2::new((outer_rect.right() - eye_w).max(outer_rect.left()), outer_rect.top()),
        outer_rect.max,
    );
    let eye_resp = ui
        .interact(
            eye_rect,
            ui.make_persistent_id((id_salt, "eye_toggle")),
            Sense::click(),
        )
        .on_hover_cursor(CursorIcon::PointingHand);
    if eye_resp.clicked() {
        *show_password = !*show_password;
    }

    let hovered = ui.rect_contains_pointer(outer_rect);
    let rounding = Rounding::same((height * 0.23).clamp(7.5, 10.5));
    if has_focus {
        ui.painter().rect_filled(
            outer_rect.expand(2.5),
            Rounding::same(rounding.nw + 2.5),
            p.accent_halo,
        );
    }

    let bg = if has_focus { p.panel_bg } else { p.input_well };
    let border_stroke = if has_focus {
        stroke_px(1.5, p.accent)
    } else if hovered {
        stroke_px(1.0, p.border_strong)
    } else {
        stroke_px(1.0, p.border)
    };
    ui.painter().rect(outer_rect, rounding, bg, border_stroke);

    let ic_col = if has_focus { p.accent } else { p.ink_tertiary };
    draw_input_icon(
        ui.painter(),
        Pos2::new(outer_rect.left() + 17.5, outer_rect.center().y),
        InputIcon::Lock,
        ic_col,
    );

    let eye_col = if eye_resp.hovered() || *show_password {
        p.accent
    } else {
        p.ink_tertiary
    };
    draw_eye_icon(ui.painter(), eye_rect.center(), *show_password, eye_col);

    let inner_rect = Rect::from_min_max(
        Pos2::new(outer_rect.left() + 34.0, outer_rect.top() + 2.0),
        Pos2::new((eye_rect.left() - 4.0).max(outer_rect.left() + 40.0), outer_rect.bottom() - 2.0),
    );
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(inner_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    child.set_clip_rect(inner_rect.intersect(ui.clip_rect()));
    child.add(
        TextEdit::singleline(text)
            .id(edit_id)
            .frame(false)
            .password(!*show_password)
            .font(font_regular(p.sz(13.5)))
            .desired_width(inner_rect.width())
            .hint_text(
                RichText::new(hint)
                    .font(font_regular(p.sz(13.0)))
                    .color(p.ink_tertiary),
            ),
    )
}

/// Equal-width full-span segmented switcher (`[ 登录账号 | 邮箱注册 ]`).
#[allow(dead_code)]
pub fn segmented_full_width(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    segments: &[&str],
    selected: usize,
    width: f32,
) -> usize {
    let mut new_sel = selected;
    let n = segments.len().max(1);
    let track_h = (34.0 * p.scale).round();
    let inset = 3.0;
    let gap = 3.0;
    let (track_rect, _) = ui.allocate_exact_size(Vec2::new(width, track_h), Sense::hover());

    ui.painter()
        .rect_filled(track_rect, Rounding::same(9.0), p.control_track);

    let thumb_shadow = Shadow {
        offset: Vec2::new(0.0, 1.0),
        blur: 3.5,
        spread: 0.0,
        color: Color32::from_black_alpha(if p.dark { 70 } else { 18 }),
    };

    let seg_w = ((width - inset * 2.0 - gap * ((n - 1) as f32)) / (n as f32)).max(24.0);
    let base_id = ui.make_persistent_id(id_salt);
    for (i, seg) in segments.iter().enumerate() {
        let x = track_rect.left() + inset + (i as f32) * (seg_w + gap);
        let seg_rect = Rect::from_min_size(
            Pos2::new(x, track_rect.top() + inset),
            Vec2::new(seg_w, track_h - inset * 2.0),
        );
        let resp = ui
            .interact(seg_rect, base_id.with(i), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        let is_sel = i == selected;
        if is_sel {
            ui.painter()
                .add(thumb_shadow.as_shape(seg_rect, Rounding::same(7.0)));
            ui.painter().rect(
                seg_rect,
                Rounding::same(7.0),
                p.seg_active_bg,
                stroke_at_least_one_pixel(
                    0.5,
                    Color32::from_black_alpha(if p.dark { 50 } else { 14 }),
                    ui.ctx().pixels_per_point(),
                ),
            );
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(seg_rect, Rounding::same(7.0), p.control_hover);
        }
        if resp.clicked() {
            new_sel = i;
        }
        let font = if is_sel {
            font_semibold(p.sz(13.0))
        } else {
            font_medium(p.sz(12.5))
        };
        let color = if is_sel { p.ink_primary } else { p.ink_secondary };
        let g = ui.painter().layout_no_wrap((*seg).to_string(), font, color);
        ui.painter()
            .galley(seg_rect.center() - g.size() * 0.5, g, color);
    }
    new_sel
}

/// Full-width primary submit CTA button with ambient glow and top specular highlight.
pub fn primary_button_full_width(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    label: &str,
    width: f32,
    height: f32,
    enabled: bool,
) -> bool {
    let text_color = if enabled { Color32::WHITE } else { p.ink_tertiary };
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        font_semibold(p.sz(14.0)),
        text_color,
    );
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let mut resp = ui.interact(rect, ui.make_persistent_id(id_salt), sense);
    if enabled {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }

    let rounding = Rounding::same((height * 0.23).clamp(8.5, 10.5));
    if enabled {
        let glow = Shadow {
            offset: Vec2::new(0.0, 3.0),
            blur: 10.0,
            spread: 0.0,
            color: Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 56),
        };
        ui.painter().add(glow.as_shape(rect, rounding));
    }

    let bg = if !enabled {
        p.control_track
    } else if resp.is_pointer_button_down_on() {
        blend(p.accent, Color32::BLACK, 0.14)
    } else if resp.hovered() {
        blend(p.accent, Color32::WHITE, 0.09)
    } else {
        p.accent
    };
    ui.painter().rect_filled(rect, rounding, bg);
    if enabled {
        ui.painter().line_segment(
            [
                Pos2::new(rect.left() + 8.0, rect.top() + 1.0),
                Pos2::new(rect.right() - 8.0, rect.top() + 1.0),
            ],
            stroke_px(1.0, Color32::from_white_alpha(48)),
        );
    }
    ui.painter()
        .galley(rect.center() - galley.size() * 0.5, galley, text_color);
    enabled && resp.clicked()
}

/// Exact-height inline verification-code request button (`获取激活码` / `58s 后重发`).
pub fn outline_code_button(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    label: &str,
    width: f32,
    height: f32,
    enabled: bool,
) -> bool {
    let fg = if enabled { p.accent } else { p.ink_tertiary };
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        if enabled {
            font_semibold(p.sz(12.5))
        } else {
            font_medium(p.sz(12.0))
        },
        fg,
    );
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let mut resp = ui.interact(rect, ui.make_persistent_id(id_salt), sense);
    if enabled {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }

    let rounding = Rounding::same((height * 0.23).clamp(7.5, 10.5));
    let bg = if !enabled {
        p.control_track
    } else if resp.hovered() {
        blend(p.accent_soft, p.accent, 0.12)
    } else {
        p.accent_soft
    };
    let border_col = if !enabled {
        p.border
    } else if resp.hovered() {
        p.accent
    } else {
        blend(p.border_strong, p.accent, 0.55)
    };
    ui.painter()
        .rect(rect, rounding, bg, stroke_px(1.0, border_col));
    ui.painter()
        .galley(rect.center() - galley.size() * 0.5, galley, fg);
    enabled && resp.clicked()
}

/// Circular `28×28` modal close icon button (`×`).
pub fn modal_close_icon_button(ui: &mut Ui, p: &Palette, id_salt: &str) -> bool {
    let sz = (28.0 * p.scale).round();
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(sz), Sense::hover());
    let resp = ui
        .interact(rect, ui.make_persistent_id(id_salt), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);
    if resp.hovered() {
        ui.painter()
            .circle_filled(rect.center(), sz * 0.5, p.control_hover);
    }
    let col = if resp.hovered() {
        p.ink_primary
    } else {
        p.ink_tertiary
    };
    crate::icons::paint_vector_icon(
        ui.painter(),
        rect.center(),
        (10.0 * p.scale).round(),
        crate::icons::VectorIcon::CloseX,
        col,
    );
    resp.clicked()
}

/// Format pure numeric input (or 9-digit hyphenated device codes) into 3-digit groups
/// separated by spaces (`"890310048"` -> `"890 310 048"`), while leaving `IP:port` and
/// hostnames untouched.
pub fn group_device_digits_by_3(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let pure_digits_and_spaces = trimmed.bytes().all(|b| b.is_ascii_digit() || b == b' ');
    let hyphenated_nine_digits = !pure_digits_and_spaces
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b' ' || b == b'-')
        && trimmed.bytes().filter(|b| b.is_ascii_digit()).count() == 9;
    if !pure_digits_and_spaces && !hyphenated_nine_digits {
        if raw.contains(' ') {
            return raw.chars().filter(|c| !c.is_whitespace()).collect();
        }
        return raw.to_string();
    }
    let digits: Vec<char> = trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, ch) in digits.into_iter().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out
}

fn map_grouped_cursor_index(old_text: &str, new_text: &str, old_char_idx: usize) -> usize {
    let non_space_before = old_text
        .chars()
        .take(old_char_idx)
        .filter(|c| !c.is_whitespace() && *c != '-')
        .count();
    if non_space_before == 0 {
        return 0;
    }
    let mut seen = 0usize;
    for (char_pos, ch) in new_text.chars().enumerate() {
        if !ch.is_whitespace() {
            seen += 1;
            if seen == non_space_before {
                return char_pos + 1;
            }
        }
    }
    new_text.chars().count()
}

/// Live-format a device-code `TextEdit` buffer into 3-digit groups while preserving cursor offsets.
pub fn sync_grouped_device_input(ctx: &Context, edit_id: Id, text: &mut String) {
    let formatted = group_device_digits_by_3(text);
    if formatted == *text {
        return;
    }
    if let Some(mut state) = egui::text_edit::TextEditState::load(ctx, edit_id) {
        if let Some(range) = state.cursor.char_range() {
            let primary = egui::text::CCursor::new(map_grouped_cursor_index(
                text,
                &formatted,
                range.primary.index,
            ));
            let secondary = egui::text::CCursor::new(map_grouped_cursor_index(
                text,
                &formatted,
                range.secondary.index,
            ));
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(secondary, primary)));
            state.store(ctx, edit_id);
        }
    }
    *text = formatted;
}

// ── Tactile Controls (Segmented, Switch, Buttons, Presets, Keycaps) ──

/// Native-feeling segmented control with GPU-blurred floating active thumb.
pub fn segmented(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    segments: &[&str],
    selected: usize,
) -> usize {
    let mut new_sel = selected;
    let track_h = (30.0 * p.scale).round();
    let dense = segments.len() >= 6;
    let pad_x = (if dense { 7.2 } else { 10.5 }) * p.scale;
    let min_seg_w = if dense { 34.0 } else { 40.0 };
    let inset = 3.0;

    let mut galleys = Vec::with_capacity(segments.len());
    let mut widths = Vec::with_capacity(segments.len());

    for (i, seg) in segments.iter().enumerate() {
        let is_sel = i == selected;
        let font = if is_sel { font_semibold(p.sz(12.0)) } else { font_regular(p.sz(12.0)) };
        let color = if is_sel { p.ink_primary } else { p.ink_secondary };
        let g = ui.painter().layout_no_wrap((*seg).to_string(), font, color);
        let w = (g.size().x + pad_x * 2.0).max(min_seg_w).ceil();
        widths.push(w);
        galleys.push((g, color));
    }

    let gap = 2.0;
    let total_w: f32 = widths.iter().sum::<f32>() + inset * 2.0 + gap * (segments.len().saturating_sub(1) as f32);
    let (track_rect, _) = ui.allocate_exact_size(Vec2::new(total_w, track_h), Sense::hover());

    ui.painter().rect_filled(track_rect, Rounding::same(8.0), p.control_track);

    let thumb_shadow = Shadow {
        offset: Vec2::new(0.0, 1.0),
        blur: 3.0,
        spread: 0.0,
        color: Color32::from_black_alpha(if p.dark { 70 } else { 20 }),
    };

    let base_id = ui.make_persistent_id(id_salt);
    let mut x = track_rect.left() + inset;
    for (i, (galley, text_color)) in galleys.into_iter().enumerate() {
        let w = widths[i];
        let seg_rect = Rect::from_min_size(
            Pos2::new(x, track_rect.top() + inset),
            Vec2::new(w, track_h - inset * 2.0),
        );
        let resp = ui
            .interact(seg_rect, base_id.with(i), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);

        let is_sel = i == selected;
        if is_sel {
            ui.painter().add(thumb_shadow.as_shape(seg_rect, Rounding::same(6.0)));
            ui.painter().rect(
                seg_rect,
                Rounding::same(6.0),
                p.seg_active_bg,
                stroke_at_least_one_pixel(0.5, Color32::from_black_alpha(if p.dark { 50 } else { 14 }), ui.ctx().pixels_per_point()),
            );
        } else if resp.hovered() {
            ui.painter().rect_filled(seg_rect, Rounding::same(6.0), p.control_hover);
        }

        if resp.clicked() {
            new_sel = i;
        }

        ui.painter().galley(seg_rect.center() - galley.size() * 0.5, galley, text_color);
        x += w + gap;
    }

    new_sel
}

/// Authentic macOS `NSSwitch` pill toggle with shadowed floating white thumb.
pub fn switch_toggle(ui: &mut Ui, p: &Palette, id_salt: &str, is_on: bool) -> bool {
    let size = Vec2::new((42.0 * p.scale).round(), (24.0 * p.scale).round());
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let id = ui.make_persistent_id(id_salt);
    let resp = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);

    let mut next = is_on;
    if resp.clicked() {
        next = !is_on;
    }

    let anim = ui.ctx().animate_bool_responsive(id.with("anim"), next);
    let off_bg = if resp.hovered() { p.control_hover } else { p.control_track };
    let track_color = blend(off_bg, p.accent, anim);
    let radius = rect.height() * 0.5;
    ui.painter().rect_filled(rect, Rounding::same(radius), track_color);

    let pad = 2.5 * p.scale;
    let thumb_r = radius - pad;
    let min_x = rect.left() + radius;
    let max_x = rect.right() - radius;
    let thumb_center = Pos2::new(min_x + (max_x - min_x) * anim, rect.center().y);
    let thumb_rect = Rect::from_center_size(thumb_center, Vec2::splat(thumb_r * 2.0));

    let shadow = Shadow {
        offset: Vec2::new(0.0, 1.0),
        blur: 3.0,
        spread: 0.0,
        color: Color32::from_black_alpha(38),
    };
    ui.painter().add(shadow.as_shape(thumb_rect, Rounding::same(thumb_r)));
    ui.painter().circle_filled(thumb_center, thumb_r, Color32::WHITE);

    next
}

/// Tactile primary button with colored ambient glow & top inner specular highlight.
pub fn primary_button(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    label: &str,
    enabled: bool,
) -> bool {
    primary_button_sized(ui, p, id_salt, label, (36.0 * p.scale).round(), false, enabled)
}

/// Render a primary action with an explicit logical height and optional arrow.
pub fn primary_button_sized(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    label: &str,
    height: f32,
    with_arrow: bool,
    enabled: bool,
) -> bool {
    let text_color = if enabled { Color32::WHITE } else { p.ink_tertiary };
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        font_semibold(p.sz(13.5)),
        text_color,
    );
    let arrow_extra = if with_arrow { 16.0 } else { 0.0 };
    let min_w = if height <= 34.5 * p.scale { 74.0 * p.scale } else { 92.0 };
    let w = (galley.size().x + arrow_extra + 26.0 * p.scale).max(min_w).ceil();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, height), Sense::hover());
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let mut resp = ui.interact(rect, ui.make_persistent_id(id_salt), sense);
    if enabled {
        resp = resp.on_hover_cursor(CursorIcon::PointingHand);
    }

    let rounding = Rounding::same((height * 0.22).clamp(7.0, 9.0));
    if enabled {
        let glow = Shadow {
            offset: Vec2::new(0.0, 2.0),
            blur: 7.0,
            spread: 0.0,
            color: Color32::from_rgba_unmultiplied(p.accent.r(), p.accent.g(), p.accent.b(), 52),
        };
        ui.painter().add(glow.as_shape(rect, rounding));
    }

    let bg = if !enabled {
        p.control_track
    } else if resp.is_pointer_button_down_on() {
        blend(p.accent, Color32::BLACK, 0.14)
    } else if resp.hovered() {
        blend(p.accent, Color32::WHITE, 0.10)
    } else {
        p.accent
    };

    ui.painter().rect_filled(rect, rounding, bg);
    if enabled {
        // Subtle 1px top inner specular highlight
        ui.painter().line_segment(
            [
                Pos2::new(rect.left() + 6.0, rect.top() + 1.0),
                Pos2::new(rect.right() - 6.0, rect.top() + 1.0),
            ],
            stroke_px(1.0, Color32::from_white_alpha(45)),
        );
    }

    if with_arrow {
        let total_content_w = galley.size().x + 6.0 + 10.0;
        let start_x = rect.center().x - total_content_w * 0.5;
        let arrow_c = Pos2::new(start_x + galley.size().x + 11.0, rect.center().y);
        ui.painter().galley(
            Pos2::new(start_x, rect.center().y - galley.size().y * 0.5),
            galley,
            text_color,
        );
        draw_arrow_up_right(ui.painter(), arrow_c, 4.2, text_color);
    } else {
        ui.painter().galley(rect.center() - galley.size() * 0.5, galley, text_color);
    }

    enabled && resp.clicked()
}

/// Compact inline accent action button (`直连`).
pub fn compact_accent_button(ui: &mut Ui, p: &Palette, id_salt: &str, label: &str) -> bool {
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        font_semibold(p.sz(12.0)),
        Color32::WHITE,
    );
    let h = (28.0 * p.scale).round();
    let w = (galley.size().x + 20.0 * p.scale).ceil();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let resp = ui
        .interact(rect, ui.make_persistent_id(id_salt), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);

    let bg = if resp.hovered() {
        blend(p.accent, Color32::WHITE, 0.11)
    } else {
        p.accent
    };
    ui.painter().rect_filled(rect, Rounding::same(6.5), bg);
    ui.painter().galley(rect.center() - galley.size() * 0.5, galley, Color32::WHITE);
    resp.clicked()
}

/// Secondary subtle elevated pill button.
pub fn secondary_button(ui: &mut Ui, p: &Palette, id_salt: &str, label: &str) -> bool {
    secondary_button_sized(ui, p, id_salt, label, (28.0 * p.scale).round())
}

/// Secondary subtle elevated button with an explicit height matching adjacent form inputs/CTAs.
pub fn secondary_button_sized(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    label: &str,
    height: f32,
) -> bool {
    let font_sz = if height >= 32.0 * p.scale { 13.0 } else { 12.0 };
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        font_medium(p.sz(font_sz)),
        p.ink_primary,
    );
    let pad_x = if height >= 32.0 * p.scale { 22.0 } else { 18.0 };
    let w = (galley.size().x + pad_x * p.scale).ceil();
    let (raw_rect, _) = ui.allocate_exact_size(Vec2::new(w, height), Sense::hover());
    let rect = snap_rect_to_pixels(raw_rect, ui.ctx().pixels_per_point());
    let resp = ui
        .interact(rect, ui.make_persistent_id(id_salt), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);

    let rounding = Rounding::same((height * 0.22).clamp(6.5, 9.0));
    let bg = if resp.hovered() { p.control_hover } else { p.panel_bg };
    ui.painter()
        .rect(rect, rounding, bg, stroke_px(1.0, p.border_strong));
    ui.painter()
        .galley(rect.center() - galley.size() * 0.5, galley, p.ink_primary);
    resp.clicked()
}

/// Secondary subtle elevated pill button with a leading vector icon (e.g. Touch ID fingerprint).
pub fn secondary_icon_button(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    icon: crate::icons::VectorIcon,
    icon_color: Color32,
    label: &str,
) -> bool {
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        font_medium(p.sz(12.0)),
        p.ink_primary,
    );
    let icon_sz = (14.5 * p.scale).round();
    let gap = (5.5 * p.scale).round();
    let content_w = icon_sz + gap + galley.size().x;
    let h = (28.0 * p.scale).round();
    let w = (content_w + 20.0 * p.scale).ceil();
    let (raw_rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let rect = snap_rect_to_pixels(raw_rect, ui.ctx().pixels_per_point());
    let resp = ui
        .interact(rect, ui.make_persistent_id(id_salt), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);

    let bg = if resp.hovered() { p.control_hover } else { p.panel_bg };
    ui.painter()
        .rect(rect, Rounding::same(6.5), bg, stroke_px(1.0, p.border_strong));
    let start_x = (rect.center().x - content_w * 0.5).round();
    crate::icons::paint_vector_icon(
        ui.painter(),
        Pos2::new(start_x + icon_sz * 0.5, rect.center().y),
        icon_sz,
        icon,
        icon_color,
    );
    ui.painter().galley(
        Pos2::new(
            start_x + icon_sz + gap,
            (rect.center().y - galley.size().y * 0.5).round(),
        ),
        galley,
        p.ink_primary,
    );
    resp.clicked()
}

/// Compact sidebar pod button sized cleanly for narrow status rails (`检查更新` / `升级`).
#[allow(dead_code)]
pub fn rail_mini_button(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    label: &str,
    accent_fill: bool,
) -> bool {
    let fg = if accent_fill { Color32::WHITE } else { p.ink_secondary };
    let font = if accent_fill {
        font_semibold(p.sz(11.0))
    } else {
        font_medium(p.sz(11.0))
    };
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, fg);
    let h = (23.0 * p.scale).round();
    let w = (galley.size().x + 12.0 * p.scale).ceil();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let resp = ui
        .interact(rect, ui.make_persistent_id(id_salt), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);

    if accent_fill {
        let bg = if resp.hovered() {
            blend(p.accent, Color32::WHITE, 0.11)
        } else {
            p.accent
        };
        ui.painter().rect_filled(rect, Rounding::same(5.5), bg);
    } else {
        let bg = if resp.hovered() { p.control_hover } else { p.panel_subtle };
        ui.painter()
            .rect(rect, Rounding::same(5.5), bg, stroke_px(1.0, p.border_strong));
    }
    ui.painter().galley(rect.center() - galley.size() * 0.5, galley, fg);
    resp.clicked()
}

/// Danger action button.
pub fn danger_button(ui: &mut Ui, p: &Palette, id_salt: &str, label: &str, solid: bool) -> bool {
    let fg = if solid { Color32::WHITE } else { STATUS_DANGER };
    let galley = ui.painter().layout_no_wrap(label.to_string(), font_medium(p.sz(12.5)), fg);
    let h = if solid { (36.0 * p.scale).round() } else { (28.0 * p.scale).round() };
    let w = (galley.size().x + 22.0 * p.scale).ceil();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let resp = ui
        .interact(rect, ui.make_persistent_id(id_salt), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);

    if solid {
        let bg = if resp.hovered() {
            blend(STATUS_DANGER, Color32::WHITE, 0.10)
        } else {
            STATUS_DANGER
        };
        ui.painter().rect_filled(rect, Rounding::same(8.0), bg);
    } else {
        let bg = if resp.hovered() { p.danger_soft } else { Color32::TRANSPARENT };
        ui.painter().rect(
            rect,
            Rounding::same(6.5),
            bg,
            stroke_px(1.0, blend(p.border, STATUS_DANGER, 0.42)),
        );
    }

    ui.painter().galley(rect.center() - galley.size() * 0.5, galley, fg);
    resp.clicked()
}

/// Sculpted Scenario Preset Card with radio-check indicator & proportional SF spec badge.
pub fn preset_chip(
    ui: &mut Ui,
    p: &Palette,
    id_salt: &str,
    width: f32,
    title: &str,
    spec: &str,
    active: bool,
) -> bool {
    let h = (56.0 * p.scale).round();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, h), Sense::hover());
    let resp = ui
        .interact(rect, ui.make_persistent_id(id_salt), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);

    let (bg, stroke) = if active {
        (p.accent_soft, stroke_px(1.5, p.accent))
    } else if resp.hovered() {
        (p.panel_bg, stroke_px(1.0, p.border_strong))
    } else {
        (p.panel_subtle, stroke_px(1.0, p.border_subtle))
    };

    ui.painter().rect(rect, Rounding::same(9.0), bg, stroke);

    // Top-right radio/check indicator
    let ind_c = Pos2::new(rect.right() - 15.0, rect.top() + 16.0);
    if active {
        ui.painter().circle_filled(ind_c, 6.5, p.accent);
        // Crisp mini white checkmark
        let ck = stroke_px(1.5, Color32::WHITE);
        ui.painter().line_segment([ind_c + Vec2::new(-2.8, 0.2), ind_c + Vec2::new(-0.6, 2.3)], ck);
        ui.painter().line_segment([ind_c + Vec2::new(-0.6, 2.3), ind_c + Vec2::new(3.0, -2.0)], ck);
    } else {
        ui.painter().circle_stroke(ind_c, 6.0, stroke_px(1.0, p.border_strong));
    }

    let title_color = if active { p.accent } else { p.ink_primary };
    let title_clip = Rect::from_min_max(rect.min, Pos2::new(rect.right() - 26.0, rect.bottom()));
    let spec_clip = Rect::from_min_max(rect.min, Pos2::new(rect.right() - 10.0, rect.bottom()));
    let tp = ui.painter().with_clip_rect(title_clip);
    let sp = ui.painter().with_clip_rect(spec_clip);
    let g1 = tp.layout_no_wrap(title.to_string(), font_semibold(p.sz(13.0)), title_color);
    let g2 = sp.layout_no_wrap(spec.to_string(), font_regular(p.sz(11.5)), p.ink_secondary);

    let total_h = g1.size().y + 3.0 + g2.size().y;
    let top_y = rect.center().y - total_h * 0.5;
    tp.galley(Pos2::new(rect.left() + 12.0, top_y), g1, title_color);
    sp.galley(Pos2::new(rect.left() + 12.0, top_y + total_h - g2.size().y), g2, p.ink_secondary);

    resp.clicked()
}

/// Legacy six-digit pairing display; retained for the local pairing component.
/// Current cloud device identities have nine digits and do not use this widget.
#[allow(dead_code)]
pub fn six_digit_keycaps(ui: &mut Ui, p: &Palette, code: &str) {
    let chars: Vec<char> = if code.len() == 6 {
        code.chars().collect()
    } else {
        vec!['•'; 6]
    };
    let active = code.len() == 6;

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (i, ch) in chars.iter().enumerate() {
            if i == 3 {
                let (sep_r, _) = ui.allocate_exact_size(Vec2::new(8.0, 44.0 * p.scale), Sense::hover());
                ui.painter().circle_filled(sep_r.center(), 2.2, p.ink_tertiary);
            }
            let kw = (36.0 * p.scale).round();
            let kh = (46.0 * p.scale).round();
            let (krect, _) = ui.allocate_exact_size(Vec2::new(kw, kh), Sense::hover());
            let fill = if active { p.accent_soft } else { p.input_well };
            let border = if active {
                stroke_px(1.2, blend(p.border, p.accent, 0.55))
            } else {
                stroke_px(1.0, p.border)
            };
            ui.painter().rect(krect, Rounding::same(8.0), fill, border);

            let fg = if active { p.accent } else { p.ink_tertiary };
            let g = ui.painter().layout_no_wrap(ch.to_string(), font_mono(p.sz(21.0)), fg);
            ui.painter().galley(krect.center() - g.size() * 0.5, g, fg);
        }
    });
}

/// Workstation Avatar Tile (`36×36` rounded square with monitor icon + corner status ring).
#[allow(dead_code)]
pub fn workstation_tile(ui: &mut Ui, p: &Palette, online: bool, highlighted: bool, surface_bg: Color32) {
    let sz = (36.0 * p.scale).round();
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(sz), Sense::hover());

    let tile_bg = if highlighted {
        blend(surface_bg, p.accent, 0.14)
    } else {
        p.control_track
    };
    let icon_col = if highlighted { p.accent } else { p.ink_secondary };
    ui.painter().rect_filled(rect, Rounding::same(9.0), tile_bg);

    // Crisp workstation monitor inside tile
    let c = rect.center();
    let s = stroke_px(1.5, icon_col);
    let mon = Rect::from_center_size(c + Vec2::new(0.0, -1.5), Vec2::new(14.0, 9.5));
    ui.painter().rect_stroke(mon, Rounding::same(1.8), s);
    ui.painter().line_segment([c + Vec2::new(0.0, 3.3), c + Vec2::new(0.0, 6.2)], s);
    ui.painter().line_segment([c + Vec2::new(-4.2, 6.2), c + Vec2::new(4.2, 6.2)], s);

    // Corner status indicator dot with cutout ring
    let dot_pos = Pos2::new(rect.right() - 3.0, rect.bottom() - 3.0);
    let dot_col = if online { STATUS_ONLINE } else { p.ink_tertiary };
    ui.painter().circle_filled(dot_pos, 5.2, surface_bg);
    ui.painter().circle_filled(dot_pos, 3.6, dot_col);
}

/// Status pill badge in page headers.
pub fn status_pill(ui: &mut Ui, p: &Palette, dot_color: Color32, text: &str) {
    let galley = ui.painter().layout_no_wrap(
        text.to_string(),
        font_medium(p.sz(12.0)),
        p.ink_secondary,
    );
    let h = (27.0 * p.scale).round();
    let w = (galley.size().x + 31.0).ceil();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());

    ui.painter().rect(
        rect,
        Rounding::same(h * 0.5),
        p.panel_bg,
        stroke_px(1.0, p.border),
    );
    let dot_center = Pos2::new(rect.left() + 12.0, rect.center().y);
    ui.painter().circle_filled(dot_center, 4.0, dot_color);
    ui.painter().galley(
        Pos2::new(rect.left() + 21.5, rect.center().y - galley.size().y * 0.5),
        galley,
        p.ink_secondary,
    );
}

/// Draw a compact status indicator without adding a text label.
pub fn status_dot(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
}

// ── Left Sidebar Navigation Item & Vector Iconography ──

#[derive(Clone, Copy, Debug)]
/// Navigation glyphs used by the application sidebar.
pub enum NavIcon {
    Connect,
    Pairing,
    Settings,
    About,
}

/// Render a sidebar group heading in the shared muted typography.
pub fn sidebar_section_label(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.add_space(10.0);
        ui.label(RichText::new(text).font(font_medium(p.sz(11.0))).color(p.ink_tertiary));
    });
    ui.add_space(2.0);
}

/// Render a navigation row and return whether it was clicked.
pub fn sidebar_nav_item(
    ui: &mut Ui,
    p: &Palette,
    icon: NavIcon,
    label: &str,
    badge: Option<&str>,
    selected: bool,
) -> bool {
    sidebar_nav_item_marked(ui, p, icon, label, badge, false, selected)
}

/// `update`: a green disc with an up arrow at the right end, for a new version.
pub fn sidebar_nav_item_marked(
    ui: &mut Ui,
    p: &Palette,
    icon: NavIcon,
    label: &str,
    badge: Option<&str>,
    update: bool,
    selected: bool,
) -> bool {
    let w = ui.available_width();
    let h = (35.0 * p.scale).round();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let resp = ui
        .interact(rect, ui.make_persistent_id(("nav", label)), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand);

    if selected {
        let nav_shadow = Shadow {
            offset: Vec2::new(0.0, 1.0),
            blur: 4.0,
            spread: 0.0,
            color: Color32::from_black_alpha(if p.dark { 60 } else { 12 }),
        };
        ui.painter().add(nav_shadow.as_shape(rect, Rounding::same(8.5)));
        ui.painter().rect(
            rect,
            Rounding::same(8.5),
            p.rail_active_bg,
            stroke_px(1.0, p.border),
        );
        let bar = Rect::from_center_size(
            Pos2::new(rect.left() + 3.5, rect.center().y),
            Vec2::new(3.0, 15.0),
        );
        ui.painter().rect_filled(bar, Rounding::same(1.5), p.accent);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, Rounding::same(8.5), p.rail_hover_bg);
    }

    let fg = if selected { p.ink_primary } else { p.ink_secondary };
    let icon_color = if selected { p.accent } else { p.ink_secondary };

    let icon_center = Pos2::new(rect.left() + 20.0, rect.center().y);
    draw_nav_icon(ui.painter(), icon_center, icon, icon_color);

    let font = if selected { font_semibold(p.sz(13.5)) } else { font_regular(p.sz(13.5)) };
    let galley = ui.painter().layout_no_wrap(label.to_string(), font, fg);
    ui.painter().galley(
        Pos2::new(rect.left() + 36.5, rect.center().y - galley.size().y * 0.5),
        galley,
        fg,
    );

    if let Some(b) = badge {
        let bg_galley = ui.painter().layout_no_wrap(b.to_string(), font_medium(p.sz(11.0)), p.ink_secondary);
        let bw = (bg_galley.size().x + 12.0).max(20.0);
        let bh = 18.0;
        let brect = Rect::from_center_size(
            Pos2::new(rect.right() - 10.0 - bw * 0.5, rect.center().y),
            Vec2::new(bw, bh),
        );
        ui.painter().rect_filled(brect, Rounding::same(9.0), p.control_track);
        ui.painter().galley(brect.center() - bg_galley.size() * 0.5, bg_galley, p.ink_secondary);
    }

    if update {
        // Sized with the rest of the sidebar (`p.scale`, the user's text size).
        let k = p.scale;
        let c = Pos2::new(rect.right() - 19.0 * k, rect.center().y);
        let painter = ui.painter();
        painter.circle_filled(c, 8.5 * k, STATUS_ONLINE);
        let stroke = Stroke::new(1.8 * k, Color32::WHITE);
        painter.line_segment([Pos2::new(c.x, c.y + 4.5 * k), Pos2::new(c.x, c.y - 4.0 * k)], stroke);
        painter.line_segment([Pos2::new(c.x - 3.6 * k, c.y - 0.6 * k), Pos2::new(c.x, c.y - 4.2 * k)], stroke);
        painter.line_segment([Pos2::new(c.x + 3.6 * k, c.y - 0.6 * k), Pos2::new(c.x, c.y - 4.2 * k)], stroke);
    }

    resp.clicked()
}

/// Return the embedded 512×512 RGBA Dock icon matching `DDRemote.icns`.
///
/// eframe installs this bitmap as `NSApplication.applicationIconImage` on macOS (falling back to
/// its own egui logo when no icon is supplied), so it must be large enough for a Retina Dock
/// tile: a 64×64 rendition is upscaled by the Dock and reads as blurry.
pub fn app_window_icon() -> egui::IconData {
    const ICON_RGBA: &[u8] = include_bytes!("../../../assets/icon_512.rgba");
    egui::IconData {
        rgba: ICON_RGBA.to_vec(),
        width: 512,
        height: 512,
    }
}


/// Draw a clean right-pointing `›` row chevron.
#[allow(dead_code)]
pub fn draw_right_chevron(painter: &Painter, center: Pos2, color: Color32) {
    crate::icons::paint_vector_icon(
        painter,
        center,
        10.0,
        crate::icons::VectorIcon::ChevronRight,
        color,
    );
}

/// Crisp vector globe icon for the official website button.
pub fn draw_website_globe_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    crate::icons::paint_vector_icon(
        painter,
        center,
        size,
        crate::icons::VectorIcon::WebsiteGlobe,
        color,
    );
}

/// Crisp vector gear icon for the stream settings button on `远程连接`.
pub fn draw_gear_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    crate::icons::paint_vector_icon(painter, center, size, crate::icons::VectorIcon::Gear, color);
}

/// Clean inline `×` icon for deleting a recent connection row.
pub fn draw_row_delete_icon(painter: &Painter, center: Pos2, size: f32, color: Color32) {
    crate::icons::paint_vector_icon(
        painter,
        center,
        size,
        crate::icons::VectorIcon::RowDeleteX,
        color,
    );
}


/// Sculpted 3D interlocking dual-portal brand mark rendered from
/// the embedded 128×128 supersampled RGBA asset so sidebar and About page match `DDRemote.icns` 1:1.
pub fn draw_brand_mark(painter: &Painter, rect: Rect, _accent: Color32) {
    const BRAND_ICON_128: &[u8] = include_bytes!("../../../assets/icon_128.rgba");

    let r = rect.width() * 0.225;
    let ambient = Shadow {
        offset: Vec2::new(0.0, 1.5),
        blur: 5.0,
        spread: 0.0,
        color: Color32::from_rgba_unmultiplied(8, 20, 56, 48),
    };
    painter.add(ambient.as_shape(rect.shrink(1.0), Rounding::same(r)));

    let ctx = painter.ctx();
    let tex_id = egui::Id::new("ddremote_brand_logo_128_v4");
    let handle: egui::TextureHandle = {
        let cached = ctx.data(|d| d.get_temp::<egui::TextureHandle>(tex_id));
        match cached {
            Some(h) => h,
            None => {
                let image = egui::ColorImage::from_rgba_unmultiplied([128, 128], BRAND_ICON_128);
                let loaded = ctx.load_texture(
                    "ddremote_brand_logo_128_v4",
                    image,
                    egui::TextureOptions::LINEAR,
                );
                ctx.data_mut(|d| d.insert_temp(tex_id, loaded.clone()));
                loaded
            }
        }
    };

    painter.image(
        handle.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
}

/// Draw an upward-right action arrow centered at the supplied position.
pub fn draw_arrow_up_right(painter: &Painter, c: Pos2, sz: f32, color: Color32) {
    crate::icons::paint_vector_icon(
        painter,
        c,
        (sz * 2.15).max(8.5),
        crate::icons::VectorIcon::ArrowUpRight,
        color,
    );
}

/// Draw the selected input icon with 64x supersampled SDF anti-aliasing.
pub fn draw_input_icon(painter: &Painter, c: Pos2, icon: InputIcon, color: Color32) {
    let v_icon = match icon {
        InputIcon::None => return,
        InputIcon::Search => crate::icons::VectorIcon::InputSearch,
        InputIcon::Terminal => crate::icons::VectorIcon::InputTerminal,
        InputIcon::User => crate::icons::VectorIcon::InputUser,
        InputIcon::Lock => crate::icons::VectorIcon::InputLock,
        InputIcon::Mail => crate::icons::VectorIcon::InputMail,
        InputIcon::Key => crate::icons::VectorIcon::InputKey,
    };
    crate::icons::paint_vector_icon(painter, c, 15.0, v_icon, color);
}

/// Draw the navigation glyph centered at the supplied position.
pub fn draw_nav_icon(painter: &Painter, c: Pos2, icon: NavIcon, color: Color32) {
    let v_icon = match icon {
        NavIcon::Connect => crate::icons::VectorIcon::NavConnect,
        NavIcon::Pairing => crate::icons::VectorIcon::NavPairing,
        NavIcon::Settings => crate::icons::VectorIcon::NavSettings,
        NavIcon::About => crate::icons::VectorIcon::NavAbout,
    };
    crate::icons::paint_vector_icon(painter, c, 15.0, v_icon, color);
}


#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn hairline_keeps_retina_width_and_has_at_least_one_physical_pixel() {
        assert_eq!(stroke_at_least_one_pixel(0.5, Color32::WHITE, 2.0).width, 0.5);
        assert_eq!(stroke_at_least_one_pixel(0.5, Color32::WHITE, 1.0).width, 1.0);
        for density in [0.75, 1.0, 1.5, 2.0, 3.0] {
            let stroke = stroke_at_least_one_pixel(0.5, Color32::WHITE, density);
            assert!(stroke.width * density >= 1.0);
            assert_eq!(stroke.color, Color32::WHITE);
        }
        assert_eq!(stroke_at_least_one_pixel(1.5, Color32::WHITE, 2.0).width, 1.5);
    }

    #[test]
    fn device_code_grouping_formats_digits_by_three_and_preserves_addresses() {
        assert_eq!(group_device_digits_by_3(""), "");
        assert_eq!(group_device_digits_by_3("890"), "890");
        assert_eq!(group_device_digits_by_3("8903"), "890 3");
        assert_eq!(group_device_digits_by_3("890310048"), "890 310 048");
        assert_eq!(group_device_digits_by_3(" 890-310-048 "), "890 310 048");
        assert_eq!(group_device_digits_by_3("890 "), "890");
        assert_eq!(
            group_device_digits_by_3("192.168.2.39:9001"),
            "192.168.2.39:9001"
        );
        assert_eq!(group_device_digits_by_3("m5.local:9001"), "m5.local:9001");
        assert_eq!(group_device_digits_by_3("123 4:9001"), "1234:9001");
        assert_eq!(map_grouped_cursor_index("8903", "890 3", 4), 5);
        assert_eq!(map_grouped_cursor_index("890 ", "890", 4), 3);
    }
}
