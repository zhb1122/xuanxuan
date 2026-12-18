//! Negotiated clipboard synchronization. Poll every 250 ms while the session is
//! active; viewers must also require window focus and rebaseline on focus regain.
//! Clipboard content is never included in Debug output or error messages.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::Cursor;

pub const CAPABILITY: &str = "clipboard-v1";
pub const POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);
pub const MAX_TEXT: usize = 1024 * 1024;
pub const MAX_PNG: usize = 8 * 1024 * 1024;
const MAX_DECODED_PNG: usize = 64 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClipboardUpdate {
    pub mime_type: String,
    #[serde(with = "crate::serde_bytes")]
    pub data: Vec<u8>,
}

impl std::fmt::Debug for ClipboardUpdate {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ClipboardUpdate").field("mime_type", &self.mime_type)
            .field("bytes", &self.data.len()).finish()
    }
}

impl ClipboardUpdate {
    /// Validate content and allocation limits before writing the system clipboard.
    pub fn validate(&self) -> Result<(), String> {
        match self.mime_type.as_str() {
            "text/plain" => {
                if self.data.len() > MAX_TEXT { return Err("text exceeds 1 MiB".into()); }
                std::str::from_utf8(&self.data).map_err(|_| "text is not UTF-8".to_string())?;
            }
            "image/png" => {
                if self.data.len() > MAX_PNG { return Err("PNG exceeds 8 MiB".into()); }
                let mut decoder = png::Decoder::new(Cursor::new(&self.data));
                decoder.set_limits(png::Limits { bytes: MAX_DECODED_PNG });
                let mut reader = decoder.read_info().map_err(|_| "invalid PNG header".to_string())?;
                if reader.info().animation_control.is_some() { return Err("animated PNG is not supported".into()); }
                let size = reader.output_buffer_size();
                if size == 0 || size > MAX_DECODED_PNG { return Err("decoded PNG exceeds 64 MiB".into()); }
                let mut pixels = vec![0; size];
                reader.next_frame(&mut pixels).map_err(|_| "invalid PNG image data".to_string())?;
                reader.finish().map_err(|_| "invalid PNG ending".to_string())?;
            }
            _ => return Err("unsupported clipboard MIME type".into()),
        }
        Ok(())
    }

    fn digest(&self) -> [u8; 32] {
        let mut hash = Sha256::new();
        hash.update(self.mime_type.as_bytes());
        hash.update([0]);
        hash.update(&self.data);
        hash.finalize().into()
    }
}

/// Tracks one pasteboard's change counter and last applied/observed content digest.
/// Construction and rebaseline never upload pre-existing clipboard contents.
pub struct ClipboardSync {
    name: Option<std::ffi::CString>,
    last_change: i64,
    last_digest: Option<[u8; 32]>,
}

impl ClipboardSync {
    pub fn general() -> Result<Self, String> { Self::open(None) }

    fn open(name: Option<std::ffi::CString>) -> Result<Self, String> {
        let mut sync = Self { name, last_change: 0, last_digest: None };
        sync.rebaseline()?;
        Ok(sync)
    }

    /// Record the current counter only; use when a viewer regains focus.
    pub fn rebaseline(&mut self) -> Result<(), String> {
        self.last_change = native::count(self.name.as_deref())?;
        Ok(())
    }

    /// Return only new supported clipboard contents; unchanged/echo data is suppressed.
    pub fn poll(&mut self) -> Result<Option<ClipboardUpdate>, String> {
        let current = native::count(self.name.as_deref())?;
        if current == self.last_change { return Ok(None); }
        let (change, update) = match native::read(self.name.as_deref()) {
            Ok(snapshot) => snapshot,
            Err(native::ReadError::Changed) => return Ok(None),
            Err(native::ReadError::Failed(error)) => {
                self.last_change = current;
                return Err(error);
            }
        };
        self.last_change = change;
        let Some(update) = update else { return Ok(None); };
        update.validate()?;
        let digest = update.digest();
        if self.last_digest == Some(digest) { return Ok(None); }
        self.last_digest = Some(digest);
        Ok(Some(update))
    }

