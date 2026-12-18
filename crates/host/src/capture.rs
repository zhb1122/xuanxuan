//! Screen capture — macOS CoreGraphics FFI, Windows DXGI Desktop Duplication,
//! Linux X11 / Wayland portal ScreenCast, and synthetic fallback.

#[path = "capture_windows.rs"]
pub mod capture_windows;
#[path = "capture_linux.rs"]
pub mod capture_linux;

#[cfg(target_os = "macos")]
mod ffi {
    pub use remotecraft_core::apple_ffi::{
        CFDataGetBytePtr, CFDataGetLength, CFDataRef, CFRelease, CGDirectDisplayID, CGError,
    };

    // Opaque CoreGraphics types
    #[repr(C)]
    pub struct OpaqueType {
        _private: [u8; 0],
    }
    pub type CGImageRef = *mut OpaqueType;
    pub type CGDataProviderRef = *mut OpaqueType;
    pub type CGDisplayModeRef = *mut OpaqueType;

    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct CGPoint {
        pub x: f64,
        pub y: f64,
    }
    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct CGSize {
        pub width: f64,
        pub height: f64,
    }
    #[repr(C)]
    #[derive(Copy, Clone)]
    pub struct CGRect {
        pub origin: CGPoint,
        pub size: CGSize,
    }

    extern "C" {
        pub fn CGPreflightScreenCaptureAccess() -> bool;
        pub fn CGRequestScreenCaptureAccess() -> bool;
        pub fn CGMainDisplayID() -> CGDirectDisplayID;
        pub fn CGGetOnlineDisplayList(
            max_displays: u32,
            displays: *mut u32,
            count: *mut u32,
        ) -> CGError;
        pub fn CGDisplayBounds(display: u32) -> CGRect;
        pub fn CGDisplayIsBuiltin(display: u32) -> u32;
        pub fn CGDisplayPixelsWide(display: CGDirectDisplayID) -> usize;
        pub fn CGDisplayPixelsHigh(display: CGDirectDisplayID) -> usize;
        pub fn CGDisplayCopyDisplayMode(display: CGDirectDisplayID) -> CGDisplayModeRef;
        pub fn CGDisplayModeGetPixelWidth(mode: CGDisplayModeRef) -> usize;
        pub fn CGDisplayModeGetPixelHeight(mode: CGDisplayModeRef) -> usize;
        pub fn CGDisplayModeRelease(mode: CGDisplayModeRef);
        pub fn CGDisplayCreateImage(display: CGDirectDisplayID) -> CGImageRef;
        pub fn CGImageGetWidth(image: CGImageRef) -> usize;
        pub fn CGImageGetHeight(image: CGImageRef) -> usize;
        pub fn CGImageGetBitsPerPixel(image: CGImageRef) -> usize;
        pub fn CGImageGetBytesPerRow(image: CGImageRef) -> usize;
        pub fn CGImageGetDataProvider(image: CGImageRef) -> CGDataProviderRef;
        pub fn CGDataProviderCopyData(provider: CGDataProviderRef) -> CFDataRef;
    }
}

#[cfg(target_os = "macos")]
unsafe fn physical_display_pixels(id: ffi::CGDirectDisplayID) -> (u32, u32) {
    let mode = ffi::CGDisplayCopyDisplayMode(id);
    if !mode.is_null() {
        let pw = ffi::CGDisplayModeGetPixelWidth(mode) as u32;
        let ph = ffi::CGDisplayModeGetPixelHeight(mode) as u32;
        ffi::CGDisplayModeRelease(mode);
        let ew = pw & !1;
        let eh = ph & !1;
        if ew >= 2 && eh >= 2 {
            return (ew, eh);
        }
    }
    let lw = (ffi::CGDisplayPixelsWide(id) as u32) & !1;
    let lh = (ffi::CGDisplayPixelsHigh(id) as u32) & !1;
    (lw, lh)
}

/// Returns physical backing (width, height) of the main display (Retina-native on macOS).
pub fn screen_size() -> (u32, u32) {
    #[cfg(target_os = "macos")]
    unsafe {
        let id = ffi::CGMainDisplayID();
        let (w, h) = physical_display_pixels(id);
        if w > 0 && h > 0 {
            return (w, h);
        }
    }
    #[cfg(target_os = "windows")]
    {
        return capture_windows::screen_size();
    }
    #[cfg(target_os = "linux")]
    {
        return capture_linux::screen_size();
    }
    #[allow(unreachable_code)]
    (1920, 1080)
}

