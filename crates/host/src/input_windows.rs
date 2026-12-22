//! Windows input injection — Win32 `SendInput` + macOS HIToolbox -> Win32 VK keymap.

#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

/// Translate a macOS virtual keycode (`Carbon/HIToolbox/Events.h`, `kVK_*`) to a
/// Windows Virtual-Key code (`VK_*`).
pub fn macos_keycode_to_windows_vk(mac_keycode: u32) -> Option<u16> {
    match mac_keycode {
        // ANSI Letters A-Z
        0x00 => Some(0x41), // A
        0x01 => Some(0x53), // S
        0x02 => Some(0x44), // D
        0x03 => Some(0x46), // F
        0x04 => Some(0x48), // H
        0x05 => Some(0x47), // G
        0x06 => Some(0x5A), // Z
        0x07 => Some(0x58), // X
        0x08 => Some(0x43), // C
        0x09 => Some(0x56), // V
        0x0B => Some(0x42), // B
        0x0C => Some(0x51), // Q
        0x0D => Some(0x57), // W
        0x0E => Some(0x45), // E
        0x0F => Some(0x52), // R
        0x10 => Some(0x59), // Y
        0x11 => Some(0x54), // T
        0x1F => Some(0x4F), // O
        0x20 => Some(0x55), // U
        0x22 => Some(0x49), // I
        0x23 => Some(0x50), // P
        0x25 => Some(0x4C), // L
        0x26 => Some(0x4A), // J
        0x28 => Some(0x4B), // K
        0x2D => Some(0x4E), // N
        0x2E => Some(0x4D), // M

        // ANSI Number Row (18..=29 interleaved with '=' and '-')
        0x12 => Some(0x31), // '1'
        0x13 => Some(0x32), // '2'
        0x14 => Some(0x33), // '3'
        0x15 => Some(0x34), // '4'
        0x17 => Some(0x35), // '5'
        0x16 => Some(0x36), // '6'
        0x1A => Some(0x37), // '7'
        0x1C => Some(0x38), // '8'
        0x19 => Some(0x39), // '9'
        0x1D => Some(0x30), // '0'

        // ANSI Punctuation
        0x18 => Some(0xBB), // '=' -> VK_OEM_PLUS
        0x1B => Some(0xBD), // '-' -> VK_OEM_MINUS
        0x1E => Some(0xDD), // ']' -> VK_OEM_6
        0x21 => Some(0xDB), // '[' -> VK_OEM_4
        0x27 => Some(0xDE), // '\'' -> VK_OEM_7
        0x29 => Some(0xBA), // ';' -> VK_OEM_1
        0x2A => Some(0xDC), // '\\' -> VK_OEM_5
        0x2B => Some(0xBC), // ',' -> VK_OEM_COMMA
        0x2C => Some(0xBF), // '/' -> VK_OEM_2
        0x2F => Some(0xBE), // '.' -> VK_OEM_PERIOD
        0x32 => Some(0xC0), // '`' -> VK_OEM_3

        // Editing & Navigation
        0x24 | 0x4C => Some(0x0D), // Return / KeypadEnter -> VK_RETURN
        0x30 => Some(0x09),        // Tab -> VK_TAB
        0x31 => Some(0x20),        // Space -> VK_SPACE
        0x33 => Some(0x08),        // Delete (Backspace) -> VK_BACK
        0x35 => Some(0x1B),        // Escape -> VK_ESCAPE
        0x72 => Some(0x2D),        // Help/Insert -> VK_INSERT
        0x73 => Some(0x24),        // Home -> VK_HOME
        0x74 => Some(0x21),        // PageUp -> VK_PRIOR
        0x75 => Some(0x2E),        // ForwardDelete -> VK_DELETE
        0x77 => Some(0x23),        // End -> VK_END
        0x79 => Some(0x22),        // PageDown -> VK_NEXT

        // Modifiers
        0x37 => Some(0x5B), // Command -> VK_LWIN
        0x36 => Some(0x5C), // RightCommand -> VK_RWIN
        0x38 => Some(0xA0), // Shift -> VK_LSHIFT
        0x3C => Some(0xA1), // RightShift -> VK_RSHIFT
        0x39 => Some(0x14), // CapsLock -> VK_CAPITAL
        0x3A => Some(0xA4), // Option -> VK_LMENU (Left Alt)
        0x3D => Some(0xA5), // RightOption -> VK_RMENU (Right Alt)
        0x3B => Some(0xA2), // Control -> VK_LCONTROL
        0x3E => Some(0xA3), // RightControl -> VK_RCONTROL

        // Arrow Keys (123..=126)
        0x7B => Some(0x25), // LeftArrow -> VK_LEFT
        0x7C => Some(0x27), // RightArrow -> VK_RIGHT
        0x7D => Some(0x28), // DownArrow -> VK_DOWN
        0x7E => Some(0x26), // UpArrow -> VK_UP

        // Function Keys F1..=F12
        0x7A => Some(0x70), // F1 -> VK_F1
        0x78 => Some(0x71), // F2 -> VK_F2
        0x63 => Some(0x72), // F3 -> VK_F3
        0x76 => Some(0x73), // F4 -> VK_F4
        0x60 => Some(0x74), // F5 -> VK_F5
        0x61 => Some(0x75), // F6 -> VK_F6
        0x62 => Some(0x76), // F7 -> VK_F7
        0x64 => Some(0x77), // F8 -> VK_F8
        0x65 => Some(0x78), // F9 -> VK_F9
        0x6D => Some(0x79), // F10 -> VK_F10
        0x67 => Some(0x7A), // F11 -> VK_F11
        0x6F => Some(0x7B), // F12 -> VK_F12

        // Numeric Keypad
        0x52 => Some(0x60), // VK_NUMPAD0
        0x53 => Some(0x61), // VK_NUMPAD1
        0x54 => Some(0x62), // VK_NUMPAD2
        0x55 => Some(0x63), // VK_NUMPAD3
        0x56 => Some(0x64), // VK_NUMPAD4
        0x57 => Some(0x65), // VK_NUMPAD5
        0x58 => Some(0x66), // VK_NUMPAD6
        0x59 => Some(0x67), // VK_NUMPAD7
        0x5B => Some(0x68), // VK_NUMPAD8
        0x5C => Some(0x69), // VK_NUMPAD9
        0x43 => Some(0x6A), // VK_MULTIPLY
        0x45 => Some(0x6B), // VK_ADD
        0x4E => Some(0x6D), // VK_SUBTRACT
        0x41 => Some(0x6E), // VK_DECIMAL
        0x4B => Some(0x6F), // VK_DIVIDE

        _ => None,
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use super::macos_keycode_to_windows_vk;
    use crate::input::{GestureAction, GestureInjector, InputBackend, TouchpadGesture};
    use remotecraft_core::{InputEvent, InputKind};
    use std::collections::HashSet;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
        KEYEVENTF_KEYUP, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
        MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
        MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY, VK_LCONTROL, VK_LMENU, VK_LSHIFT,
        VK_LWIN, VK_SPACE,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN, WHEEL_DELTA,
    };

    pub fn nudge_windows_wake_input() {
        let batch = [
            WindowsInputBackend::make_mouse_input(0, 0, 0, MOUSEEVENTF_MOVE),
            WindowsInputBackend::make_key_input(VK_SPACE, true),
            WindowsInputBackend::make_key_input(VK_SPACE, false),
        ];
        unsafe {
            let _ = SendInput(&batch, std::mem::size_of::<INPUT>() as i32);
        }
    }

    /// Display geometry for pointer mapping. Enumerating creates a DXGI factory and walks every
    /// adapter, which can take longer than the gap between two mouse events, notably on virtual
    /// machines. It therefore runs at most once a second, off the injecting thread — unless
    /// `desktop` (the virtual screen's position and size, cheap to read) differs from when the
    /// list was taken: the layout changed, and the old list would put the pointer elsewhere.
    fn cached_displays(desktop: [i32; 4]) -> std::sync::Arc<Vec<remotecraft_core::DisplayInfo>> {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        type Cache = Option<(Instant, [i32; 4], Arc<Vec<remotecraft_core::DisplayInfo>>)>;
        static CACHE: parking_lot::Mutex<Cache> = parking_lot::const_mutex(None);
        static REFRESHING: AtomicBool = AtomicBool::new(false);

        let refresh = move || {
            let started = Instant::now();
            let result = crate::capture::displays();
            let took = started.elapsed();
            if took >= Duration::from_millis(5) {
                static LOGGED: AtomicBool = AtomicBool::new(false);
                if !LOGGED.swap(true, Ordering::Relaxed) {
                    tracing::info!("display enumeration takes {} ms", took.as_millis());
                }
            }
            let mut cache = CACHE.lock();
            // A failed enumeration keeps the last geometry, and is not retried for a second.
            let list = match (result, cache.take()) {
                (Ok(list), _) => Arc::new(list),
                (Err(_), Some((_, _, old))) => old,
                (Err(_), None) => Arc::default(),
            };
            *cache = Some((Instant::now(), desktop, list.clone()));
            list
        };
        let cached = CACHE.lock().clone();
        match cached {
            None => refresh(),
            Some((_, taken_on, _)) if taken_on != desktop => refresh(),
            Some((at, _, list)) => {
                if at.elapsed() >= Duration::from_secs(1) && !REFRESHING.swap(true, Ordering::AcqRel) {
                    std::thread::spawn(move || {
                        refresh();
                        REFRESHING.store(false, Ordering::Release);
                    });
                }
                list
            }
        }
    }

    pub struct WindowsInputBackend {
        modifier_state: std::sync::atomic::AtomicU32,
    }

    impl WindowsInputBackend {
        pub fn new() -> Self {
            Self {
                modifier_state: std::sync::atomic::AtomicU32::new(0),
            }
        }

        /// Sync the remote Windows modifier-key state with the viewer's snapshot.
        fn sync_modifiers(&self, mask: u32) {
            use std::sync::atomic::Ordering;
            let prev = self.modifier_state.swap(mask & 0x0F, Ordering::Relaxed);
            if prev == (mask & 0x0F) {
                return;
            }
            let pairs = [
                (0x01, VK_LSHIFT),
                (0x02, VK_LCONTROL),
                (0x04, VK_LMENU),
                (0x08, VK_LWIN),
            ];
            let mut batch = Vec::with_capacity(8);
            for (bit, vk) in pairs {
                let was = prev & bit != 0;
                let now = mask & bit != 0;
                if was != now {
                    batch.push(Self::make_key_input(vk, now));
                }
            }
            Self::send_inputs(&batch);
        }

        fn normalize_virtual_desk(x: f64, y: f64, width: u32, height: u32, display_id: u32) -> Option<(i32, i32)> {
            if !x.is_finite() || !y.is_finite() || width == 0 || height == 0 {
                return None;
            }
            let nx = (x / f64::from(width)).clamp(0.0, 1.0);
            let ny = (y / f64::from(height)).clamp(0.0, 1.0);

            unsafe {
                let vx = f64::from(GetSystemMetrics(SM_XVIRTUALSCREEN));
                let vy = f64::from(GetSystemMetrics(SM_YVIRTUALSCREEN));
                let vw = f64::from(GetSystemMetrics(SM_CXVIRTUALSCREEN));
                let vh = f64::from(GetSystemMetrics(SM_CYVIRTUALSCREEN));

                if vw > 1.0 && vh > 1.0 {
                    {
                        let displays = cached_displays([vx as i32, vy as i32, vw as i32, vh as i32]);
                        if let Some(d) = displays.iter().find(|d| d.id == display_id).or_else(|| displays.iter().find(|d| d.is_primary)) {
                            let desk_x = d.x + nx * (d.logical_width - 1.0).max(0.0);
                            let desk_y = d.y + ny * (d.logical_height - 1.0).max(0.0);
                            let abs_x = (((desk_x - vx) / (vw - 1.0)).clamp(0.0, 1.0) * 65535.0).round() as i32;
                            let abs_y = (((desk_y - vy) / (vh - 1.0)).clamp(0.0, 1.0) * 65535.0).round() as i32;
                            return Some((abs_x, abs_y));
                        }
                    }
                }
            }

            Some(((nx * 65535.0).round() as i32, (ny * 65535.0).round() as i32))
        }

        fn make_mouse_input(dx: i32, dy: i32, mouse_data: u32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx,
                        dy,
                        mouseData: mouse_data,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0x4444_524D,
                    },
                },
            }
        }

        fn make_key_input(vk: VIRTUAL_KEY, down: bool) -> INPUT {
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: vk,
                        wScan: 0,
                        dwFlags: if down {
                            KEYBD_EVENT_FLAGS(0)
                        } else {
                            KEYEVENTF_KEYUP
                        },
                        time: 0,
                        dwExtraInfo: 0x4444_524D,
                    },
                },
            }
        }

        fn send_inputs(inputs: &[INPUT]) {
            if inputs.is_empty() {
                return;
            }
            let sent = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
            if sent as usize != inputs.len() {
                // Typically the secure desktop, UIPI against a higher-integrity target,
                // or another remote-control tool swallowing injected input.
                super::log_input_refused();
            }
        }

        fn button_flags(button: u8, down: bool) -> MOUSE_EVENT_FLAGS {
            match (button, down) {
                (1, true) => MOUSEEVENTF_RIGHTDOWN,
                (1, false) => MOUSEEVENTF_RIGHTUP,
                (2, true) => MOUSEEVENTF_MIDDLEDOWN,
                (2, false) => MOUSEEVENTF_MIDDLEUP,
                (_, true) => MOUSEEVENTF_LEFTDOWN,
                (_, false) => MOUSEEVENTF_LEFTUP,
            }
        }
    }

    impl InputBackend for WindowsInputBackend {
        fn inject_on_display(&self, ev: &InputEvent, width: u32, height: u32, display_id: u32) {
            if !ev.x.is_finite() || !ev.y.is_finite() || !ev.scroll_delta_y.is_finite() {
                return;
            }
            match ev.kind {
                InputKind::Modifiers => {
                    self.sync_modifiers(ev.x as u32);
                }
                InputKind::MouseMove => {
                    if let Some((abs_x, abs_y)) =
                        Self::normalize_virtual_desk(ev.x, ev.y, width, height, display_id)
                    {
                        let input = Self::make_mouse_input(
                            abs_x,
                            abs_y,
                            0,
                            MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                        );
                        Self::send_inputs(&[input]);
                    }
                }
                InputKind::MouseDown | InputKind::MouseUp => {
                    let down = ev.kind == InputKind::MouseDown;
                    if std::env::var_os("RC_INPUT_DEBUG").is_some() {
                        tracing::info!(
                            "RC_INPUT_DEBUG mouse btn={} down={} at=({:.0},{:.0})",
                            ev.button,
                            down,
                            ev.x,
                            ev.y
                        );
                    }
                    let btn_flag = Self::button_flags(ev.button, down);
                    if let Some((abs_x, abs_y)) =
                        Self::normalize_virtual_desk(ev.x, ev.y, width, height, display_id)
                    {
                        let move_and_btn = Self::make_mouse_input(
                            abs_x,
                            abs_y,
                            0,
                            MOUSEEVENTF_MOVE
                                | MOUSEEVENTF_ABSOLUTE
                                | MOUSEEVENTF_VIRTUALDESK
                                | btn_flag,
                        );
                        Self::send_inputs(&[move_and_btn]);
                    }
                }
                InputKind::Scroll => {
                    let mut batch = Vec::with_capacity(2);
                    let dy = (ev.scroll_delta_y * f64::from(WHEEL_DELTA)).round() as i32;
                    if dy != 0 {
                        batch.push(Self::make_mouse_input(0, 0, dy as u32, MOUSEEVENTF_WHEEL));
                    }
                    let dx = (ev.x * f64::from(WHEEL_DELTA)).round() as i32;
                    if dx != 0 {
                        batch.push(Self::make_mouse_input(0, 0, dx as u32, MOUSEEVENTF_HWHEEL));
                    }
                    Self::send_inputs(&batch);
                }
                InputKind::KeyDown | InputKind::KeyUp => {
                    // Adopt the per-key modifier snapshot only when it reports held
                    // modifiers; a zero snapshot may simply be stale (e.g. a missed
                    // ModifiersChanged), and clearing here would break the combo.
                    // Modifier releases arrive as authoritative Modifiers messages.
                    if ev.modifiers & 0x0F != 0 {
                        self.sync_modifiers(ev.modifiers);
                    }
                    if let Some(vk) = macos_keycode_to_windows_vk(u32::from(ev.key_code)) {
                        if std::env::var_os("RC_INPUT_DEBUG").is_some() {
                            tracing::info!(
                                "RC_INPUT_DEBUG key vk={vk:#04X} down={} mods={:#04x}",
                                ev.kind == InputKind::KeyDown,
                                ev.modifiers
                            );
                        }
                        let input =
                            Self::make_key_input(VIRTUAL_KEY(vk), ev.kind == InputKind::KeyDown);
                        Self::send_inputs(&[input]);
                    }
                }
            }
        }

        fn inject_gesture(&self, injector: &mut GestureInjector, gesture: &TouchpadGesture) {
            let actions = injector.translate(gesture);
            for action in actions {
                match action {
                    GestureAction::ContinuousScroll(fields) => {
                        let mut batch = Vec::with_capacity(2);
                        // Sub-notch smooth wheel: 10 pixels ~= 120 WHEEL_DELTA units
                        let dy = (fields.point_delta_axis1 * (f64::from(WHEEL_DELTA) / 10.0))
                            .round() as i32;
                        if dy != 0 {
                            batch.push(Self::make_mouse_input(0, 0, dy as u32, MOUSEEVENTF_WHEEL));
                        }
                        let dx = (fields.point_delta_axis2 * (f64::from(WHEEL_DELTA) / 10.0))
                            .round() as i32;
                        if dx != 0 {
                            batch.push(Self::make_mouse_input(
                                0,
                                0,
                                dx as u32,
                                MOUSEEVENTF_HWHEEL,
                            ));
                        }
                        Self::send_inputs(&batch);
                    }
                    GestureAction::Shortcut { key_code, .. } => {
                        // Map macOS Cmd + '+'/'-'/'0'/'R'/'L' to transient Ctrl + key on Windows.
                        if let Some(vk) = macos_keycode_to_windows_vk(u32::from(key_code)) {
                            let inputs = [
                                Self::make_key_input(VK_LCONTROL, true),
                                Self::make_key_input(VIRTUAL_KEY(vk), true),
                                Self::make_key_input(VIRTUAL_KEY(vk), false),
                                Self::make_key_input(VK_LCONTROL, false),
                            ];
                            Self::send_inputs(&inputs);
                        }
                    }
                }
            }
        }

        fn release_participant(&self, held_keys: &HashSet<u16>, held_buttons: &[bool; 3]) {
            let mut batch = Vec::new();
            for &key in held_keys {
                if let Some(vk) = macos_keycode_to_windows_vk(u32::from(key)) {
                    batch.push(Self::make_key_input(VIRTUAL_KEY(vk), false));
                }
            }
            for (btn, &down) in held_buttons.iter().enumerate() {
                if down {
                    batch.push(Self::make_mouse_input(
                        0,
                        0,
                        0,
                        Self::button_flags(btn as u8, false),
                    ));
                }
            }
            Self::send_inputs(&batch);
        }
    }
}

