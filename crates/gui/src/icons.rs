//! High-precision 8×8 (64-sample-per-pixel) analytic Signed Distance Field (SDF) icon engine.
//!
//! Why this exists:
//! `egui`/`epaint` tessellates small vector strokes (`line_segment`, `rect_stroke`, `circle_stroke`)
//! into coarse polygons with butt-cap segments and zero round joins, causing missing 90° corner
//! notches, acute-angle miter/butt-cap spikes ("毛刺"), and staircase jaggies on 12–18pt UI icons.
//!
//! Every icon here is evaluated analytically with exact Euclidean distance fields (true circular
//! `stroke-linecap: round`, `stroke-linejoin: round`, smooth CSG boolean masking, and exact arcs),
//! supersampled at 8×8 = 64 subpixels per physical Retina pixel into a cached white-on-alpha
//! `TextureHandle`, and painted 1:1 onto physical pixel boundaries tinted with `Color32`.

use egui::{
    Color32, ColorImage, Id, Painter, Pos2, Rect, TextureFilter, TextureHandle, TextureOptions,
    TextureWrapMode, Vec2,
};

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VectorIcon {
    ChevronDown,
    ChevronRight,
    // Sidebar Navigation
    NavConnect,
    NavPairing,
    NavSettings,
    NavAbout,
    // Capsule Input Leading Icons & Eye Toggle
    InputSearch,
    InputTerminal,
    InputUser,
    InputLock,
    InputMail,
    InputKey,
    EyeOpen,
    EyeClosed,
    // Utility & Header Actions
    CloseX,
    RowDeleteX,
    Plus,
    ArrowUpRight,
    WebsiteGlobe,
    Gear,
    RefreshCw,
}

/// Paint `icon` centered at `center` with nominal logical size `logical_size` (in points)
/// and tinted to `color`, snapped 1:1 to physical Retina pixels.
pub fn paint_vector_icon(
    painter: &Painter,
    center: Pos2,
    logical_size: f32,
    icon: VectorIcon,
    color: Color32,
) {
    let ctx = painter.ctx();
    let ppp = ctx.pixels_per_point().clamp(1.0, 4.0);
    let scale = (logical_size / nominal_size(icon)).clamp(0.45, 4.0);
    let (base_w, base_h) = canvas_logical_dims(icon);
    let pad_pt = 2.0;
    let total_w_pt = base_w * scale + pad_pt * 2.0;
    let total_h_pt = base_h * scale + pad_pt * 2.0;

    // Ensure even pixel counts so symmetric icons sit symmetrically around `center`.
    let mut px_w = ((total_w_pt * ppp).round() as u32).clamp(12, 256);
    let mut px_h = ((total_h_pt * ppp).round() as u32).clamp(12, 256);
    if px_w % 2 == 1 {
        px_w += 1;
    }
    if px_h % 2 == 1 {
        px_h += 1;
    }

    let scale_q = (scale * 100.0).round() as u32;
    let cache_key = Id::new(("rc_sdf_icon_v2", icon, px_w, px_h, scale_q));
    let handle: TextureHandle = match ctx.data(|d| d.get_temp::<TextureHandle>(cache_key)) {
        Some(tex) => tex,
        None => {
            let image = rasterize_sdf_icon(icon, px_w as usize, px_h as usize, ppp, scale);
            let opts = TextureOptions {
                magnification: TextureFilter::Linear,
                minification: TextureFilter::Linear,
                wrap_mode: TextureWrapMode::ClampToEdge,
                mipmap_mode: None,
            };
            let loaded = ctx.load_texture(
                format!("rc_sdf_{icon:?}_{px_w}x{px_h}"),
                image,
                opts,
            );
            ctx.data_mut(|d| d.insert_temp(cache_key, loaded.clone()));
            loaded
        }
    };

    let draw_w = px_w as f32 / ppp;
    let draw_h = px_h as f32 / ppp;
    let min_x = ((center.x - draw_w * 0.5) * ppp).round() / ppp;
    let min_y = ((center.y - draw_h * 0.5) * ppp).round() / ppp;
    let rect = Rect::from_min_size(Pos2::new(min_x, min_y), Vec2::new(draw_w, draw_h));

    painter.image(
        handle.id(),
        rect,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        color,
    );
}