pub struct Capturer {
    width: u32,
    height: u32,
    synthetic: bool,
    display_id: u32,
    frame: u64,
    buf: Vec<u8>,
    #[cfg(target_os = "windows")]
    dxgi: Option<capture_windows::DxgiCapturer>,
    /// Picture before [`Capturer::refresh`], to tell whether it was stale.
    #[cfg(target_os = "windows")]
    before_refresh: Option<std::sync::Arc<Vec<u8>>>,
    #[cfg(target_os = "windows")]
    stale: u32,
    /// The picture from before the refresh was handed out while the new duplication had none.
    #[cfg(target_os = "windows")]
    stood_in: bool,
    #[cfg(target_os = "linux")]
    linux: Option<capture_linux::LinuxCapturer>,
}

impl Capturer {
    pub fn new(width: u32, height: u32, synthetic: bool) -> Self {
        let real = screen_size();
        let w = if width > 0 { width } else { real.0 };
        let h = if height > 0 { height } else { real.1 };
        let buf = vec![0u8; (w as usize) * (h as usize) * 3];
        Self {
            width: w,
            height: h,
            synthetic,
            display_id: main_display_id(),
            frame: 0,
            buf,
            #[cfg(target_os = "windows")]
            dxgi: None,
            #[cfg(target_os = "windows")]
            before_refresh: None,
            #[cfg(target_os = "windows")]
            stale: 0,
            #[cfg(target_os = "windows")]
            stood_in: false,
            #[cfg(target_os = "linux")]
            linux: None,
        }
    }

    pub fn with_display(width: u32, height: u32, synthetic: bool, display_id: u32) -> Self {
        let mut capturer = Self::new(width, height, synthetic);
        capturer.display_id = display_id;
        capturer
    }