#[cfg(target_os = "windows")]
pub use imp::{nudge_windows_wake_input, WindowsInputBackend};

/// Inject committed unicode text (IME composition results) as `KEYEVENTF_UNICODE`
/// keystrokes — each UTF-16 unit becomes a key down/up pair that Windows routes
/// through the normal input pipeline, so Chinese/Japanese/emoji type into any app.
#[cfg(target_os = "windows")]
pub fn inject_text_unicode(text: &str) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
        KEYEVENTF_UNICODE,
    };
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.is_empty() {
        return;
    }
    let mut batch = Vec::with_capacity(units.len() * 2);
    for &unit in &units {
        for keyup in [false, true] {
            batch.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY(0),
                        wScan: unit,
                        dwFlags: if keyup {
                            KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                        } else {
                            KEYEVENTF_UNICODE
                        },
                        time: 0,
                        dwExtraInfo: 0x4444_524D,
                    },
                },
            });
        }
    }
    for chunk in batch.chunks(64) {
        let sent = unsafe { SendInput(chunk, std::mem::size_of::<INPUT>() as i32) };
        if sent as usize != chunk.len() {
            log_input_refused();
            break;
        }
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn log_input_refused() {
    use std::sync::atomic::{AtomicU32, Ordering};
    static REFUSED: AtomicU32 = AtomicU32::new(0);
    let n = REFUSED.fetch_add(1, Ordering::Relaxed);
    if n == 0 {
        tracing::warn!(
            "Windows 拒绝了注入的键鼠输入：通常是目标程序以管理员身份运行而璇璇不是，或其他远程软件占用了输入通道。请以管理员身份运行璇璇，或退出其他远程控制软件。"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_all_ansi_letters_digits_modifiers_arrows_and_function_keys() {
        // Core WASD + A/Z
        assert_eq!(macos_keycode_to_windows_vk(0), Some(0x41));  // A
        assert_eq!(macos_keycode_to_windows_vk(1), Some(0x53));  // S
        assert_eq!(macos_keycode_to_windows_vk(2), Some(0x44));  // D
        assert_eq!(macos_keycode_to_windows_vk(13), Some(0x57)); // W

        // Verify all 26 unique ASCII uppercase letters are reachable
        let mac_letters = [
            0x00, 0x0B, 0x08, 0x02, 0x0E, 0x03, 0x05, 0x04, 0x22, 0x26, 0x28, 0x25, 0x2E, 0x2D,
            0x1F, 0x23, 0x0C, 0x0F, 0x01, 0x11, 0x20, 0x09, 0x0D, 0x07, 0x10, 0x06,
        ];
        for (idx, &code) in mac_letters.iter().enumerate() {
            assert_eq!(
                macos_keycode_to_windows_vk(code),
                Some(b'A' as u16 + idx as u16),
                "letter index {idx} (mac {code:#x})"
            );
        }

        // Digits 0..=9
        assert_eq!(macos_keycode_to_windows_vk(29), Some(0x30)); // '0'
        assert_eq!(macos_keycode_to_windows_vk(18), Some(0x31)); // '1'
        assert_eq!(macos_keycode_to_windows_vk(25), Some(0x39)); // '9'

        // Arrows 123..=126
        assert_eq!(macos_keycode_to_windows_vk(123), Some(0x25)); // VK_LEFT
        assert_eq!(macos_keycode_to_windows_vk(124), Some(0x27)); // VK_RIGHT
        assert_eq!(macos_keycode_to_windows_vk(125), Some(0x28)); // VK_DOWN
        assert_eq!(macos_keycode_to_windows_vk(126), Some(0x26)); // VK_UP

        // Modifiers
        assert_eq!(macos_keycode_to_windows_vk(55), Some(0x5B)); // VK_LWIN
        assert_eq!(macos_keycode_to_windows_vk(56), Some(0xA0)); // VK_LSHIFT
        assert_eq!(macos_keycode_to_windows_vk(58), Some(0xA4)); // VK_LMENU
        assert_eq!(macos_keycode_to_windows_vk(59), Some(0xA2)); // VK_LCONTROL

        // Function keys F1 & F12 + editing keys + gesture shortcut keys
        assert_eq!(macos_keycode_to_windows_vk(122), Some(0x70)); // F1
        assert_eq!(macos_keycode_to_windows_vk(111), Some(0x7B)); // F12
        assert_eq!(macos_keycode_to_windows_vk(36), Some(0x0D));  // Return
        assert_eq!(macos_keycode_to_windows_vk(48), Some(0x09));  // Tab
        assert_eq!(macos_keycode_to_windows_vk(49), Some(0x20));  // Space
        assert_eq!(macos_keycode_to_windows_vk(51), Some(0x08));  // Backspace
        assert_eq!(macos_keycode_to_windows_vk(53), Some(0x1B));  // Escape
        assert_eq!(macos_keycode_to_windows_vk(24), Some(0xBB));  // '='
        assert_eq!(macos_keycode_to_windows_vk(27), Some(0xBD));  // '-'
        assert_eq!(macos_keycode_to_windows_vk(0xFFFF), None);
    }
}
