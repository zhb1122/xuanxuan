//! Plain baseline H.264 decoder using OpenH264.

use openh264::decoder::Decoder;
use openh264::formats::YUVSource;

pub struct BasicH264Decoder {
    decoder: Decoder,
}

impl BasicH264Decoder {
    pub fn new() -> Result<Self, String> {
        let decoder = Decoder::new().map_err(|e| format!("OpenH264 decoder init error: {e}"))?;
        Ok(Self { decoder })
    }

    pub fn decode_to_rgb(&mut self, nal_bytes: &[u8]) -> Result<Option<(u32, u32, Vec<u8>)>, String> {
        let maybe_yuv = self
            .decoder
            .decode(nal_bytes)
            .map_err(|e| format!("OpenH264 decode error: {e}"))?;
        let Some(yuv) = maybe_yuv else {
            return Ok(None);
        };
        let (w, h) = yuv.dimensions();
        if w == 0 || h == 0 {
            return Ok(None);
        }
        let mut rgb = vec![0u8; w * h * 3];
        yuv.write_rgb8(&mut rgb);
        Ok(Some((w as u32, h as u32, rgb)))
    }

    /// Decode a packet into caller-supplied RGBA storage (`buf` is resized to exactly `w*h*4`,
    /// reusing existing capacity so steady-state decoding does zero large allocations).
    pub fn decode_into_rgba(
        &mut self,
        nal_bytes: &[u8],
        buf: &mut Vec<u8>,
    ) -> Result<Option<(u32, u32)>, String> {
        let maybe_yuv = self
            .decoder
            .decode(nal_bytes)
            .map_err(|e| format!("OpenH264 decode error: {e}"))?;
        let Some(yuv) = maybe_yuv else {
            return Ok(None);
        };
        let (w, h) = yuv.dimensions();
        if w == 0 || h == 0 {
            return Ok(None);
        }
        let needed = w * h * 4;
        if buf.capacity() < needed {
            buf.reserve_exact(needed - buf.capacity());
        }
        buf.resize(needed, 0);
        yuv.write_rgba8(buf);
        Ok(Some((w as u32, h as u32)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openh264::encoder::{Encoder, EncoderConfig};
    use openh264::formats::{RgbSliceU8, YUVBuffer};
    use openh264::OpenH264API;

    #[test]
    fn decodes_encoded_h264_frame() {
        let mut enc =
            Encoder::with_api_config(OpenH264API::from_source(), EncoderConfig::new()).unwrap();
        let src = vec![90u8; 128 * 96 * 3];
        let yuv = YUVBuffer::from_rgb8_source(RgbSliceU8::new(&src, (128, 96)));
        let bits = enc.encode(&yuv).unwrap().to_vec();

        let mut dec = BasicH264Decoder::new().unwrap();
        let (w, h, rgb) = dec.decode_to_rgb(&bits).unwrap().expect("decoded frame");
        assert_eq!((w, h), (128, 96));
        assert_eq!(rgb.len(), 128 * 96 * 3);
    }
}