    /// Apply a validated remote update and suppress its subsequent local echo.
    pub fn apply(&mut self, update: &ClipboardUpdate) -> Result<(), String> {
        update.validate()?;
        self.last_change = native::write(self.name.as_deref(), update)?;
        self.last_digest = Some(update.digest());
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod native {
    use super::ClipboardUpdate;
    use std::ffi::{c_char, c_int, CStr};
    extern "C" {
        fn rc_clipboard_count(name: *const c_char, count: *mut i64) -> c_int;
        fn rc_clipboard_read(name: *const c_char, count: *mut i64, kind: *mut c_int, bytes: *mut *mut u8, len: *mut usize) -> c_int;
        fn rc_clipboard_write(name: *const c_char, kind: c_int, bytes: *const u8, len: usize, count: *mut i64) -> c_int;
        fn rc_clipboard_free(bytes: *mut u8);
        #[cfg(test)] fn rc_clipboard_release_named(name: *const c_char);
    }
    pub enum ReadError { Changed, Failed(String) }
    fn ptr(name: Option<&CStr>) -> *const c_char { name.map_or(std::ptr::null(), CStr::as_ptr) }
    pub fn count(name: Option<&CStr>) -> Result<i64, String> {
        let mut count = 0;
        if unsafe { rc_clipboard_count(ptr(name), &mut count) } != 0 { return Err("cannot read pasteboard change counter".into()); }
        Ok(count)
    }
    pub fn read(name: Option<&CStr>) -> Result<(i64, Option<ClipboardUpdate>), ReadError> {
        let (mut count, mut kind, mut bytes, mut len) = (0, 0, std::ptr::null_mut(), 0);
        let status = unsafe { rc_clipboard_read(ptr(name), &mut count, &mut kind, &mut bytes, &mut len) };
        let data = if bytes.is_null() { Vec::new() } else {
            let data = unsafe { std::slice::from_raw_parts(bytes, len) }.to_vec();
            unsafe { rc_clipboard_free(bytes); }
            data
        };
        if status == 3 { return Err(ReadError::Changed); }
        if status == 2 { return Err(ReadError::Failed("local clipboard exceeds text/PNG size limit".into())); }
        if status != 0 { return Err(ReadError::Failed("cannot read pasteboard data".into())); }
        let update = match kind {
            0 => None,
            1 => Some(ClipboardUpdate { mime_type: "text/plain".into(), data }),
            2 => Some(ClipboardUpdate { mime_type: "image/png".into(), data }),
            _ => return Err(ReadError::Failed("unknown pasteboard type".into())),
        };
        Ok((count, update))
    }
    pub fn write(name: Option<&CStr>, update: &ClipboardUpdate) -> Result<i64, String> {
        let kind = if update.mime_type == "text/plain" { 1 } else { 2 };
        let mut count = 0;
        if unsafe { rc_clipboard_write(ptr(name), kind, update.data.as_ptr(), update.data.len(), &mut count) } != 0 {
            return Err("cannot write remote clipboard data".into());
        }
        Ok(count)
    }
    #[cfg(test)] pub fn release(name: &CStr) { unsafe { rc_clipboard_release_named(name.as_ptr()); } }
}

#[cfg(target_os = "windows")]
mod native {
    use super::{ClipboardUpdate, MAX_TEXT};
    use std::ffi::{c_void, CStr};

    #[allow(dead_code)]
    pub enum ReadError {
        Changed,
        Failed(String),
    }

    const CF_UNICODETEXT: u32 = 13;
    const GMEM_MOVEABLE: u32 = 0x0002;

    #[link(name = "user32")]
    extern "system" {
        fn GetClipboardSequenceNumber() -> u32;
        fn OpenClipboard(hwnd_new_owner: isize) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn IsClipboardFormatAvailable(format: u32) -> i32;
        fn GetClipboardData(format: u32) -> *mut c_void;
        fn SetClipboardData(format: u32, hmem: *mut c_void) -> *mut c_void;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalFree(hmem: *mut c_void) -> *mut c_void;
        fn GlobalLock(hmem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(hmem: *mut c_void) -> i32;
        fn GlobalSize(hmem: *mut c_void) -> usize;
    }

    struct ClipboardGuard;
    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseClipboard();
            }
        }
    }

    pub fn count(_: Option<&CStr>) -> Result<i64, String> {
        Ok(i64::from(unsafe { GetClipboardSequenceNumber() }))
    }

