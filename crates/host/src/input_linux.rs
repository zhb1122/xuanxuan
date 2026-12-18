//! Linux input handler — `/dev/uinput` virtual HID device with rootless Wayland
//! `org.freedesktop.portal.RemoteDesktop` D-Bus session fallback.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

/// Map logical mouse button index (`0=left`, `1=right`, `2=middle`) to Linux evdev `BTN_*`.
pub fn mouse_button_to_linux_evdev(button: u8) -> i32 {
    match button {
        1 => 0x111, // BTN_RIGHT
        2 => 0x112, // BTN_MIDDLE
        _ => 0x110, // BTN_LEFT
    }
}

/// Translate a macOS virtual keycode (`Carbon/HIToolbox/Events.h`, `kVK_*`) to a
/// Linux `<linux/input-event-codes.h>` `KEY_*` evdev code.
pub fn macos_keycode_to_linux_evdev(mac_keycode: u32) -> Option<u16> {
    match mac_keycode {
        // QWERTY / ASDF / ZXCV Letters (all 26)
        0x0C => Some(16), // KEY_Q
        0x0D => Some(17), // KEY_W
        0x0E => Some(18), // KEY_E
        0x0F => Some(19), // KEY_R
        0x11 => Some(20), // KEY_T
        0x10 => Some(21), // KEY_Y
        0x20 => Some(22), // KEY_U
        0x22 => Some(23), // KEY_I
        0x1F => Some(24), // KEY_O
        0x23 => Some(25), // KEY_P
        0x00 => Some(30), // KEY_A
        0x01 => Some(31), // KEY_S
        0x02 => Some(32), // KEY_D
        0x03 => Some(33), // KEY_F
        0x05 => Some(34), // KEY_G
        0x04 => Some(35), // KEY_H
        0x26 => Some(36), // KEY_J
        0x28 => Some(37), // KEY_K
        0x25 => Some(38), // KEY_L
        0x06 => Some(44), // KEY_Z
        0x07 => Some(45), // KEY_X
        0x08 => Some(46), // KEY_C
        0x09 => Some(47), // KEY_V
        0x0B => Some(48), // KEY_B
        0x2D => Some(49), // KEY_N
        0x2E => Some(50), // KEY_M

        // Number Row
        0x12 => Some(2),  // KEY_1
        0x13 => Some(3),  // KEY_2
        0x14 => Some(4),  // KEY_3
        0x15 => Some(5),  // KEY_4
        0x17 => Some(6),  // KEY_5
        0x16 => Some(7),  // KEY_6
        0x1A => Some(8),  // KEY_7
        0x1C => Some(9),  // KEY_8
        0x19 => Some(10), // KEY_9
        0x1D => Some(11), // KEY_0

        // Punctuation
        0x1B => Some(12), // KEY_MINUS
        0x18 => Some(13), // KEY_EQUAL
        0x21 => Some(26), // KEY_LEFTBRACE
        0x1E => Some(27), // KEY_RIGHTBRACE
        0x29 => Some(39), // KEY_SEMICOLON
        0x27 => Some(40), // KEY_APOSTROPHE
        0x32 => Some(41), // KEY_GRAVE
        0x2A => Some(43), // KEY_BACKSLASH
        0x2B => Some(51), // KEY_COMMA
        0x2F => Some(52), // KEY_DOT
        0x2C => Some(53), // KEY_SLASH

        // Special / Editing / Navigation
        0x35 => Some(1),   // KEY_ESC
        0x33 => Some(14),  // KEY_BACKSPACE
        0x30 => Some(15),  // KEY_TAB
        0x24 => Some(28),  // KEY_ENTER
        0x4C => Some(96),  // KEY_KPENTER
        0x31 => Some(57),  // KEY_SPACE
        0x39 => Some(58),  // KEY_CAPSLOCK
        0x73 => Some(102), // KEY_HOME
        0x74 => Some(104), // KEY_PAGEUP
        0x77 => Some(107), // KEY_END
        0x79 => Some(109), // KEY_PAGEDOWN
        0x72 => Some(110), // KEY_INSERT
        0x75 => Some(111), // KEY_DELETE

        // Modifiers
        0x3B => Some(29),  // KEY_LEFTCTRL
        0x3E => Some(97),  // KEY_RIGHTCTRL
        0x38 => Some(42),  // KEY_LEFTSHIFT
        0x3C => Some(54),  // KEY_RIGHTSHIFT
        0x3A => Some(56),  // KEY_LEFTALT
        0x3D => Some(100), // KEY_RIGHTALT
        0x37 => Some(125), // KEY_LEFTMETA
        0x36 => Some(126), // KEY_RIGHTMETA

        // Arrows
        0x7E => Some(103), // KEY_UP
        0x7B => Some(105), // KEY_LEFT
        0x7C => Some(106), // KEY_RIGHT
        0x7D => Some(108), // KEY_DOWN

        // Function Keys F1..=F12
        0x7A => Some(59), // KEY_F1
        0x78 => Some(60), // KEY_F2
        0x63 => Some(61), // KEY_F3
        0x76 => Some(62), // KEY_F4
        0x60 => Some(63), // KEY_F5
        0x61 => Some(64), // KEY_F6
        0x62 => Some(65), // KEY_F7
        0x64 => Some(66), // KEY_F8
        0x65 => Some(67), // KEY_F9
        0x6D => Some(68), // KEY_F10
        0x67 => Some(87), // KEY_F11
        0x6F => Some(88), // KEY_F12

        _ => None,
    }
}

/// Serialize a 64-bit Linux `struct input_event` (`timeval` + `type` + `code` + `value`)
/// into its exact 24-byte little-endian binary wire representation.
pub fn encode_evdev_event(
    tv_sec: i64,
    tv_usec: i64,
    type_: u16,
    code: u16,
    value: i32,
) -> [u8; 24] {
    let mut out = [0u8; 24];
    out[0..8].copy_from_slice(&tv_sec.to_le_bytes());
    out[8..16].copy_from_slice(&tv_usec.to_le_bytes());
    out[16..18].copy_from_slice(&type_.to_le_bytes());
    out[18..20].copy_from_slice(&code.to_le_bytes());
    out[20..24].copy_from_slice(&value.to_le_bytes());
    out
}

/// `org.freedesktop.portal.RemoteDesktop` device bitmask constants (`AvailableDeviceTypes`).
pub const PORTAL_DEVICE_KEYBOARD: u32 = 1;
pub const PORTAL_DEVICE_POINTER: u32 = 2;
pub const PORTAL_DEVICE_TOUCHSCREEN: u32 = 4;

/// Validate the `devices` bitmask returned by `org.freedesktop.portal.RemoteDesktop.Start`.
pub fn validate_remote_desktop_devices(devices: u32) -> Result<u32, String> {
    let usable = devices & (PORTAL_DEVICE_KEYBOARD | PORTAL_DEVICE_POINTER);
    if usable == 0 {
        Err(format!(
            "RemoteDesktop portal granted neither keyboard nor pointer control (devices=0x{devices:x})"
        ))
    } else {
        Ok(devices)
    }
}

