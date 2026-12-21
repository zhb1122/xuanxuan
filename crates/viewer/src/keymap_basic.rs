//! Basic mapping from `egui::Key` and `egui::Modifiers` to virtual key codes.

use egui::{Key, Modifiers};

pub fn modifiers_mask(m: Modifiers) -> u32 {
    let mut out = 0u32;
    if m.shift {
        out |= 0x01;
    }
    if m.ctrl {
        out |= 0x02;
    }
    if m.alt {
        out |= 0x04;
    }
    if m.mac_cmd || m.command {
        out |= 0x08;
    }
    out
}

pub fn egui_key_to_vk(key: Key) -> Option<u16> {
    Some(match key {
        Key::A => 0x00,
        Key::S => 0x01,
        Key::D => 0x02,
        Key::F => 0x03,
        Key::H => 0x04,
        Key::G => 0x05,
        Key::Z => 0x06,
        Key::X => 0x07,
        Key::C => 0x08,
        Key::V => 0x09,
        Key::B => 0x0B,
        Key::Q => 0x0C,
        Key::W => 0x0D,
        Key::E => 0x0E,
        Key::R => 0x0F,
        Key::Y => 0x10,
        Key::T => 0x11,
        Key::Num1 => 0x12,
        Key::Num2 => 0x13,
        Key::Num3 => 0x14,
        Key::Num4 => 0x15,
        Key::Num6 => 0x16,
        Key::Num5 => 0x17,
        Key::Equals => 0x18,
        Key::Num9 => 0x19,
        Key::Num7 => 0x1A,
        Key::Minus => 0x1B,
        Key::Num8 => 0x1C,
        Key::Num0 => 0x1D,
        Key::CloseBracket => 0x1E,
        Key::O => 0x1F,
        Key::U => 0x20,
        Key::OpenBracket => 0x21,
        Key::I => 0x22,
        Key::P => 0x23,
        Key::Enter => 0x24,
        Key::L => 0x25,
        Key::J => 0x26,
        Key::Quote => 0x27,
        Key::K => 0x28,
        Key::Semicolon => 0x29,
        Key::Backslash => 0x2A,
        Key::Comma => 0x2B,
        Key::Slash => 0x2C,
        Key::N => 0x2D,
        Key::M => 0x2E,
        Key::Period => 0x2F,
        Key::Tab => 0x30,
        Key::Space => 0x31,
        Key::Backtick => 0x32,
        Key::Backspace => 0x33,
        Key::Escape => 0x35,
        Key::Delete => 0x75,
        Key::Home => 0x73,
        Key::End => 0x77,
        Key::PageUp => 0x74,
        Key::PageDown => 0x79,
        Key::ArrowLeft => 0x7B,
        Key::ArrowRight => 0x7C,
        Key::ArrowDown => 0x7D,
        Key::ArrowUp => 0x7E,
        Key::F1 => 0x7A,
        Key::F2 => 0x78,
        Key::F3 => 0x63,
        Key::F4 => 0x76,
        Key::F5 => 0x60,
        Key::F6 => 0x61,
        Key::F7 => 0x62,
        Key::F8 => 0x64,
        Key::F9 => 0x65,
        Key::F10 => 0x6D,
        Key::F11 => 0x67,
        Key::F12 => 0x6F,
        // egui reports these as modifier flags, not key events; map them so the
        // host sees the modifier key down/up as well.
        Key::Plus => 0x24,
        Key::Colon => 0x2C,
        Key::Questionmark => 0x2F,
        Key::Pipe => 0x2B,
        _ => return None,
    })
}

pub fn fit_aspect_rect(avail: egui::Rect, video_w: u32, video_h: u32) -> egui::Rect {
    if video_w == 0 || video_h == 0 || avail.width() <= 1.0 || avail.height() <= 1.0 {
        return avail;
    }
    let scale = (avail.width() / video_w as f32).min(avail.height() / video_h as f32);
    let size = egui::Vec2::new(video_w as f32 * scale, video_h as f32 * scale);
    egui::Rect::from_center_size(avail.center(), size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_16_9_into_4_3_canvas() {
        let canvas = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::Vec2::new(800.0, 600.0));
        let fitted = fit_aspect_rect(canvas, 1920, 1080);
        assert!((fitted.width() - 800.0).abs() < 0.1);
        assert!((fitted.height() - 450.0).abs() < 0.1);
    }
}