    pub fn read(_: Option<&CStr>) -> Result<(i64, Option<ClipboardUpdate>), ReadError> {
        unsafe {
            let before = i64::from(GetClipboardSequenceNumber());
            if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 {
                return Ok((before, None));
            }
            if OpenClipboard(0) == 0 {
                return Err(ReadError::Changed);
            }
            let _guard = ClipboardGuard;
            let handle = GetClipboardData(CF_UNICODETEXT);
            if handle.is_null() {
                return Ok((i64::from(GetClipboardSequenceNumber()), None));
            }
            let max_bytes = GlobalSize(handle);
            if max_bytes < 2 {
                return Ok((i64::from(GetClipboardSequenceNumber()), None));
            }
            let ptr = GlobalLock(handle) as *const u16;
            if ptr.is_null() {
                return Err(ReadError::Changed);
            }
            let max_u16 = max_bytes / 2;
            let slice = std::slice::from_raw_parts(ptr, max_u16);
            let len = slice.iter().position(|&c| c == 0).unwrap_or(max_u16);
            let text = String::from_utf16_lossy(&slice[..len]);
            let _ = GlobalUnlock(handle);
            let after = i64::from(GetClipboardSequenceNumber());
            if after != before {
                return Err(ReadError::Changed);
            }
            if text.is_empty() {
                return Ok((after, None));
            }
            if text.len() > MAX_TEXT {
                return Err(ReadError::Failed(
                    "local clipboard exceeds text size limit".into(),
                ));
            }
            Ok((
                after,
                Some(ClipboardUpdate {
                    mime_type: "text/plain".into(),
                    data: text.into_bytes(),
                }),
            ))
        }
    }