    /// Capture one frame → returns RGB pixel data (3 bytes/pixel).
    pub fn capture(&mut self) -> Result<Vec<u8>, String> {
        if self.synthetic {
            return Ok(self.synthetic_frame());
        }
        #[cfg(target_os = "macos")]
        {
            return self.capture_macos();
        }
        #[cfg(target_os = "windows")]
        {
            if self.dxgi.is_none() {
                self.dxgi = Some(capture_windows::DxgiCapturer::new(
                    self.width,
                    self.height,
                    self.display_id,
                )?);
            }
            let rgb = self.dxgi.as_mut().unwrap().capture_rgb()?;
            self.frame += 1;
            return Ok(rgb);
        }
        #[cfg(target_os = "linux")]
        {
            if self.linux.is_none() {
                self.linux = Some(capture_linux::LinuxCapturer::new(self.width, self.height)?);
            }
            let rgb = self.linux.as_mut().unwrap().capture_rgb()?;
            self.frame += 1;
            return Ok(rgb);
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
        {
            Ok(self.synthetic_frame())
        }
    }

    /// Open the desktop anew, which delivers its current picture whatever the old session missed.
    /// Called when the viewer asks for a picture. A desktop that turns out to have changed twice
    /// behind the duplication is captured with GDI from then on.
    #[cfg(target_os = "windows")]
    pub fn refresh(&mut self) {
        if let Some(capture) = self.dxgi.as_ref().filter(|c| c.is_duplication()) {
            self.before_refresh = capture.last_picture();
            // Released first: one process may not hold two duplications of an output.
            self.dxgi = None;
        }
    }

    #[cfg(target_os = "windows")]
    pub fn capture_bgra_scaled(
        &mut self,
        target_w: u32,
        target_h: u32,
    ) -> Result<(std::sync::Arc<Vec<u8>>, bool), String> {
        if self.synthetic {
            let rgb = self.synthetic_frame();
            let mut bgra = Vec::with_capacity((self.width as usize) * (self.height as usize) * 4);
            for px in rgb.chunks_exact(3) {
                bgra.extend_from_slice(&[px[2], px[1], px[0], 255]);
            }
            return Ok((std::sync::Arc::new(bgra), false));
        }
        if self.dxgi.is_none() {
            match capture_windows::DxgiCapturer::new(self.width, self.height, self.display_id) {
                Ok(capture) => self.dxgi = Some(capture),
                Err(err) => {
                    // A later picture, taken after who knows what changed, proves nothing.
                    self.before_refresh = None;
                    return Err(err);
                }
            }
        }
        let res = match self.dxgi.as_mut().unwrap().capture_bgra_scaled(target_w, target_h) {
            Ok(res) => res,
            Err(err) => {
                // A reopened duplication of a still desktop may hand over no first frame until
                // something changes. The picture from before the refresh stands in meanwhile, so
                // the viewer that asked for a picture gets one; once, then as unchanged.
                if let Some(before) = self.before_refresh.as_ref().filter(|b| {
                    err.contains("before initial frame")
                        && b.len() == target_w as usize * target_h as usize * 4
                }) {
                    let repeat = self.stood_in;
                    self.stood_in = true;
                    return Ok((before.clone(), repeat));
                }
                return Err(err);
            }
        };
        // After a stand-in, the first frame is the duplication reporting a change: no evidence.
        let stood_in = std::mem::take(&mut self.stood_in);
        if let Some(before) = self.before_refresh.take().filter(|_| !stood_in) {
            self.stale = after_refresh(self.stale, &before, &res.0);
            if self.stale > 0 {
                tracing::warn!("the picture was stale ({} times in a row)", self.stale);
            }
            if self.stale >= 2 {
                self.dxgi.as_mut().unwrap().use_gdi();
            }
        }
        self.frame += 1;
        Ok(res)
    }

    #[cfg(target_os = "macos")]
    pub fn capture_bgra(&mut self) -> Result<Vec<u8>, String> {
        if self.synthetic {
            let rgb = self.synthetic_frame();
            let mut bgra = Vec::with_capacity((self.width as usize) * (self.height as usize) * 4);
            for px in rgb.chunks_exact(3) {
                bgra.extend_from_slice(&[px[2], px[1], px[0], 255]);
            }
            return Ok(bgra);
        }
        unsafe {
            let image = ffi::CGDisplayCreateImage(self.display_id);
            if image.is_null() {
                return Err(
                    "CGDisplayCreateImage returned null — screen recording permission may be missing"
                        .into(),
                );
            }
            let w = ffi::CGImageGetWidth(image) as usize;
            let h = ffi::CGImageGetHeight(image) as usize;
            let bpp = ffi::CGImageGetBitsPerPixel(image);
            let row_bytes = ffi::CGImageGetBytesPerRow(image);

            let provider = ffi::CGImageGetDataProvider(image);
            if provider.is_null() {
                ffi::CFRelease(image.cast());
                return Err("null data provider".into());
            }
            let data_ref = ffi::CGDataProviderCopyData(provider);
            if data_ref.is_null() {
                ffi::CFRelease(image.cast());
                return Err("null data from provider".into());
            }
            let len = ffi::CFDataGetLength(data_ref) as usize;
            let ptr = ffi::CFDataGetBytePtr(data_ref);
            let raw = std::slice::from_raw_parts(ptr, len);

            let tw = self.width as usize;
            let th = self.height as usize;
            let bytes_per_pixel = (bpp / 8).max(4);
            let mut out = vec![0u8; tw * th * 4];

            if w == tw && h == th && bytes_per_pixel == 4 && row_bytes >= tw * 4 {
                for row in 0..th {
                    let src_off = row * row_bytes;
                    let dst_off = row * tw * 4;
                    if src_off + tw * 4 <= len {
                        out[dst_off..dst_off + tw * 4]
                            .copy_from_slice(&raw[src_off..src_off + tw * 4]);
                    }
                }
            } else {
                // Area/2x2 box-averaged downscale for crisp text anti-aliasing when scaled
                for ty in 0..th {
                    let sy0 = (ty * h) / th;
                    let sy1 = (((ty + 1) * h) / th).max(sy0 + 1).min(h);
                    let sy_mid = (sy0 + sy1) / 2;
                    for tx in 0..tw {
                        let sx0 = (tx * w) / tw;
                        let sx1 = (((tx + 1) * w) / tw).max(sx0 + 1).min(w);
                        let sx_mid = (sx0 + sx1) / 2;
                        let dst = (ty * tw + tx) * 4;
                        let o00 = sy0 * row_bytes + sx0 * bytes_per_pixel;
                        let o01 = sy0 * row_bytes + sx_mid * bytes_per_pixel;
                        let o10 = sy_mid * row_bytes + sx0 * bytes_per_pixel;
                        let o11 = sy_mid * row_bytes + sx_mid * bytes_per_pixel;
                        if o11 + 3 < len {
                            out[dst] = ((raw[o00] as u32 + raw[o01] as u32 + raw[o10] as u32 + raw[o11] as u32 + 2) >> 2) as u8;
                            out[dst + 1] = ((raw[o00 + 1] as u32 + raw[o01 + 1] as u32 + raw[o10 + 1] as u32 + raw[o11 + 1] as u32 + 2) >> 2) as u8;
                            out[dst + 2] = ((raw[o00 + 2] as u32 + raw[o01 + 2] as u32 + raw[o10 + 2] as u32 + raw[o11 + 2] as u32 + 2) >> 2) as u8;
                            out[dst + 3] = 255;
                        }
                    }
                }
            }

            ffi::CFRelease(data_ref);
            ffi::CFRelease(image.cast());
            self.frame += 1;
            Ok(out)
        }
    }

    #[cfg(target_os = "macos")]
    fn capture_macos(&mut self) -> Result<Vec<u8>, String> {
        unsafe {
            let image = ffi::CGDisplayCreateImage(self.display_id);
            if image.is_null() {
                return Err(
                    "CGDisplayCreateImage returned null — screen recording permission may be missing"
                        .into(),
                );
            }
            let w = ffi::CGImageGetWidth(image) as u32;
            let h = ffi::CGImageGetHeight(image) as u32;
            let bpp = ffi::CGImageGetBitsPerPixel(image);
            let row_bytes = ffi::CGImageGetBytesPerRow(image) as usize;

            let provider = ffi::CGImageGetDataProvider(image);
            if provider.is_null() {
                ffi::CFRelease(image.cast());
                return Err("null data provider".into());
            }
            let data_ref = ffi::CGDataProviderCopyData(provider);
            if data_ref.is_null() {
                ffi::CFRelease(image.cast());
                return Err("null data from provider".into());
            }
            let len = ffi::CFDataGetLength(data_ref) as usize;
            let ptr = ffi::CFDataGetBytePtr(data_ref);
            let raw = std::slice::from_raw_parts(ptr, len);

            // CGImage pixels are BGRA (or RGBA depending on system).
            // Convert to RGB (3 bytes/pixel) for the wire.
            let mut rgb = Vec::with_capacity((self.width as usize) * (self.height as usize) * 3);
            let bytes_per_pixel = (bpp / 8) as usize;

            // Downscale or crop to target size if needed.
            let scale_x = w as f64 / self.width as f64;
            let scale_y = h as f64 / self.height as f64;

            for ty in 0..self.height as usize {
                let sy = (ty as f64 * scale_y) as usize;
                let row_off = sy * row_bytes;
                for tx in 0..self.width as usize {
                    let sx = (tx as f64 * scale_x) as usize;
                    let off = row_off + sx * bytes_per_pixel;
                    if off + 2 < len {
                        // BGRA → RGB swap
                        let b = raw[off];
                        let g = raw[off + 1];
                        let r = raw[off + 2];
                        rgb.push(r);
                        rgb.push(g);
                        rgb.push(b);
                    } else {
                        rgb.extend_from_slice(&[0, 0, 0]);
                    }
                }
            }

            ffi::CFRelease(data_ref);
            ffi::CFRelease(image.cast());
            self.frame += 1;
            Ok(rgb)
        }
    }

    fn synthetic_frame(&mut self) -> Vec<u8> {
        let n = (self.width as usize) * (self.height as usize) * 3;
        if self.buf.len() != n {
            self.buf.resize(n, 0);
        }
        let t = self.frame as f64 * 0.02 + self.display_id as f64 * 0.001;
        let w = self.width as usize;
        let h = self.height as usize;
        for y in 0..h {
            for x in 0..w {
                let fx = x as f64 / w as f64;
                let fy = y as f64 / h as f64;
                let r = ((fx * 255.0 + (t * 50.0).sin() * 30.0).rem_euclid(256.0)) as u8;
                let g = ((fy * 255.0 + (t * 30.0).cos() * 30.0).rem_euclid(256.0)) as u8;
                let b = (((fx + fy) * 127.0 + t * 20.0).rem_euclid(256.0)) as u8;
                let idx = (y * w + x) * 3;
                if idx + 2 < n {
                    self.buf[idx] = r;
                    self.buf[idx + 1] = g;
                    self.buf[idx + 2] = b;
                }
            }
        }
        self.frame += 1;
        self.buf.clone()
    }
}

pub fn has_screen_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        unsafe { ffi::CGPreflightScreenCaptureAccess() }
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

#[allow(dead_code)]
pub fn request_screen_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        unsafe { ffi::CGPreflightScreenCaptureAccess() || ffi::CGRequestScreenCaptureAccess() }
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

pub fn check_permission() -> Result<(), String> {
    if !has_screen_permission() {
        return Err("需要授予「屏幕与系统音频录制」权限：请在「系统设置 → 隐私与安全 → 屏幕与系统音频录制」中允许 璇璇 后重试".into());
    }
    Ok(())
}

pub fn main_display_id() -> u32 {
    #[cfg(target_os = "macos")]
    {
        unsafe { ffi::CGMainDisplayID() }
    }
    #[cfg(target_os = "windows")]
    {
        capture_windows::main_display_id()
    }
    #[cfg(target_os = "linux")]
    {
        capture_linux::main_display_id()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        0
    }
}

/// Query actual online displays; pixels and logical desktop bounds are distinct.
pub fn displays() -> Result<Vec<remotecraft_core::DisplayInfo>, String> {
    #[cfg(target_os = "macos")]
    unsafe {
        let mut count = 0;
        let status = ffi::CGGetOnlineDisplayList(0, std::ptr::null_mut(), &mut count);
        if status != 0 || count == 0 || count > 64 {
            return Err(format!(
                "cannot enumerate online displays: status={status}, count={count}"
            ));
        }
        let mut ids = vec![0; count as usize];
        let status = ffi::CGGetOnlineDisplayList(count, ids.as_mut_ptr(), &mut count);
        if status != 0 {
            return Err(format!("cannot read online displays: {status}"));
        }
        ids.truncate(count as usize);
        let main = ffi::CGMainDisplayID();
        let mut out = Vec::new();
        for id in ids {
            let bounds = ffi::CGDisplayBounds(id);
            let (width, height) = physical_display_pixels(id);
            if width == 0 || height == 0 || bounds.size.width <= 0.0 || bounds.size.height <= 0.0 {
                continue;
            }
            let built_in = ffi::CGDisplayIsBuiltin(id) != 0;
            out.push(remotecraft_core::DisplayInfo {
                id,
                name: format!(
                    "{} {id}",
                    if built_in {
                        "内置显示器"
                    } else {
                        "外接显示器"
                    }
                ),
                width,
                height,
                x: bounds.origin.x,
                y: bounds.origin.y,
                logical_width: bounds.size.width,
                logical_height: bounds.size.height,
                is_primary: id == main,
                is_builtin: built_in,
            });
        }
        out.sort_by_key(|d| (!d.is_primary, d.id));
        if out.is_empty() {
            return Err("no usable online display".into());
        }
        Ok(out)
    }
    #[cfg(target_os = "windows")]
    {
        capture_windows::enumerate_displays()
    }
    #[cfg(target_os = "linux")]
    {
        capture_linux::enumerate_displays()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        Err("display enumeration is not implemented on this platform".into())
    }
}

#[cfg(test)]
mod display_tests {
    use super::*;