fn nominal_size(icon: VectorIcon) -> f32 {
    match icon {
        VectorIcon::ChevronDown | VectorIcon::ChevronRight => 10.0,
        VectorIcon::NavConnect
        | VectorIcon::NavPairing
        | VectorIcon::NavSettings
        | VectorIcon::NavAbout => 15.0,
        VectorIcon::InputSearch
        | VectorIcon::InputTerminal
        | VectorIcon::InputUser
        | VectorIcon::InputLock
        | VectorIcon::InputMail
        | VectorIcon::InputKey => 15.0,
        VectorIcon::EyeOpen | VectorIcon::EyeClosed => 15.0,
        VectorIcon::CloseX => 10.0,
        VectorIcon::RowDeleteX => 12.0,
        VectorIcon::Plus => 13.0,
        VectorIcon::ArrowUpRight => 9.0,
        VectorIcon::WebsiteGlobe => 16.0,
        VectorIcon::Gear => 15.5,
        VectorIcon::RefreshCw => 14.5,
    }
}

fn canvas_logical_dims(icon: VectorIcon) -> (f32, f32) {
    match icon {
        VectorIcon::ChevronDown | VectorIcon::ChevronRight => (11.0, 11.0),
        VectorIcon::NavConnect
        | VectorIcon::NavPairing
        | VectorIcon::NavSettings
        | VectorIcon::NavAbout => (16.0, 16.0),
        VectorIcon::InputSearch
        | VectorIcon::InputTerminal
        | VectorIcon::InputUser
        | VectorIcon::InputLock
        | VectorIcon::InputMail
        | VectorIcon::InputKey => (16.0, 16.0),
        VectorIcon::EyeOpen | VectorIcon::EyeClosed => (16.0, 14.0),
        VectorIcon::CloseX | VectorIcon::RowDeleteX | VectorIcon::ArrowUpRight => (12.0, 12.0),
        VectorIcon::Plus => (14.0, 14.0),
        VectorIcon::WebsiteGlobe | VectorIcon::Gear => (17.0, 17.0),
        VectorIcon::RefreshCw => (16.0, 16.0),
    }
}

fn rasterize_sdf_icon(
    icon: VectorIcon,
    px_w: usize,
    px_h: usize,
    ppp: f32,
    scale: f32,
) -> ColorImage {
    const SUB: usize = 8; // 8×8 = 64 supersamples per physical pixel
    let inv_sub = 1.0 / SUB as f32;
    let inv_total = 1.0 / (SUB * SUB) as f32;
    let half_w_px = px_w as f32 * 0.5;
    let half_h_px = px_h as f32 * 0.5;
    let inv_unit = 1.0 / (ppp * scale);

    let mut rgba = vec![0u8; px_w * px_h * 4];
    for iy in 0..px_h {
        // Keep a 1-texel transparent safety border so ClampToEdge never bleeds.
        if iy == 0 || iy + 1 == px_h {
            continue;
        }
        for ix in 0..px_w {
            if ix == 0 || ix + 1 == px_w {
                continue;
            }
            // Safe bounding distance reject at pixel center (3x pixel radius guards non-unit SDF
            // gradients around smooth joins/booleans so boundary pixels always run 64x MSAA).
            let cx = (ix as f32 + 0.5 - half_w_px) * inv_unit;
            let cy = (iy as f32 + 0.5 - half_h_px) * inv_unit;
            let pixel_diag_unit = 3.0 * inv_unit;
            let d_center = eval_sdf(icon, Vec2::new(cx, cy));
            let alpha_u8 = if d_center > pixel_diag_unit {
                0
            } else if d_center < -pixel_diag_unit {
                255
            } else {
                let mut hits = 0usize;
                for sy in 0..SUB {
                    let py = (iy as f32 + (sy as f32 + 0.5) * inv_sub - half_h_px) * inv_unit;
                    for sx in 0..SUB {
                        let px = (ix as f32 + (sx as f32 + 0.5) * inv_sub - half_w_px) * inv_unit;
                        if eval_sdf(icon, Vec2::new(px, py)) <= 0.0 {
                            hits += 1;
                        }
                    }
                }
                ((hits as f32 * inv_total) * 255.0).round() as u8
            };

            if alpha_u8 > 0 {
                let base = (iy * px_w + ix) * 4;
                rgba[base] = 255;
                rgba[base + 1] = 255;
                rgba[base + 2] = 255;
                rgba[base + 3] = alpha_u8;
            }
        }
    }

    ColorImage::from_rgba_unmultiplied([px_w, px_h], &rgba)
}