/// Resolved D-Bus pointer method call for `org.freedesktop.portal.RemoteDesktop`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PortalPointerWireCall {
    /// `NotifyPointerMotionAbsolute(session_handle, options, stream, x, y)` (`stream > 0`).
    Absolute { stream: u32, x: f64, y: f64 },
    /// `NotifyPointerMotion(session_handle, options, dx, dy)` fallback when no ScreenCast stream is bound.
    Relative { dx: f64, dy: f64 },
}

/// Explicit input capabilities negotiated with `org.freedesktop.portal.RemoteDesktop`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WaylandPortalCapabilities {
    pub keyboard: bool,
    pub pointer_absolute: bool,
    pub pointer_relative: bool,
    pub stream_id: Option<u32>,
    pub logical_size: Option<(u32, u32)>,
}

impl WaylandPortalCapabilities {
    pub fn from_grant(
        granted_devices: u32,
        raw_stream_id: Option<u32>,
        raw_logical_size: Option<(u32, u32)>,
    ) -> Result<Self, String> {
        let _ = validate_remote_desktop_devices(granted_devices)?;
        let valid_stream = raw_stream_id.filter(|&id| id > 0 && id != u32::MAX);
        let valid_logical = raw_logical_size.filter(|&(w, h)| w > 0 && h > 0);
        let keyboard = (granted_devices & PORTAL_DEVICE_KEYBOARD) != 0;
        let pointer = (granted_devices & PORTAL_DEVICE_POINTER) != 0;
        Ok(Self {
            keyboard,
            pointer_absolute: pointer && valid_stream.is_some(),
            pointer_relative: pointer,
            stream_id: valid_stream,
            logical_size: valid_logical,
        })
    }
}

