//! Windows desktop capture with DXGI Desktop Duplication and a GDI DIB fallback.

#![cfg_attr(not(target_os = "windows"), allow(dead_code))]

use std::sync::Arc;
use std::time::{Duration, Instant};

/// Unpack a pitched 32-bit BGRA surface (`B, G, R, A` per pixel) into tightly
/// packed 24-bit `R, G, B` bytes, scaling via nearest-neighbor when `(dst_w, dst_h)`
/// differs from `(src_w, src_h)`.
pub fn unpack_bgra_pitched_to_rgb(
    src: &[u8],
    row_pitch: usize,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Result<Vec<u8>, String> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return Err("capture dimensions must be non-zero".into());
    }
    if src_w > 16_384 || src_h > 16_384 || dst_w > 16_384 || dst_h > 16_384 {
        return Err("capture dimensions exceed 16384x16384 safety limit".into());
    }
    let min_row_bytes = (src_w as usize)
        .checked_mul(4)
        .ok_or_else(|| "source row byte length overflow".to_string())?;
    if row_pitch < min_row_bytes {
        return Err(format!(
            "row_pitch ({row_pitch}) is smaller than minimum BGRA row bytes ({min_row_bytes})"
        ));
    }
    let required_len = (src_h as usize - 1)
        .checked_mul(row_pitch)
        .and_then(|prefix| prefix.checked_add(min_row_bytes))
        .ok_or_else(|| "source buffer size overflow".to_string())?;
    if src.len() < required_len {
        return Err(format!(
            "BGRA buffer too small: got {} bytes, need at least {required_len} bytes",
            src.len()
        ));
    }

    let out_len = (dst_w as usize)
        .checked_mul(dst_h as usize)
        .and_then(|px| px.checked_mul(3))
        .ok_or_else(|| "destination RGB buffer size overflow".to_string())?;
    let mut rgb = Vec::with_capacity(out_len);

    if src_w == dst_w && src_h == dst_h {
        for y in 0..src_h as usize {
            let row_start = y * row_pitch;
            let row = &src[row_start..row_start + min_row_bytes];
            for px in row.chunks_exact(4) {
                rgb.push(px[2]);
                rgb.push(px[1]);
                rgb.push(px[0]);
            }
        }
    } else {
        let sx_lut: Vec<usize> = (0..dst_w as usize)
            .map(|tx| (((tx as u64 * src_w as u64) / dst_w as u64) as usize) * 4)
            .collect();
        for ty in 0..dst_h as usize {
            let sy = ((ty as u64 * src_h as u64) / dst_h as u64) as usize;
            let row = &src[sy * row_pitch..sy * row_pitch + min_row_bytes];
            for &sx_off in &sx_lut {
                rgb.push(row[sx_off + 2]);
                rgb.push(row[sx_off + 1]);
                rgb.push(row[sx_off]);
            }
        }
    }

    Ok(rgb)
}

#[derive(Clone, Copy)]
struct AxisSample {
    first: usize,
    second: usize,
    weight: u16,
}

fn bilinear_axis(src: u32, dst: u32, stride: usize) -> Vec<AxisSample> {
    (0..dst)
        .map(|i| {
            // Half-pixel centres and eight fractional bits match the desktop text scaler.
            let pos = (((2 * i64::from(i) + 1) * i64::from(src) * 128 / i64::from(dst)) - 128)
                .clamp(0, (i64::from(src) - 1) * 256) as usize;
            let first = pos >> 8;
            AxisSample {
                first: first * stride,
                second: (first + 1).min(src as usize - 1) * stride,
                weight: (pos & 255) as u16,
            }
        })
        .collect()
}

fn filter_bgra_row(src: &[u8], columns: &[AxisSample], out: &mut [[u16; 4]]) {
    let src_len = src.len();
    for (pixel, x) in out.iter_mut().zip(columns) {
        if x.first + 4 <= src_len && x.second + 4 <= src_len {
            let left = &src[x.first..x.first + 4];
            let right = &src[x.second..x.second + 4];
            let w1 = x.weight;
            let w0 = 256 - w1;
            pixel[0] = u16::from(left[0]) * w0 + u16::from(right[0]) * w1;
            pixel[1] = u16::from(left[1]) * w0 + u16::from(right[1]) * w1;
            pixel[2] = u16::from(left[2]) * w0 + u16::from(right[2]) * w1;
            pixel[3] = 255 * 256;
        }
    }
}

#[derive(Default)]
struct BgraScaler {
    dimensions: (u32, u32, u32, u32),
    columns: Vec<AxisSample>,
    rows: Vec<AxisSample>,
    top: Vec<[u16; 4]>,
    bottom: Vec<[u16; 4]>,
}

impl BgraScaler {
    fn write(
        &mut self,
        src: &[u8],
        pitch: usize,
        (sw, sh): (u32, u32),
        (dw, dh): (u32, u32),
        out: &mut Vec<u8>,
    ) -> Result<(), String> {
        if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
            return Err("capture dimensions must be non-zero".into());
        }
        if sw > 16_384 || sh > 16_384 || dw > 16_384 || dh > 16_384 {
            return Err("capture dimensions exceed 16384x16384 safety limit".into());
        }
        let row_bytes = sw as usize * 4;
        if pitch < row_bytes {
            return Err(format!(
                "row_pitch ({pitch}) is smaller than minimum BGRA row bytes ({row_bytes})"
            ));
        }
        let required = (sh as usize - 1)
            .checked_mul(pitch)
            .and_then(|n| n.checked_add(row_bytes))
            .ok_or("source buffer size overflow")?;
        if src.len() < required {
            return Err(format!(
                "BGRA buffer too small: got {} bytes, need at least {required} bytes",
                src.len()
            ));
        }

