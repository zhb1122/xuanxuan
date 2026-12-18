//! Linux screen capture — runtime X11 (`XGetImage`) + `xdg-desktop-portal`
//! `org.freedesktop.portal.ScreenCast` (`OpenPipeWireRemote`) + PipeWire 0.3 stream reader.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

/// PipeWire `enum spa_video_format` constants (`<spa/param/video/raw.h>`).
pub const SPA_VIDEO_FORMAT_RGBX: u32 = 7;
pub const SPA_VIDEO_FORMAT_BGRX: u32 = 8;
pub const SPA_VIDEO_FORMAT_XRGB: u32 = 9;
pub const SPA_VIDEO_FORMAT_XBGR: u32 = 10;
pub const SPA_VIDEO_FORMAT_RGBA: u32 = 11;
pub const SPA_VIDEO_FORMAT_BGRA: u32 = 12;
pub const SPA_VIDEO_FORMAT_ARGB: u32 = 13;
pub const SPA_VIDEO_FORMAT_ABGR: u32 = 14;

/// PipeWire `<spa/param/format.h>` media type & subtype constants.
pub const SPA_MEDIA_TYPE_VIDEO: u32 = 2;
pub const SPA_MEDIA_SUBTYPE_RAW: u32 = 1;

/// PipeWire `<spa/pod/pod.h>` `enum spa_choice_type` constants.
pub const SPA_CHOICE_NONE: u32 = 0;
pub const SPA_CHOICE_RANGE: u32 = 1;
pub const SPA_CHOICE_STEP: u32 = 2;
pub const SPA_CHOICE_ENUM: u32 = 3;

/// PipeWire `<pipewire/stream.h>` `enum pw_stream_flags` bitmask constants.
pub const PW_STREAM_FLAG_AUTOCONNECT: u32 = 1 << 0;
pub const PW_STREAM_FLAG_INACTIVE: u32 = 1 << 1;
pub const PW_STREAM_FLAG_MAP_BUFFERS: u32 = 1 << 2;
pub const PW_STREAM_CONNECT_FLAGS: u32 =
    PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS;

/// Parsed raw video geometry & format from a PipeWire `SPA_TYPE_OBJECT_Format` POD.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpaVideoRawFormat {
    pub spa_format: u32,
    pub pixel_format: LinuxPixelFormat,
    pub width: u32,
    pub height: u32,
}

/// Map a PipeWire `spa_video_format` identifier to `LinuxPixelFormat`.
pub fn spa_video_format_to_pixel_format(spa_fmt: u32) -> Option<LinuxPixelFormat> {
    match spa_fmt {
        SPA_VIDEO_FORMAT_BGRX | SPA_VIDEO_FORMAT_BGRA => Some(LinuxPixelFormat::Bgrx),
        SPA_VIDEO_FORMAT_RGBX | SPA_VIDEO_FORMAT_RGBA => Some(LinuxPixelFormat::Rgba),
        SPA_VIDEO_FORMAT_XRGB | SPA_VIDEO_FORMAT_ARGB => Some(LinuxPixelFormat::Xrgb),
        SPA_VIDEO_FORMAT_XBGR | SPA_VIDEO_FORMAT_ABGR => Some(LinuxPixelFormat::Xbgr),
        _ => None,
    }
}

/// Build an 8-byte aligned PipeWire `SPA_TYPE_OBJECT_Format` (`mediaType=video(2)`,
/// `mediaSubtype=raw(1)`, `format=CHOICE_Enum(...)`, `size=CHOICE_Range(...)`,
/// `framerate=CHOICE_Range(...)`) POD buffer.
pub fn build_spa_video_format_pod() -> Vec<u8> {
    const SPA_TYPE_ID: u32 = 3;
    const SPA_TYPE_RECTANGLE: u32 = 10;
    const SPA_TYPE_FRACTION: u32 = 11;
    const SPA_TYPE_OBJECT: u32 = 15;
    const SPA_TYPE_CHOICE: u32 = 19;
    const SPA_TYPE_OBJECT_FORMAT: u32 = 0x40003;
    const SPA_PARAM_ENUM_FORMAT: u32 = 3;
    const SPA_FORMAT_MEDIA_TYPE: u32 = 1;
    const SPA_FORMAT_MEDIA_SUBTYPE: u32 = 2;
    const SPA_FORMAT_VIDEO_FORMAT: u32 = 0x20001;
    const SPA_FORMAT_VIDEO_SIZE: u32 = 0x20003;
    const SPA_FORMAT_VIDEO_FRAMERATE: u32 = 0x20004;

    let mut pod = Vec::with_capacity(256);
    // Reserve 8-byte outer `spa_pod` header (size filled at end, type = SPA_TYPE_Object)
    pod.extend_from_slice(&0u32.to_ne_bytes());
    pod.extend_from_slice(&SPA_TYPE_OBJECT.to_ne_bytes());
    // `spa_pod_object_body`: type = SPA_TYPE_OBJECT_Format, id = SPA_PARAM_EnumFormat
    pod.extend_from_slice(&SPA_TYPE_OBJECT_FORMAT.to_ne_bytes());
    pod.extend_from_slice(&SPA_PARAM_ENUM_FORMAT.to_ne_bytes());

    // Prop 1: mediaType = Id(SPA_MEDIA_TYPE_video = 2)
    pod.extend_from_slice(&SPA_FORMAT_MEDIA_TYPE.to_ne_bytes());
    pod.extend_from_slice(&0u32.to_ne_bytes());
    pod.extend_from_slice(&4u32.to_ne_bytes());
    pod.extend_from_slice(&SPA_TYPE_ID.to_ne_bytes());
    pod.extend_from_slice(&SPA_MEDIA_TYPE_VIDEO.to_ne_bytes());
    pod.extend_from_slice(&0u32.to_ne_bytes());

    // Prop 2: mediaSubtype = Id(SPA_MEDIA_SUBTYPE_raw = 1)
    pod.extend_from_slice(&SPA_FORMAT_MEDIA_SUBTYPE.to_ne_bytes());
    pod.extend_from_slice(&0u32.to_ne_bytes());
    pod.extend_from_slice(&4u32.to_ne_bytes());
    pod.extend_from_slice(&SPA_TYPE_ID.to_ne_bytes());
    pod.extend_from_slice(&SPA_MEDIA_SUBTYPE_RAW.to_ne_bytes());
    pod.extend_from_slice(&0u32.to_ne_bytes());

    // Prop 3: format = Choice(SPA_CHOICE_Enum = 3, Id: default=BGRx + 8 32-bit RGB/BGR formats)
    // Choice body: choice_type(4) + flags(4) + child_size(4) + child_type(4) + 9 * u32(36) = 52 bytes
    pod.extend_from_slice(&SPA_FORMAT_VIDEO_FORMAT.to_ne_bytes());
    pod.extend_from_slice(&0u32.to_ne_bytes());
    pod.extend_from_slice(&52u32.to_ne_bytes());
    pod.extend_from_slice(&SPA_TYPE_CHOICE.to_ne_bytes());
    pod.extend_from_slice(&SPA_CHOICE_ENUM.to_ne_bytes());
    pod.extend_from_slice(&0u32.to_ne_bytes());
    pod.extend_from_slice(&4u32.to_ne_bytes());
    pod.extend_from_slice(&SPA_TYPE_ID.to_ne_bytes());
    for fmt in [
        SPA_VIDEO_FORMAT_BGRX,
        SPA_VIDEO_FORMAT_BGRX,
        SPA_VIDEO_FORMAT_BGRA,
        SPA_VIDEO_FORMAT_RGBX,
        SPA_VIDEO_FORMAT_RGBA,
        SPA_VIDEO_FORMAT_XRGB,
        SPA_VIDEO_FORMAT_ARGB,
        SPA_VIDEO_FORMAT_XBGR,
        SPA_VIDEO_FORMAT_ABGR,
    ] {
        pod.extend_from_slice(&fmt.to_ne_bytes());
    }
    // 4-byte padding so choice pod (8 + 52 = 60) aligns to 8-byte boundary (64)
    pod.extend_from_slice(&0u32.to_ne_bytes());

    // Prop 4: size = Choice(SPA_CHOICE_Range = 1, Rectangle: default=1920x1080, min=1x1, max=16384x16384)
    // Choice body: 16 + 3 * 8(24) = 40 bytes (8 + 40 = 48, 8-byte aligned)
    pod.extend_from_slice(&SPA_FORMAT_VIDEO_SIZE.to_ne_bytes());
    pod.extend_from_slice(&0u32.to_ne_bytes());
    pod.extend_from_slice(&40u32.to_ne_bytes());
    pod.extend_from_slice(&SPA_TYPE_CHOICE.to_ne_bytes());
    pod.extend_from_slice(&SPA_CHOICE_RANGE.to_ne_bytes());
    pod.extend_from_slice(&0u32.to_ne_bytes());
    pod.extend_from_slice(&8u32.to_ne_bytes());
    pod.extend_from_slice(&SPA_TYPE_RECTANGLE.to_ne_bytes());
    for (w, h) in [(1920u32, 1080u32), (1, 1), (16_384, 16_384)] {
        pod.extend_from_slice(&w.to_ne_bytes());
        pod.extend_from_slice(&h.to_ne_bytes());
    }

    // Prop 5: framerate = Choice(SPA_CHOICE_Range = 1, Fraction: default=30/1, min=0/1, max=240/1)
    pod.extend_from_slice(&SPA_FORMAT_VIDEO_FRAMERATE.to_ne_bytes());
    pod.extend_from_slice(&0u32.to_ne_bytes());
    pod.extend_from_slice(&40u32.to_ne_bytes());
    pod.extend_from_slice(&SPA_TYPE_CHOICE.to_ne_bytes());
    pod.extend_from_slice(&SPA_CHOICE_RANGE.to_ne_bytes());
    pod.extend_from_slice(&0u32.to_ne_bytes());
    pod.extend_from_slice(&8u32.to_ne_bytes());
    pod.extend_from_slice(&SPA_TYPE_FRACTION.to_ne_bytes());
    for (num, den) in [(30u32, 1u32), (0, 1), (240, 1)] {
        pod.extend_from_slice(&num.to_ne_bytes());
        pod.extend_from_slice(&den.to_ne_bytes());
    }

    let body_size = (pod.len() - 8) as u32;
    pod[0..4].copy_from_slice(&body_size.to_ne_bytes());
    pod
}