    pub fn write(_: Option<&CStr>, update: &ClipboardUpdate) -> Result<i64, String> {
        if update.mime_type != "text/plain" {
            return count(None);
        }
        let raw = std::str::from_utf8(&update.data)
            .map_err(|_| "clipboard text is not valid UTF-8".to_string())?;
        let trimmed = raw.trim_end_matches('\0');
        let utf16: Vec<u16> = trimmed.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = utf16.len() * 2;
        unsafe {
            if OpenClipboard(0) == 0 {
                return Err("cannot open Windows clipboard".into());
            }
            let _guard = ClipboardGuard;
            if EmptyClipboard() == 0 {
                return Err("cannot clear Windows clipboard".into());
            }
            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len);
            if hmem.is_null() {
                return Err("GlobalAlloc failed for clipboard".into());
            }
            let dst = GlobalLock(hmem) as *mut u16;
            if dst.is_null() {
                let _ = GlobalFree(hmem);
                return Err("GlobalLock failed for clipboard".into());
            }
            std::ptr::copy_nonoverlapping(utf16.as_ptr(), dst, utf16.len());
            let _ = GlobalUnlock(hmem);
            if SetClipboardData(CF_UNICODETEXT, hmem).is_null() {
                let _ = GlobalFree(hmem);
                return Err("SetClipboardData failed".into());
            }
            Ok(i64::from(GetClipboardSequenceNumber()))
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
mod native {
    use super::ClipboardUpdate;
    use std::ffi::CStr;
    #[allow(dead_code)]
    pub enum ReadError { Changed, Failed(String) }
    pub fn count(_: Option<&CStr>) -> Result<i64, String> { Err("clipboard sync is currently supported only on macOS and Windows".into()) }
    pub fn read(_: Option<&CStr>) -> Result<(i64, Option<ClipboardUpdate>), ReadError> { Err(ReadError::Failed("clipboard unavailable".into())) }
    pub fn write(_: Option<&CStr>, _: &ClipboardUpdate) -> Result<i64, String> { Err("clipboard unavailable".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_fixture() -> ClipboardUpdate {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&[255, 0, 0, 255, 0, 255, 0, 128]).unwrap();
        }
        ClipboardUpdate { mime_type: "image/png".into(), data: bytes }
    }

    #[test]
    fn validates_text_png_limits_and_redacts_debug() {
        let text = ClipboardUpdate { mime_type: "text/plain".into(), data: "private text 中文\0".as_bytes().to_vec() };
        assert!(text.validate().is_ok());
        assert!(!format!("{text:?}").contains("private text"));
        assert!(ClipboardUpdate { mime_type: "text/plain".into(), data: vec![0xff] }.validate().is_err());
        assert!(ClipboardUpdate { mime_type: "text/plain".into(), data: vec![b'a'; MAX_TEXT + 1] }.validate().is_err());
        assert!(ClipboardUpdate { mime_type: "text/html".into(), data: b"<b>html</b>".to_vec() }.validate().is_err());
        let image = png_fixture();
        assert!(image.validate().is_ok());
        let mut truncated = image.clone();
        truncated.data.truncate(truncated.data.len() - 8);
        assert!(truncated.validate().is_err());
        let mut corrupt = image;
        corrupt.data[20] ^= 0xff;
        assert!(corrupt.validate().is_err());
        assert!(ClipboardUpdate { mime_type: "image/png".into(), data: vec![0; MAX_PNG + 1] }.validate().is_err());
    }

    #[tokio::test]
    async fn legacy_hello_is_compatible_and_invalid_clipboard_is_rejected_on_wire() {
        let hello: crate::Hello = serde_json::from_str(r#"{"version":1,"host_name":"legacy","screen_width":2,"screen_height":1}"#).unwrap();
        assert!(hello.capabilities.is_empty());
        assert!(serde_json::to_value(&hello).unwrap().get("capabilities").is_none());
        let message = crate::Message::ClipboardUpdate(ClipboardUpdate { mime_type:"text/plain".into(),data:vec![0xff] });
        assert!(crate::encode(&message).is_err());
        let payload = serde_json::to_vec(&message).unwrap();
        let mut frame = (payload.len() as u32).to_be_bytes().to_vec();
        frame.extend(payload);
        assert!(matches!(crate::read_frame(&mut Cursor::new(frame)).await, Err(crate::CoreError::InvalidClipboard(_))));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn native_named_pasteboards_sync_text_png_baseline_and_suppress_echo() {
        struct Named(std::ffi::CString);
        impl Named {
            fn new(suffix: &str) -> Self {
                Self(std::ffi::CString::new(format!("org.remotecraft.tests.{}.{}.{suffix}", std::process::id(),
                    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos())).unwrap())
            }
        }
        impl Drop for Named { fn drop(&mut self) { native::release(&self.0); } }
        let a = Named::new("a");
        let b = Named::new("b");
        // Exercise the host polling topology on a worker OS thread as well.
        let worker_name = b.0.clone();
        std::thread::spawn(move || {
            let text = ClipboardUpdate { mime_type:"text/plain".into(),data:b"worker pasteboard".to_vec() };
            native::write(Some(&worker_name), &text).unwrap();
            assert_eq!(native::read(Some(&worker_name)).ok().unwrap().1, Some(text));
        }).join().unwrap();
        let old = ClipboardUpdate { mime_type:"text/plain".into(), data:b"pre-existing private clipboard".to_vec() };
        native::write(Some(&a.0), &old).unwrap();
        let mut left = ClipboardSync::open(Some(a.0.clone())).unwrap();
        let mut right = ClipboardSync::open(Some(b.0.clone())).unwrap();
        assert!(left.poll().unwrap().is_none(), "connection must not upload historical clipboard");
        for update in [ClipboardUpdate { mime_type:"text/plain".into(),data:"复制 Copy 🖥\0".as_bytes().to_vec() }, png_fixture()] {
            native::write(Some(&a.0), &update).unwrap();
            assert_eq!(left.poll().unwrap(), Some(update.clone()));
            right.apply(&update).unwrap();
            assert!(right.poll().unwrap().is_none(), "remote write must not echo");
            assert_eq!(native::read(Some(&b.0)).ok().unwrap().1, Some(update.clone()));
            native::write(Some(&a.0), &update).unwrap();
            assert!(left.poll().unwrap().is_none(), "same content copied twice should not echo");
        }
        let reverse = ClipboardUpdate { mime_type:"text/plain".into(),data:b"reverse direction".to_vec() };
        native::write(Some(&b.0), &reverse).unwrap();
        let update = right.poll().unwrap().unwrap();
        left.apply(&update).unwrap();
        assert_eq!(native::read(Some(&a.0)).ok().unwrap().1, Some(reverse));
        native::write(Some(&a.0), &old).unwrap();
        left.rebaseline().unwrap();
        assert!(left.poll().unwrap().is_none(), "focus regain must not upload background clipboard");
        let invalid = ClipboardUpdate { mime_type:"text/plain".into(),data:vec![0xff] };
        assert!(left.apply(&invalid).is_err());
        assert_eq!(native::read(Some(&a.0)).ok().unwrap().1, Some(old), "invalid update must preserve pasteboard");
        // Only UUID-like named pasteboards were touched; generalPasteboard is never read or written.
    }
}