/// Resolve pointer coordinates into a valid `RemoteDesktop` portal D-Bus method call:
/// - Requires `PORTAL_DEVICE_POINTER` (`2`) in `granted_devices`.
/// - Uses `NotifyPointerMotionAbsolute` with `stream > 0 && stream != PW_ID_ANY` scaled into
///   `stream_logical_size` when a ScreenCast stream was attached to the session.
/// - Falls back to `NotifyPointerMotion` relative `(dx, dy)` when `stream_id` is absent/`0`/`u32::MAX`
///   so an invalid `stream` is never sent to `NotifyPointerMotionAbsolute`.
pub fn resolve_portal_pointer_dispatch(
    stream_id: Option<u32>,
    stream_logical_size: Option<(u32, u32)>,
    granted_devices: u32,
    last_pos: &mut Option<(f64, f64)>,
    x: f64,
    y: f64,
    src_w: u32,
    src_h: u32,
) -> Option<PortalPointerWireCall> {
    if (granted_devices & PORTAL_DEVICE_POINTER) == 0
        || !x.is_finite()
        || !y.is_finite()
        || src_w == 0
        || src_h == 0
    {
        return None;
    }
    let (target_w, target_h) = stream_logical_size
        .filter(|&(lw, lh)| lw > 0 && lh > 0)
        .unwrap_or((src_w, src_h));
    let lx = (x / f64::from(src_w)).clamp(0.0, 1.0) * f64::from(target_w);
    let ly = (y / f64::from(src_h)).clamp(0.0, 1.0) * f64::from(target_h);

    if let Some(sid) = stream_id.filter(|&id| id > 0 && id != u32::MAX) {
        *last_pos = Some((lx, ly));
        Some(PortalPointerWireCall::Absolute {
            stream: sid,
            x: lx,
            y: ly,
        })
    } else {
        let prev = last_pos.replace((lx, ly));
        match prev {
            Some((px, py)) => {
                let dx = lx - px;
                let dy = ly - py;
                if dx.abs() > 1e-6 || dy.abs() > 1e-6 {
                    Some(PortalPointerWireCall::Relative { dx, dy })
                } else {
                    None
                }
            }
            None => None,
        }
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{
        encode_evdev_event, macos_keycode_to_linux_evdev, mouse_button_to_linux_evdev,
        resolve_portal_pointer_dispatch, validate_remote_desktop_devices, PortalPointerWireCall,
        WaylandPortalCapabilities, PORTAL_DEVICE_KEYBOARD, PORTAL_DEVICE_POINTER,
    };
    use crate::capture::capture_linux::{
        next_portal_cmd_unless_revoked, register_shared_wayland_remote_desktop,
        shared_wayland_remote_desktop, wayland_portal_runtime, PortalPollOutcome,
        SharedWaylandRemoteDesktop,
    };
    use crate::input::{GestureAction, GestureInjector, InputBackend, TouchpadGesture};
    use parking_lot::Mutex;
    use remotecraft_core::{InputEvent, InputKind};
    use std::collections::{HashMap, HashSet};
    use std::ffi::c_int;
    use std::future::poll_fn;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc;
    use std::sync::Arc;
    use zbus::export::futures_core::Stream;
    use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
    use zbus::{Connection, MatchRule, MessageStream};

    // Linux <linux/uinput.h> ioctl numbers & constants
    const UI_SET_EVBIT: libc::Ioctl = 0x4004_5564;
    const UI_SET_KEYBIT: libc::Ioctl = 0x4004_5565;
    const UI_SET_RELBIT: libc::Ioctl = 0x4004_5566;
    const UI_SET_ABSBIT: libc::Ioctl = 0x4004_5567;
    const UI_DEV_SETUP: libc::Ioctl = 0x405c_5503;
    const UI_ABS_SETUP: libc::Ioctl = 0x401c_5504;
    const UI_DEV_CREATE: libc::Ioctl = 0x5501;
    const UI_DEV_DESTROY: libc::Ioctl = 0x5502;

    const BUS_USB: u16 = 0x03;

    const EV_SYN: u16 = 0x00;
    const EV_KEY: u16 = 0x01;
    const EV_REL: u16 = 0x02;
    const EV_ABS: u16 = 0x03;

    const SYN_REPORT: u16 = 0x00;
    const REL_X: u16 = 0x00;
    const REL_Y: u16 = 0x01;
    const REL_HWHEEL: u16 = 0x06;
    const REL_WHEEL: u16 = 0x08;
    const ABS_X: u16 = 0x00;
    const ABS_Y: u16 = 0x01;

    const BTN_LEFT: u16 = 0x110;
    const BTN_RIGHT: u16 = 0x111;
    const BTN_MIDDLE: u16 = 0x112;
    const KEY_LEFTCTRL: u16 = 29;

    #[repr(C)]
    struct InputId {
        bustype: u16,
        vendor: u16,
        product: u16,
        version: u16,
    }

    #[repr(C)]
    struct UinputSetup {
        id: InputId,
        name: [u8; 80],
        ff_effects_max: u32,
    }

    #[repr(C)]
    struct InputAbsinfo {
        value: i32,
        minimum: i32,
        maximum: i32,
        fuzz: i32,
        flat: i32,
        resolution: i32,
    }

    #[repr(C)]
    struct UinputAbsSetup {
        code: u16,
        absinfo: InputAbsinfo,
    }

    fn check_ioctl(ret: c_int, op: &str) -> Result<(), String> {
        if ret < 0 {
            Err(format!("uinput ioctl {op} failed: {}", std::io::Error::last_os_error()))
        } else {
            Ok(())
        }
    }

    pub struct UInputDevice {
        fd: c_int,
        created: bool,
    }

    impl UInputDevice {
        pub fn new() -> Result<Self, String> {
            unsafe {
                let fd = libc::open(
                    b"/dev/uinput\0".as_ptr().cast(),
                    libc::O_WRONLY | libc::O_NONBLOCK | libc::O_CLOEXEC,
                );
                if fd < 0 {
                    return Err(format!(
                        "open /dev/uinput failed: {}",
                        std::io::Error::last_os_error()
                    ));
                }

                let mut dev = Self { fd, created: false };

                for &ev in &[EV_SYN, EV_KEY, EV_REL, EV_ABS] {
                    check_ioctl(libc::ioctl(fd, UI_SET_EVBIT, c_int::from(ev)), "UI_SET_EVBIT")?;
                }
                for key in 1u16..=248 {
                    check_ioctl(
                        libc::ioctl(fd, UI_SET_KEYBIT, c_int::from(key)),
                        "UI_SET_KEYBIT",
                    )?;
                }
                for &btn in &[BTN_LEFT, BTN_RIGHT, BTN_MIDDLE] {
                    check_ioctl(
                        libc::ioctl(fd, UI_SET_KEYBIT, c_int::from(btn)),
                        "UI_SET_KEYBIT(BTN)",
                    )?;
                }
                for &rel in &[REL_X, REL_Y, REL_WHEEL, REL_HWHEEL] {
                    check_ioctl(
                        libc::ioctl(fd, UI_SET_RELBIT, c_int::from(rel)),
                        "UI_SET_RELBIT",
                    )?;
                }
                for &abs in &[ABS_X, ABS_Y] {
                    check_ioctl(
                        libc::ioctl(fd, UI_SET_ABSBIT, c_int::from(abs)),
                        "UI_SET_ABSBIT",
                    )?;
                    let abs_setup = UinputAbsSetup {
                        code: abs,
                        absinfo: InputAbsinfo {
                            value: 0,
                            minimum: 0,
                            maximum: 65_535,
                            fuzz: 0,
                            flat: 0,
                            resolution: 0,
                        },
                    };
                    check_ioctl(
                        libc::ioctl(fd, UI_ABS_SETUP, &abs_setup as *const UinputAbsSetup),
                        "UI_ABS_SETUP",
                    )?;
                }

                let mut name = [0u8; 80];
                let label = b"RemoteCraft Virtual Input";
                name[..label.len()].copy_from_slice(label);
                let setup = UinputSetup {
                    id: InputId {
                        bustype: BUS_USB,
                        vendor: 0x1d6b,
                        product: 0x0104,
                        version: 1,
                    },
                    name,
                    ff_effects_max: 0,
                };
                check_ioctl(
                    libc::ioctl(fd, UI_DEV_SETUP, &setup as *const UinputSetup),
                    "UI_DEV_SETUP",
                )?;
                check_ioctl(libc::ioctl(fd, UI_DEV_CREATE), "UI_DEV_CREATE")?;
                dev.created = true;
                Ok(dev)
            }
        }

        pub fn emit(&self, type_: u16, code: u16, value: i32) -> Result<(), String> {
            let bytes = encode_evdev_event(0, 0, type_, code, value);
            let written =
                unsafe { libc::write(self.fd, bytes.as_ptr().cast(), bytes.len()) };
            if written != bytes.len() as isize {
                return Err(format!(
                    "uinput write failed (wrote {written}/24): {}",
                    std::io::Error::last_os_error()
                ));
            }
            Ok(())
        }

        pub fn sync(&self) -> Result<(), String> {
            self.emit(EV_SYN, SYN_REPORT, 0)
        }

        pub fn send_abs_pointer(&self, abs_x: i32, abs_y: i32) -> Result<(), String> {
            self.emit(EV_ABS, ABS_X, abs_x.clamp(0, 65_535))?;
            self.emit(EV_ABS, ABS_Y, abs_y.clamp(0, 65_535))?;
            self.sync()
        }

        pub fn send_mouse_button(&self, button: u8, down: bool) -> Result<(), String> {
            let code = match button {
                1 => BTN_RIGHT,
                2 => BTN_MIDDLE,
                _ => BTN_LEFT,
            };
            self.emit(EV_KEY, code, i32::from(down))?;
            self.sync()
        }

        pub fn send_key(&self, evdev_code: u16, down: bool) -> Result<(), String> {
            self.emit(EV_KEY, evdev_code, i32::from(down))?;
            self.sync()
        }

        pub fn send_scroll(&self, dy: i32, dx: i32) -> Result<(), String> {
            if dy != 0 {
                self.emit(EV_REL, REL_WHEEL, dy)?;
            }
            if dx != 0 {
                self.emit(EV_REL, REL_HWHEEL, dx)?;
            }
            if dy != 0 || dx != 0 {
                self.sync()?;
            }
            Ok(())
        }
    }

    impl Drop for UInputDevice {
        fn drop(&mut self) {
            unsafe {
                if self.created {
                    let _ = libc::ioctl(self.fd, UI_DEV_DESTROY);
                }
                if self.fd >= 0 {
                    let _ = libc::close(self.fd);
                }
            }
        }
    }

    enum PortalInputCmd {
        PointerAbs {
            x: f64,
            y: f64,
            src_w: u32,
            src_h: u32,
        },
        PointerButton { button: i32, down: bool },
        ScrollDiscrete { axis: u32, steps: i32 },
        Key { keycode: i32, down: bool },
    }

    struct PortalRemoteDesktopGrant {
        shared: Arc<SharedWaylandRemoteDesktop>,
        caps: WaylandPortalCapabilities,
        granted_devices: u32,
    }

    pub struct PortalRemoteDesktop {
        tx: tokio::sync::mpsc::Sender<PortalInputCmd>,
        session_epoch: u64,
        caps: WaylandPortalCapabilities,
        healthy: Arc<AtomicBool>,
        last_error: Arc<Mutex<Option<String>>>,
    }

    static RD_PORTAL_SEQ: AtomicU64 = AtomicU64::new(1);

    fn next_rd_token(prefix: &str) -> String {
        let seq = RD_PORTAL_SEQ.fetch_add(1, Ordering::Relaxed);
        format!("rc_rd_{prefix}_{}_{seq}", std::process::id())
    }

    async fn wait_rd_portal_response(
        stream: &mut MessageStream,
        step: &str,
    ) -> Result<HashMap<String, OwnedValue>, String> {
        tokio::time::timeout(tokio::time::Duration::from_secs(30), async {
            loop {
                let Some(msg_res) = poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await else {
                    return Err(format!("RemoteDesktop {step}: DBus stream closed"));
                };
                let msg = msg_res.map_err(|e| format!("RemoteDesktop {step} signal: {e}"))?;
                let (code, results): (u32, HashMap<String, OwnedValue>) = msg
                    .body()
                    .deserialize()
                    .map_err(|e| format!("RemoteDesktop {step} decode: {e}"))?;
                return match code {
                    0 => Ok(results),
                    1 => Err(format!("RemoteDesktop {step} cancelled by user")),
                    other => Err(format!("RemoteDesktop {step} rejected (code={other})")),
                };
            }
        })
        .await
        .map_err(|_| format!("RemoteDesktop {step} timed out waiting for authorization"))?
    }

    async fn negotiate_remote_desktop_session() -> Result<PortalRemoteDesktopGrant, String>
    {
        const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
        const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
        const RD_IFACE: &str = "org.freedesktop.portal.RemoteDesktop";
        const SC_IFACE: &str = "org.freedesktop.portal.ScreenCast";
        const REQ_IFACE: &str = "org.freedesktop.portal.Request";

        let conn = Connection::session()
            .await
            .map_err(|e| format!("DBus session failed: {e}"))?;
        let sender = conn
            .unique_name()
            .ok_or_else(|| "DBus connection missing unique_name".to_string())?
            .as_str()
            .trim_start_matches(':')
            .replace('.', "_");

        // 1. CreateSession
        let create_tok = next_rd_token("create");
        let sess_tok = next_rd_token("sess");
        let create_path = format!("/org/freedesktop/portal/desktop/request/{sender}/{create_tok}");
        let create_rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(REQ_IFACE)
            .map_err(|e| e.to_string())?
            .member("Response")
            .map_err(|e| e.to_string())?
            .path(create_path.as_str())
            .map_err(|e| e.to_string())?
            .build();
        let mut create_stream = MessageStream::for_match_rule(create_rule, &conn, Some(4))
            .await
            .map_err(|e| e.to_string())?;
        let mut create_opts: HashMap<&str, Value<'_>> = HashMap::new();
        create_opts.insert("handle_token", Value::from(create_tok.as_str()));
        create_opts.insert("session_handle_token", Value::from(sess_tok.as_str()));
        conn.call_method(
            Some(PORTAL_DEST),
            PORTAL_PATH,
            Some(RD_IFACE),
            "CreateSession",
            &(create_opts,),
        )
        .await
        .map_err(|e| format!("RemoteDesktop CreateSession failed: {e}"))?;
        let create_res = wait_rd_portal_response(&mut create_stream, "CreateSession").await?;
        let sess_str = if let Some(val) = create_res.get("session_handle") {
            if let Ok(s) = <&str>::try_from(val) {
                s.to_owned()
            } else if let Ok(p) = <&ObjectPath<'_>>::try_from(val) {
                p.as_str().to_owned()
            } else {
                format!("/org/freedesktop/portal/desktop/session/{sender}/{sess_tok}")
            }
        } else {
            format!("/org/freedesktop/portal/desktop/session/{sender}/{sess_tok}")
        };
        let session_path =
            OwnedObjectPath::try_from(sess_str).map_err(|e| format!("session path: {e}"))?;

        // 2. SelectDevices (types = 1 KEYBOARD | 2 POINTER = 3)
        let sel_tok = next_rd_token("sel");
        let sel_path = format!("/org/freedesktop/portal/desktop/request/{sender}/{sel_tok}");
        let sel_rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(REQ_IFACE)
            .map_err(|e| e.to_string())?
            .member("Response")
            .map_err(|e| e.to_string())?
            .path(sel_path.as_str())
            .map_err(|e| e.to_string())?
            .build();
        let mut sel_stream = MessageStream::for_match_rule(sel_rule, &conn, Some(4))
            .await
            .map_err(|e| e.to_string())?;
        let mut sel_opts: HashMap<&str, Value<'_>> = HashMap::new();
        sel_opts.insert("handle_token", Value::from(sel_tok.as_str()));
        sel_opts.insert(
            "types",
            Value::from(PORTAL_DEVICE_KEYBOARD | PORTAL_DEVICE_POINTER),
        );
        conn.call_method(
            Some(PORTAL_DEST),
            PORTAL_PATH,
            Some(RD_IFACE),
            "SelectDevices",
            &(&session_path, sel_opts),
        )
        .await
        .map_err(|e| format!("RemoteDesktop SelectDevices failed: {e}"))?;
        let _ = wait_rd_portal_response(&mut sel_stream, "SelectDevices").await?;

        // 2b. Attach `ScreenCast.SelectSources` to the RemoteDesktop session so `Start` yields a
        // PipeWire stream node ID + logical size required by `NotifyPointerMotionAbsolute`.
        let sc_tok = next_rd_token("scsrc");
        let sc_path = format!("/org/freedesktop/portal/desktop/request/{sender}/{sc_tok}");
        if let Ok(sc_rule) = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(REQ_IFACE)
            .and_then(|b| b.member("Response"))
            .and_then(|b| b.path(sc_path.as_str()))
            .map(|b| b.build())
        {
            if let Ok(mut sc_stream) = MessageStream::for_match_rule(sc_rule, &conn, Some(4)).await {
                let mut sc_opts: HashMap<&str, Value<'_>> = HashMap::new();
                sc_opts.insert("handle_token", Value::from(sc_tok.as_str()));
                sc_opts.insert("types", Value::from(1u32)); // MONITOR
                sc_opts.insert("multiple", Value::from(false));
                sc_opts.insert("cursor_mode", Value::from(2u32)); // EMBEDDED
                if conn
                    .call_method(
                        Some(PORTAL_DEST),
                        PORTAL_PATH,
                        Some(SC_IFACE),
                        "SelectSources",
                        &(&session_path, sc_opts),
                    )
                    .await
                    .is_ok()
                {
                    let _ = wait_rd_portal_response(&mut sc_stream, "ScreenCast.SelectSources").await;
                }
            }
        }

        // 3. Start
        let start_tok = next_rd_token("start");
        let start_path = format!("/org/freedesktop/portal/desktop/request/{sender}/{start_tok}");
        let start_rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(REQ_IFACE)
            .map_err(|e| e.to_string())?
            .member("Response")
            .map_err(|e| e.to_string())?
            .path(start_path.as_str())
            .map_err(|e| e.to_string())?
            .build();
        let mut start_stream = MessageStream::for_match_rule(start_rule, &conn, Some(4))
            .await
            .map_err(|e| e.to_string())?;
        let mut start_opts: HashMap<&str, Value<'_>> = HashMap::new();
        start_opts.insert("handle_token", Value::from(start_tok.as_str()));
        conn.call_method(
            Some(PORTAL_DEST),
            PORTAL_PATH,
            Some(RD_IFACE),
            "Start",
            &(&session_path, "", start_opts),
        )
        .await
        .map_err(|e| format!("RemoteDesktop Start failed: {e}"))?;
        let mut start_res = wait_rd_portal_response(&mut start_stream, "Start").await?;
        let raw_devices = start_res
            .remove("devices")
            .and_then(|ov| u32::try_from(Value::from(ov)).ok())
            .unwrap_or(0);
        let granted_devices = validate_remote_desktop_devices(raw_devices)?;

        let (stream_id, stream_logical_size) = start_res
            .remove("streams")
            .and_then(|v| Vec::<(u32, HashMap<String, OwnedValue>)>::try_from(v).ok())
            .and_then(|list| list.into_iter().next())
            .map(|(id, mut props)| {
                let sz = props
                    .remove("logical_size")
                    .or_else(|| props.remove("size"))
                    .and_then(|ov| {
                        <(i32, i32)>::try_from(Value::from(ov))
                            .ok()
                            .filter(|&(w, h)| w > 0 && h > 0)
                            .map(|(w, h)| (w as u32, h as u32))
                    });
                ((id > 0 && id != u32::MAX).then_some(id), sz)
            })
            .unwrap_or((None, None));

        let caps = WaylandPortalCapabilities::from_grant(
            granted_devices,
            stream_id,
            stream_logical_size,
        )?;

        // Share this authorized `RemoteDesktop + ScreenCast` session on the persistent portal
        // runtime (with automatic `Session::Closed` revocation watching) so `capture_linux` reuses
        // the exact same session via `OpenPipeWireRemote` if screen capture initializes afterwards.
        let shared = register_shared_wayland_remote_desktop(
            conn,
            session_path,
            caps.stream_id,
            caps.logical_size,
            granted_devices,
            true,
        );

        Ok(PortalRemoteDesktopGrant {
            shared,
            caps,
            granted_devices,
        })
    }

    async fn acquire_coordinated_remote_desktop() -> Result<PortalRemoteDesktopGrant, String> {
        if let Some(shared) = shared_wayland_remote_desktop() {
            if !shared.has_remote_desktop {
                return Err(
                    "active Wayland portal session only supports view-only ScreenCast (RemoteDesktop unavailable)".into(),
                );
            }
            let caps = WaylandPortalCapabilities::from_grant(
                shared.granted_devices,
                shared.stream_id,
                shared.logical_size,
            )?;
            let granted_devices = shared.granted_devices;
            return Ok(PortalRemoteDesktopGrant {
                shared,
                caps,
                granted_devices,
            });
        }
        negotiate_remote_desktop_session().await
    }

    impl PortalRemoteDesktop {
        pub fn open() -> Result<Self, String> {
            let rt = wayland_portal_runtime()?;
            let (init_tx, init_rx) =
                mpsc::sync_channel::<Result<(u64, WaylandPortalCapabilities), String>>(1);
            let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::channel::<PortalInputCmd>(256);
            let healthy = Arc::new(AtomicBool::new(true));
            let last_error = Arc::new(Mutex::new(None));
            let worker_healthy = healthy.clone();
            let worker_err = last_error.clone();

            rt.spawn(async move {
                const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
                const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
                const RD_IFACE: &str = "org.freedesktop.portal.RemoteDesktop";

                let grant = match acquire_coordinated_remote_desktop().await {
                    Ok(ok) => {
                        let _ = init_tx.send(Ok((ok.shared.session_epoch, ok.caps)));
                        ok
                    }
                    Err(err) => {
                        worker_healthy.store(false, Ordering::Release);
                        *worker_err.lock() = Some(err.clone());
                        let _ = init_tx.send(Err(err));
                        return;
                    }
                };
                let PortalRemoteDesktopGrant {
                    shared,
                    mut caps,
                    granted_devices,
                } = grant;
                let conn = &shared.conn;
                let session_path = &shared.session_path;
                let mut revoked_rx = shared.subscribe_revoked();
                let mut last_pos: Option<(f64, f64)> = None;

                loop {
                    let cmd = match next_portal_cmd_unless_revoked(
                        &shared,
                        &mut revoked_rx,
                        &mut cmd_rx,
                    )
                    .await
                    {
                        PortalPollOutcome::Command(c) => c,
                        PortalPollOutcome::Revoked => {
                            *worker_err.lock() = Some(
                                "Wayland RemoteDesktop portal session closed by user/compositor"
                                    .into(),
                            );
                            worker_healthy.store(false, Ordering::Release);
                            break;
                        }
                        PortalPollOutcome::ChannelClosed => break,
                    };
                    let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
                    let call_res: Result<(), String> = match cmd {
                        PortalInputCmd::PointerAbs {
                            x,
                            y,
                            src_w,
                            src_h,
                        } => {
                            let prev_pos = last_pos;
                            let effective_stream =
                                if caps.pointer_absolute { caps.stream_id } else { None };
                                match resolve_portal_pointer_dispatch(
                                    effective_stream,
                                    caps.logical_size,
                                    granted_devices,
                                    &mut last_pos,
                                    x,
                                    y,
                                    src_w,
                                    src_h,
                                ) {
                                    Some(PortalPointerWireCall::Absolute { stream, x: lx, y: ly }) => {
                                        match conn
                                            .call_method(
                                                Some(PORTAL_DEST),
                                                PORTAL_PATH,
                                                Some(RD_IFACE),
                                                "NotifyPointerMotionAbsolute",
                                                &(&session_path, empty_opts, stream, lx, ly),
                                            )
                                            .await
                                        {
                                            Ok(_) => Ok(()),
                                            Err(abs_err) if caps.pointer_relative => {
                                                tracing::warn!(
                                                    "Wayland portal rejected NotifyPointerMotionAbsolute on stream={stream} ({abs_err}); downgrading to relative NotifyPointerMotion"
                                                );
                                                caps.pointer_absolute = false;
                                                let mut fallback_prev = prev_pos;
                                                if let Some(PortalPointerWireCall::Relative { dx, dy }) =
                                                    resolve_portal_pointer_dispatch(
                                                        None,
                                                        caps.logical_size,
                                                        granted_devices,
                                                        &mut fallback_prev,
                                                        x,
                                                        y,
                                                        src_w,
                                                        src_h,
                                                    )
                                                {
                                                    let rel_opts: HashMap<&str, Value<'_>> =
                                                        HashMap::new();
                                                    conn.call_method(
                                                        Some(PORTAL_DEST),
                                                        PORTAL_PATH,
                                                        Some(RD_IFACE),
                                                        "NotifyPointerMotion",
                                                        &(&session_path, rel_opts, dx, dy),
                                                    )
                                                    .await
                                                    .map(|_| ())
                                                    .map_err(|e| {
                                                        format!("NotifyPointerMotion failed after absolute fallback: {e}")
                                                    })
                                                } else {
                                                    Ok(())
                                                }
                                            }
                                            Err(abs_err) => Err(format!(
                                                "NotifyPointerMotionAbsolute failed: {abs_err}"
                                            )),
                                        }
                                    }
                                    Some(PortalPointerWireCall::Relative { dx, dy }) => conn
                                        .call_method(
                                            Some(PORTAL_DEST),
                                            PORTAL_PATH,
                                            Some(RD_IFACE),
                                            "NotifyPointerMotion",
                                            &(&session_path, empty_opts, dx, dy),
                                        )
                                        .await
                                        .map(|_| ())
                                        .map_err(|e| format!("NotifyPointerMotion failed: {e}")),
                                    None => Ok(()),
                                }
                            }
                            PortalInputCmd::PointerButton { button, down } => {
                                if caps.pointer_relative {
                                    let state = u32::from(down);
                                    conn.call_method(
                                        Some(PORTAL_DEST),
                                        PORTAL_PATH,
                                        Some(RD_IFACE),
                                        "NotifyPointerButton",
                                        &(&session_path, empty_opts, button, state),
                                    )
                                    .await
                                    .map(|_| ())
                                    .map_err(|e| format!("NotifyPointerButton failed: {e}"))
                                } else {
                                    Ok(())
                                }
                            }
                            PortalInputCmd::ScrollDiscrete { axis, steps } => {
                                if caps.pointer_relative && steps != 0 {
                                    conn.call_method(
                                        Some(PORTAL_DEST),
                                        PORTAL_PATH,
                                        Some(RD_IFACE),
                                        "NotifyPointerAxisDiscrete",
                                        &(&session_path, empty_opts, axis, steps),
                                    )
                                    .await
                                    .map(|_| ())
                                    .map_err(|e| format!("NotifyPointerAxisDiscrete failed: {e}"))
                                } else {
                                    Ok(())
                                }
                            }
                            PortalInputCmd::Key { keycode, down } => {
                                if caps.keyboard {
                                    let state = u32::from(down);
                                    conn.call_method(
                                        Some(PORTAL_DEST),
                                        PORTAL_PATH,
                                        Some(RD_IFACE),
                                        "NotifyKeyboardKeycode",
                                        &(&session_path, empty_opts, keycode, state),
                                    )
                                    .await
                                    .map(|_| ())
                                    .map_err(|e| format!("NotifyKeyboardKeycode failed: {e}"))
                                } else {
                                    Ok(())
                                }
                            }
                        };

                        if let Err(err) = call_res {
                            tracing::error!("Wayland RemoteDesktop D-Bus input call rejected: {err}");
                            shared.mark_revoked();
                            *worker_err.lock() = Some(err);
                            worker_healthy.store(false, Ordering::Release);
                            break;
                        }
                    }
            });

            let recv_init = || {
                init_rx
                    .recv()
                    .map_err(|_| "Wayland RemoteDesktop portal worker exited unexpectedly".to_string())?
            };
            let (session_epoch, caps) = if let Ok(handle) = tokio::runtime::Handle::try_current() {
                if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread {
                    tokio::task::block_in_place(recv_init)?
                } else {
                    recv_init()?
                }
            } else {
                recv_init()?
            };
            Ok(Self {
                tx: cmd_tx,
                session_epoch,
                caps,
                healthy,
                last_error,
            })
        }

        pub fn capabilities(&self) -> WaylandPortalCapabilities {
            self.caps
        }

        pub fn is_healthy_for_active_session(&self) -> bool {
            if !self.healthy.load(Ordering::Acquire) {
                return false;
            }
            if let Some(active) = shared_wayland_remote_desktop() {
                if active.session_epoch != self.session_epoch {
                    return false;
                }
            }
            true
        }

        fn send(&self, cmd: PortalInputCmd) -> Result<(), String> {
            if !self.healthy.load(Ordering::Acquire) {
                let reason = self
                    .last_error
                    .lock()
                    .clone()
                    .unwrap_or_else(|| "Wayland RemoteDesktop portal session disconnected".into());
                return Err(reason);
            }
            self.tx.try_send(cmd).map_err(|e| {
                let reason = self
                    .last_error
                    .lock()
                    .clone()
                    .unwrap_or_else(|| format!("RemoteDesktop portal input queue: {e}"));
                reason
            })
        }
    }

    enum ActiveLinuxDriver {
        UInput(UInputDevice),
        WaylandPortal(PortalRemoteDesktop),
    }

    pub struct LinuxInputBackend {
        driver: Mutex<Option<ActiveLinuxDriver>>,
        failed_permanently: AtomicBool,
        failed_portal_epoch: AtomicU64,
        last_error: Mutex<Option<String>>,
    }

    impl LinuxInputBackend {
        pub fn new() -> Self {
            Self {
                driver: Mutex::new(None),
                failed_permanently: AtomicBool::new(false),
                failed_portal_epoch: AtomicU64::new(0),
                last_error: Mutex::new(None),
            }
        }

        pub fn last_backend_error(&self) -> Option<String> {
            self.last_error.lock().clone()
        }

        fn ensure_driver(&self) -> bool {
            let mut guard = self.driver.lock();
            if let Some(ref drv) = *guard {
                match drv {
                    ActiveLinuxDriver::UInput(_) => return true,
                    ActiveLinuxDriver::WaylandPortal(p) => {
                        if p.is_healthy_for_active_session() {
                            return true;
                        }
                        // Portal session was revoked/closed or replaced by a new capture session:
                        // drop the stale handle so we can attach to the active session epoch.
                        self.failed_portal_epoch
                            .store(p.session_epoch, Ordering::Release);
                        *guard = None;
                    }
                }
            }
            if self.failed_permanently.load(Ordering::Acquire) {
                return false;
            }
            if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                let failed_ep = self.failed_portal_epoch.load(Ordering::Acquire);
                if failed_ep != 0 {
                    // Wait until capture negotiates a newer active portal session epoch before retrying.
                    let has_newer_active = shared_wayland_remote_desktop()
                        .is_some_and(|s| s.session_epoch > failed_ep);
                    if !has_newer_active {
                        return false;
                    }
                }
            }
            match UInputDevice::new() {
                Ok(dev) => {
                    *self.last_error.lock() = None;
                    *guard = Some(ActiveLinuxDriver::UInput(dev));
                    true
                }
                Err(uinput_err) => {
                    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                        match PortalRemoteDesktop::open() {
                            Ok(portal) => {
                                let caps = portal.capabilities();
                                tracing::info!(
                                    "Linux rootless Wayland RemoteDesktop portal active (/dev/uinput unavailable: {uinput_err}; keyboard={}, pointer_abs={}, pointer_rel={}, stream={:?}, logical_size={:?})",
                                    caps.keyboard,
                                    caps.pointer_absolute,
                                    caps.pointer_relative,
                                    caps.stream_id,
                                    caps.logical_size
                                );
                                self.failed_portal_epoch.store(0, Ordering::Release);
                                *self.last_error.lock() = None;
                                *guard = Some(ActiveLinuxDriver::WaylandPortal(portal));
                                return true;
                            }
                            Err(portal_err) => {
                                let msg = format!(
                                    "Linux input initialization failed (uinput: {uinput_err}; Wayland RemoteDesktop portal: {portal_err})"
                                );
                                *self.last_error.lock() = Some(msg.clone());
                                if let Some(s) = shared_wayland_remote_desktop() {
                                    self.failed_portal_epoch
                                        .store(s.session_epoch, Ordering::Release);
                                } else {
                                    self.failed_permanently.store(true, Ordering::Release);
                                }
                                tracing::error!("{msg}");
                                return false;
                            }
                        }
                    }
                    let msg = format!("Linux uinput initialization failed: {uinput_err}");
                    *self.last_error.lock() = Some(msg.clone());
                    self.failed_permanently.store(true, Ordering::Release);
                    tracing::error!("{msg}");
                    false
                }
            }
        }

        fn with_driver<F: FnOnce(&ActiveLinuxDriver) -> Result<(), String>>(&self, f: F) {
            if !self.ensure_driver() {
                return;
            }
            let mut guard = self.driver.lock();
            let mut revoked_epoch: Option<u64> = None;
            if let Some(ref drv) = *guard {
                if let Err(err) = f(drv) {
                    tracing::error!("Linux input event dispatch error: {err}");
                    *self.last_error.lock() = Some(err);
                    if let ActiveLinuxDriver::WaylandPortal(ref p) = drv {
                        if !p.healthy.load(Ordering::Acquire) {
                            revoked_epoch = Some(p.session_epoch);
                        }
                    }
                }
            }
            if let Some(ep) = revoked_epoch {
                *guard = None;
                self.failed_portal_epoch.store(ep, Ordering::Release);
            }
        }

        fn scale_abs(x: f64, y: f64, width: u32, height: u32) -> Option<(i32, i32)> {
            if !x.is_finite() || !y.is_finite() || width == 0 || height == 0 {
                return None;
            }
            let nx = (x / f64::from(width)).clamp(0.0, 1.0);
            let ny = (y / f64::from(height)).clamp(0.0, 1.0);
            Some(((nx * 65_535.0).round() as i32, (ny * 65_535.0).round() as i32))
        }
    }

    impl InputBackend for LinuxInputBackend {
        fn inject_on_display(&self, ev: &InputEvent, width: u32, height: u32, _display_id: u32) {
            if !ev.x.is_finite() || !ev.y.is_finite() || !ev.scroll_delta_y.is_finite() {
                return;
            }
            match ev.kind {
                InputKind::MouseMove => {
                    if let Some((ax, ay)) = Self::scale_abs(ev.x, ev.y, width, height) {
                        let px = ev.x.clamp(0.0, f64::from(width));
                        let py = ev.y.clamp(0.0, f64::from(height));
                        self.with_driver(|drv| match drv {
                            ActiveLinuxDriver::UInput(dev) => dev.send_abs_pointer(ax, ay),
                            ActiveLinuxDriver::WaylandPortal(p) => {
                                p.send(PortalInputCmd::PointerAbs {
                                    x: px,
                                    y: py,
                                    src_w: width,
                                    src_h: height,
                                })
                            }
                        });
                    }
                }
                InputKind::MouseDown | InputKind::MouseUp => {
                    let down = ev.kind == InputKind::MouseDown;
                    if let Some((ax, ay)) = Self::scale_abs(ev.x, ev.y, width, height) {
                        let px = ev.x.clamp(0.0, f64::from(width));
                        let py = ev.y.clamp(0.0, f64::from(height));
                        let btn_code = mouse_button_to_linux_evdev(ev.button);
                        self.with_driver(|drv| match drv {
                            ActiveLinuxDriver::UInput(dev) => {
                                dev.send_abs_pointer(ax, ay)?;
                                dev.send_mouse_button(ev.button, down)
                            }
                            ActiveLinuxDriver::WaylandPortal(p) => {
                                p.send(PortalInputCmd::PointerAbs {
                                    x: px,
                                    y: py,
                                    src_w: width,
                                    src_h: height,
                                })?;
                                p.send(PortalInputCmd::PointerButton {
                                    button: btn_code,
                                    down,
                                })
                            }
                        });
                    }
                }
                InputKind::Scroll => {
                    let dy = ev.scroll_delta_y.round() as i32;
                    let dx = ev.x.round() as i32;
                    self.with_driver(|drv| match drv {
                        ActiveLinuxDriver::UInput(dev) => dev.send_scroll(dy, dx),
                        ActiveLinuxDriver::WaylandPortal(p) => {
                            if dy != 0 {
                                p.send(PortalInputCmd::ScrollDiscrete {
                                    axis: 0,
                                    steps: -dy,
                                })?;
                            }
                            if dx != 0 {
                                p.send(PortalInputCmd::ScrollDiscrete { axis: 1, steps: dx })?;
                            }
                            Ok(())
                        }
                    });
                }
                InputKind::KeyDown | InputKind::KeyUp => {
                    if let Some(code) = macos_keycode_to_linux_evdev(u32::from(ev.key_code)) {
                        let down = ev.kind == InputKind::KeyDown;
                        self.with_driver(|drv| match drv {
                            ActiveLinuxDriver::UInput(dev) => dev.send_key(code, down),
                            ActiveLinuxDriver::WaylandPortal(p) => p.send(PortalInputCmd::Key {
                                keycode: i32::from(code),
                                down,
                            }),
                        });
                    }
                }
            }
        }

        fn inject_gesture(&self, injector: &mut GestureInjector, gesture: &TouchpadGesture) {
            let actions = injector.translate(gesture);
            for action in actions {
                match action {
                    GestureAction::ContinuousScroll(fields) => {
                        let dy = (fields.point_delta_axis1 / 10.0).round() as i32;
                        let dx = (fields.point_delta_axis2 / 10.0).round() as i32;
                        self.with_driver(|drv| match drv {
                            ActiveLinuxDriver::UInput(dev) => dev.send_scroll(dy, dx),
                            ActiveLinuxDriver::WaylandPortal(p) => {
                                if dy != 0 {
                                    p.send(PortalInputCmd::ScrollDiscrete {
                                        axis: 0,
                                        steps: -dy,
                                    })?;
                                }
                                if dx != 0 {
                                    p.send(PortalInputCmd::ScrollDiscrete { axis: 1, steps: dx })?;
                                }
                                Ok(())
                            }
                        });
                    }
                    GestureAction::Shortcut { key_code, .. } => {
                        if let Some(code) = macos_keycode_to_linux_evdev(u32::from(key_code)) {
                            self.with_driver(|drv| match drv {
                                ActiveLinuxDriver::UInput(dev) => {
                                    dev.emit(EV_KEY, KEY_LEFTCTRL, 1)?;
                                    dev.emit(EV_KEY, code, 1)?;
                                    dev.sync()?;
                                    dev.emit(EV_KEY, code, 0)?;
                                    dev.emit(EV_KEY, KEY_LEFTCTRL, 0)?;
                                    dev.sync()
                                }
                                ActiveLinuxDriver::WaylandPortal(p) => {
                                    p.send(PortalInputCmd::Key {
                                        keycode: i32::from(KEY_LEFTCTRL),
                                        down: true,
                                    })?;
                                    p.send(PortalInputCmd::Key {
                                        keycode: i32::from(code),
                                        down: true,
                                    })?;
                                    p.send(PortalInputCmd::Key {
                                        keycode: i32::from(code),
                                        down: false,
                                    })?;
                                    p.send(PortalInputCmd::Key {
                                        keycode: i32::from(KEY_LEFTCTRL),
                                        down: false,
                                    })
                                }
                            });
                        }
                    }
                }
            }
        }

        fn release_participant(&self, held_keys: &HashSet<u16>, held_buttons: &[bool; 3]) {
            if held_keys.is_empty() && !held_buttons.iter().any(|&b| b) {
                return;
            }
            self.with_driver(|drv| match drv {
                ActiveLinuxDriver::UInput(dev) => {
                    for &key in held_keys {
                        if let Some(code) = macos_keycode_to_linux_evdev(u32::from(key)) {
                            dev.emit(EV_KEY, code, 0)?;
                        }
                    }
                    for (btn, &down) in held_buttons.iter().enumerate() {
                        if down {
                            let code = match btn {
                                1 => BTN_RIGHT,
                                2 => BTN_MIDDLE,
                                _ => BTN_LEFT,
                            };
                            dev.emit(EV_KEY, code, 0)?;
                        }
                    }
                    dev.sync()
                }
                ActiveLinuxDriver::WaylandPortal(p) => {
                    for &key in held_keys {
                        if let Some(code) = macos_keycode_to_linux_evdev(u32::from(key)) {
                            let _ = p.send(PortalInputCmd::Key {
                                keycode: i32::from(code),
                                down: false,
                            });
                        }
                    }
                    for (btn, &down) in held_buttons.iter().enumerate() {
                        if down {
                            let _ = p.send(PortalInputCmd::PointerButton {
                                button: mouse_button_to_linux_evdev(btn as u8),
                                down: false,
                            });
                        }
                    }
                    Ok(())
                }
            });
        }
    }
}