// ── Exact Euclidean SDF Primitives (Inside <= 0.0, Outside > 0.0) ──

#[inline]
fn sd_circle(p: Vec2, c: Vec2, r: f32) -> f32 {
    (p - c).length() - r
}

#[inline]
fn sd_circle_stroke(p: Vec2, c: Vec2, r: f32, w: f32) -> f32 {
    sd_circle(p, c, r).abs() - w * 0.5
}

#[inline]
fn sd_round_box(p: Vec2, c: Vec2, half: Vec2, r: f32) -> f32 {
    let r_clamped = r.clamp(0.0, half.x.min(half.y));
    let q = (p - c).abs() - half + Vec2::splat(r_clamped);
    q.max(Vec2::ZERO).length() + q.x.max(q.y).min(0.0) - r_clamped
}

#[inline]
fn sd_round_box_stroke(p: Vec2, c: Vec2, half: Vec2, r: f32, w: f32) -> f32 {
    sd_round_box(p, c, half, r).abs() - w * 0.5
}

/// Variable corner-radius rounded box (`radii = [top_right, bottom_right, top_left, bottom_left]`).
#[inline]
fn sd_round_box_corners(p: Vec2, c: Vec2, half: Vec2, radii: [f32; 4]) -> f32 {
    let q_raw = p - c;
    let r_pair = if q_raw.x > 0.0 {
        [radii[0], radii[1]]
    } else {
        [radii[2], radii[3]]
    };
    let r = if q_raw.y > 0.0 { r_pair[1] } else { r_pair[0] }
        .clamp(0.0, half.x.min(half.y));
    let q = q_raw.abs() - half + Vec2::splat(r);
    q.max(Vec2::ZERO).length() + q.x.max(q.y).min(0.0) - r
}

#[inline]
fn dist_to_segment(p: Vec2, a: Vec2, b: Vec2) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let denom = ba.length_sq();
    let h = if denom > 1e-6 {
        (pa.dot(ba) / denom).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (pa - ba * h).length()
}

#[inline]
fn sd_segment(p: Vec2, a: Vec2, b: Vec2, w: f32) -> f32 {
    dist_to_segment(p, a, b) - w * 0.5
}


/// Exact round-cap, round-join polyline distance field.
fn sd_polyline(p: Vec2, pts: &[Vec2], closed: bool, w: f32) -> f32 {
    let mut best = f32::INFINITY;
    if pts.len() < 2 {
        return best;
    }
    for i in 0..(pts.len() - 1) {
        best = best.min(dist_to_segment(p, pts[i], pts[i + 1]));
    }
    if closed {
        best = best.min(dist_to_segment(p, pts[pts.len() - 1], pts[0]));
    }
    best - w * 0.5
}


#[inline]
fn sd_subtract(base: f32, cut: f32) -> f32 {
    base.max(-cut)
}


// ── Icon Definitions ──

