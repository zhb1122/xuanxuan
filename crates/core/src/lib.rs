//! Baseline wire protocol and length-prefixed JSON framing for the hole-punching edition.
//!
//! Frames over a stream use `[u32 BE payload-length][JSON payload]`.

#[cfg(target_os = "macos")]
pub mod apple_ffi;
pub mod clipboard;
pub use clipboard::ClipboardUpdate;

use serde::{Deserialize, Serialize};
use std::fmt;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const MAX_FRAME: usize = 16 * 1024 * 1024;
pub const MAX_FILE_CHUNK: usize = 1024 * 1024;
pub const DISPLAY_CAPABILITY: &str = "display-switch-v1";
pub const FILE_TRANSFER_CAPABILITY: &str = "file-transfer-v1";
/// Host advertises this when it can inject committed IME/unicode text directly
/// (e.g. Windows `KEYEVENTF_UNICODE`). Viewers must only send `Message::Text`
/// after seeing this capability — older hosts would reject the unknown variant.
pub const UNICODE_INPUT_CAPABILITY: &str = "unicode-input-v1";
pub const MAX_TEXT_INPUT: usize = 256 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    Hello(Hello),
    VideoConfig(VideoConfig),
    VideoFrame(VideoFrame),
    Input(InputEvent),
    /// Committed IME/unicode text (e.g. Chinese composition). Only sent when the
    /// host advertised `UNICODE_INPUT_CAPABILITY`; never to legacy peers.
    Text { text: String },
    ClipboardUpdate(ClipboardUpdate),
    Ping { nonce: u64 },
    Pong { nonce: u64 },
    SwitchDisplay { display_id: u32 },
    DisplayChanged { display_id: u32, width: u32, height: u32, epoch: u64 },
    DisplaySwitchRejected { display_id: u32, reason: String },
    Gesture(TouchpadGesture),
    FileBegin { id: u32, name: String, size: u64 },
    FileChunk { id: u32, #[serde(with = "serde_bytes")] data: Vec<u8> },
    FileEnd { id: u32 },
    FileCancel { id: u32, reason: String },
    FileReceived { id: u32, ok: bool, message: String },
    Bye,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum VideoCodec {
    #[default]
    H264,
    RawRgb,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub id: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub x: f64,
    pub y: f64,
    pub logical_width: f64,
    pub logical_height: f64,
    pub is_primary: bool,
    pub is_builtin: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hello {
    pub version: u16,
    pub host_name: String,
    pub screen_width: u32,
    pub screen_height: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub displays: Vec<DisplayInfo>,
    #[serde(default)]
    pub selected_display: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VideoConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub codec: VideoCodec,
    #[serde(default)]
    pub sps: Vec<u8>,
    #[serde(default)]
    pub pps: Vec<u8>,
    #[serde(default)]
    pub bitrate: u32,
    #[serde(default)]
    pub display_epoch: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct VideoFrame {
    #[serde(with = "serde_bytes")]
    pub data: Vec<u8>,
    pub pts: i64,
    pub is_keyframe: bool,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub display_epoch: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InputEvent {
    pub kind: InputKind,
    pub x: f64,
    pub y: f64,
    pub button: u8,
    pub pressed: bool,
    pub scroll_delta_y: f64,
    pub key_code: u16,
    pub modifiers: u32,
    #[serde(default)]
    pub display_epoch: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputKind {
    /// Pure modifier-key state change; `x` carries the modifier bitmask
    /// (0x01 shift, 0x02 ctrl, 0x04 alt, 0x08 win/command).
    #[serde(rename = "modifiers")]
    Modifiers,
    #[serde(rename = "mouse_move")]
    MouseMove,
    #[serde(rename = "mouse_down")]
    MouseDown,
    #[serde(rename = "mouse_up")]
    MouseUp,
    #[serde(rename = "scroll")]
    Scroll,
    #[serde(rename = "key_down")]
    KeyDown,
    #[serde(rename = "key_up")]
    KeyUp,
}

impl InputEvent {
    pub fn mouse_move(x: f64, y: f64) -> Self {
        Self {
            kind: InputKind::MouseMove,
            x,
            y,
            button: 0,
            pressed: false,
            scroll_delta_y: 0.0,
            key_code: 0,
            modifiers: 0,
            display_epoch: 0,
        }
    }

    pub fn mouse(button: u8, pressed: bool, x: f64, y: f64) -> Self {
        Self {
            kind: if pressed {
                InputKind::MouseDown
            } else {
                InputKind::MouseUp
            },
            x,
            y,
            button,
            pressed,
            scroll_delta_y: 0.0,
            key_code: 0,
            modifiers: 0,
            display_epoch: 0,
        }
    }

    pub fn scroll(delta_y: f64, delta_x: f64, cursor_y: f64) -> Self {
        Self {
            kind: InputKind::Scroll,
            x: delta_x,
            y: cursor_y,
            button: 0,
            pressed: false,
            scroll_delta_y: delta_y,
            key_code: 0,
            modifiers: 0,
            display_epoch: 0,
        }
    }

    /// Modifier-key state snapshot (see `InputKind::Modifiers`).
    pub fn modifiers(mask: u32) -> Self {
        Self {
            kind: InputKind::Modifiers,
            x: f64::from(mask),
            y: 0.0,
            button: 0,
            pressed: false,
            scroll_delta_y: 0.0,
            key_code: 0,
            modifiers: mask,
            display_epoch: 0,
        }
    }

    pub fn key(key_code: u16, pressed: bool) -> Self {
        Self::key_with_modifiers(key_code, pressed, 0)
    }

    pub fn key_with_modifiers(key_code: u16, pressed: bool, modifiers: u32) -> Self {
        Self {
            kind: if pressed {
                InputKind::KeyDown
            } else {
                InputKind::KeyUp
            },
            x: 0.0,
            y: 0.0,
            button: 0,
            pressed,
            scroll_delta_y: 0.0,
            key_code,
            modifiers,
            display_epoch: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "gesture", rename_all = "snake_case")]
pub enum TouchpadGesture {
    PreciseScroll {
        dx: f64,
        dy: f64,
        phase: u16,
        momentum_phase: u16,
    },
    Pinch {
        magnification: f64,
        phase: u16,
    },
    Rotate {
        rotation_deg: f64,
        phase: u16,
    },
    SmartZoom,
}

impl TouchpadGesture {
    pub fn is_valid_gesture_phase(phase: u16) -> bool {
        matches!(phase, 0 | 1 | 2 | 4 | 8 | 16 | 32 | 128)
    }

    pub fn is_valid_momentum_phase(phase: u16) -> bool {
        matches!(phase, 0 | 1 | 2 | 3 | 4 | 8)
    }

    pub fn validate(&self) -> Result<(), String> {
        match *self {
            Self::PreciseScroll {
                dx,
                dy,
                phase,
                momentum_phase,
            } => {
                if !dx.is_finite() || !dy.is_finite() || dx.abs() > 10_000.0 || dy.abs() > 10_000.0 {
                    return Err("scroll delta out of range".into());
                }
                if !Self::is_valid_gesture_phase(phase)
                    || !Self::is_valid_momentum_phase(momentum_phase)
                {
                    return Err("invalid scroll phase".into());
                }
            }
            Self::Pinch {
                magnification,
                phase,
            } => {
                if !magnification.is_finite() || magnification.abs() > 10.0 {
                    return Err("pinch magnification out of range".into());
                }
                if !Self::is_valid_gesture_phase(phase) {
                    return Err("invalid pinch phase".into());
                }
            }
            Self::Rotate {
                rotation_deg,
                phase,
            } => {
                if !rotation_deg.is_finite() || rotation_deg.abs() > 360.0 {
                    return Err("rotation out of range".into());
                }
                if !Self::is_valid_gesture_phase(phase) {
                    return Err("invalid rotate phase".into());
                }
            }
            Self::SmartZoom => {}
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum CoreError {
    Io(std::io::Error),
    Json(serde_json::Error),
    FrameTooLarge(usize),
    InvalidClipboard(String),
    InvalidText(String),
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Json(e) => write!(f, "JSON error: {e}"),
            Self::FrameTooLarge(n) => write!(f, "frame length {n} out of bounds"),
            Self::InvalidClipboard(e) => write!(f, "invalid clipboard payload: {e}"),
            Self::InvalidText(e) => write!(f, "invalid text input payload: {e}"),
        }
    }
}

impl std::error::Error for CoreError {}

impl From<std::io::Error> for CoreError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<serde_json::Error> for CoreError {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}

pub fn encode(msg: &Message) -> Result<Vec<u8>, CoreError> {
    if let Message::ClipboardUpdate(update) = msg {
        update.validate().map_err(CoreError::InvalidClipboard)?;
    }
    if let Message::Text { text } = msg {
        validate_text_input(text).map_err(CoreError::InvalidText)?;
    }
    if let Message::FileChunk { data, .. } = msg {
        if data.len() > MAX_FILE_CHUNK {
            return Err(CoreError::FrameTooLarge(data.len()));
        }
    }
    let payload = serde_json::to_vec(msg)?;
    if payload.is_empty() || payload.len() > MAX_FRAME {
        return Err(CoreError::FrameTooLarge(payload.len()));
    }
    let mut out = Vec::with_capacity(4 + payload.len());
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(&payload);
    Ok(out)
}

pub async fn write_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    msg: &Message,
) -> Result<(), CoreError> {
    let frame = encode(msg)?;
    writer.write_all(&frame).await?;
    writer.flush().await?;
    Ok(())
}

pub async fn read_frame<R: AsyncRead + Unpin>(reader: &mut R) -> Result<Message, CoreError> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME {
        return Err(CoreError::FrameTooLarge(len));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).await?;
    let msg: Message = serde_json::from_slice(&payload)?;
    if let Message::ClipboardUpdate(update) = &msg {
        update.validate().map_err(CoreError::InvalidClipboard)?;
    }
    if let Message::Text { text } = &msg {
        validate_text_input(text).map_err(CoreError::InvalidText)?;
    }
    if let Message::FileChunk { data, .. } = &msg {
        if data.len() > MAX_FILE_CHUNK {
            return Err(CoreError::FrameTooLarge(data.len()));
        }
    }
    Ok(msg)
}

/// Text-input limits: bounded size, no empty payload, and only tab/newline
/// control characters (typing must not smuggle in arbitrary control bytes).
pub fn validate_text_input(text: &str) -> Result<(), String> {
    if text.is_empty() {
        return Err("empty text input".into());
    }
    if text.len() > MAX_TEXT_INPUT {
        return Err("text input exceeds 256 KiB".into());
    }
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\n' | '\r'))
    {
        return Err("text input contains unsupported control characters".into());
    }
    Ok(())
}

mod serde_bytes {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &Vec<u8>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = String::deserialize(d)?;
        STANDARD.decode(s.as_bytes()).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[tokio::test]
    async fn framing_roundtrip_video_and_input() {
        let messages = vec![
            Message::Hello(Hello {
                version: 1,
                host_name: "demo-host".into(),
                screen_width: 1920,
                screen_height: 1080,
                capabilities: vec![DISPLAY_CAPABILITY.into()],
                displays: vec![],
                selected_display: 0,
            }),
            Message::VideoFrame(VideoFrame {
                data: vec![0, 0, 0, 1, 0x65, 0x88],
                pts: 42,
                is_keyframe: true,
                width: 1920,
                height: 1080,
                display_epoch: 1,
            }),
            Message::Input(InputEvent::mouse(1, true, 0.5, 0.25)),
        ];

        let mut wire = Vec::new();
        for m in &messages {
            write_frame(&mut wire, m).await.unwrap();
        }
        let mut cursor = Cursor::new(wire);
        let m0 = read_frame(&mut cursor).await.unwrap();
        let m1 = read_frame(&mut cursor).await.unwrap();
        let m2 = read_frame(&mut cursor).await.unwrap();
        assert!(matches!(m0, Message::Hello(h) if h.host_name == "demo-host"));
        assert!(matches!(m1, Message::VideoFrame(f) if f.is_keyframe && f.pts == 42));
        assert!(matches!(m2, Message::Input(ev) if ev.kind == InputKind::MouseDown));
    }
}
