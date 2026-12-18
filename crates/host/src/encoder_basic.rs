//! Plain unoptimized baseline H.264 encoder using OpenH264.

use openh264::encoder::{BitRate, Encoder, EncoderConfig, FrameRate, FrameType};
use openh264::formats::{RgbSliceU8, YUVBuffer};
use openh264::OpenH264API;

pub struct BasicH264Encoder {
    encoder: Encoder,
    width: u32,
    height: u32,
}

impl BasicH264Encoder {
    pub fn new(width: u32, height: u32, fps: u32, bitrate_bps: u32) -> Result<Self, String> {
        let w = (width.max(2)) & !1;
        let h = (height.max(2)) & !1;
        let cfg = EncoderConfig::new()
            .bitrate(BitRate::from_bps(bitrate_bps.max(250_000)))
            .max_frame_rate(FrameRate::from_hz(fps.clamp(1, 60) as f32));
        let encoder = Encoder::with_api_config(OpenH264API::from_source(), cfg)
            .map_err(|e| format!("OpenH264 init error: {e}"))?;
        Ok(Self {
            encoder,
            width: w,
            height: h,
        })
    }

    pub fn force_intra_frame(&mut self) {
        self.encoder.force_intra_frame();
    }

    pub fn encode_rgb(&mut self, rgb: &[u8], src_w: u32, src_h: u32) -> Result<(Vec<u8>, bool), String> {
        let (dst_w, dst_h) = (self.width as usize, self.height as usize);
        let expected = (src_w as usize) * (src_h as usize) * 3;
        if rgb.len() < expected {
            return Err("RGB frame buffer shorter than dimensions".into());
        }
        let scaled_storage;
        let slice = if src_w as usize == dst_w && src_h as usize == dst_h {
            &rgb[..expected]
        } else {
            scaled_storage = nearest_resize_rgb(rgb, src_w as usize, src_h as usize, dst_w, dst_h);
            &scaled_storage
        };
        let yuv = YUVBuffer::from_rgb8_source(RgbSliceU8::new(slice, (dst_w, dst_h)));
        let bitstream = self
            .encoder
            .encode(&yuv)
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

fn nearest_resize_rgb(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
    let mut out = vec![0u8; dw * dh * 3];
    for y in 0..dh {
        let sy = (y * sh) / dh;
        for x in 0..dw {
            let sx = (x * sw) / dw;
            let si = (sy * sw + sx) * 3;
            let di = (y * dw + x) * 3;
            out[di..di + 3].copy_from_slice(&src[si..si + 3]);
        }
    }
    out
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
}