fn eval_sdf(icon: VectorIcon, p: Vec2) -> f32 {
    match icon {
        VectorIcon::ChevronDown => sd_polyline(
            p,
            &[Vec2::new(-4.2, -1.9), Vec2::new(0.0, 2.3), Vec2::new(4.2, -1.9)],
            false,
            1.55,
        ),
        VectorIcon::ChevronRight => sd_polyline(
            p,
            &[Vec2::new(-1.9, -4.2), Vec2::new(2.3, 0.0), Vec2::new(-1.9, 4.2)],
            false,
            1.50,
        ),
        VectorIcon::NavConnect => {
            let w = 1.45;
            let back = sd_round_box_stroke(p, Vec2::new(-1.75, -1.9), Vec2::new(4.6, 3.4), 1.6, w);
            let front_c = Vec2::new(1.75, 1.9);
            let front_half = Vec2::new(4.6, 3.4);
            let mask = sd_round_box(p, front_c, front_half + Vec2::splat(1.05), 2.0);
            let front = sd_round_box_stroke(p, front_c, front_half, 1.6, w);
            sd_subtract(back, mask).min(front)
        }
        VectorIcon::NavPairing => {
            let w = 1.48;
            let left = sd_circle_stroke(p, Vec2::new(-3.4, 0.0), 3.5, w);
            let right = sd_circle_stroke(p, Vec2::new(3.4, 0.0), 3.5, w);
            left.min(right)
        }
        VectorIcon::NavSettings => {
            let w = 1.48;
            let top_track = sd_subtract(
                sd_segment(p, Vec2::new(-6.0, -3.0), Vec2::new(6.0, -3.0), w),
                sd_circle(p, Vec2::new(-2.0, -3.0), 2.6),
            );
            let top_knob = sd_circle_stroke(p, Vec2::new(-2.0, -3.0), 2.1, w);
            let bot_track = sd_subtract(
                sd_segment(p, Vec2::new(-6.0, 3.0), Vec2::new(6.0, 3.0), w),
                sd_circle(p, Vec2::new(2.2, 3.0), 2.6),
            );
            let bot_knob = sd_circle_stroke(p, Vec2::new(2.2, 3.0), 2.1, w);
            top_track.min(top_knob).min(bot_track).min(bot_knob)
        }
        VectorIcon::NavAbout => {
            let ring = sd_circle_stroke(p, Vec2::ZERO, 6.2, 1.48);
            let dot = sd_circle(p, Vec2::new(0.0, -2.8), 0.98);
            let stem = sd_segment(p, Vec2::new(0.0, -0.4), Vec2::new(0.0, 3.5), 1.48);
            ring.min(dot).min(stem)
        }
        VectorIcon::InputSearch => {
            let lens = sd_circle_stroke(p, Vec2::new(-1.1, -1.1), 4.5, 1.45);
            let handle = sd_segment(p, Vec2::new(2.15, 2.15), Vec2::new(5.55, 5.55), 1.55);
            lens.min(handle)
        }
        VectorIcon::InputTerminal => {
            let w = 1.42;
            let frame = sd_round_box_stroke(p, Vec2::ZERO, Vec2::new(6.75, 5.25), 2.2, w);
            let prompt = sd_polyline(
                p,
                &[
                    Vec2::new(-3.5, -1.95),
                    Vec2::new(-1.15, 0.0),
                    Vec2::new(-3.5, 1.95),
                ],
                false,
                1.38,
            );
            let line = sd_segment(p, Vec2::new(0.55, 2.05), Vec2::new(3.55, 2.05), 1.38);
            frame.min(prompt).min(line)
        }
        VectorIcon::InputUser => {
            let w = 1.42;
            let head = sd_circle_stroke(p, Vec2::new(0.0, -2.5), 2.55, w);
            let sh = sd_round_box_corners(
                p,
                Vec2::new(0.0, 3.8),
                Vec2::new(5.0, 2.1),
                [3.4, 1.2, 3.4, 1.2],
            )
            .abs()
                - w * 0.5;
            head.min(sh)
        }
        VectorIcon::InputLock => {
            let w = 1.42;
            let body = sd_round_box_stroke(p, Vec2::new(0.0, 2.2), Vec2::new(5.25, 3.6), 1.8, w);
            let shackle_raw = sd_round_box_corners(
                p,
                Vec2::new(0.0, -2.3),
                Vec2::new(3.0, 3.1),
                [3.0, 0.2, 3.0, 0.2],
            )
            .abs()
                - w * 0.5;
            let mask = sd_round_box(p, Vec2::new(0.0, 2.2), Vec2::new(5.3, 3.65), 1.8);
            body.min(sd_subtract(shackle_raw, mask))
        }
        VectorIcon::InputMail => {
            let w = 1.40;
            let env = sd_round_box_stroke(p, Vec2::ZERO, Vec2::new(6.5, 4.6), 1.8, w);
            let flap = sd_polyline(
                p,
                &[
                    Vec2::new(-5.6, -3.4),
                    Vec2::new(0.0, 0.95),
                    Vec2::new(5.6, -3.4),
                ],
                false,
                1.35,
            );
            env.min(flap)
        }
        VectorIcon::InputKey => {
            let w = 1.42;
            let ring = sd_circle_stroke(p, Vec2::new(-2.8, 0.0), 3.3, w);
            let shaft = sd_segment(p, Vec2::new(0.5, 0.0), Vec2::new(6.0, 0.0), w);
            let tooth1 = sd_segment(p, Vec2::new(4.1, 0.0), Vec2::new(4.1, 2.5), w);
            let tooth2 = sd_segment(p, Vec2::new(5.8, 0.0), Vec2::new(5.8, 1.9), w);
            ring.min(shaft).min(tooth1).min(tooth2)
        }
        VectorIcon::EyeOpen | VectorIcon::EyeClosed => {
            let w = 1.38;
            // Smooth lens intersection of two offset circles
            let r_arc = 8.4;
            let dy = 4.65;
            let lens_solid = sd_circle(p, Vec2::new(0.0, dy), r_arc)
                .max(sd_circle(p, Vec2::new(0.0, -dy), r_arc));
            let lid = lens_solid.abs() - w * 0.5;
            let pupil = sd_circle_stroke(p, Vec2::ZERO, 1.85, 1.35);
            let eye = lid.min(pupil);
            if matches!(icon, VectorIcon::EyeClosed) {
                let slash_gap = sd_segment(p, Vec2::new(-5.6, 5.0), Vec2::new(5.6, -5.0), 3.1);
                let slash = sd_segment(p, Vec2::new(-5.6, 5.0), Vec2::new(5.6, -5.0), 1.48);
                sd_subtract(eye, slash_gap).min(slash)
            } else {
                eye
            }
        }
        VectorIcon::CloseX => {
            let d = 4.1;
            let w = 1.50;
            sd_segment(p, Vec2::new(-d, -d), Vec2::new(d, d), w)
                .min(sd_segment(p, Vec2::new(d, -d), Vec2::new(-d, d), w))
        }
        VectorIcon::RowDeleteX => {
            let d = 3.5;
            let w = 1.45;
            sd_segment(p, Vec2::new(-d, -d), Vec2::new(d, d), w)
                .min(sd_segment(p, Vec2::new(d, -d), Vec2::new(-d, d), w))
        }
        VectorIcon::Plus => {
            let r = 4.6;
            let w = 1.55;
            sd_segment(p, Vec2::new(-r, 0.0), Vec2::new(r, 0.0), w)
                .min(sd_segment(p, Vec2::new(0.0, -r), Vec2::new(0.0, r), w))
        }
        VectorIcon::ArrowUpRight => {
            let sz = 3.9;
            let w = 1.55;
            let tip = Vec2::new(sz, -sz);
            let tail = Vec2::new(-sz, sz);
            let shaft = sd_segment(p, tail, tip, w);
            let head = sd_polyline(
                p,
                &[
                    Vec2::new(tip.x - sz * 1.42, tip.y),
                    tip,
                    Vec2::new(tip.x, tip.y + sz * 1.42),
                ],
                false,
                w,
            );
            shaft.min(head)
        }
        VectorIcon::WebsiteGlobe => {
            let r = 7.1;
            let w = 1.32;
            let outer = sd_circle_stroke(p, Vec2::ZERO, r, w);
            let eq = sd_segment(p, Vec2::new(-r + 0.3, 0.0), Vec2::new(r - 0.3, 0.0), 1.25);
            // Smooth oval meridian via scaled circle distance approximation
            let mx = 3.65;
            let my = r;
            let q = Vec2::new(p.x / mx, p.y / my);
            let g = Vec2::new(p.x / (mx * mx), p.y / (my * my)).length().max(1e-4);
            let meridian = ((q.length() - 1.0) * (q.length() / g)).abs() - 1.25 * 0.5;
            outer.min(eq).min(meridian)
        }
        VectorIcon::Gear => {
            // 8-tooth precision macOS gear outline with center aperture
            let r = p.length();
            let theta = p.y.atan2(p.x);
            let wave = (theta * 8.0).cos();
            let tooth_bump = wave.clamp(-0.35, 0.85) * 1.05;
            let outer_solid = r - (5.65 + tooth_bump);
            let inner_hole = r - 2.35;
            let body_shell = sd_subtract(outer_solid, inner_hole);
            body_shell.abs() - 0.68
        }
        VectorIcon::RefreshCw => {
            let w = 1.42;
            let ring = sd_circle_stroke(p, Vec2::ZERO, 5.15, w);
            let cut = sd_round_box(p, Vec2::new(4.2, 1.8), Vec2::new(2.6, 2.1), 0.2);
            let open_ring = sd_subtract(ring, cut);
            let head = sd_polyline(
                p,
                &[
                    Vec2::new(2.45, -3.95),
                    Vec2::new(5.35, -1.25),
                    Vec2::new(2.15, -0.75),
                ],
                false,
                1.38,
            );
            open_ring.min(head)
        }
    }
}