    #[test]
    fn enumerates_real_online_display_geometry() {
        let items = displays().unwrap();
        assert!(items.iter().any(|d| d.id == main_display_id() && d.is_primary));
        assert!(items.iter().all(|d| {
            d.width > 0 && d.height > 0 && d.logical_width > 0.0 && d.logical_height > 0.0
        }));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn capture_ffi_uses_shared_apple_ffi_cfdata_types() {
        let null_data: ffi::CFDataRef = std::ptr::null();
        let same_type: remotecraft_core::apple_ffi::CFDataRef = null_data;
        assert!(same_type.is_null());
    }
}

/// How many refreshes in a row found the picture changed behind the duplication, after one that
/// compared `before` with `after`. Another size is no evidence; a refresh that finds the very same
/// picture shows the duplication was keeping up, so an older miss (a clock repaint that raced the
/// refresh, say) no longer counts towards giving it up.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn after_refresh(stale: u32, before: &[u8], after: &[u8]) -> u32 {
    if before.len() != after.len() {
        stale
    } else if before != after {
        stale + 1
    } else {
        0
    }
}

#[cfg(test)]
mod refresh_tests {
    use super::after_refresh;

    #[test]
    fn only_misses_in_a_row_count_against_the_duplication() {
        let (a, b, small) = ([1u8; 8], [2u8; 8], [1u8; 4]);
        assert_eq!(after_refresh(0, &a, &b), 1);
        assert_eq!(after_refresh(1, &a, &a), 0, "a refresh that found it current clears the count");
        assert_eq!(after_refresh(1, &a, &small), 1, "another size proves nothing");
        assert_eq!(after_refresh(1, &a, &b), 2);
    }
}