/// Parse negotiated `(spa_video_format, width, height)` from a PipeWire `SPA_TYPE_Object` Format POD.
pub fn parse_spa_video_info_raw(pod: &[u8]) -> Result<SpaVideoRawFormat, String> {
    const SPA_TYPE_ID: u32 = 3;
    const SPA_TYPE_RECTANGLE: u32 = 10;
    const SPA_TYPE_OBJECT: u32 = 15;
    const SPA_TYPE_CHOICE: u32 = 19;
    const SPA_TYPE_OBJECT_FORMAT: u32 = 0x40003;
    const SPA_FORMAT_VIDEO_FORMAT: u32 = 0x20001;
    const SPA_FORMAT_VIDEO_SIZE: u32 = 0x20003;

    if pod.len() < 16 {
        return Err("SPA format POD shorter than 16-byte object header".into());
    }
    let read_u32 = |off: usize| -> Result<u32, String> {
        let bytes = pod
            .get(off..off + 4)
            .ok_or_else(|| "SPA POD truncated".to_string())?;
        Ok(u32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    };
    let body_len = read_u32(0)? as usize;
    let pod_type = read_u32(4)?;
    if pod_type != SPA_TYPE_OBJECT {
        return Err(format!("expected SPA_TYPE_Object (15), got {pod_type}"));
    }
    let total_end = 8usize
        .checked_add(body_len)
        .filter(|&e| e <= pod.len())
        .ok_or_else(|| "SPA object body exceeds buffer".to_string())?;
    let obj_type = read_u32(8)?;
    if obj_type != SPA_TYPE_OBJECT_FORMAT {
        return Err(format!("expected SPA_TYPE_OBJECT_Format, got 0x{obj_type:x}"));
    }

    let mut cursor = 16usize;
    let mut found_fmt: Option<u32> = None;
    let mut found_size: Option<(u32, u32)> = None;

    while cursor + 16 <= total_end {
        let key = read_u32(cursor)?;
        let val_size = read_u32(cursor + 8)? as usize;
        let val_type = read_u32(cursor + 12)?;
        let val_off = cursor + 16;
        let _val_end = val_off
            .checked_add(val_size)
            .filter(|&e| e <= total_end)
            .ok_or_else(|| "SPA property value exceeds object bounds".to_string())?;

        if key == SPA_FORMAT_VIDEO_FORMAT {
            if val_type == SPA_TYPE_ID && val_size >= 4 {
                found_fmt = Some(read_u32(val_off)?);
            } else if val_type == SPA_TYPE_CHOICE && val_size >= 20 {
                let child_type = read_u32(val_off + 12)?;
                if child_type == SPA_TYPE_ID {
                    found_fmt = Some(read_u32(val_off + 16)?);
                }
            }
        } else if key == SPA_FORMAT_VIDEO_SIZE {
            if val_type == SPA_TYPE_RECTANGLE && val_size >= 8 {
                found_size = Some((read_u32(val_off)?, read_u32(val_off + 4)?));
            } else if val_type == SPA_TYPE_CHOICE && val_size >= 24 {
                let choice_type = read_u32(val_off)?;
                let child_type = read_u32(val_off + 12)?;
                if choice_type == SPA_CHOICE_NONE && child_type == SPA_TYPE_RECTANGLE {
                    found_size = Some((read_u32(val_off + 16)?, read_u32(val_off + 20)?));
                }
            }
        }

        let padded = (val_size + 7) & !7;
        cursor = val_off
            .checked_add(padded)
            .ok_or_else(|| "SPA cursor overflow".to_string())?;
    }

    let spa_format = found_fmt.ok_or_else(|| "SPA format missing VIDEO_format".to_string())?;
    let pixel_format = spa_video_format_to_pixel_format(spa_format)
        .ok_or_else(|| format!("unsupported PipeWire spa_video_format={spa_format}"))?;
    let (width, height) = found_size.ok_or_else(|| "SPA format missing VIDEO_size".to_string())?;
    if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
        return Err(format!("invalid PipeWire video dimensions {width}x{height}"));
    }
    Ok(SpaVideoRawFormat {
        spa_format,
        pixel_format,
        width,
        height,
    })
}

/// Pixel channel order of 32-bit X11 `ZPixmap` / PipeWire `SPA_VIDEO_FORMAT_*` buffers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxPixelFormat {
    /// `B, G, R, X/A` byte order (little-endian X11 24/32-bit TrueColor & PipeWire `BGRx=8`/`BGRA=12`).
    Bgrx,
    /// `R, G, B, X/A` byte order (PipeWire `RGBx=7`/`RGBA=11` or red-first visual masks).
    Rgba,
    /// `X/A, R, G, B` byte order (PipeWire `xRGB=9`/`ARGB=13`).
    Xrgb,
    /// `X/A, B, G, R` byte order (PipeWire `xBGR=10`/`ABGR=14`).
    Xbgr,
}

/// Unpack a strided 32-bit X11 or PipeWire frame into tightly packed 24-bit `R, G, B`,
/// scaling proportionally when `(dst_w, dst_h)` differs from `(src_w, src_h)`.
pub fn unpack_x11_or_pipewire_stride_to_rgb(
    src: &[u8],
    stride: usize,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    format: LinuxPixelFormat,
) -> Result<Vec<u8>, String> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return Err("capture dimensions must be non-zero".into());
    }
    if src_w > 16_384 || src_h > 16_384 || dst_w > 16_384 || dst_h > 16_384 {
        return Err("capture dimensions exceed 16384x16384 safety limit".into());
    }
    let min_row = (src_w as usize)
        .checked_mul(4)
        .ok_or_else(|| "source row byte length overflow".to_string())?;
    if stride < min_row {
        return Err(format!(
            "stride ({stride}) smaller than minimum 4-byte pixel row ({min_row})"
        ));
    }
    let required = (src_h as usize - 1)
        .checked_mul(stride)
        .and_then(|p| p.checked_add(min_row))
        .ok_or_else(|| "source buffer length overflow".to_string())?;
    if src.len() < required {
        return Err(format!(
            "frame buffer truncated: got {} bytes, need at least {required}",
            src.len()
        ));
    }

    let out_len = (dst_w as usize)
        .checked_mul(dst_h as usize)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| "destination RGB buffer overflow".to_string())?;
    let mut rgb = Vec::with_capacity(out_len);

    if src_w == dst_w && src_h == dst_h {
        for y in 0..src_h as usize {
            let row = &src[y * stride..y * stride + min_row];
            match format {
                LinuxPixelFormat::Bgrx => {
                    for px in row.chunks_exact(4) {
                        rgb.extend_from_slice(&[px[2], px[1], px[0]]);
                    }
                }
                LinuxPixelFormat::Rgba => {
                    for px in row.chunks_exact(4) {
                        rgb.extend_from_slice(&[px[0], px[1], px[2]]);
                    }
                }
                LinuxPixelFormat::Xrgb => {
                    for px in row.chunks_exact(4) {
                        rgb.extend_from_slice(&[px[1], px[2], px[3]]);
                    }
                }
                LinuxPixelFormat::Xbgr => {
                    for px in row.chunks_exact(4) {
                        rgb.extend_from_slice(&[px[3], px[2], px[1]]);
                    }
                }
            }
        }
    } else {
        for ty in 0..dst_h as usize {
            let sy = ((ty as u64 * src_h as u64) / dst_h as u64) as usize;
            let row_off = sy * stride;
            for tx in 0..dst_w as usize {
                let sx = ((tx as u64 * src_w as u64) / dst_w as u64) as usize;
                let off = row_off + sx * 4;
                match format {
                    LinuxPixelFormat::Bgrx => {
                        rgb.extend_from_slice(&[src[off + 2], src[off + 1], src[off]]);
                    }
                    LinuxPixelFormat::Rgba => {
                        rgb.extend_from_slice(&[src[off], src[off + 1], src[off + 2]]);
                    }
                    LinuxPixelFormat::Xrgb => {
                        rgb.extend_from_slice(&[src[off + 1], src[off + 2], src[off + 3]]);
                    }
                    LinuxPixelFormat::Xbgr => {
                        rgb.extend_from_slice(&[src[off + 3], src[off + 2], src[off + 1]]);
                    }
                }
            }
        }
    }

    Ok(rgb)
}

/// Validate a PipeWire node ID returned by `xdg-desktop-portal` `streams` (`0` and `PW_ID_ANY` are invalid).
pub fn validate_pipewire_stream_node(node_id: u32) -> Result<u32, String> {
    if node_id == 0 || node_id == u32::MAX {
        Err(format!("invalid PipeWire stream node_id=0x{node_id:x}"))
    } else {
        Ok(node_id)
    }
}