/// Paint a supersampled Euclidean SDF circular progress ring with rounded end-caps,
/// snapped 1:1 to physical Retina pixels and reusing a single GPU texture handle.
pub fn paint_progress_ring(
    painter: &Painter,
    rect: Rect,
    progress: f32,
    stroke_width_pt: f32,
    track_color: Color32,
    accent_color: Color32,
) {
    let ctx = painter.ctx();
    let ppp = ctx.pixels_per_point().clamp(1.0, 4.0);
    let side_pt = rect.width().min(rect.height()).max(16.0);
    let mut px_side = ((side_pt * ppp).round() as usize).clamp(32, 512);
    if px_side % 2 == 1 {
        px_side += 1;
    }
    let stroke_px = (stroke_width_pt * ppp).clamp(2.0, (px_side as f32) * 0.25);
    let clamped_prog = progress.clamp(0.0, 1.0);
    let prog_permille = (clamped_prog * 500.0).round() as u32;
    let stroke_q = (stroke_px * 10.0).round() as u32;
    let sig = (
        px_side,
        stroke_q,
        prog_permille,
        track_color.to_array(),
        accent_color.to_array(),
    );

    let tex_id = Id::new("rc_sdf_progress_ring_tex_v1");
    let sig_id = Id::new("rc_sdf_progress_ring_sig_v1");
    let prev_sig = ctx.data(|d| d.get_temp::<(usize, u32, u32, [u8; 4], [u8; 4])>(sig_id));
    let cached_tex = ctx.data(|d| d.get_temp::<TextureHandle>(tex_id));

    let handle = match (cached_tex, prev_sig) {
        (Some(tex), Some(s)) if s == sig => tex,
        (maybe_tex, _) => {
            let image = rasterize_progress_ring(
                px_side,
                stroke_px,
                prog_permille as f32 / 500.0,
                track_color,
                accent_color,
            );
            let opts = TextureOptions {
                magnification: TextureFilter::Linear,
                minification: TextureFilter::Linear,
                wrap_mode: TextureWrapMode::ClampToEdge,
                mipmap_mode: None,
            };
            let tex = match maybe_tex {
                Some(mut existing) => {
                    existing.set(image, opts);
                    existing
                }
                None => ctx.load_texture("rc_sdf_progress_ring", image, opts),
            };
            ctx.data_mut(|d| {
                d.insert_temp(tex_id, tex.clone());
                d.insert_temp(sig_id, sig);
            });
            tex
        }
    };

    let draw_side = px_side as f32 / ppp;
    let c = rect.center();
    let min_x = ((c.x - draw_side * 0.5) * ppp).round() / ppp;
    let min_y = ((c.y - draw_side * 0.5) * ppp).round() / ppp;
    let snapped = Rect::from_min_size(Pos2::new(min_x, min_y), Vec2::splat(draw_side));
    painter.image(
        handle.id(),
        snapped,
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
}

pub(crate) fn rasterize_progress_ring(
    px_side: usize,
    stroke_px: f32,
    progress: f32,
    track: Color32,
    accent: Color32,
) -> ColorImage {
    let mut pixels = vec![Color32::TRANSPARENT; px_side * px_side];
    let half = px_side as f32 * 0.5;
    let half_stroke = stroke_px * 0.5;
    let margin = (half_stroke + 2.5).ceil();
    let radius = (half - margin).max(4.0);
    let sweep = (progress.clamp(0.0, 1.0) * std::f32::consts::TAU).min(std::f32::consts::TAU);
    let start_angle = -std::f32::consts::FRAC_PI_2;
    let end_angle = start_angle + sweep;
    let p0 = (radius * start_angle.cos(), radius * start_angle.sin());
    let p1 = (radius * end_angle.cos(), radius * end_angle.sin());
    let band_min = (radius - half_stroke - 1.8).max(0.0);
    let band_max = radius + half_stroke + 1.8;
    let band_min_sq = band_min * band_min;
    let band_max_sq = band_max * band_max;

    let tr = track.r() as f32 / 255.0;
    let tg = track.g() as f32 / 255.0;
    let tb = track.b() as f32 / 255.0;
    let ta = track.a() as f32 / 255.0;
    let ar = accent.r() as f32 / 255.0;
    let ag = accent.g() as f32 / 255.0;
    let ab = accent.b() as f32 / 255.0;
    let aa = accent.a() as f32 / 255.0;

    const SUB: usize = 4;
    let inv_samples = 1.0 / ((SUB * SUB) as f32);

    for py in 0..px_side {
        let cy = py as f32 + 0.5 - half;
        for px in 0..px_side {
            if px == 0 || py == 0 || px + 1 == px_side || py + 1 == px_side {
                continue;
            }
            let cx = px as f32 + 0.5 - half;
            let r2 = cx * cx + cy * cy;
            if r2 < band_min_sq || r2 > band_max_sq {
                continue;
            }
            let mut sum_r = 0.0f32;
            let mut sum_g = 0.0f32;
            let mut sum_b = 0.0f32;
            let mut sum_a = 0.0f32;

            for sy in 0..SUB {
                let dy = py as f32 + (sy as f32 + 0.5) / (SUB as f32) - half;
                for sx in 0..SUB {
                    let dx = px as f32 + (sx as f32 + 0.5) / (SUB as f32) - half;
                    let dist_center = (dx * dx + dy * dy).sqrt();
                    let d_ring = (dist_center - radius).abs() - half_stroke;
                    if d_ring >= 0.5 {
                        continue;
                    }
                    let cov_track = (0.5 - d_ring).clamp(0.0, 1.0) * ta;
                    let cov_arc = if sweep <= 1e-4 {
                        0.0
                    } else if sweep >= std::f32::consts::TAU - 1e-4 {
                        (0.5 - d_ring).clamp(0.0, 1.0) * aa
                    } else {
                        let rel = (dy.atan2(dx) - start_angle).rem_euclid(std::f32::consts::TAU);
                        let d_arc = if rel <= sweep {
                            d_ring
                        } else {
                            let d0 = ((dx - p0.0).powi(2) + (dy - p0.1).powi(2)).sqrt() - half_stroke;
                            let d1 = ((dx - p1.0).powi(2) + (dy - p1.1).powi(2)).sqrt() - half_stroke;
                            d0.min(d1)
                        };
                        (0.5 - d_arc).clamp(0.0, 1.0) * aa
                    };
                    let out_a = cov_arc + cov_track * (1.0 - cov_arc);
                    if out_a > 0.0 {
                        sum_r += ar * cov_arc + tr * cov_track * (1.0 - cov_arc);
                        sum_g += ag * cov_arc + tg * cov_track * (1.0 - cov_arc);
                        sum_b += ab * cov_arc + tb * cov_track * (1.0 - cov_arc);
                        sum_a += out_a;
                    }
                }
            }

            let a_norm = (sum_a * inv_samples).clamp(0.0, 1.0);
            if a_norm > 1.0 / 512.0 {
                let r_unmul = ((sum_r * inv_samples) / a_norm).clamp(0.0, 1.0);
                let g_unmul = ((sum_g * inv_samples) / a_norm).clamp(0.0, 1.0);
                let b_unmul = ((sum_b * inv_samples) / a_norm).clamp(0.0, 1.0);
                pixels[py * px_side + px] = Color32::from_rgba_unmultiplied(
                    (r_unmul * 255.0).round() as u8,
                    (g_unmul * 255.0).round() as u8,
                    (b_unmul * 255.0).round() as u8,
                    (a_norm * 255.0).round() as u8,
                );
            }
        }
    }
    ColorImage {
        size: [px_side, px_side],
        pixels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_sdf_icons_rasterize_clean_antialiased_alpha_with_transparent_border() {
        let all = [
            VectorIcon::ChevronDown,
            VectorIcon::ChevronRight,
            VectorIcon::NavConnect,
            VectorIcon::NavPairing,
            VectorIcon::NavSettings,
            VectorIcon::NavAbout,
            VectorIcon::InputSearch,
            VectorIcon::InputTerminal,
            VectorIcon::InputUser,
            VectorIcon::InputLock,
            VectorIcon::InputMail,
            VectorIcon::InputKey,
            VectorIcon::EyeOpen,
            VectorIcon::EyeClosed,
            VectorIcon::CloseX,
            VectorIcon::RowDeleteX,
            VectorIcon::Plus,
            VectorIcon::ArrowUpRight,
            VectorIcon::WebsiteGlobe,
            VectorIcon::Gear,
            VectorIcon::RefreshCw,
        ];

        for ic in all {
            let img = rasterize_sdf_icon(ic, 36, 36, 2.0, 1.0);
            let mut opaque = 0usize;
            let mut partial = 0usize;
            for y in 0..36 {
                for x in 0..36 {
                    let a = img.pixels[y * 36 + x].a();
                    if x == 0 || x == 35 || y == 0 || y == 35 {
                        assert_eq!(a, 0, "icon {ic:?} bled onto outer clamp border at ({x},{y})");
                    }
                    if a == 255 {
                        opaque += 1;
                    } else if a > 0 {
                        partial += 1;
                    }
                }
            }
            assert!(
                opaque > 0 && partial > 8,
                "icon {ic:?} must have solid strokes ({opaque}) and smooth AA edge coverage ({partial})"
            );
        }
    }


    #[test]
    fn sdf_progress_ring_has_smooth_antialiased_annulus_and_clean_border() {
        let img = rasterize_progress_ring(
            184,
            10.0,
            0.86,
            Color32::from_rgb(232, 236, 242),
            Color32::from_rgb(37, 99, 235),
        );
        assert_eq!(img.size, [184, 184]);
        let mut partial = 0usize;
        let mut accent_px = 0usize;
        for y in 0..184 {
            for x in 0..184 {
                let c = img.pixels[y * 184 + x];
                if x == 0 || y == 0 || x == 183 || y == 183 {
                    assert_eq!(c.a(), 0);
                }
                if c.a() > 0 && c.a() < 255 {
                    partial += 1;
                }
                if c.b() > 200 && c.r() < 80 && c.a() > 200 {
                    accent_px += 1;
                }
            }
        }
        assert!(partial > 200 && accent_px > 500, "partial={partial}, accent_px={accent_px}");
    }
}