        let stride = dw as usize * 4;
        if (sw, sh) == (dw, dh) {
            out.clear();
            if pitch == row_bytes {
                out.extend_from_slice(&src[..required]);
            } else {
                out.reserve_exact(stride * dh as usize);
                for row in src[..required].chunks(pitch) {
                    out.extend_from_slice(&row[..row_bytes]);
                }
            }
            return Ok(());
        }

        out.resize(stride * dh as usize, 0);
        if self.dimensions != (sw, sh, dw, dh) {
            self.dimensions = (sw, sh, dw, dh);
            self.columns = bilinear_axis(sw, dw, 4);
            self.rows = bilinear_axis(sh, dh, 1);
            self.top.resize(dw as usize, [0; 4]);
            self.bottom.resize(dw as usize, [0; 4]);
        }
        // Keep horizontal sums unrounded and reuse source rows shared by neighbouring output rows.
        let row = |i: usize| &src[i * pitch..i * pitch + row_bytes];
        let (mut top_row, mut bottom_row) = (usize::MAX, usize::MAX);
        for (dst, y) in out.chunks_exact_mut(stride).zip(&self.rows) {
            if bottom_row == y.first {
                std::mem::swap(&mut self.top, &mut self.bottom);
                std::mem::swap(&mut top_row, &mut bottom_row);
            }
            if top_row != y.first {
                filter_bgra_row(row(y.first), &self.columns, &mut self.top);
                top_row = y.first;
            }
            if bottom_row != y.second {
                filter_bgra_row(row(y.second), &self.columns, &mut self.bottom);
                bottom_row = y.second;
            }
            let weight = u32::from(y.weight);
            let inv_weight = 256 - weight;
            for ((pixel, top), bottom) in dst.chunks_exact_mut(4).zip(&self.top).zip(&self.bottom) {
                pixel[0] = (((u32::from(top[0]) * inv_weight + u32::from(bottom[0]) * weight) + 32_768) >> 16) as u8;
                pixel[1] = (((u32::from(top[1]) * inv_weight + u32::from(bottom[1]) * weight) + 32_768) >> 16) as u8;
                pixel[2] = (((u32::from(top[2]) * inv_weight + u32::from(bottom[2]) * weight) + 32_768) >> 16) as u8;
                pixel[3] = 255;
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct BgraFrames {
    size: (u32, u32),
    pixels: Arc<Vec<u8>>,
    spare: Arc<Vec<u8>>,
    scaler: BgraScaler,
}

impl BgraFrames {
    fn has_frame(&self) -> bool {
        self.size != (0, 0)
    }

    fn last(&self) -> Option<Arc<Vec<u8>>> {
        self.has_frame().then(|| Arc::clone(&self.pixels))
    }

    fn cached(&self, size: (u32, u32)) -> Option<Arc<Vec<u8>>> {
        (self.has_frame() && self.size == size).then(|| Arc::clone(&self.pixels))
    }

    fn unchanged_desktop(
        &mut self,
        target: (u32, u32),
        read_staging: impl FnOnce(&mut Self) -> Result<Arc<Vec<u8>>, String>,
    ) -> Result<(Arc<Vec<u8>>, bool), String> {
        if let Some(cached) = self.cached(target) {
            return Ok((cached, true));
        }
        if !self.has_frame() {
            return Err("DXGI AcquireNextFrame timed out before initial frame".into());
        }
        // Only the requested size changed. The last full desktop is still in the staging texture.
        read_staging(self).map(|frame| (frame, false))
    }

    fn write(
        &mut self,
        src: &[u8],
        pitch: usize,
        source: (u32, u32),
        target: (u32, u32),
    ) -> Result<Arc<Vec<u8>>, String> {
        self.size = (0, 0);
        // The encoder may still hold the last frame. Never copy its pixels just to overwrite them.
        if Arc::strong_count(&self.pixels) > 1 {
            std::mem::swap(&mut self.pixels, &mut self.spare);
            if Arc::strong_count(&self.pixels) > 1 {
                self.pixels = Arc::default();
            }
        }
        self.scaler
            .write(src, pitch, source, target, Arc::make_mut(&mut self.pixels))?;
        self.size = target;
        Ok(Arc::clone(&self.pixels))
    }
}

/// Notices a duplication that reports "nothing changed" while the desktop does change. Virtual
/// display drivers do this: input keeps working, the picture stands still.
///
/// During such a quiet run GDI snapshots are compared with one taken when it began.
struct StallProbe {
    quiet_since: Option<Instant>,
    reference: Option<u64>,
    next: Instant,
}

const PROBE_AFTER: Duration = Duration::from_millis(120);
const PROBE_EVERY: Duration = Duration::from_millis(300);
/// A full-screen BitBlt and hash cost tens of ms on a 4K desktop or a slow VM: a long still
/// spell is sampled less often.
const PROBE_EVERY_LONG_QUIET: Duration = Duration::from_secs(1);
const LONG_QUIET: Duration = Duration::from_secs(5);

impl StallProbe {
    fn new(now: Instant) -> Self {
        Self { quiet_since: None, reference: None, next: now }
    }

    fn frame_arrived(&mut self) {
        self.quiet_since = None;
        self.reference = None;
    }

    /// `snapshot` hashes the desktop as GDI sees it. True: it changed behind the duplication.
    fn quiet(&mut self, now: Instant, snapshot: impl FnOnce() -> Option<u64>) -> bool {
        let since = *self.quiet_since.get_or_insert(now);
        if now.duration_since(since) < PROBE_AFTER || now < self.next {
            return false;
        }
        let every = if now.duration_since(since) >= LONG_QUIET { PROBE_EVERY_LONG_QUIET } else { PROBE_EVERY };
        self.next = now + every;
        let Some(hash) = snapshot() else { return false };
        match self.reference {
            Some(reference) => reference != hash,
            None => {
                self.reference = Some(hash);
                false
            }
        }
    }
}

fn hash_pixels(pixels: &[u8]) -> u64 {
    // FNV over 8-byte words; stride across large desktop buffers so stall probing never burns
    // tens of milliseconds scanning 8-32 MB of pixels on a VM CPU while still catching UI repaints.
    let step = if pixels.len() >= 65_536 { 8 } else { 1 };
    pixels
        .chunks_exact(8)
        .step_by(step)
        .fold(0xcbf2_9ce4_8422_2325u64, |hash, word| {
            (hash ^ u64::from_le_bytes(word.try_into().unwrap()))
                .wrapping_mul(0x100_0000_01b3)
                .rotate_left(5)
        })
}

#[cfg(target_os = "windows")]
mod imp {
    use super::{hash_pixels, StallProbe, unpack_bgra_pitched_to_rgb, BgraFrames};
    use remotecraft_core::DisplayInfo;
    use std::ptr::NonNull;
    use std::sync::Arc;
    use windows::core::Interface;
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
        D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE,
        D3D11_MAP_READ, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1, IDXGIOutput,
        IDXGIOutput1, IDXGIOutputDuplication, IDXGIResource, DXGI_ERROR_NOT_FOUND,
        DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO,
    };
    use windows::Win32::Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC,
        ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        HBITMAP, HDC, HGDIOBJ, SRCCOPY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN,
    };

    #[inline]
    fn encode_display_id(adapter_idx: u32, output_idx: u32) -> u32 {
        ((adapter_idx.saturating_add(1)) << 16) | (output_idx & 0xFFFF)
    }

    #[inline]
    fn decode_display_id(display_id: u32) -> Option<(u32, u32)> {
        let adapter_plus_one = display_id >> 16;
        if adapter_plus_one == 0 {
            None
        } else {
            Some((adapter_plus_one - 1, display_id & 0xFFFF))
        }
    }

    pub fn enumerate_displays() -> Result<Vec<DisplayInfo>, String> {
        unsafe {
            let factory: IDXGIFactory1 =
                CreateDXGIFactory1().map_err(|e| format!("CreateDXGIFactory1: {e}"))?;
            let mut displays = Vec::new();
            let mut adapter_idx = 0u32;
            loop {
                let adapter: IDXGIAdapter1 = match factory.EnumAdapters1(adapter_idx) {
                    Ok(a) => a,
                    Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                    Err(e) => return Err(format!("EnumAdapters1({adapter_idx}): {e}")),
                };
                let mut output_idx = 0u32;
                loop {
                    let output: IDXGIOutput = match adapter.EnumOutputs(output_idx) {
                        Ok(o) => o,
                        Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                        Err(e) => {
                            return Err(format!("EnumOutputs({adapter_idx}, {output_idx}): {e}"))
                        }
                    };
                    if let Ok(desc) = output.GetDesc() {
                        if desc.AttachedToDesktop.as_bool() {
                            let rect = desc.DesktopCoordinates;
                            let w = rect.right - rect.left;
                            let h = rect.bottom - rect.top;
                            if w > 0 && h > 0 {
                                let name_end = desc
                                    .DeviceName
                                    .iter()
                                    .position(|&c| c == 0)
                                    .unwrap_or(desc.DeviceName.len());
                                let raw_name =
                                    String::from_utf16_lossy(&desc.DeviceName[..name_end]);
                                let id = encode_display_id(adapter_idx, output_idx);
                                let is_primary = rect.left == 0 && rect.top == 0;
                                let trimmed = raw_name.trim().trim_start_matches(r"\\.\");
                                let friendly_name = if let Some(num) = trimmed
                                    .strip_prefix("DISPLAY")
                                    .or_else(|| trimmed.strip_prefix("display"))
                                    .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
                                {
                                    format!("显示器 {num}")
                                } else if trimmed.is_empty() {
                                    format!("显示器 {}", displays.len() + 1)
                                } else {
                                    trimmed.to_string()
                                };
                                displays.push(DisplayInfo {
                                    id,
                                    name: friendly_name,
                                    width: w as u32,
                                    height: h as u32,
                                    x: f64::from(rect.left),
                                    y: f64::from(rect.top),
                                    logical_width: f64::from(w),
                                    logical_height: f64::from(h),
                                    is_primary,
                                    is_builtin: is_primary && adapter_idx == 0 && output_idx == 0,
                                });
                            }
                        }
                    }
                    output_idx += 1;
                    if output_idx >= 32 {
                        break;
                    }
                }
                adapter_idx += 1;
                if adapter_idx >= 32 {
                    break;
                }
            }
            if displays.is_empty() {
                let gw = GetSystemMetrics(SM_CXSCREEN).max(1024) as u32;
                let gh = GetSystemMetrics(SM_CYSCREEN).max(768) as u32;
                displays.push(DisplayInfo {
                    id: encode_display_id(0, 0),
                    name: "Windows Display".into(),
                    width: gw,
                    height: gh,
                    x: 0.0,
                    y: 0.0,
                    logical_width: f64::from(gw),
                    logical_height: f64::from(gh),
                    is_primary: true,
                    is_builtin: true,
                });
            }
            if !displays.iter().any(|d| d.is_primary) {
                displays[0].is_primary = true;
            }
            displays.sort_by_key(|d| (!d.is_primary, d.id));
            Ok(displays)
        }
    }

    pub fn main_display_id() -> u32 {
        enumerate_displays()
            .ok()
            .and_then(|list| list.into_iter().find(|d| d.is_primary).map(|d| d.id))
            .unwrap_or_else(|| encode_display_id(0, 0))
    }

    pub fn screen_size() -> (u32, u32) {
        enumerate_displays()
            .ok()
            .and_then(|list| {
                list.into_iter()
                    .find(|d| d.is_primary)
                    .map(|d| (d.width, d.height))
            })
            .unwrap_or((1920, 1080))
    }

    struct DxgiCore {
        _d3d_device: ID3D11Device,
        context: ID3D11DeviceContext,
        output_duplication: IDXGIOutputDuplication,
        staging_texture: ID3D11Texture2D,
        probe: StallProbe,
        /// GDI sees the primary monitor only; retired once DXGI proves it delivers live changes.
        probe_gdi: Option<GdiCore>,
        confirmed_updates: u32,
    }

    impl DxgiCore {
        unsafe fn read_staging(
            &self,
            frames: &mut BgraFrames,
            source: (u32, u32),
            target: (u32, u32),
        ) -> Result<Arc<Vec<u8>>, String> {
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&self.staging_texture, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(|e| format!("ID3D11DeviceContext::Map: {e}"))?;

            let result = (|| {
                let pitch = mapped.RowPitch as usize;
                let row_bytes = source.0 as usize * 4;
                if mapped.pData.is_null() || pitch < row_bytes {
                    return Err("invalid mapped BGRA staging texture".into());
                }
                let len = (source.1 as usize - 1)
                    .checked_mul(pitch)
                    .and_then(|n| n.checked_add(row_bytes))
                    .filter(|&n| n <= isize::MAX as usize)
                    .ok_or("DXGI staging texture size overflow")?;
                let raw = std::slice::from_raw_parts(mapped.pData.cast::<u8>(), len);
                frames.write(raw, pitch, source, target)
            })();
            self.context.Unmap(&self.staging_texture, 0);
            result
        }
    }

    struct DibSurface {
        mem_dc: HDC,
        bmp: HBITMAP,
        old_obj: HGDIOBJ,
        bits: NonNull<u8>,
        len: usize,
    }

    // Capture has one exclusive owner. Each BitBlt is flushed on its calling thread before a move.
    unsafe impl Send for DibSurface {}

    impl DibSurface {
        unsafe fn new(dc: HDC, width: u32, height: u32) -> Result<Self, String> {
            if !(1..=16_384).contains(&width) || !(1..=16_384).contains(&height) {
                return Err(format!("unsupported GDI capture dimensions {width}x{height}"));
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width as i32,
                    biHeight: -(height as i32), // top-down BGRA, no row padding at 32 bpp
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|e| format!("CreateDIBSection: {e}"))?;
            let Some(bits) = NonNull::new(bits.cast()) else {
                let _ = DeleteObject(bmp);
                return Err("CreateDIBSection returned null pixels".into());
            };
            let mem_dc = CreateCompatibleDC(dc);
            if mem_dc.is_invalid() {
                let _ = DeleteObject(bmp);
                return Err("CreateCompatibleDC failed".into());
            }
            let old_obj = SelectObject(mem_dc, bmp);
            if old_obj.is_invalid() {
                let _ = DeleteDC(mem_dc);
                let _ = DeleteObject(bmp);
                return Err("SelectObject for GDI capture failed".into());
            }
            Ok(Self {
                mem_dc,
                bmp,
                old_obj,
                bits,
                len: width as usize * height as usize * 4,
            })
        }

        fn pixels(&self) -> &[u8] {
            // The DIB owns these pixels until DeleteObject. The caller has flushed its last write.
            unsafe { std::slice::from_raw_parts(self.bits.as_ptr(), self.len) }
        }
    }

    impl Drop for DibSurface {
        fn drop(&mut self) {
            unsafe {
                let _ = SelectObject(self.mem_dc, self.old_obj);
                let _ = DeleteObject(self.bmp);
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }

    #[derive(Default)]
    struct GdiCore {
        current: Option<DibSurface>,
        previous: Option<DibSurface>,
    }

    impl GdiCore {
        unsafe fn capture(&mut self, width: u32, height: u32) -> Result<(), String> {
            let dc = GetDC(None);
            if dc.is_invalid() {
                return Err("GetDC(NULL) failed".into());
            }
            // Alternate destinations. Both raw frames remain available for a full-fidelity compare.
            std::mem::swap(&mut self.current, &mut self.previous);
            let result = (|| {
                if self.current.is_none() {
                    self.current = Some(DibSurface::new(dc, width, height)?);
                }
                let dest = self.current.as_ref().unwrap().mem_dc;
                BitBlt(dest, 0, 0, width as i32, height as i32, dc, 0, 0, SRCCOPY)
                    .map_err(|e| format!("GDI BitBlt desktop capture unavailable: {e}"))?;
                // BitBlt may be batched. Finish GDI work before Rust reads the DIB bits.
                if !GdiFlush().as_bool() {
                    return Err("GdiFlush after desktop capture failed".into());
                }
                Ok(())
            })();
            let _ = ReleaseDC(None, dc);
            result
        }
    }

    enum CaptureBackend {
        Dxgi(DxgiCore),
        /// Persistent Win32 GDI `BitBlt` backend for Windows Server 2022 Basic Display Adapter / VM / RDP.
        Gdi(GdiCore),
    }

    pub struct DxgiCapturer {
        backend: CaptureBackend,
        src_width: u32,
        src_height: u32,
        dst_width: u32,
        dst_height: u32,
        frames: BgraFrames,
    }

    impl DxgiCapturer {
        pub fn new(dst_width: u32, dst_height: u32, display_id: u32) -> Result<Self, String> {
            match Self::try_new_dxgi(dst_width, dst_height, display_id) {
                Ok(cap) => Ok(cap),
                Err(dxgi_err) => {
                    tracing::warn!(
                        "DXGI Desktop Duplication unavailable ({dxgi_err}); using persistent Win32 GDI BitBlt screen capture"
                    );
                    Self::new_gdi(dst_width, dst_height)
                }
            }
        }

        fn new_gdi(dst_width: u32, dst_height: u32) -> Result<Self, String> {
            let (src_width, src_height) = unsafe {
                let w = GetSystemMetrics(SM_CXSCREEN);
                let h = GetSystemMetrics(SM_CYSCREEN);
                if w <= 0 || h <= 0 {
                    return Err("GetSystemMetrics returned non-positive desktop dimensions".into());
                }
                (w as u32, h as u32)
            };
            Ok(Self {
                backend: CaptureBackend::Gdi(GdiCore::default()),
                src_width,
                src_height,
                dst_width: if dst_width > 0 { dst_width } else { src_width },
                dst_height: if dst_height > 0 { dst_height } else { src_height },
                frames: BgraFrames::default(),
            })
        }

        fn try_new_dxgi(dst_width: u32, dst_height: u32, display_id: u32) -> Result<Self, String> {
            unsafe {
                let target = decode_display_id(display_id);
                let (device, context, output): (ID3D11Device, ID3D11DeviceContext, IDXGIOutput) =
                    if let Some((adapter_idx, output_idx)) = target.filter(|&(a, _)| a > 0) {
                        let factory: IDXGIFactory1 = CreateDXGIFactory1()
                            .map_err(|e| format!("CreateDXGIFactory1: {e}"))?;
                        let adapter1: IDXGIAdapter1 = factory
                            .EnumAdapters1(adapter_idx)
                            .map_err(|e| format!("EnumAdapters1({adapter_idx}): {e}"))?;
                        let adapter: IDXGIAdapter = adapter1
                            .cast()
                            .map_err(|e| format!("cast IDXGIAdapter: {e}"))?;
                        let output = adapter1
                            .EnumOutputs(output_idx)
                            .map_err(|e| format!("EnumOutputs({output_idx}): {e}"))?;
                        let mut dev: Option<ID3D11Device> = None;
                        let mut ctx: Option<ID3D11DeviceContext> = None;
                        let mut fl = D3D_FEATURE_LEVEL_11_0;
                        D3D11CreateDevice(
                            &adapter,
                            D3D_DRIVER_TYPE_UNKNOWN,
                            HMODULE::default(),
                            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                            Some(&[D3D_FEATURE_LEVEL_11_0]),
                            D3D11_SDK_VERSION,
                            Some(&mut dev),
                            Some(&mut fl),
                            Some(&mut ctx),
                        )
                        .map_err(|e| format!("D3D11CreateDevice(adapter={adapter_idx}): {e}"))?;
                        (
                            dev.ok_or("D3D11CreateDevice returned null device")?,
                            ctx.ok_or("D3D11CreateDevice returned null context")?,
                            output,
                        )
                    } else {
                        let output_idx = target.map_or(0, |(_, o)| o);
                        let mut dev: Option<ID3D11Device> = None;
                        let mut ctx: Option<ID3D11DeviceContext> = None;
                        let mut feature_level = D3D_FEATURE_LEVEL_11_0;
                        D3D11CreateDevice(
                            None,
                            D3D_DRIVER_TYPE_HARDWARE,
                            HMODULE::default(),
                            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                            Some(&[D3D_FEATURE_LEVEL_11_0]),
                            D3D11_SDK_VERSION,
                            Some(&mut dev),
                            Some(&mut feature_level),
                            Some(&mut ctx),
                        )
                        .map_err(|e| format!("D3D11CreateDevice: {e}"))?;
                        let dev = dev.ok_or("D3D11CreateDevice returned null device")?;
                        let ctx = ctx.ok_or("D3D11CreateDevice returned null context")?;
                        let dxgi_device: IDXGIDevice =
                            dev.cast().map_err(|e| format!("cast IDXGIDevice: {e}"))?;
                        let adapter: IDXGIAdapter = dxgi_device
                            .GetParent()
                            .map_err(|e| format!("GetParent IDXGIAdapter: {e}"))?;
                        let output: IDXGIOutput = adapter
                            .EnumOutputs(output_idx)
                            .map_err(|e| format!("EnumOutputs({output_idx}): {e}"))?;
                        (dev, ctx, output)
                    };

                let output1: IDXGIOutput1 = output
                    .cast()
                    .map_err(|e| format!("cast IDXGIOutput1: {e}"))?;
                let duplication: IDXGIOutputDuplication = output1
                    .DuplicateOutput(&device)
                    .map_err(|e| format!("DuplicateOutput: {e}"))?;
                let dupl_desc = duplication.GetDesc();
                let primary = output.GetDesc().is_ok_and(|d| {
                    d.DesktopCoordinates.left == 0 && d.DesktopCoordinates.top == 0
                });
                tracing::info!(
                    "capture: DXGI duplication {}x{} primary={primary}",
                    dupl_desc.ModeDesc.Width,
                    dupl_desc.ModeDesc.Height
                );
                let src_width = dupl_desc.ModeDesc.Width;
                let src_height = dupl_desc.ModeDesc.Height;
                if src_width == 0 || src_height == 0 {
                    return Err("DXGI output duplication reported zero dimensions".into());
                }

                let tex_desc = D3D11_TEXTURE2D_DESC {
                    Width: src_width,
                    Height: src_height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC {
                        Count: 1,
                        Quality: 0,
                    },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let mut staging: Option<ID3D11Texture2D> = None;
                device
                    .CreateTexture2D(&tex_desc, None, Some(&mut staging))
                    .map_err(|e| format!("CreateTexture2D staging: {e}"))?;
                let staging_texture = staging.ok_or("CreateTexture2D returned null staging")?;

                Ok(Self {
                    backend: CaptureBackend::Dxgi(DxgiCore {
                        _d3d_device: device,
                        context,
                        output_duplication: duplication,
                        staging_texture,
                        probe: StallProbe::new(std::time::Instant::now()),
                        probe_gdi: primary.then(GdiCore::default),
                        confirmed_updates: 0,
                    }),
                    src_width,
                    src_height,
                    dst_width: if dst_width > 0 { dst_width } else { src_width },
                    dst_height: if dst_height > 0 { dst_height } else { src_height },
                    frames: BgraFrames::default(),
                })
            }
        }

        pub fn is_duplication(&self) -> bool {
            matches!(self.backend, CaptureBackend::Dxgi(_))
        }

        pub fn last_picture(&self) -> Option<Arc<Vec<u8>>> {
            self.frames.last()
        }

        pub fn use_gdi(&mut self) {
            // GDI grabs the primary monitor only.
            if matches!(&self.backend, CaptureBackend::Dxgi(core) if core.probe_gdi.is_some()) {
                tracing::warn!("switching to GDI capture");
                self.backend = CaptureBackend::Gdi(GdiCore::default());
                self.frames = BgraFrames::default();
            }
        }

        /// Capture one frame directly as 32-bit BGRA scaled to `(target_w, target_h)`,
        /// returning `(bgra, is_static)` so unchanged frames skip downstream conversion/encoding.
        pub fn capture_bgra_scaled(
            &mut self,
            target_w: u32,
            target_h: u32,
        ) -> Result<(Arc<Vec<u8>>, bool), String> {
            let tw = if target_w > 0 { target_w } else { self.dst_width };
            let th = if target_h > 0 { target_h } else { self.dst_height };
            let source = (self.src_width, self.src_height);
            let target = (tw, th);
            match &mut self.backend {
                CaptureBackend::Gdi(gdi) => unsafe {
                    if let Err(err) = gdi.capture(self.src_width, self.src_height) {
                        *gdi = GdiCore::default();
                        self.frames = BgraFrames::default();
                        return Err(err);
                    }
                    let raw = gdi.current.as_ref().unwrap().pixels();
                    if gdi.previous.as_ref().is_some_and(|last| last.pixels() == raw) {
                        if let Some(frame) = self.frames.cached(target) {
                            return Ok((frame, true));
                        }
                    }
                    let out = self.frames.write(raw, self.src_width as usize * 4, source, target)?;
                    Ok((out, false))
                },
                CaptureBackend::Dxgi(core) => unsafe {
                    let mut frame_info = DXGI_OUTDUPL_FRAME_INFO::default();
                    let mut frame_resource: Option<IDXGIResource> = None;

                    // A short wait even when a frame is cached: some drivers hand over nothing at
                    // all when polled with a zero timeout.
                    let timeout_ms = if self.frames.has_frame() { 4 } else { 12 };
                    let mut acquired = core.output_duplication.AcquireNextFrame(
                        timeout_ms,
                        &mut frame_info,
                        &mut frame_resource,
                    );
                    let quiet = |info: &DXGI_OUTDUPL_FRAME_INFO| {
                        info.LastPresentTime == 0 && info.AccumulatedFrames == 0
                    };
                    let nothing_new = match &acquired {
                        Ok(()) => quiet(&frame_info),
                        Err(e) => e.code() == DXGI_ERROR_WAIT_TIMEOUT,
                    };
                    if !nothing_new {
                        core.probe.frame_arrived();
                        if self.frames.has_frame() {
                            core.confirmed_updates = core.confirmed_updates.saturating_add(1);
                            // Once DXGI has delivered >= 3 real desktop updates after the initial
                            // frame, the display driver is proven live: retire periodic full-screen
                            // GDI BitBlt probing so pointer-only movement never stalls capture!
                            if core.confirmed_updates >= 3 {
                                core.probe_gdi = None;
                            }
                        }
                    } else if let Some(gdi) = core.probe_gdi.as_mut().filter(|_| self.frames.has_frame()) {
                        let mut snapshot = || {
                            gdi.capture(source.0, source.1).ok()?;
                            Some(hash_pixels(gdi.current.as_ref()?.pixels()))
                        };
                        if core.probe.quiet(std::time::Instant::now(), &mut snapshot) {
                            // The change may be newer than the poll above: give it time to arrive.
                            if acquired.is_ok() {
                                frame_resource = None;
                                let _ = core.output_duplication.ReleaseFrame();
                            }
                            // Pointer-only updates (one every few ms while the mouse moves) are
                            // released and waited past: only a desktop frame answers the change.
                            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(100);
                            let missed = loop {
                                let left = deadline.saturating_duration_since(std::time::Instant::now());
                                acquired = core.output_duplication.AcquireNextFrame(
                                    left.as_millis() as u32,
                                    &mut frame_info,
                                    &mut frame_resource,
                                );
                                match &acquired {
                                    Ok(()) if quiet(&frame_info) && !left.is_zero() => {
                                        frame_resource = None;
                                        let _ = core.output_duplication.ReleaseFrame();
                                    }
                                    Ok(()) => break quiet(&frame_info),
                                    Err(e) => break e.code() == DXGI_ERROR_WAIT_TIMEOUT,
                                }
                            };
                            if missed {
                                tracing::warn!(
                                    "the desktop changes but DXGI delivers no frames; switching to GDI capture"
                                );
                                if acquired.is_ok() {
                                    let _ = core.output_duplication.ReleaseFrame();
                                }
                                self.backend = CaptureBackend::Gdi(GdiCore::default());
                                self.frames = BgraFrames::default();
                                return self.capture_bgra_scaled(target_w, target_h);
                            }
                            core.probe.frame_arrived();
                        }
                    }
                    match acquired {
                        Ok(()) => {}
                        Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => {
                            return self.frames.unchanged_desktop(target, |frames| {
                                core.read_staging(frames, source, target)
                            });
                        }
                        Err(e) => {
                            tracing::warn!("DXGI AcquireNextFrame lost access ({e}); switching to GDI capture");
                            self.backend = CaptureBackend::Gdi(GdiCore::default());
                            self.frames = BgraFrames::default();
                            return self.capture_bgra_scaled(target_w, target_h);
                        }
                    }

                    let result = (|| {
                        // A pointer-only update changes no desktop pixels. Its acquired frame
                        // still needs ReleaseFrame below, including when resizing the output.
                        if quiet(&frame_info) && self.frames.has_frame() {
                            return self.frames.unchanged_desktop(target, |frames| {
                                core.read_staging(frames, source, target)
                            });
                        }
                        let resource = frame_resource
                            .take()
                            .ok_or_else(|| "AcquireNextFrame returned null resource".to_string())?;
                        let frame_texture: ID3D11Texture2D = resource
                            .cast()
                            .map_err(|e| format!("cast ID3D11Texture2D: {e}"))?;

                        core.context
                            .CopyResource(&core.staging_texture, &frame_texture);

                        core.read_staging(&mut self.frames, source, target)
                            .map(|frame| (frame, false))
                    })();

                    if let Err(e) = core.output_duplication.ReleaseFrame() {
                        self.frames = BgraFrames::default();
                        return Err(format!("ReleaseFrame: {e}"));
                    }
                    if result.is_err() {
                        self.frames = BgraFrames::default();
                    }
                    result
                },
            }
        }

        pub fn capture_rgb(&mut self) -> Result<Vec<u8>, String> {
            let (bgra, _) = self.capture_bgra_scaled(self.dst_width, self.dst_height)?;
            unpack_bgra_pitched_to_rgb(
                &bgra,
                (self.dst_width as usize) * 4,
                self.dst_width,
                self.dst_height,
                self.dst_width,
                self.dst_height,
            )
        }
    }
}

#[cfg(target_os = "windows")]
pub use imp::{enumerate_displays, main_display_id, screen_size, DxgiCapturer};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stall_probe_reports_only_changes_the_duplication_missed() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let mut probe = StallProbe::new(t0);
        // An idle desktop is never reported, and is sampled rarely.
        let mut samples = 0;
        for ms in (0..3000).step_by(33) {
            assert!(!probe.quiet(at(ms), || { samples += 1; Some(1) }));
        }
        assert!(samples <= 10, "{samples}");
        // A change that arrives through the duplication starts over.
        probe.frame_arrived();
        for ms in (3000..5000).step_by(33) {
            assert!(!probe.quiet(at(ms), || Some(2)));
        }
        // GDI failing proves nothing; a change it sees during the quiet run does.
        assert!(!probe.quiet(at(5400), || None));
        assert!(probe.quiet(at(5800), || Some(3)));
        // A still minute is sampled about once a second after the first seconds.
        let mut probe = StallProbe::new(t0);
        let mut samples = 0;
        for ms in (0..60_000).step_by(16) {
            probe.quiet(at(ms), || { samples += 1; Some(1) });
        }
        assert!(samples <= 75, "{samples}");
        assert_ne!(hash_pixels(&[0; 16]), hash_pixels(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]));
    }

    #[test]
    fn unpacks_pitched_bgra_with_row_padding_and_swaps_channels() {
        // 2x2 BGRA with row_pitch = 16 (8 bytes pixel data + 8 bytes GPU row padding)
        let mut src = vec![0xAAu8; 32];
        // Row 0: pixel(0,0) = BGRA(10, 20, 30, 255), pixel(1,0) = BGRA(40, 50, 60, 255)
        src[0..8].copy_from_slice(&[10, 20, 30, 255, 40, 50, 60, 255]);
        // Row 1 (offset 16): pixel(0,1) = BGRA(70, 80, 90, 128), pixel(1,1) = BGRA(100, 110, 120, 0)
        src[16..24].copy_from_slice(&[70, 80, 90, 128, 100, 110, 120, 0]);

        let rgb = unpack_bgra_pitched_to_rgb(&src, 16, 2, 2, 2, 2).unwrap();
        assert_eq!(
            rgb,
            vec![
                30, 20, 10, 60, 50, 40, // row 0 RGB
                90, 80, 70, 120, 110, 100, // row 1 RGB
            ]
        );
    }

    #[test]
    fn unpack_bgra_scales_nearest_neighbor_and_rejects_invalid_pitch_or_bounds() {
        // 4x2 source downscaled to 2x1: samples (0,0) and (2,0)
        let src: Vec<u8> = vec![
            1, 2, 3, 255,   9, 9, 9, 255,   4, 5, 6, 255,   9, 9, 9, 255,
            8, 8, 8, 255,   8, 8, 8, 255,   8, 8, 8, 255,   8, 8, 8, 255,
        ];
        let scaled = unpack_bgra_pitched_to_rgb(&src, 16, 4, 2, 2, 1).unwrap();
        assert_eq!(scaled, vec![3, 2, 1, 6, 5, 4]);

        // Zero dimensions rejected
        assert!(unpack_bgra_pitched_to_rgb(&src, 16, 0, 2, 2, 2).is_err());
        assert!(unpack_bgra_pitched_to_rgb(&src, 16, 4, 2, 0, 2).is_err());
        // Pitch smaller than width * 4 rejected
        assert!(unpack_bgra_pitched_to_rgb(&src, 12, 4, 2, 4, 2).is_err());
        // Truncated buffer rejected
        assert!(unpack_bgra_pitched_to_rgb(&src[..31], 16, 4, 2, 4, 2).is_err());
    }

    #[test]
    fn bgra_scaling_preserves_half_pixel_filtering_edges_and_pitched_rows() {
        let src = [
            0, 0, 0, 10, 80, 40, 160, 20, 99, 99, 99, 99, // padding
            20, 80, 80, 30, 100, 120, 240, 40,
        ];
        let mut frames = BgraFrames::default();
        let native = frames.write(&src, 12, (2, 2), (2, 2)).unwrap();
        assert_eq!(
            native.as_slice(),
            &[0, 0, 0, 10, 80, 40, 160, 20, 20, 80, 80, 30, 100, 120, 240, 40]
        );

        let enlarged = frames.write(&src, 12, (2, 2), (3, 3)).unwrap();
        assert_eq!(
            enlarged.as_slice(),
            &[
                0, 0, 0, 255, 40, 20, 80, 255, 80, 40, 160, 255,
                10, 40, 40, 255, 50, 60, 120, 255, 90, 80, 200, 255,
                20, 80, 80, 255, 60, 100, 160, 255, 100, 120, 240, 255,
            ]
        );
        let reduced = frames.write(&src, 12, (2, 2), (1, 1)).unwrap();
        assert_eq!(reduced.as_slice(), &[50, 60, 120, 255]);
    }

    #[test]
    fn cached_frames_remain_valid_in_flight_and_are_reused_after_release() {
        let size = (1, 1);
        let mut frames = BgraFrames::default();
        let first = frames.write(&[1; 4], 4, size, size).unwrap();
        assert!(Arc::ptr_eq(&first, &frames.cached(size).unwrap()));
        assert!(frames.cached((2, 1)).is_none());
        let second = frames.write(&[2; 4], 4, size, size).unwrap();
        assert_eq!(first.as_slice(), &[1; 4]);
        let released = first.as_ptr();
        drop(first);
        let third = frames.write(&[3; 4], 4, size, size).unwrap();
        assert_eq!(released, third.as_ptr());
        assert_eq!(third.as_slice(), &[3; 4]);
        assert_eq!(second.as_slice(), &[2; 4]);

        assert!(frames.write(&[0; 3], 4, size, size).is_err());
        assert!(frames.cached(size).is_none());
    }

    #[test]
    fn unchanged_dxgi_desktop_reads_staging_only_for_a_new_size() {
        let size = (2, 1);
        let pixels = [0, 10, 20, 255, 100, 110, 120, 255];
        let mut frames = BgraFrames::default();
        assert!(frames
            .unchanged_desktop(size, |_| panic!("staging is uninitialized"))
            .is_err());
        let initial = frames.write(&pixels, 8, size, size).unwrap();
        let (same, is_static) = frames
            .unchanged_desktop(size, |_| panic!("redundant readback"))
            .unwrap();
        assert!(is_static && Arc::ptr_eq(&initial, &same));

        let resized = (1, 1);
        let (scaled, is_static) = frames
            .unchanged_desktop(resized, |frames| frames.write(&pixels, 8, size, resized))
            .unwrap();
        assert!(!is_static);
        assert_eq!(scaled.as_slice(), &[50, 60, 70, 255]);
        let (same, is_static) = frames
            .unchanged_desktop(resized, |_| panic!("redundant readback"))
            .unwrap();
        assert!(is_static && Arc::ptr_eq(&same, &scaled));
    }
}
