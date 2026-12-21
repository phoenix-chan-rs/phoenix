//! CPU/SIMD image and animated GIF decoder producing tightly-packed RGBA8 frames.

use std::io::Cursor;
use std::sync::Arc;

use image::codecs::gif::GifDecoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, DynamicImage, ImageFormat, RgbaImage};

use crate::MediaError;

/// One decoded RGBA8 frame ready for GPU texture upload.
#[derive(Debug, Clone)]
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA8 bytes (`width * height * 4`).
    pub rgba: Arc<Vec<u8>>,
    /// Frame display duration in milliseconds (`0` for static images).
    pub delay_ms: u32,
}

impl DecodedFrame {
    /// Exact GPU texture footprint in bytes (`width * height * 4`).
    pub fn byte_len(&self) -> usize {
        (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(4)
    }
}

/// Decoded static image or multi-frame animation.
#[derive(Debug, Clone)]
pub enum DecodedMedia {
    Static(DecodedFrame),
    Animated {
        width: u32,
        height: u32,
        frames: Vec<DecodedFrame>,
    },
}

impl DecodedMedia {
    pub fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Static(f) => (f.width, f.height),
            Self::Animated { width, height, .. } => (*width, *height),
        }
    }

    /// Total RGBA byte size across all frames.
    pub fn byte_len(&self) -> usize {
        match self {
            Self::Static(f) => f.byte_len(),
            Self::Animated { frames, .. } => frames.iter().map(DecodedFrame::byte_len).sum(),
        }
    }

    pub fn is_animated(&self) -> bool {
        matches!(self, Self::Animated { .. })
    }
}

fn downscale_if_needed(img: RgbaImage, max_bounds: Option<(u32, u32)>) -> RgbaImage {
    let Some((max_w, max_h)) = max_bounds else {
        return img;
    };
    if max_w == 0 || max_h == 0 || (img.width() <= max_w && img.height() <= max_h) {
        return img;
    }
    DynamicImage::ImageRgba8(img)
        .resize(max_w, max_h, FilterType::Triangle)
        .into_rgba8()
}

/// Decodes raw image bytes (JPEG via SIMD `zune-jpeg`, PNG, animated GIF, WebP, BMP)
/// into RGBA8 frames, optionally downscaling to fit within `max_bounds`.
pub fn decode_image_bytes(
    bytes: &[u8],
    max_bounds: Option<(u32, u32)>,
) -> Result<DecodedMedia, MediaError> {
    if bytes.is_empty() {
        return Err(MediaError::Decode("empty media payload".to_owned()));
    }

    let format = image::guess_format(bytes).map_err(|e| MediaError::Decode(e.to_string()))?;

    if format == ImageFormat::Gif {
        let decoder =
            GifDecoder::new(Cursor::new(bytes)).map_err(|e| MediaError::Decode(e.to_string()))?;
        let raw_frames = decoder
            .into_frames()
            .collect_frames()
            .map_err(|e| MediaError::Decode(e.to_string()))?;
        if raw_frames.is_empty() {
            return Err(MediaError::Decode("GIF contains zero frames".to_owned()));
        }
        if raw_frames.len() == 1 {
            let frame = raw_frames.into_iter().next().unwrap();
            let rgba = downscale_if_needed(frame.into_buffer(), max_bounds);
            let (width, height) = rgba.dimensions();
            return Ok(DecodedMedia::Static(DecodedFrame {
                width,
                height,
                rgba: Arc::new(rgba.into_raw()),
                delay_ms: 0,
            }));
        }

        let mut frames = Vec::with_capacity(raw_frames.len());
        let mut out_w = 0u32;
        let mut out_h = 0u32;
        for frame in raw_frames {
            let (num, denom) = frame.delay().numer_denom_ms();
            let raw_ms = num.checked_div(denom).unwrap_or(100);
            // Browsers clamp 0–10ms GIF delays to 100ms (matching Chrome/WebView2).
            let delay_ms = if raw_ms < 20 { 100 } else { raw_ms };
            let rgba = downscale_if_needed(frame.into_buffer(), max_bounds);
            let (w, h) = rgba.dimensions();
            out_w = w;
            out_h = h;
            frames.push(DecodedFrame {
                width: w,
                height: h,
                rgba: Arc::new(rgba.into_raw()),
                delay_ms,
            });
        }
        return Ok(DecodedMedia::Animated {
            width: out_w,
            height: out_h,
            frames,
        });
    }

    let decoded = image::load_from_memory_with_format(bytes, format)
        .map_err(|e| MediaError::Decode(e.to_string()))?;
    let rgba = downscale_if_needed(decoded.into_rgba8(), max_bounds);
    let (width, height) = rgba.dimensions();
    Ok(DecodedMedia::Static(DecodedFrame {
        width,
        height,
        rgba: Arc::new(rgba.into_raw()),
        delay_ms: 0,
    }))
}

#[cfg(test)]
mod tests {
    use image::{ImageBuffer, Rgba};

    use super::*;

    fn encode_png(w: u32, h: u32) -> Vec<u8> {
        let img: RgbaImage = ImageBuffer::from_pixel(w, h, Rgba([10, 20, 30, 255]));
        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    #[test]
    fn decodes_png_and_respects_downscale_bounds() {
        let bytes = encode_png(200, 100);
        let full = decode_image_bytes(&bytes, None).unwrap();
        assert_eq!(full.dimensions(), (200, 100));
        assert_eq!(full.byte_len(), 200 * 100 * 4);
        assert!(!full.is_animated());

        let scaled = decode_image_bytes(&bytes, Some((50, 50))).unwrap();
        assert_eq!(scaled.dimensions(), (50, 25));
        assert_eq!(scaled.byte_len(), 50 * 25 * 4);
    }

    #[test]
    fn rejects_empty_and_corrupt_bytes() {
        assert!(decode_image_bytes(&[], None).is_err());
        assert!(decode_image_bytes(b"not an image", None).is_err());
    }
}
