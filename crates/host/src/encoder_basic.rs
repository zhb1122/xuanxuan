//! Low-latency H.264 encoder using OpenH264 (screen-content tuned, reusable YUV buffer).

use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod,
    QpRange, RateControlMode, UsageType,
};
use openh264::formats::{BgraSliceU8, RgbSliceU8, YUVBuffer};
use openh264::OpenH264API;

pub struct BasicH264Encoder {
    encoder: Encoder,
    width: u32,
    height: u32,
    /// Reused I420 buffer so we never allocate/page-fault ~3MB per frame at 60fps.
    yuv: YUVBuffer,
    scale_scratch: Vec<u8>,
}

impl BasicH264Encoder {
    pub fn new(width: u32, height: u32, fps: u32, bitrate_bps: u32) -> Result<Self, String> {
        let w = (width.max(2)) & !1;
        let h = (height.max(2)) & !1;
        let fps_clamped = fps.clamp(1, 60);
        let cfg = EncoderConfig::new()
            .bitrate(BitRate::from_bps(bitrate_bps.clamp(500_000, 40_000_000)))
            .max_frame_rate(FrameRate::from_hz(fps_clamped as f32))
            // Screen content mode keeps text crisp and avoids camera denoising softness.
            .usage_type(UsageType::ScreenContentRealTime)
            .rate_control_mode(RateControlMode::Bitrate)
            // Cap max QP so 1080p text never turns blocky during screen bursts; min QP 16
            // avoids over-spending bits on flat regions.
            .qp(QpRange::new(16, 40))
            // Medium motion-search quality: screen bursts (scrolling, dragging windows) stay
            // sharper than Low without the CPU cost of High; static-skip keeps the load low.
            .complexity(Complexity::Medium)
            // Periodic IDR every ~2s as a safety net (immediate recovery also driven by
            // force_intra_frame when our latest-only queue drops an encoded frame).
            .intra_frame_period(IntraFramePeriod::from_num_frames((fps_clamped * 2).max(30)));
        let encoder = Encoder::with_api_config(OpenH264API::from_source(), cfg)
            .map_err(|e| format!("OpenH264 init error: {e}"))?;
        Ok(Self {
            encoder,
            width: w,
            height: h,
            yuv: YUVBuffer::new(w as usize, h as usize),
            scale_scratch: Vec::new(),
        })
    }

    pub fn force_intra_frame(&mut self) {
        self.encoder.force_intra_frame();
    }

    pub fn encode_bgra(&mut self, bgra: &[u8], src_w: u32, src_h: u32) -> Result<(Vec<u8>, bool), String> {
        let (dst_w, dst_h) = (self.width as usize, self.height as usize);
        let src_w = src_w as usize;
        let src_h = src_h as usize;
        let expected = src_w.saturating_mul(src_h).saturating_mul(4);
        if bgra.len() < expected || src_w == 0 || src_h == 0 {
            return Err("BGRA frame buffer shorter than dimensions".into());
        }
        if src_w == dst_w && src_h == dst_h {
            self.yuv.read_bgra8(BgraSliceU8::new(&bgra[..expected], (dst_w, dst_h)));
        } else {
            self.scale_scratch.resize(dst_w * dst_h * 4, 0);
            for y in 0..dst_h {
                let sy = (y * src_h) / dst_h;
                let row = &bgra[sy * src_w * 4..(sy + 1) * src_w * 4];
                let out_row = &mut self.scale_scratch[y * dst_w * 4..(y + 1) * dst_w * 4];
                for x in 0..dst_w {
                    let sx = (x * src_w) / dst_w;
                    out_row[x * 4..x * 4 + 4].copy_from_slice(&row[sx * 4..sx * 4 + 4]);
                }
            }
            self.yuv
                .read_bgra8(BgraSliceU8::new(&self.scale_scratch, (dst_w, dst_h)));
        }
        self.encode_current_yuv()
    }

    #[cfg_attr(target_os = "windows", allow(dead_code))]
    pub fn encode_rgb(&mut self, rgb: &[u8], src_w: u32, src_h: u32) -> Result<(Vec<u8>, bool), String> {
        let (dst_w, dst_h) = (self.width as usize, self.height as usize);
        let expected = (src_w as usize) * (src_h as usize) * 3;
        if rgb.len() < expected {
            return Err("RGB frame buffer shorter than dimensions".into());
        }
        if src_w as usize == dst_w && src_h as usize == dst_h {
            self.yuv.read_rgb8(RgbSliceU8::new(&rgb[..expected], (dst_w, dst_h)));
        } else {
            self.scale_scratch.resize(dst_w * dst_h * 3, 0);
            for y in 0..dst_h {
                let sy = (y * src_h as usize) / dst_h;
                let row = &rgb[sy * src_w as usize * 3..(sy + 1) * src_w as usize * 3];
                let out_row = &mut self.scale_scratch[y * dst_w * 3..(y + 1) * dst_w * 3];
                for x in 0..dst_w {
                    let sx = (x * src_w as usize) / dst_w;
                    out_row[x * 3..x * 3 + 3].copy_from_slice(&row[sx * 3..sx * 3 + 3]);
                }
            }
            self.yuv
                .read_rgb8(RgbSliceU8::new(&self.scale_scratch, (dst_w, dst_h)));
        }
        self.encode_current_yuv()
    }

    fn encode_current_yuv(&mut self) -> Result<(Vec<u8>, bool), String> {
        let bitstream = self
            .encoder
            .encode(&self.yuv)
            .map_err(|e| format!("OpenH264 encode error: {e}"))?;
        let is_key = matches!(bitstream.frame_type(), FrameType::IDR | FrameType::I);
        Ok((bitstream.to_vec(), is_key))
    }
}

pub fn clamp_even_dimensions(w: u32, h: u32) -> (u32, u32) {
    let max_w = 1920u32;
    let max_h = 1080u32;
    let (mut tw, mut th) = (w.max(2), h.max(2));
    if tw > max_w || th > max_h {
        let scale = (max_w as f64 / tw as f64).min(max_h as f64 / th as f64);
        tw = ((tw as f64 * scale).round() as u32).max(2);
        th = ((th as f64 * scale).round() as u32).max(2);
    }
    (tw & !1, th & !1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_synthetic_rgb_frame_to_h264() {
        let mut enc = BasicH264Encoder::new(160, 96, 24, 500_000).unwrap();
        let rgb = vec![120u8; 160 * 96 * 3];
        let (bytes, is_key) = enc.encode_rgb(&rgb, 160, 96).unwrap();
        assert!(!bytes.is_empty());
        assert!(is_key);
    }

    #[test]
    fn encodes_bgra_directly() {
        let mut enc = BasicH264Encoder::new(160, 96, 30, 2_000_000).unwrap();
        let bgra = vec![90u8; 160 * 96 * 4];
        let (bytes, is_key) = enc.encode_bgra(&bgra, 160, 96).unwrap();
        assert!(!bytes.is_empty());
        assert!(is_key);
    }
}