#[cfg(any(target_os = "linux", all(test, unix)))]
pub mod portal_lifecycle {
    use parking_lot::Mutex;
    use std::future::{poll_fn, Future};
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, OnceLock};
    use zbus::export::futures_core::Stream;
    use zbus::zvariant::OwnedObjectPath;
    use zbus::{Connection, MatchRule, MessageStream};

    const SESSION_IFACE: &str = "org.freedesktop.portal.Session";

    /// Long-lived, continuously-scheduled background Tokio runtime dedicated to Wayland
    /// `xdg-desktop-portal` `zbus` connections, `Session::Closed` revocation signal watchers,
    /// and asynchronous `RemoteDesktop` input dispatch.
    ///
    /// `zbus` 4.x spawns its internal D-Bus socket reader/writer tasks onto the Tokio runtime
    /// active when `Connection` is built; keeping this multi-thread worker runtime alive for
    /// the lifetime of the host process guarantees shared `zbus::Connection` handles remain
    /// continuously polled across capture negotiation, idle input periods, stream reopen, and
    /// session revocation.
    pub fn wayland_portal_runtime() -> Result<&'static tokio::runtime::Runtime, String> {
        static RT: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();
        RT.get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .thread_name("ddremote-wayland-portal")
                .build()
                .map_err(|e| format!("tokio Wayland portal runtime: {e}"))
        })
        .as_ref()
        .map_err(Clone::clone)
    }

    /// Execute `fut` on the persistent `wayland_portal_runtime()` and wait for its result without
    /// creating or dropping a temporary runtime (and without nested `block_on` panics when invoked
    /// from an outer Tokio worker thread).
    pub fn run_on_wayland_portal_runtime<F, T>(fut: F) -> Result<T, String>
    where
        F: Future<Output = Result<T, String>> + Send + 'static,
        T: Send + 'static,
    {
        let rt = wayland_portal_runtime()?;
        let (tx, rx) = std::sync::mpsc::sync_channel::<Result<T, String>>(1);
        rt.spawn(async move {
            let _ = tx.send(fut.await);
        });
        let recv_wait = || {
            rx.recv()
                .map_err(|_| "Wayland portal runtime task cancelled unexpectedly".to_string())?
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread {
                return tokio::task::block_in_place(recv_wait);
            }
        }
        recv_wait()
    }

    /// Unified authorized Wayland portal session shared between `capture_linux` and `input_linux`
    /// so `NotifyPointerMotionAbsolute` uses the exact PipeWire `stream_id` + `logical_size`
    /// authorized alongside `OpenPipeWireRemote`, and both sides react immediately when the
    /// compositor/user revokes the session (`org.freedesktop.portal.Session::Closed`).
    pub struct SharedWaylandRemoteDesktop {
        pub session_epoch: u64,
        pub conn: Connection,
        pub session_path: OwnedObjectPath,
        pub stream_id: Option<u32>,
        pub logical_size: Option<(u32, u32)>,
        pub granted_devices: u32,
        pub has_remote_desktop: bool,
        revoked: AtomicBool,
        revoked_tx: tokio::sync::watch::Sender<bool>,
    }

    #[derive(Debug, PartialEq, Eq)]
    pub enum PortalPollOutcome<T> {
        Command(T),
        Revoked,
        ChannelClosed,
    }

    static NEXT_PORTAL_SESSION_EPOCH: AtomicU64 = AtomicU64::new(1);

    fn shared_wayland_slot() -> &'static Mutex<Option<Arc<SharedWaylandRemoteDesktop>>> {
        static SLOT: OnceLock<Mutex<Option<Arc<SharedWaylandRemoteDesktop>>>> = OnceLock::new();
        SLOT.get_or_init(|| Mutex::new(None))
    }

    impl SharedWaylandRemoteDesktop {
        pub fn is_revoked(&self) -> bool {
            self.revoked.load(Ordering::Acquire)
        }

        pub fn subscribe_revoked(&self) -> tokio::sync::watch::Receiver<bool> {
            self.revoked_tx.subscribe()
        }

        /// Mark this portal session as revoked/closed, evict it from the global slot if still
        /// current, and notify all `watch::Receiver<bool>` subscribers (level-triggered, zero
        /// lost-wakeup window even if revocation races between iterations or before first poll).
        pub fn mark_revoked(&self) {
            self.revoked.store(true, Ordering::Release);
            {
                let mut slot = shared_wayland_slot().lock();
                if slot
                    .as_ref()
                    .is_some_and(|cur| cur.session_epoch == self.session_epoch)
                {
                    *slot = None;
                }
            }
            let _ = self.revoked_tx.send(true);
        }
    }

    /// Production revocation-aware command wait loop shared by `PortalRemoteDesktop` (`input_linux`)
    /// and the `b08_wayland_portal_runtime` integration test.
    pub async fn next_portal_cmd_unless_revoked<T>(
        shared: &SharedWaylandRemoteDesktop,
        revoked_rx: &mut tokio::sync::watch::Receiver<bool>,
        cmd_rx: &mut tokio::sync::mpsc::Receiver<T>,
    ) -> PortalPollOutcome<T> {
        if shared.is_revoked() || *revoked_rx.borrow() {
            return PortalPollOutcome::Revoked;
        }
        let selected = tokio::select! {
            biased;
            _ = revoked_rx.wait_for(|&is_rev| is_rev) => PortalPollOutcome::Revoked,
            maybe_cmd = cmd_rx.recv() => match maybe_cmd {
                Some(cmd) => PortalPollOutcome::Command(cmd),
                None => PortalPollOutcome::ChannelClosed,
            },
        };
        if matches!(selected, PortalPollOutcome::Command(_))
            && (shared.is_revoked() || *revoked_rx.borrow())
        {
            return PortalPollOutcome::Revoked;
        }
        selected
    }

    pub fn shared_wayland_remote_desktop() -> Option<Arc<SharedWaylandRemoteDesktop>> {
        let mut slot = shared_wayland_slot().lock();
        if let Some(ref cur) = *slot {
            if !cur.is_revoked() {
                return Some(cur.clone());
            }
            *slot = None;
        }
        None
    }

    /// Register a newly negotiated Wayland portal session in the global slot and attach an
    /// asynchronous `org.freedesktop.portal.Session::Closed` + D-Bus disconnect watcher on
    /// `wayland_portal_runtime()`.
    pub fn register_shared_wayland_remote_desktop(
        conn: Connection,
        session_path: OwnedObjectPath,
        stream_id: Option<u32>,
        logical_size: Option<(u32, u32)>,
        granted_devices: u32,
        has_remote_desktop: bool,
    ) -> Arc<SharedWaylandRemoteDesktop> {
        let epoch = NEXT_PORTAL_SESSION_EPOCH.fetch_add(1, Ordering::Relaxed);
        let (revoked_tx, _revoked_rx) = tokio::sync::watch::channel(false);
        let shared = Arc::new(SharedWaylandRemoteDesktop {
            session_epoch: epoch,
            conn: conn.clone(),
            session_path: session_path.clone(),
            stream_id,
            logical_size,
            granted_devices,
            has_remote_desktop,
            revoked: AtomicBool::new(false),
            revoked_tx,
        });
        {
            let mut slot = shared_wayland_slot().lock();
            if let Some(prev) = slot.replace(shared.clone()) {
                prev.revoked.store(true, Ordering::Release);
                let _ = prev.revoked_tx.send(true);
            }
        }
        // Subscribe `MessageStream::from(&conn)` synchronously BEFORE spawning onto the runtime
        // so no `Session::Closed` signal arriving immediately after registration can be missed
        // before the spawned watcher task's first poll.
        let mut raw_stream = MessageStream::from(&conn);
        if let Ok(rt) = wayland_portal_runtime() {
            let watch_shared = shared.clone();
            rt.spawn(async move {
                let rule = MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .interface(SESSION_IFACE)
                    .and_then(|b| b.member("Closed"))
                    .and_then(|b| b.path(session_path.as_str()))
                    .map(|b| b.build());
                if conn.is_bus() {
                    if let Ok(closed_rule) = rule {
                        if let Ok(mut stream) =
                            MessageStream::for_match_rule(closed_rule, &conn, Some(4)).await
                        {
                            let _ = poll_fn(|cx| Pin::new(&mut stream).poll_next(cx)).await;
                            watch_shared.mark_revoked();
                            return;
                        }
                    }
                }
                while let Some(item) = poll_fn(|cx| Pin::new(&mut raw_stream).poll_next(cx)).await
                {
                    match item {
                        Ok(msg) => {
                            let hdr = msg.header();
                            let is_closed = msg.message_type() == zbus::message::Type::Signal
                                && hdr.interface().is_some_and(|i| i.as_str() == SESSION_IFACE)
                                && hdr.member().is_some_and(|m| m.as_str() == "Closed")
                                && hdr
                                    .path()
                                    .is_some_and(|p| p.as_str() == session_path.as_str());
                            if is_closed {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                }
                watch_shared.mark_revoked();
            });
        }
        shared
    }
}

#[cfg(target_os = "linux")]
mod imp {
    pub use super::portal_lifecycle::{
        next_portal_cmd_unless_revoked, register_shared_wayland_remote_desktop,
        run_on_wayland_portal_runtime, shared_wayland_remote_desktop, wayland_portal_runtime,
        PortalPollOutcome, SharedWaylandRemoteDesktop,
    };
    use super::{
        build_spa_video_format_pod, parse_spa_video_info_raw, unpack_x11_or_pipewire_stride_to_rgb,
        validate_pipewire_stream_node, LinuxPixelFormat, SpaVideoRawFormat,
    };
    use parking_lot::Mutex;
    use remotecraft_core::DisplayInfo;
    use std::collections::HashMap;
    use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
    use std::future::poll_fn;
    use std::os::fd::IntoRawFd;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use zbus::export::futures_core::Stream;
    use zbus::zvariant::{ObjectPath, OwnedFd, OwnedObjectPath, OwnedValue, Value};
    use zbus::{Connection, MatchRule, MessageStream};

    const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
    const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
    const SCREENCAST_IFACE: &str = "org.freedesktop.portal.ScreenCast";
    const REMOTEDESKTOP_IFACE: &str = "org.freedesktop.portal.RemoteDesktop";
    const REQUEST_IFACE: &str = "org.freedesktop.portal.Request";
    const Z_PIXMAP: c_int = 2;
    const ALL_PLANES: c_ulong = !0;

    static PORTAL_TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

    fn next_portal_token(prefix: &str) -> String {
        let seq = PORTAL_TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
        format!("rc_{prefix}_{}_{seq}", std::process::id())
    }

    fn sender_token(conn: &Connection) -> Result<String, String> {
        let unique = conn
            .unique_name()
            .ok_or_else(|| "DBus connection has no unique_name".to_string())?;
        Ok(unique.as_str().trim_start_matches(':').replace('.', "_"))
    }

    async fn wait_portal_response(
        stream: &mut MessageStream,
        step: &str,
    ) -> Result<HashMap<String, OwnedValue>, String> {
        let deadline = tokio::time::Duration::from_secs(30);
        tokio::time::timeout(deadline, async {
            loop {
                let Some(msg_res) = poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await else {
                    return Err(format!("portal {step}: DBus stream closed before Response"));
                };
                let msg = msg_res.map_err(|e| format!("portal {step} DBus signal error: {e}"))?;
                let body = msg.body();
                let (code, results): (u32, HashMap<String, OwnedValue>) = body
                    .deserialize()
                    .map_err(|e| format!("portal {step} Response decode failed: {e}"))?;
                return match code {
                    0 => Ok(results),
                    1 => Err(format!("portal {step} cancelled by desktop user")),
                    other => Err(format!("portal {step} rejected by desktop portal (code={other})")),
                };
            }
        })
        .await
        .map_err(|_| format!("portal {step} timed out waiting for user/compositor authorization"))?
    }

    pub struct PortalScreenCastGrant {
        pub node_id: u32,
        pub pw_remote_fd: c_int,
        pub initial_size: Option<(u32, u32)>,
        _conn: Connection,
        _session_path: OwnedObjectPath,
    }

    fn extract_portal_stream_logical_size(props: &mut HashMap<String, OwnedValue>) -> Option<(u32, u32)> {
        props
            .remove("logical_size")
            .or_else(|| props.remove("size"))
            .and_then(|ov| {
                <(i32, i32)>::try_from(Value::from(ov))
                    .ok()
                    .filter(|&(w, h)| w > 0 && h > 0)
                    .map(|(w, h)| (w as u32, h as u32))
            })
    }

    /// Perform coordinated `xdg-desktop-portal` `RemoteDesktop + ScreenCast` negotiation on a
    /// single `org.freedesktop.portal.Session` (`CreateSession -> SelectDevices -> SelectSources
    /// -> Start -> OpenPipeWireRemote`) so capture and rootless absolute pointer input share the
    /// exact authorized PipeWire `node_id` and compositor `logical_size`. Falls back to standalone
    /// `ScreenCast` only when the portal backend does not implement `RemoteDesktop`.
    pub async fn portal_screencast_start() -> Result<PortalScreenCastGrant, String> {
        if let Some(existing) = shared_wayland_remote_desktop() {
            if let Some(raw_id) = existing.stream_id {
                if let Ok(node_id) = validate_pipewire_stream_node(raw_id) {
                    let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
                    let reopen_res = tokio::time::timeout(
                        Duration::from_secs(5),
                        existing.conn.call_method(
                            Some(PORTAL_DEST),
                            PORTAL_PATH,
                            Some(SCREENCAST_IFACE),
                            "OpenPipeWireRemote",
                            &(&existing.session_path, empty_opts),
                        ),
                    )
                    .await;
                    match reopen_res {
                        Ok(Ok(fd_reply)) => {
                            if let Ok(owned_fd) = fd_reply.body().deserialize::<OwnedFd>() {
                                let std_fd: std::os::fd::OwnedFd = owned_fd.into();
                                return Ok(PortalScreenCastGrant {
                                    node_id,
                                    pw_remote_fd: std_fd.into_raw_fd(),
                                    initial_size: existing.logical_size,
                                    _conn: existing.conn.clone(),
                                    _session_path: existing.session_path.clone(),
                                });
                            }
                            existing.mark_revoked();
                        }
                        Ok(Err(_)) | Err(_) => {
                            // Existing portal session was closed/revoked or stopped responding;
                            // evict it so a fresh session is negotiated cleanly below.
                            existing.mark_revoked();
                        }
                    }
                } else {
                    existing.mark_revoked();
                }
            }
        }

        let conn = Connection::session()
            .await
            .map_err(|e| format!("DBus session connection failed: {e}"))?;
        let sender = sender_token(&conn)?;

        let mut use_remote_desktop = true;
        let create_token = next_portal_token("create");
        let session_token = next_portal_token("session");
        let create_req_path =
            format!("/org/freedesktop/portal/desktop/request/{sender}/{create_token}");
        let create_rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(REQUEST_IFACE)
            .map_err(|e| e.to_string())?
            .member("Response")
            .map_err(|e| e.to_string())?
            .path(create_req_path.as_str())
            .map_err(|e| e.to_string())?
            .build();
        let mut create_stream = MessageStream::for_match_rule(create_rule, &conn, Some(4))
            .await
            .map_err(|e| format!("portal CreateSession match rule: {e}"))?;

        let mut create_opts: HashMap<&str, Value<'_>> = HashMap::new();
        create_opts.insert("handle_token", Value::from(create_token.as_str()));
        create_opts.insert("session_handle_token", Value::from(session_token.as_str()));
        if conn
            .call_method(
                Some(PORTAL_DEST),
                PORTAL_PATH,
                Some(REMOTEDESKTOP_IFACE),
                "CreateSession",
                &(create_opts,),
            )
            .await
            .is_err()
        {
            use_remote_desktop = false;
            let mut sc_create_opts: HashMap<&str, Value<'_>> = HashMap::new();
            sc_create_opts.insert("handle_token", Value::from(create_token.as_str()));
            sc_create_opts.insert("session_handle_token", Value::from(session_token.as_str()));
            conn.call_method(
                Some(PORTAL_DEST),
                PORTAL_PATH,
                Some(SCREENCAST_IFACE),
                "CreateSession",
                &(sc_create_opts,),
            )
            .await
            .map_err(|e| format!("portal CreateSession call failed: {e}"))?;
        }

        let create_results = wait_portal_response(&mut create_stream, "CreateSession").await?;
        let session_handle_str: String = if let Some(val) = create_results.get("session_handle") {
            if let Ok(s) = <&str>::try_from(val) {
                s.to_owned()
            } else if let Ok(p) = <&ObjectPath<'_>>::try_from(val) {
                p.as_str().to_owned()
            } else {
                format!("/org/freedesktop/portal/desktop/session/{sender}/{session_token}")
            }
        } else {
            format!("/org/freedesktop/portal/desktop/session/{sender}/{session_token}")
        };
        let session_path = OwnedObjectPath::try_from(session_handle_str)
            .map_err(|e| format!("invalid portal session_handle path: {e}"))?;

        if use_remote_desktop {
            let dev_token = next_portal_token("seldev");
            let dev_req_path =
                format!("/org/freedesktop/portal/desktop/request/{sender}/{dev_token}");
            let dev_rule = MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .interface(REQUEST_IFACE)
                .map_err(|e| e.to_string())?
                .member("Response")
                .map_err(|e| e.to_string())?
                .path(dev_req_path.as_str())
                .map_err(|e| e.to_string())?
                .build();
            let mut dev_stream = MessageStream::for_match_rule(dev_rule, &conn, Some(4))
                .await
                .map_err(|e| format!("portal SelectDevices match rule: {e}"))?;
            let mut dev_opts: HashMap<&str, Value<'_>> = HashMap::new();
            dev_opts.insert("handle_token", Value::from(dev_token.as_str()));
            dev_opts.insert("types", Value::from(3u32)); // 1 KEYBOARD | 2 POINTER
            conn.call_method(
                Some(PORTAL_DEST),
                PORTAL_PATH,
                Some(REMOTEDESKTOP_IFACE),
                "SelectDevices",
                &(&session_path, dev_opts),
            )
            .await
            .map_err(|e| format!("portal RemoteDesktop.SelectDevices call failed: {e}"))?;
            let _ = wait_portal_response(&mut dev_stream, "SelectDevices").await?;
        }

        // 2. ScreenCast.SelectSources (types=1 MONITOR, cursor_mode=2 EMBEDDED) on the SAME session
        let select_token = next_portal_token("select");
        let select_req_path =
            format!("/org/freedesktop/portal/desktop/request/{sender}/{select_token}");
        let select_rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(REQUEST_IFACE)
            .map_err(|e| e.to_string())?
            .member("Response")
            .map_err(|e| e.to_string())?
            .path(select_req_path.as_str())
            .map_err(|e| e.to_string())?
            .build();
        let mut select_stream = MessageStream::for_match_rule(select_rule, &conn, Some(4))
            .await
            .map_err(|e| format!("portal SelectSources match rule: {e}"))?;

        let mut select_opts: HashMap<&str, Value<'_>> = HashMap::new();
        select_opts.insert("handle_token", Value::from(select_token.as_str()));
        select_opts.insert("types", Value::from(1u32));
        select_opts.insert("multiple", Value::from(false));
        select_opts.insert("cursor_mode", Value::from(2u32));
        conn.call_method(
            Some(PORTAL_DEST),
            PORTAL_PATH,
            Some(SCREENCAST_IFACE),
            "SelectSources",
            &(&session_path, select_opts),
        )
        .await
        .map_err(|e| format!("portal SelectSources call failed: {e}"))?;
        let _ = wait_portal_response(&mut select_stream, "SelectSources").await?;

        // 3. Start (must be called on `RemoteDesktop` when session was created via `RemoteDesktop`)
        let start_token = next_portal_token("start");
        let start_req_path =
            format!("/org/freedesktop/portal/desktop/request/{sender}/{start_token}");
        let start_rule = MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface(REQUEST_IFACE)
            .map_err(|e| e.to_string())?
            .member("Response")
            .map_err(|e| e.to_string())?
            .path(start_req_path.as_str())
            .map_err(|e| e.to_string())?
            .build();
        let mut start_stream = MessageStream::for_match_rule(start_rule, &conn, Some(4))
            .await
            .map_err(|e| format!("portal Start match rule: {e}"))?;

        let mut start_opts: HashMap<&str, Value<'_>> = HashMap::new();
        start_opts.insert("handle_token", Value::from(start_token.as_str()));
        let start_iface = if use_remote_desktop {
            REMOTEDESKTOP_IFACE
        } else {
            SCREENCAST_IFACE
        };
        conn.call_method(
            Some(PORTAL_DEST),
            PORTAL_PATH,
            Some(start_iface),
            "Start",
            &(&session_path, "", start_opts),
        )
        .await
        .map_err(|e| format!("portal Start call failed: {e}"))?;

        let mut start_results = wait_portal_response(&mut start_stream, "Start").await?;
        let granted_devices = if use_remote_desktop {
            start_results
                .remove("devices")
                .and_then(|ov| u32::try_from(Value::from(ov)).ok())
                .unwrap_or(0)
        } else {
            0
        };
        let streams_val = start_results
            .remove("streams")
            .ok_or_else(|| "portal Start response missing `streams`".to_string())?;
        let streams: Vec<(u32, HashMap<String, OwnedValue>)> = streams_val
            .try_into()
            .map_err(|e| format!("portal Start `streams` decode failed: {e}"))?;
        let (raw_node_id, mut props) = streams
            .into_iter()
            .next()
            .ok_or_else(|| "portal Start returned zero PipeWire streams".to_string())?;
        let node_id = validate_pipewire_stream_node(raw_node_id)?;
        let initial_size = extract_portal_stream_logical_size(&mut props);

        // 4. OpenPipeWireRemote -> authorized PipeWire socket fd for this ScreenCast session
        let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
        let fd_reply = conn
            .call_method(
                Some(PORTAL_DEST),
                PORTAL_PATH,
                Some(SCREENCAST_IFACE),
                "OpenPipeWireRemote",
                &(&session_path, empty_opts),
            )
            .await
            .map_err(|e| format!("portal OpenPipeWireRemote call failed: {e}"))?;
        let owned_fd: OwnedFd = fd_reply
            .body()
            .deserialize()
            .map_err(|e| format!("portal OpenPipeWireRemote fd decode failed: {e}"))?;
        let std_fd: std::os::fd::OwnedFd = owned_fd.into();

        register_shared_wayland_remote_desktop(
            conn.clone(),
            session_path.clone(),
            Some(node_id),
            initial_size,
            granted_devices,
            use_remote_desktop,
        );

        Ok(PortalScreenCastGrant {
            node_id,
            pw_remote_fd: std_fd.into_raw_fd(),
            initial_size,
            _conn: conn,
            _session_path: session_path,
        })
    }

    fn negotiate_wayland_portal_blocking() -> Result<PortalScreenCastGrant, String> {
        run_on_wayland_portal_runtime(portal_screencast_start())
    }

    #[repr(C)]
    struct SpaHook {
        link_next: *mut c_void,
        link_prev: *mut c_void,
        cb_funcs: *const c_void,
        cb_data: *mut c_void,
        removed: Option<unsafe extern "C" fn(*mut c_void)>,
        priv_data: *mut c_void,
    }

    #[repr(C)]
    struct SpaChunk {
        offset: u32,
        size: u32,
        stride: i32,
        flags: i32,
    }

    #[repr(C)]
    struct SpaData {
        type_: u32,
        flags: u32,
        fd: i64,
        mapoffset: u32,
        maxsize: u32,
        data: *mut c_void,
        chunk: *mut SpaChunk,
    }

    #[repr(C)]
    struct SpaBuffer {
        n_metas: u32,
        n_datas: u32,
        metas: *mut c_void,
        datas: *mut SpaData,
    }

    #[repr(C)]
    struct PwBuffer {
        buffer: *mut SpaBuffer,
        user_data: *mut c_void,
        size: u64,
        requested: u64,
        time: u64,
    }

    #[repr(C)]
    struct PwStreamEvents {
        version: u32,
        destroy: Option<unsafe extern "C" fn(*mut c_void)>,
        state_changed: Option<unsafe extern "C" fn(*mut c_void, c_int, c_int, *const c_char)>,
        control_info: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
        io_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *mut c_void, u32)>,
        param_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *const u8)>,
        add_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
        remove_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
        process: Option<unsafe extern "C" fn(*mut c_void)>,
        drained: Option<unsafe extern "C" fn(*mut c_void)>,
        command: Option<unsafe extern "C" fn(*mut c_void, *const c_void)>,
        trigger_done: Option<unsafe extern "C" fn(*mut c_void)>,
    }

    struct PwFrameShared {
        format: Option<SpaVideoRawFormat>,
        latest_rgb: Option<Vec<u8>>,
        dst_w: u32,
        dst_h: u32,
        stream_error: Option<String>,
    }

    struct PwCallbackCtx {
        stream: *mut c_void,
        fn_dequeue: unsafe extern "C" fn(*mut c_void) -> *mut PwBuffer,
        fn_queue: unsafe extern "C" fn(*mut c_void, *mut PwBuffer) -> c_int,
        shared: Arc<Mutex<PwFrameShared>>,
    }

    unsafe extern "C" fn on_pw_state_changed(
        data: *mut c_void,
        _old: c_int,
        state: c_int,
        error: *const c_char,
    ) {
        if data.is_null() || state != -1 {
            return;
        }
        let ctx = &*(data as *const PwCallbackCtx);
        let msg = if !error.is_null() {
            std::ffi::CStr::from_ptr(error).to_string_lossy().into_owned()
        } else {
            "PipeWire stream entered error state".to_string()
        };
        ctx.shared.lock().stream_error = Some(msg);
    }

    unsafe extern "C" fn on_pw_param_changed(data: *mut c_void, id: u32, param: *const u8) {
        const SPA_PARAM_FORMAT: u32 = 4;
        if data.is_null() || param.is_null() || id != SPA_PARAM_FORMAT {
            return;
        }
        let ctx = &*(data as *const PwCallbackCtx);
        let body_len = u32::from_ne_bytes([*param, *param.add(1), *param.add(2), *param.add(3)]) as usize;
        if body_len > 65_536 {
            return;
        }
        let pod_slice = std::slice::from_raw_parts(param, 8 + body_len);
        if let Ok(parsed) = parse_spa_video_info_raw(pod_slice) {
            ctx.shared.lock().format = Some(parsed);
        }
    }

    unsafe extern "C" fn on_pw_process(data: *mut c_void) {
        if data.is_null() {
            return;
        }
        let ctx = &*(data as *const PwCallbackCtx);
        if ctx.stream.is_null() {
            return;
        }
        let pw_buf = (ctx.fn_dequeue)(ctx.stream);
        if pw_buf.is_null() {
            return;
        }
        let spa_buf = (*pw_buf).buffer;
        if !spa_buf.is_null() && (*spa_buf).n_datas >= 1 && !(*spa_buf).datas.is_null() {
            let d0 = &*(*spa_buf).datas;
            if !d0.chunk.is_null() {
                let chunk = &*d0.chunk;
                let off = chunk.offset as usize;
                let sz = chunk.size as usize;
                let max_sz = d0.maxsize as usize;
                if sz > 0 && off.saturating_add(sz) <= max_sz {
                    let mut temp_mmap: *mut c_void = std::ptr::null_mut();
                    let base_ptr: *const u8 = if !d0.data.is_null() {
                        d0.data as *const u8
                    } else if d0.fd >= 0 && max_sz > 0 {
                        let mapped = libc::mmap(
                            std::ptr::null_mut(),
                            max_sz,
                            libc::PROT_READ,
                            libc::MAP_SHARED,
                            d0.fd as c_int,
                            d0.mapoffset as libc::off_t,
                        );
                        if mapped != libc::MAP_FAILED && !mapped.is_null() {
                            temp_mmap = mapped;
                            mapped as *const u8
                        } else {
                            std::ptr::null()
                        }
                    } else {
                        std::ptr::null()
                    };

                    if !base_ptr.is_null() {
                        let guard = ctx.shared.lock();
                        let fmt_opt = guard.format;
                        let dst_w = guard.dst_w;
                        let dst_h = guard.dst_h;
                        drop(guard);
                        if let Some(fmt) = fmt_opt {
                            let stride = if chunk.stride > 0 {
                                chunk.stride as usize
                            } else {
                                (fmt.width as usize) * 4
                            };
                            let slice = std::slice::from_raw_parts(base_ptr.add(off), sz);
                            let tw = if dst_w > 0 { dst_w } else { fmt.width };
                            let th = if dst_h > 0 { dst_h } else { fmt.height };
                            if let Ok(rgb) = unpack_x11_or_pipewire_stride_to_rgb(
                                slice,
                                stride,
                                fmt.width,
                                fmt.height,
                                tw,
                                th,
                                fmt.pixel_format,
                            ) {
                                ctx.shared.lock().latest_rgb = Some(rgb);
                            }
                        }
                    }
                    if !temp_mmap.is_null() {
                        let _ = libc::munmap(temp_mmap, max_sz);
                    }
                }
            }
        }
        let _ = (ctx.fn_queue)(ctx.stream, pw_buf);
    }

    struct PipeWireSession {
        _grant: PortalScreenCastGrant,
        lib_handle: *mut c_void,
        thread_loop: *mut c_void,
        context: *mut c_void,
        core: *mut c_void,
        stream: *mut c_void,
        _hook: Box<SpaHook>,
        _events: Box<PwStreamEvents>,
        _cb_ctx: Box<PwCallbackCtx>,
        shared: Arc<Mutex<PwFrameShared>>,
        fn_loop_stop: unsafe extern "C" fn(*mut c_void),
        fn_loop_lock: unsafe extern "C" fn(*mut c_void),
        fn_loop_unlock: unsafe extern "C" fn(*mut c_void),
        fn_loop_destroy: unsafe extern "C" fn(*mut c_void),
        fn_stream_destroy: unsafe extern "C" fn(*mut c_void),
        fn_core_disconnect: unsafe extern "C" fn(*mut c_void) -> c_int,
        fn_context_destroy: unsafe extern "C" fn(*mut c_void),
    }

    unsafe impl Send for PipeWireSession {}

    impl PipeWireSession {
        fn open(grant: PortalScreenCastGrant, dst_w: u32, dst_h: u32) -> Result<Self, String> {
            unsafe {
                let lib = libc::dlopen(
                    b"libpipewire-0.3.so.0\0".as_ptr().cast(),
                    libc::RTLD_LAZY | libc::RTLD_LOCAL,
                );
                if lib.is_null() {
                    let _ = libc::close(grant.pw_remote_fd);
                    return Err(format!(
                        "Wayland ScreenCast portal negotiated PipeWire node_id={}, but libpipewire-0.3.so.0 is not installed",
                        grant.node_id
                    ));
                }

                macro_rules! pwsym {
                    ($name:literal, $ty:ty) => {{
                        let ptr = libc::dlsym(lib, concat!($name, "\0").as_ptr().cast());
                        if ptr.is_null() {
                            let _ = libc::close(grant.pw_remote_fd);
                            libc::dlclose(lib);
                            return Err(concat!("missing PipeWire symbol: ", $name).into());
                        }
                        std::mem::transmute::<*mut c_void, $ty>(ptr)
                    }};
                }

                let fn_init = pwsym!("pw_init", unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char));
                let fn_loop_new = pwsym!(
                    "pw_thread_loop_new",
                    unsafe extern "C" fn(*const c_char, *const c_void) -> *mut c_void
                );
                let fn_loop_get = pwsym!(
                    "pw_thread_loop_get_loop",
                    unsafe extern "C" fn(*mut c_void) -> *mut c_void
                );
                let fn_loop_start =
                    pwsym!("pw_thread_loop_start", unsafe extern "C" fn(*mut c_void) -> c_int);
                let fn_loop_stop =
                    pwsym!("pw_thread_loop_stop", unsafe extern "C" fn(*mut c_void));
                let fn_loop_lock =
                    pwsym!("pw_thread_loop_lock", unsafe extern "C" fn(*mut c_void));
                let fn_loop_unlock =
                    pwsym!("pw_thread_loop_unlock", unsafe extern "C" fn(*mut c_void));
                let fn_loop_destroy =
                    pwsym!("pw_thread_loop_destroy", unsafe extern "C" fn(*mut c_void));
                let fn_ctx_new = pwsym!(
                    "pw_context_new",
                    unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void
                );
                let fn_ctx_destroy =
                    pwsym!("pw_context_destroy", unsafe extern "C" fn(*mut c_void));
                let fn_ctx_connect_fd = pwsym!(
                    "pw_context_connect_fd",
                    unsafe extern "C" fn(*mut c_void, c_int, *mut c_void, usize) -> *mut c_void
                );
                let fn_core_disconnect =
                    pwsym!("pw_core_disconnect", unsafe extern "C" fn(*mut c_void) -> c_int);
                let fn_stream_new = pwsym!(
                    "pw_stream_new",
                    unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void) -> *mut c_void
                );
                let fn_stream_destroy =
                    pwsym!("pw_stream_destroy", unsafe extern "C" fn(*mut c_void));
                let fn_stream_add_listener = pwsym!(
                    "pw_stream_add_listener",
                    unsafe extern "C" fn(
                        *mut c_void,
                        *mut SpaHook,
                        *const PwStreamEvents,
                        *mut c_void,
                    )
                );
                let fn_stream_connect = pwsym!(
                    "pw_stream_connect",
                    unsafe extern "C" fn(
                        *mut c_void,
                        c_int,
                        u32,
                        u32,
                        *mut *const u8,
                        u32,
                    ) -> c_int
                );
                let fn_dequeue = pwsym!(
                    "pw_stream_dequeue_buffer",
                    unsafe extern "C" fn(*mut c_void) -> *mut PwBuffer
                );
                let fn_queue = pwsym!(
                    "pw_stream_queue_buffer",
                    unsafe extern "C" fn(*mut c_void, *mut PwBuffer) -> c_int
                );

                fn_init(std::ptr::null_mut(), std::ptr::null_mut());
                let tloop = fn_loop_new(b"ddremote-pw\0".as_ptr().cast(), std::ptr::null());
                if tloop.is_null() {
                    let _ = libc::close(grant.pw_remote_fd);
                    libc::dlclose(lib);
                    return Err("pw_thread_loop_new returned null".into());
                }
                let main_loop = fn_loop_get(tloop);
                let context = fn_ctx_new(main_loop, std::ptr::null_mut(), 0);
                if context.is_null() {
                    let _ = libc::close(grant.pw_remote_fd);
                    fn_loop_destroy(tloop);
                    libc::dlclose(lib);
                    return Err("pw_context_new returned null".into());
                }
                let core = fn_ctx_connect_fd(context, grant.pw_remote_fd, std::ptr::null_mut(), 0);
                if core.is_null() {
                    fn_ctx_destroy(context);
                    fn_loop_destroy(tloop);
                    libc::dlclose(lib);
                    return Err("pw_context_connect_fd failed".into());
                }
                let stream = fn_stream_new(
                    core,
                    b"XuanXuan ScreenCast\0".as_ptr().cast(),
                    std::ptr::null_mut(),
                );
                if stream.is_null() {
                    let _ = fn_core_disconnect(core);
                    fn_ctx_destroy(context);
                    fn_loop_destroy(tloop);
                    libc::dlclose(lib);
                    return Err("pw_stream_new returned null".into());
                }

                let init_fmt = grant.initial_size.map(|(w, h)| SpaVideoRawFormat {
                    spa_format: super::SPA_VIDEO_FORMAT_BGRX,
                    pixel_format: LinuxPixelFormat::Bgrx,
                    width: w,
                    height: h,
                });
                let shared = Arc::new(Mutex::new(PwFrameShared {
                    format: init_fmt,
                    latest_rgb: None,
                    dst_w,
                    dst_h,
                    stream_error: None,
                }));
                let mut cb_ctx = Box::new(PwCallbackCtx {
                    stream,
                    fn_dequeue,
                    fn_queue,
                    shared: shared.clone(),
                });
                let mut hook = Box::new(SpaHook {
                    link_next: std::ptr::null_mut(),
                    link_prev: std::ptr::null_mut(),
                    cb_funcs: std::ptr::null(),
                    cb_data: std::ptr::null_mut(),
                    removed: None,
                    priv_data: std::ptr::null_mut(),
                });
                let events = Box::new(PwStreamEvents {
                    version: 2,
                    destroy: None,
                    state_changed: Some(on_pw_state_changed),
                    control_info: None,
                    io_changed: None,
                    param_changed: Some(on_pw_param_changed),
                    add_buffer: None,
                    remove_buffer: None,
                    process: Some(on_pw_process),
                    drained: None,
                    command: None,
                    trigger_done: None,
                });

                fn_stream_add_listener(
                    stream,
                    &mut *hook,
                    &*events,
                    (&mut *cb_ctx as *mut PwCallbackCtx).cast(),
                );

                let pod = build_spa_video_format_pod();
                let mut params: [*const u8; 1] = [pod.as_ptr()];
                // PW_DIRECTION_INPUT = 0;
                // PW_STREAM_FLAG_AUTOCONNECT(1 << 0) | PW_STREAM_FLAG_MAP_BUFFERS(1 << 2) = 5
                let rc = fn_stream_connect(
                    stream,
                    0,
                    grant.node_id,
                    super::PW_STREAM_CONNECT_FLAGS,
                    params.as_mut_ptr(),
                    1,
                );
                if rc < 0 {
                    fn_stream_destroy(stream);
                    let _ = fn_core_disconnect(core);
                    fn_ctx_destroy(context);
                    fn_loop_destroy(tloop);
                    libc::dlclose(lib);
                    return Err(format!("pw_stream_connect failed (rc={rc})"));
                }

                if fn_loop_start(tloop) < 0 {
                    fn_stream_destroy(stream);
                    let _ = fn_core_disconnect(core);
                    fn_ctx_destroy(context);
                    fn_loop_destroy(tloop);
                    libc::dlclose(lib);
                    return Err("pw_thread_loop_start failed".into());
                }

                Ok(Self {
                    _grant: grant,
                    lib_handle: lib,
                    thread_loop: tloop,
                    context,
                    core,
                    stream,
                    _hook: hook,
                    _events: events,
                    _cb_ctx: cb_ctx,
                    shared,
                    fn_loop_stop,
                    fn_loop_lock,
                    fn_loop_unlock,
                    fn_loop_destroy,
                    fn_stream_destroy,
                    fn_core_disconnect,
                    fn_context_destroy: fn_ctx_destroy,
                })
            }
        }

        fn capture_rgb(&self) -> Result<Vec<u8>, String> {
            let deadline = Instant::now() + Duration::from_millis(1200);
            loop {
                {
                    let guard = self.shared.lock();
                    if let Some(ref err) = guard.stream_error {
                        return Err(format!("PipeWire stream error: {err}"));
                    }
                    if let Some(ref rgb) = guard.latest_rgb {
                        return Ok(rgb.clone());
                    }
                }
                if Instant::now() >= deadline {
                    return Err("timed out waiting for Wayland PipeWire video frame".into());
                }
                std::thread::sleep(Duration::from_millis(4));
            }
        }
    }

    impl Drop for PipeWireSession {
        fn drop(&mut self) {
            unsafe {
                (self.fn_loop_stop)(self.thread_loop);
                (self.fn_loop_lock)(self.thread_loop);
                if !self.stream.is_null() {
                    (self.fn_stream_destroy)(self.stream);
                }
                if !self.core.is_null() {
                    let _ = (self.fn_core_disconnect)(self.core);
                }
                if !self.context.is_null() {
                    (self.fn_context_destroy)(self.context);
                }
                (self.fn_loop_unlock)(self.thread_loop);
                (self.fn_loop_destroy)(self.thread_loop);
                if !self.lib_handle.is_null() {
                    libc::dlclose(self.lib_handle);
                }
            }
        }
    }

    #[repr(C)]
    struct XImageFuncs {
        create_image: *const c_void,
        destroy_image: Option<unsafe extern "C" fn(*mut XImage) -> c_int>,
        get_pixel: *const c_void,
        put_pixel: *const c_void,
        sub_image: *const c_void,
        add_pixel: *const c_void,
    }

    #[repr(C)]
    struct XImage {
        width: c_int,
        height: c_int,
        xoffset: c_int,
        format: c_int,
        data: *mut c_char,
        byte_order: c_int,
        bitmap_unit: c_int,
        bitmap_bit_order: c_int,
        bitmap_pad: c_int,
        depth: c_int,
        bytes_per_line: c_int,
        bits_per_pixel: c_int,
        red_mask: c_ulong,
        green_mask: c_ulong,
        blue_mask: c_ulong,
        obdata: *mut c_char,
        f: XImageFuncs,
    }

    struct X11Session {
        lib_handle: *mut c_void,
        display: *mut c_void,
        root: c_ulong,
        src_width: u32,
        src_height: u32,
        fn_close_display: unsafe extern "C" fn(*mut c_void) -> c_int,
        fn_get_image: unsafe extern "C" fn(
            *mut c_void,
            c_ulong,
            c_int,
            c_int,
            c_uint,
            c_uint,
            c_ulong,
            c_int,
        ) -> *mut XImage,
        fn_destroy_image: Option<unsafe extern "C" fn(*mut XImage) -> c_int>,
    }

    unsafe impl Send for X11Session {}

    impl X11Session {
        fn open() -> Result<Self, String> {
            unsafe {
                let lib = libc::dlopen(
                    b"libX11.so.6\0".as_ptr().cast(),
                    libc::RTLD_LAZY | libc::RTLD_LOCAL,
                );
                if lib.is_null() {
                    return Err("libX11.so.6 unavailable via dlopen".into());
                }

                macro_rules! sym {
                    ($name:literal, $ty:ty) => {{
                        let ptr = libc::dlsym(lib, concat!($name, "\0").as_ptr().cast());
                        if ptr.is_null() {
                            libc::dlclose(lib);
                            return Err(concat!("missing X11 symbol: ", $name).into());
                        }
                        std::mem::transmute::<*mut c_void, $ty>(ptr)
                    }};
                }

                let fn_open_display =
                    sym!("XOpenDisplay", unsafe extern "C" fn(*const c_char) -> *mut c_void);
                let fn_close_display =
                    sym!("XCloseDisplay", unsafe extern "C" fn(*mut c_void) -> c_int);
                let fn_default_screen =
                    sym!("XDefaultScreen", unsafe extern "C" fn(*mut c_void) -> c_int);
                let fn_root_window = sym!(
                    "XRootWindow",
                    unsafe extern "C" fn(*mut c_void, c_int) -> c_ulong
                );
                let fn_display_width = sym!(
                    "XDisplayWidth",
                    unsafe extern "C" fn(*mut c_void, c_int) -> c_int
                );
                let fn_display_height = sym!(
                    "XDisplayHeight",
                    unsafe extern "C" fn(*mut c_void, c_int) -> c_int
                );
                let fn_get_image = sym!(
                    "XGetImage",
                    unsafe extern "C" fn(
                        *mut c_void,
                        c_ulong,
                        c_int,
                        c_int,
                        c_uint,
                        c_uint,
                        c_ulong,
                        c_int,
                    ) -> *mut XImage
                );
                let destroy_ptr = libc::dlsym(lib, b"XDestroyImage\0".as_ptr().cast());
                let fn_destroy_image = if destroy_ptr.is_null() {
                    None
                } else {
                    Some(std::mem::transmute::<
                        *mut c_void,
                        unsafe extern "C" fn(*mut XImage) -> c_int,
                    >(destroy_ptr))
                };

                let display = fn_open_display(std::ptr::null());
                if display.is_null() {
                    libc::dlclose(lib);
                    return Err("XOpenDisplay(NULL) failed — DISPLAY may not be set".into());
                }

                let screen = fn_default_screen(display);
                let w = fn_display_width(display, screen);
                let h = fn_display_height(display, screen);
                if w <= 0 || h <= 0 {
                    fn_close_display(display);
                    libc::dlclose(lib);
                    return Err(format!("X11 reported invalid root geometry: {w}x{h}"));
                }
                let root = fn_root_window(display, screen);

                Ok(Self {
                    lib_handle: lib,
                    display,
                    root,
                    src_width: w as u32,
                    src_height: h as u32,
                    fn_close_display,
                    fn_get_image,
                    fn_destroy_image,
                })
            }
        }

        fn capture_rgb(&self, dst_w: u32, dst_h: u32) -> Result<Vec<u8>, String> {
            unsafe {
                let img = (self.fn_get_image)(
                    self.display,
                    self.root,
                    0,
                    0,
                    self.src_width as c_uint,
                    self.src_height as c_uint,
                    ALL_PLANES,
                    Z_PIXMAP,
                );
                if img.is_null() {
                    return Err("XGetImage returned null".into());
                }

                let convert_res = (|| -> Result<Vec<u8>, String> {
                    let bpp = (*img).bits_per_pixel;
                    let stride = (*img).bytes_per_line;
                    let w = (*img).width;
                    let h = (*img).height;
                    if bpp != 32 || stride <= 0 || w <= 0 || h <= 0 || (*img).data.is_null() {
                        return Err(format!(
                            "unsupported XImage layout: {w}x{h} bpp={bpp} stride={stride}"
                        ));
                    }
                    let total = (h as usize - 1)
                        .saturating_mul(stride as usize)
                        .saturating_add(w as usize * 4);
                    let raw = std::slice::from_raw_parts((*img).data as *const u8, total);
                    let fmt = if (*img).red_mask == 0xff {
                        LinuxPixelFormat::Rgba
                    } else {
                        LinuxPixelFormat::Bgrx
                    };
                    unpack_x11_or_pipewire_stride_to_rgb(
                        raw,
                        stride as usize,
                        w as u32,
                        h as u32,
                        if dst_w > 0 { dst_w } else { w as u32 },
                        if dst_h > 0 { dst_h } else { h as u32 },
                        fmt,
                    )
                })();

                if let Some(destroy_fn) = self.fn_destroy_image {
                    destroy_fn(img);
                } else if let Some(destroy_fn) = (*img).f.destroy_image {
                    destroy_fn(img);
                }
                convert_res
            }
        }
    }

    impl Drop for X11Session {
        fn drop(&mut self) {
            unsafe {
                if !self.display.is_null() {
                    (self.fn_close_display)(self.display);
                }
                if !self.lib_handle.is_null() {
                    libc::dlclose(self.lib_handle);
                }
            }
        }
    }

    pub fn main_display_id() -> u32 {
        0
    }

    pub fn screen_size() -> (u32, u32) {
        if let Ok(x11) = X11Session::open() {
            return (x11.src_width, x11.src_height);
        }
        (1920, 1080)
    }

    pub fn enumerate_displays() -> Result<Vec<DisplayInfo>, String> {
        if let Ok(x11) = X11Session::open() {
            return Ok(vec![DisplayInfo {
                id: 0,
                name: "X11 Default Screen 0".into(),
                width: x11.src_width,
                height: x11.src_height,
                x: 0.0,
                y: 0.0,
                logical_width: f64::from(x11.src_width),
                logical_height: f64::from(x11.src_height),
                is_primary: true,
                is_builtin: true,
            }]);
        }
        if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            return Ok(vec![DisplayInfo {
                id: 0,
                name: "Wayland Portal ScreenCast".into(),
                width: 1920,
                height: 1080,
                x: 0.0,
                y: 0.0,
                logical_width: 1920.0,
                logical_height: 1080.0,
                is_primary: true,
                is_builtin: true,
            }]);
        }
        // Headless / `--synthetic` session fallback when neither X11 nor Wayland socket is set.
        Ok(vec![DisplayInfo {
            id: 0,
            name: "Linux Virtual Display 0".into(),
            width: 1920,
            height: 1080,
            x: 0.0,
            y: 0.0,
            logical_width: 1920.0,
            logical_height: 1080.0,
            is_primary: true,
            is_builtin: false,
        }])
    }

    pub enum LinuxCapturer {
        X11 {
            session: X11Session,
            dst_w: u32,
            dst_h: u32,
        },
        WaylandPortal {
            session: Result<PipeWireSession, String>,
        },
    }

    impl LinuxCapturer {
        pub fn new(dst_w: u32, dst_h: u32) -> Result<Self, String> {
            match X11Session::open() {
                Ok(session) => Ok(Self::X11 {
                    session,
                    dst_w,
                    dst_h,
                }),
                Err(x11_err) => {
                    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                        let session = negotiate_wayland_portal_blocking()
                            .and_then(|grant| PipeWireSession::open(grant, dst_w, dst_h));
                        Ok(Self::WaylandPortal { session })
                    } else {
                        Err(format!(
                            "Linux screen capture unavailable (X11: {x11_err}; WAYLAND_DISPLAY not set)"
                        ))
                    }
                }
            }
        }

        pub fn capture_rgb(&mut self) -> Result<Vec<u8>, String> {
            match self {
                Self::X11 {
                    session,
                    dst_w,
                    dst_h,
                } => session.capture_rgb(*dst_w, *dst_h),
                Self::WaylandPortal { session } => match session {
                    Ok(pw) => pw.capture_rgb(),
                    Err(err) => Err(format!("Wayland PipeWire capture failed: {err}")),
                },
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub use imp::{
    enumerate_displays, main_display_id, next_portal_cmd_unless_revoked,
    register_shared_wayland_remote_desktop, run_on_wayland_portal_runtime, screen_size,
    shared_wayland_remote_desktop, wayland_portal_runtime, LinuxCapturer, PortalPollOutcome,
    SharedWaylandRemoteDesktop,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpacks_x11_bgrx_and_pipewire_rgba_with_stride_padding_and_scaling() {
        // 2x2 BGRx with stride=12 (4 bytes row padding)
        let bgrx = [
            11u8, 22, 33, 0,   44, 55, 66, 0,   0xFF, 0xFF, 0xFF, 0xFF,
            77, 88, 99, 255,   10, 20, 30, 255, 0xAA, 0xAA, 0xAA, 0xAA,
        ];
        let rgb_from_bgrx = unpack_x11_or_pipewire_stride_to_rgb(
            &bgrx,
            12,
            2,
            2,
            2,
            2,
            LinuxPixelFormat::Bgrx,
        )
        .unwrap();
        assert_eq!(
            rgb_from_bgrx,
            vec![33, 22, 11, 66, 55, 44, 99, 88, 77, 30, 20, 10]
        );

        // Same bytes interpreted as RGBA
        let rgb_from_rgba = unpack_x11_or_pipewire_stride_to_rgb(
            &bgrx,
            12,
            2,
            2,
            2,
            2,
            LinuxPixelFormat::Rgba,
        )
        .unwrap();
        assert_eq!(
            rgb_from_rgba,
            vec![11, 22, 33, 44, 55, 66, 77, 88, 99, 10, 20, 30]
        );

        // Scaled 2x2 -> 1x1 picks top-left pixel
        let scaled = unpack_x11_or_pipewire_stride_to_rgb(
            &bgrx,
            12,
            2,
            2,
            1,
            1,
            LinuxPixelFormat::Bgrx,
        )
        .unwrap();
        assert_eq!(scaled, vec![33, 22, 11]);

        // Reject invalid stride, zero dims, or truncated slice
        assert!(unpack_x11_or_pipewire_stride_to_rgb(&bgrx, 4, 2, 2, 2, 2, LinuxPixelFormat::Bgrx).is_err());
        assert!(unpack_x11_or_pipewire_stride_to_rgb(&bgrx, 12, 0, 2, 2, 2, LinuxPixelFormat::Bgrx).is_err());
        assert!(unpack_x11_or_pipewire_stride_to_rgb(&bgrx[..19], 12, 2, 2, 2, 2, LinuxPixelFormat::Bgrx).is_err());
    }

    #[test]
    fn builds_and_parses_pipewire_spa_video_format_pod() {
        let mut pod = build_spa_video_format_pod();
        assert_eq!(pod.len() % 8, 0, "SPA POD must be 8-byte aligned");

        // Append a negotiated `SPA_FORMAT_VIDEO_size = Rectangle(1920, 1080)` property
        // (`key=0x20003, flags=0, size=8, type=SPA_TYPE_Rectangle(10), w=1920, h=1080`)
        pod.extend_from_slice(&0x20003u32.to_ne_bytes());
        pod.extend_from_slice(&0u32.to_ne_bytes());
        pod.extend_from_slice(&8u32.to_ne_bytes());
        pod.extend_from_slice(&10u32.to_ne_bytes());
        pod.extend_from_slice(&1920u32.to_ne_bytes());
        pod.extend_from_slice(&1080u32.to_ne_bytes());
        let new_body_len = (pod.len() - 8) as u32;
        pod[0..4].copy_from_slice(&new_body_len.to_ne_bytes());

        let parsed = parse_spa_video_info_raw(&pod).expect("parse SPA format POD");
        assert_eq!(parsed.spa_format, SPA_VIDEO_FORMAT_BGRX);
        assert_eq!(parsed.pixel_format, LinuxPixelFormat::Bgrx);
        assert_eq!((parsed.width, parsed.height), (1920, 1080));
    }

    #[test]
    fn b06_pipewire_abi_known_constants_flags_and_red_channel_order() {
        // 1. `<spa/param/format.h>`: SPA_MEDIA_TYPE_audio=1, SPA_MEDIA_TYPE_video=2
        assert_eq!(SPA_MEDIA_TYPE_VIDEO, 2);
        assert_eq!(SPA_MEDIA_SUBTYPE_RAW, 1);
        assert_eq!(SPA_CHOICE_ENUM, 3);
        let pod = build_spa_video_format_pod();
        let media_type = u32::from_ne_bytes(pod[32..36].try_into().unwrap());
        let media_subtype = u32::from_ne_bytes(pod[56..60].try_into().unwrap());
        assert_eq!(media_type, 2, "SPA_MEDIA_TYPE_video must be 2");
        assert_eq!(media_subtype, 1, "SPA_MEDIA_SUBTYPE_raw must be 1");
        // Unnegotiated EnumFormat POD (Range size only) must not parse as fixed negotiated size
        assert!(parse_spa_video_info_raw(&pod).is_err());

        // 2. `<pipewire/stream.h>`: AUTOCONNECT=1, INACTIVE=2, MAP_BUFFERS=4 -> connect flags = 5
        assert_eq!(PW_STREAM_FLAG_AUTOCONNECT, 1);
        assert_eq!(PW_STREAM_FLAG_INACTIVE, 2);
        assert_eq!(PW_STREAM_FLAG_MAP_BUFFERS, 4);
        assert_eq!(PW_STREAM_CONNECT_FLAGS, 5);
        assert_eq!(PW_STREAM_CONNECT_FLAGS & PW_STREAM_FLAG_INACTIVE, 0);

        // 3. `<spa/param/video/raw.h>`: RGBx=7, BGRx=8, xRGB=9, xBGR=10, RGBA=11, BGRA=12, ARGB=13, ABGR=14
        assert_eq!(SPA_VIDEO_FORMAT_RGBX, 7);
        assert_eq!(SPA_VIDEO_FORMAT_BGRX, 8);
        assert_eq!(SPA_VIDEO_FORMAT_XRGB, 9);
        assert_eq!(SPA_VIDEO_FORMAT_XBGR, 10);
        assert_eq!(SPA_VIDEO_FORMAT_RGBA, 11);
        assert_eq!(SPA_VIDEO_FORMAT_BGRA, 12);
        assert_eq!(SPA_VIDEO_FORMAT_ARGB, 13);
        assert_eq!(SPA_VIDEO_FORMAT_ABGR, 14);

        // Red pixel `[255, 0, 0, 255]` in RGBx(7) & RGBA(11) stays `[255, 0, 0]`
        for fmt_id in [7u32, 11u32] {
            let pf = spa_video_format_to_pixel_format(fmt_id).unwrap();
            let rgb = unpack_x11_or_pipewire_stride_to_rgb(&[255, 0, 0, 255], 4, 1, 1, 1, 1, pf).unwrap();
            assert_eq!(rgb, vec![255, 0, 0], "fmt_id={fmt_id} red pixel mismatch");
        }
        // Red pixel `[0, 0, 255, 255]` in BGRx(8) & BGRA(12) stays `[255, 0, 0]`
        for fmt_id in [8u32, 12u32] {
            let pf = spa_video_format_to_pixel_format(fmt_id).unwrap();
            let rgb = unpack_x11_or_pipewire_stride_to_rgb(&[0, 0, 255, 255], 4, 1, 1, 1, 1, pf).unwrap();
            assert_eq!(rgb, vec![255, 0, 0], "fmt_id={fmt_id} red pixel mismatch");
        }
        // Red pixel `[255, 255, 0, 0]` in xRGB(9) & ARGB(13) stays `[255, 0, 0]`
        for fmt_id in [9u32, 13u32] {
            let pf = spa_video_format_to_pixel_format(fmt_id).unwrap();
            let rgb = unpack_x11_or_pipewire_stride_to_rgb(&[255, 255, 0, 0], 4, 1, 1, 1, 1, pf).unwrap();
            assert_eq!(rgb, vec![255, 0, 0], "fmt_id={fmt_id} red pixel mismatch");
        }
        // Red pixel `[255, 0, 0, 255]` in xBGR(10) & ABGR(14) stays `[255, 0, 0]`
        for fmt_id in [10u32, 14u32] {
            let pf = spa_video_format_to_pixel_format(fmt_id).unwrap();
            let rgb = unpack_x11_or_pipewire_stride_to_rgb(&[255, 0, 0, 255], 4, 1, 1, 1, 1, pf).unwrap();
            assert_eq!(rgb, vec![255, 0, 0], "fmt_id={fmt_id} red pixel mismatch");
        }
    }

    #[cfg(unix)]
    #[test]
    fn b08_wayland_portal_runtime_keeps_shared_zbus_alive_across_capture_idle_input_reopen_and_revocation() {
        use super::portal_lifecycle::{
            next_portal_cmd_unless_revoked, register_shared_wayland_remote_desktop,
            run_on_wayland_portal_runtime, shared_wayland_remote_desktop, wayland_portal_runtime,
            PortalPollOutcome,
        };
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        use zbus::zvariant::{ObjectPath, OwnedObjectPath};

        struct MockPortalDesktop {
            pings: Arc<AtomicU32>,
            reopens: Arc<AtomicU32>,
            abs_moves: Arc<AtomicU32>,
            key_events: Arc<AtomicU32>,
        }

        #[zbus::interface(name = "org.example.MockPortal")]
        impl MockPortalDesktop {
            fn ping(&self) -> u32 {
                self.pings.fetch_add(1, Ordering::SeqCst) + 1
            }

            fn open_pipe_wire_remote(&self, session_path: ObjectPath<'_>) -> u32 {
                assert!(session_path.as_str().starts_with("/org/freedesktop/portal/desktop/session/"));
                self.reopens.fetch_add(1, Ordering::SeqCst) + 77
            }

            fn notify_pointer_motion_absolute(
                &self,
                session_path: ObjectPath<'_>,
                stream: u32,
                x: f64,
                y: f64,
            ) -> bool {
                assert!(session_path.as_str().starts_with("/org/freedesktop/portal/desktop/session/"));
                assert_eq!(stream, 77);
                assert!((x - 960.0).abs() < 1e-3 && (y - 540.0).abs() < 1e-3);
                self.abs_moves.fetch_add(1, Ordering::SeqCst);
                true
            }

            fn notify_keyboard_keycode(
                &self,
                session_path: ObjectPath<'_>,
                keycode: i32,
                state: u32,
            ) -> bool {
                assert!(session_path.as_str().starts_with("/org/freedesktop/portal/desktop/session/"));
                assert_eq!((keycode, state), (30, 1));
                self.key_events.fetch_add(1, Ordering::SeqCst);
                true
            }
        }

        let pings = Arc::new(AtomicU32::new(0));
        let reopens = Arc::new(AtomicU32::new(0));
        let abs_moves = Arc::new(AtomicU32::new(0));
        let key_events = Arc::new(AtomicU32::new(0));

        let (server_sock, client_sock) = std::os::unix::net::UnixStream::pair().unwrap();
        server_sock.set_nonblocking(true).unwrap();
        client_sock.set_nonblocking(true).unwrap();

        let (emit_close_tx, emit_close_rx) = tokio::sync::oneshot::channel::<String>();
        let p_srv = pings.clone();
        let r_srv = reopens.clone();
        let m_srv = abs_moves.clone();
        let k_srv = key_events.clone();

        let server_thread = std::thread::spawn(move || {
            let srv_rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            srv_rt.block_on(async move {
                let sock = tokio::net::UnixStream::from_std(server_sock).unwrap();
                let srv_conn = zbus::connection::Builder::unix_stream(sock)
                    .server(zbus::Guid::generate())
                    .unwrap()
                    .p2p()
                    .serve_at(
                        "/org/freedesktop/portal/desktop",
                        MockPortalDesktop {
                            pings: p_srv,
                            reopens: r_srv,
                            abs_moves: m_srv,
                            key_events: k_srv,
                        },
                    )
                    .unwrap()
                    .build()
                    .await
                    .unwrap();
                if let Ok(sess_path) = emit_close_rx.await {
                    let msg = zbus::message::Message::signal(
                        sess_path.as_str(),
                        "org.freedesktop.portal.Session",
                        "Closed",
                    )
                    .unwrap()
                    .build(&())
                    .unwrap();
                    let _ = srv_conn.send(&msg).await;
                    tokio::time::sleep(Duration::from_millis(80)).await;
                }
            });
        });

        let sess_path_str = "/org/freedesktop/portal/desktop/session/rc_test_1";

        // 1. Capture negotiation runs via `run_on_wayland_portal_runtime` (exact blocking wrapper
        //    used by `negotiate_wayland_portal_blocking`), then returns to caller thread.
        let epoch_1 = run_on_wayland_portal_runtime(async move {
            let sock = tokio::net::UnixStream::from_std(client_sock).map_err(|e| e.to_string())?;
            let conn = zbus::connection::Builder::unix_stream(sock)
                .p2p()
                .build()
                .await
                .map_err(|e| e.to_string())?;
            let reply: u32 = conn
                .call_method(
                    None::<&str>,
                    "/org/freedesktop/portal/desktop",
                    Some("org.example.MockPortal"),
                    "Ping",
                    &(),
                )
                .await
                .map_err(|e| e.to_string())?
                .body()
                .deserialize()
                .map_err(|e| e.to_string())?;
            assert_eq!(reply, 1);
            let session_path =
                OwnedObjectPath::try_from(sess_path_str).map_err(|e| e.to_string())?;
            let shared = register_shared_wayland_remote_desktop(
                conn,
                session_path,
                Some(77),
                Some((1920, 1080)),
                3,
                true,
            );
            Ok(shared.session_epoch)
        })
        .expect("capture negotiation on persistent portal runtime must succeed");

        // 2. Spawn async non-blocking input worker on `wayland_portal_runtime()` using the EXACT
        //    production `next_portal_cmd_unless_revoked` (`watch::Receiver::wait_for` + `mpsc::Receiver`).
        let shared = shared_wayland_remote_desktop().expect("shared session registered");
        assert_eq!(shared.session_epoch, epoch_1);
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::channel::<(f64, f64)>(32);
        let worker_healthy = Arc::new(AtomicBool::new(true));
        let worker_healthy_bg = worker_healthy.clone();
        let shared_for_input = shared.clone();
        let mut revoked_rx = shared_for_input.subscribe_revoked();

        wayland_portal_runtime().unwrap().spawn(async move {
            loop {
                let (lx, ly) = match next_portal_cmd_unless_revoked(
                    &shared_for_input,
                    &mut revoked_rx,
                    &mut cmd_rx,
                )
                .await
                {
                    PortalPollOutcome::Command(pair) => pair,
                    PortalPollOutcome::Revoked | PortalPollOutcome::ChannelClosed => {
                        worker_healthy_bg.store(false, Ordering::Release);
                        break;
                    }
                };
                let ok: Result<bool, String> = shared_for_input
                    .conn
                    .call_method(
                        None::<&str>,
                        "/org/freedesktop/portal/desktop",
                        Some("org.example.MockPortal"),
                        "NotifyPointerMotionAbsolute",
                        &(&shared_for_input.session_path, 77u32, lx, ly),
                    )
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|m| m.body().deserialize().map_err(|e| e.to_string()));
                if ok != Ok(true) {
                    worker_healthy_bg.store(false, Ordering::Release);
                    break;
                }
                let _ = shared_for_input
                    .conn
                    .call_method(
                        None::<&str>,
                        "/org/freedesktop/portal/desktop",
                        Some("org.example.MockPortal"),
                        "NotifyKeyboardKeycode",
                        &(&shared_for_input.session_path, 30i32, 1u32),
                    )
                    .await
                    .unwrap();
            }
        });

        // 3. Even AFTER capture negotiation returned AND while input worker sits idle on
        //    `cmd_rx.recv().await`, reusing `shared.conn` from a completely separate Tokio runtime
        //    (AND reopening screen stream + sending input) succeeds without timeout!
        cmd_tx.try_send((960.0, 540.0)).unwrap();
        let separate_rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let reopen_node: u32 = separate_rt
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(2), async {
                    let ping_res: u32 = shared
                        .conn
                        .call_method(
                            None::<&str>,
                            "/org/freedesktop/portal/desktop",
                            Some("org.example.MockPortal"),
                            "Ping",
                            &(),
                        )
                        .await
                        .unwrap()
                        .body()
                        .deserialize()
                        .unwrap();
                    assert_eq!(ping_res, 2);
                    shared
                        .conn
                        .call_method(
                            None::<&str>,
                            "/org/freedesktop/portal/desktop",
                            Some("org.example.MockPortal"),
                            "OpenPipeWireRemote",
                            &(&shared.session_path,),
                        )
                        .await
                        .unwrap()
                        .body()
                        .deserialize()
                        .unwrap()
                })
                .await
            })
            .expect("shared zbus connection must stay alive and responsive while input worker is idle");
        assert_eq!(reopen_node, 77);

        let wait_input_deadline = Instant::now() + Duration::from_secs(2);
        while (abs_moves.load(Ordering::SeqCst) < 1 || key_events.load(Ordering::SeqCst) < 1)
            && Instant::now() < wait_input_deadline
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(abs_moves.load(Ordering::SeqCst), 1);
        assert_eq!(key_events.load(Ordering::SeqCst), 1);
        assert_eq!(reopens.load(Ordering::SeqCst), 1);

        // 4. Emit `org.freedesktop.portal.Session::Closed` while input worker is completely IDLE:
        //    both `shared_wayland_remote_desktop()` and the idle input worker must clean up immediately!
        emit_close_tx.send(sess_path_str.to_string()).unwrap();
        let revoke_deadline = Instant::now() + Duration::from_secs(2);
        while (!shared.is_revoked() || worker_healthy.load(Ordering::Acquire))
            && Instant::now() < revoke_deadline
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(shared.is_revoked(), "Session::Closed signal must mark shared session revoked");
        assert!(
            shared_wayland_remote_desktop().is_none(),
            "revoked session must be evicted from global shared slot"
        );
        assert!(
            !worker_healthy.load(Ordering::Acquire),
            "idle input worker must wake on revocation without blocking executor"
        );
        server_thread.join().unwrap();

        // 5. Explicitly verify notify-before-wait / between-iterations ordering:
        //    if `mark_revoked()` fires BEFORE `next_portal_cmd_unless_revoked` is polled (or
        //    even before `subscribe_revoked()` is called!), it still returns `Revoked` immediately
        //    with zero lost wakeups.
        let (s2, c2) = std::os::unix::net::UnixStream::pair().unwrap();
        s2.set_nonblocking(true).unwrap();
        c2.set_nonblocking(true).unwrap();
        let t2 = std::thread::spawn(move || {
            let rt2 = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt2.block_on(async move {
                let sock = tokio::net::UnixStream::from_std(s2).unwrap();
                let _srv = zbus::connection::Builder::unix_stream(sock)
                    .server(zbus::Guid::generate())
                    .unwrap()
                    .p2p()
                    .build()
                    .await
                    .unwrap();
                tokio::time::sleep(Duration::from_millis(50)).await;
            });
        });
        let shared_race = run_on_wayland_portal_runtime(async move {
            let sock = tokio::net::UnixStream::from_std(c2).map_err(|e| e.to_string())?;
            let conn = zbus::connection::Builder::unix_stream(sock)
                .p2p()
                .build()
                .await
                .map_err(|e| e.to_string())?;
            let sp = OwnedObjectPath::try_from("/org/freedesktop/portal/desktop/session/rc_test_2")
                .map_err(|e| e.to_string())?;
            Ok(register_shared_wayland_remote_desktop(
                conn,
                sp,
                Some(88),
                Some((1920, 1080)),
                3,
                true,
            ))
        })
        .unwrap();
        assert!(shared_race.session_epoch > epoch_1);
        let mut rx_before = shared_race.subscribe_revoked();
        // Fire revocation BEFORE entering `next_portal_cmd_unless_revoked`:
        shared_race.mark_revoked();
        let mut rx_after = shared_race.subscribe_revoked();
        let (_dummy_tx, mut dummy_cmd_rx) = tokio::sync::mpsc::channel::<u32>(4);
        let out_pair = run_on_wayland_portal_runtime(async move {
            let o1 = next_portal_cmd_unless_revoked(&shared_race, &mut rx_before, &mut dummy_cmd_rx).await;
            let o2 = next_portal_cmd_unless_revoked(&shared_race, &mut rx_after, &mut dummy_cmd_rx).await;
            Ok((o1, o2))
        })
        .unwrap();
        assert_eq!(out_pair, (PortalPollOutcome::Revoked, PortalPollOutcome::Revoked));
        t2.join().unwrap();
    }
}