#[cfg(target_os = "linux")]
pub use imp::LinuxInputBackend;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_macos_keycodes_to_linux_evdev_codes() {
        assert_eq!(macos_keycode_to_linux_evdev(0), Some(30));   // KEY_A
        assert_eq!(macos_keycode_to_linux_evdev(1), Some(31));   // KEY_S
        assert_eq!(macos_keycode_to_linux_evdev(2), Some(32));   // KEY_D
        assert_eq!(macos_keycode_to_linux_evdev(13), Some(17));  // KEY_W

        // Digits & Return/Space/Backspace/Tab/Esc
        assert_eq!(macos_keycode_to_linux_evdev(18), Some(2));   // KEY_1
        assert_eq!(macos_keycode_to_linux_evdev(29), Some(11));  // KEY_0
        assert_eq!(macos_keycode_to_linux_evdev(36), Some(28));  // KEY_ENTER
        assert_eq!(macos_keycode_to_linux_evdev(49), Some(57));  // KEY_SPACE
        assert_eq!(macos_keycode_to_linux_evdev(51), Some(14));  // KEY_BACKSPACE
        assert_eq!(macos_keycode_to_linux_evdev(48), Some(15));  // KEY_TAB
        assert_eq!(macos_keycode_to_linux_evdev(53), Some(1));   // KEY_ESC

        // Modifiers, Arrows, F1..F12
        assert_eq!(macos_keycode_to_linux_evdev(55), Some(125)); // KEY_LEFTMETA
        assert_eq!(macos_keycode_to_linux_evdev(56), Some(42));  // KEY_LEFTSHIFT
        assert_eq!(macos_keycode_to_linux_evdev(58), Some(56));  // KEY_LEFTALT
        assert_eq!(macos_keycode_to_linux_evdev(59), Some(29));  // KEY_LEFTCTRL
        assert_eq!(macos_keycode_to_linux_evdev(123), Some(105)); // KEY_LEFT
        assert_eq!(macos_keycode_to_linux_evdev(124), Some(106)); // KEY_RIGHT
        assert_eq!(macos_keycode_to_linux_evdev(125), Some(108)); // KEY_DOWN
        assert_eq!(macos_keycode_to_linux_evdev(126), Some(103)); // KEY_UP
        assert_eq!(macos_keycode_to_linux_evdev(122), Some(59)); // KEY_F1
        assert_eq!(macos_keycode_to_linux_evdev(111), Some(88)); // KEY_F12
        assert_eq!(macos_keycode_to_linux_evdev(0xFFFE), None);
    }

    #[test]
    fn encodes_24_byte_linux_input_event_in_exact_binary_layout() {
        let ev = encode_evdev_event(1_700_000_000, 123_456, 0x02, 0x08, -3);
        assert_eq!(ev.len(), 24);
        assert_eq!(i64::from_le_bytes(ev[0..8].try_into().unwrap()), 1_700_000_000);
        assert_eq!(i64::from_le_bytes(ev[8..16].try_into().unwrap()), 123_456);
        assert_eq!(u16::from_le_bytes(ev[16..18].try_into().unwrap()), 0x02);
        assert_eq!(u16::from_le_bytes(ev[18..20].try_into().unwrap()), 0x08);
        assert_eq!(i32::from_le_bytes(ev[20..24].try_into().unwrap()), -3);
        assert_eq!(mouse_button_to_linux_evdev(0), 0x110);
        assert_eq!(mouse_button_to_linux_evdev(1), 0x111);
        assert_eq!(mouse_button_to_linux_evdev(2), 0x112);
    }

    #[test]
    fn remote_desktop_portal_validates_device_mask_scales_logical_stream_and_avoids_zero_stream_abs() {
        assert!(validate_remote_desktop_devices(0).is_err());
        assert!(validate_remote_desktop_devices(PORTAL_DEVICE_TOUCHSCREEN).is_err());
        assert_eq!(validate_remote_desktop_devices(3).unwrap(), 3);

        // Keyboard-only grant (`devices = 1`) must never emit pointer D-Bus calls
        let mut last = None;
        assert_eq!(
            resolve_portal_pointer_dispatch(Some(77), Some((1920, 1080)), 1, &mut last, 500.0, 300.0, 3840, 2160),
            None
        );

        // Pointer grant with valid ScreenCast stream node_id=77 maps 3840x2160 physical -> 1920x1080 logical
        let call = resolve_portal_pointer_dispatch(
            Some(77),
            Some((1920, 1080)),
            PORTAL_DEVICE_KEYBOARD | PORTAL_DEVICE_POINTER,
            &mut last,
            1920.0,
            1080.0,
            3840,
            2160,
        );
        assert_eq!(
            call,
            Some(PortalPointerWireCall::Absolute {
                stream: 77,
                x: 960.0,
                y: 540.0,
            })
        );

        // If a portal omits ScreenCast `streams` (`stream_id = None`, `Some(0)`, or `Some(u32::MAX)`),
        // never pass an invalid stream ID to `NotifyPointerMotionAbsolute`; fall back to relative `NotifyPointerMotion(dx, dy)`
        let mut rel_last = None;
        assert_eq!(
            resolve_portal_pointer_dispatch(Some(0), None, PORTAL_DEVICE_POINTER, &mut rel_last, 100.0, 200.0, 1920, 1080),
            None
        );
        assert_eq!(
            resolve_portal_pointer_dispatch(Some(u32::MAX), None, PORTAL_DEVICE_POINTER, &mut rel_last, 135.0, 180.0, 1920, 1080),
            Some(PortalPointerWireCall::Relative { dx: 35.0, dy: -20.0 })
        );

        // Capabilities report exact absolute vs relative vs denied authorization
        assert!(WaylandPortalCapabilities::from_grant(0, Some(77), Some((1920, 1080))).is_err());
        let rel_only =
            WaylandPortalCapabilities::from_grant(PORTAL_DEVICE_POINTER, Some(0), None).unwrap();
        assert!(!rel_only.keyboard && !rel_only.pointer_absolute && rel_only.pointer_relative);
        assert_eq!(rel_only.stream_id, None);

        let full = WaylandPortalCapabilities::from_grant(
            PORTAL_DEVICE_KEYBOARD | PORTAL_DEVICE_POINTER,
            Some(77),
            Some((1440, 900)),
        )
        .unwrap();
        assert!(full.keyboard && full.pointer_absolute && full.pointer_relative);
        assert_eq!(full.stream_id, Some(77));
        assert_eq!(full.logical_size, Some((1440, 900)));
    }
}
