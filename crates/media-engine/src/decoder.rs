//! CPU/SIMD image and animated GIF decoder producing tightly-packed RGBA8 frames.

use std::io::Cursor;
use std::sync::Arc;

use image::codecs::gif::GifDecoder;
use image::imageops::FilterType;
use image::{
    AnimationDecoder, DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, RgbaImage,
};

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

/// Most decoded RGBA bytes one file may hold, all frames together. Larger files are scaled
/// down to fit. Kept under the GUI's 160 MiB budget for full-size textures.
pub const MAX_DECODED_BYTES: usize = 128 * 1024 * 1024;
/// Widest / tallest image a decoder accepts, and the most it may allocate (pixel bombs).
const MAX_SOURCE_SIDE: u32 = 16_384;
const MAX_DECODE_ALLOC: u64 = 512 * 1024 * 1024;

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_SIDE);
    limits.max_image_height = Some(MAX_SOURCE_SIDE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    limits
}

/// `bounds`, tightened so that `frames` frames of a `native` sized image fit in `budget`.
fn budget_bounds(
    native: (u32, u32),
    frames: usize,
    bounds: Option<(u32, u32)>,
    budget: usize,
) -> Option<(u32, u32)> {
    let (w, h) = (f64::from(native.0), f64::from(native.1));
    let fit = match bounds {
        Some((mw, mh)) if mw > 0 && mh > 0 => (f64::from(mw) / w).min(f64::from(mh) / h).min(1.0),
        _ => 1.0,
    };
    let total = (w * fit) * (h * fit) * 4.0 * frames as f64;
    if total <= budget as f64 {
        return bounds;
    }
    let scale = fit * (budget as f64 / total).sqrt();
    let side = |v: f64| (v * scale).floor().max(1.0) as u32;
    Some((side(w), side(h)))
}

/// Frames in a GIF, found by walking its blocks without decompressing them.
fn gif_frame_count(bytes: &[u8]) -> usize {
    let mut options = gif::DecodeOptions::new();
    options.skip_frame_decoding(true);
    let Ok(mut reader) = options.read_info(Cursor::new(bytes)) else {
        return 0;
    };
    let mut frames = 0;
    while let Ok(Some(_)) = reader.next_frame_info() {
        frames += 1;
    }
    frames
}

fn downscale_if_needed(img: DynamicImage, max_bounds: Option<(u32, u32)>) -> RgbaImage {
    match max_bounds {
        Some((max_w, max_h))
            if max_w > 0 && max_h > 0 && (img.width() > max_w || img.height() > max_h) =>
        {
            img.resize(max_w, max_h, FilterType::Triangle).into_rgba8()
        }
        _ => img.into_rgba8(),
    }
}

fn frame_of(rgba: RgbaImage, delay_ms: u32) -> DecodedFrame {
    let (width, height) = rgba.dimensions();
    DecodedFrame {
        width,
        height,
        rgba: Arc::new(rgba.into_raw()),
        delay_ms,
    }
}

/// Decodes raw image bytes (JPEG via SIMD `zune-jpeg`, PNG, animated GIF, WebP, BMP)
/// into RGBA8 frames, optionally downscaling to fit within `max_bounds`. The result never
/// holds more than [`MAX_DECODED_BYTES`].
pub fn decode_image_bytes(
    bytes: &[u8],
    max_bounds: Option<(u32, u32)>,
) -> Result<DecodedMedia, MediaError> {
    decode_within(bytes, max_bounds, MAX_DECODED_BYTES)
}

fn decode_within(
    bytes: &[u8],
    max_bounds: Option<(u32, u32)>,
    budget: usize,
) -> Result<DecodedMedia, MediaError> {
    if bytes.is_empty() {
        return Err(MediaError::Decode("empty media payload".to_owned()));
    }

    let format = image::guess_format(bytes).map_err(|e| MediaError::Decode(e.to_string()))?;

    if format == ImageFormat::Gif {
        let mut decoder =
            GifDecoder::new(Cursor::new(bytes)).map_err(|e| MediaError::Decode(e.to_string()))?;
        decoder
            .set_limits(limits())
            .map_err(|e| MediaError::Decode(e.to_string()))?;
        let bounds = budget_bounds(
            decoder.dimensions(),
            gif_frame_count(bytes).max(1),
            max_bounds,
            budget,
        );

        // One frame at a time: each full-size canvas is dropped once it has been shrunk.
        let mut frames = Vec::new();
        for frame in decoder.into_frames() {
            let frame = frame.map_err(|e| MediaError::Decode(e.to_string()))?;
            let (num, denom) = frame.delay().numer_denom_ms();
            let raw_ms = num.checked_div(denom).unwrap_or(100);
            // Browsers clamp 0–10ms GIF delays to 100ms (matching Chrome/WebView2).
            let delay_ms = if raw_ms < 20 { 100 } else { raw_ms };
            let image = DynamicImage::ImageRgba8(frame.into_buffer());
            // Box filtering: hundreds of frames would take seconds with the still-image filter.
            let rgba = match bounds {
                Some((w, h)) if w > 0 && h > 0 && (image.width() > w || image.height() > h) => {
                    image.thumbnail(w, h).into_rgba8()
                }
                _ => image.into_rgba8(),
            };
            frames.push(frame_of(rgba, delay_ms));
        }
        return match frames.len() {
            0 => Err(MediaError::Decode("GIF contains zero frames".to_owned())),
            1 => {
                let mut only = frames.remove(0);
                only.delay_ms = 0;
                Ok(DecodedMedia::Static(only))
            }
            _ => Ok(DecodedMedia::Animated {
                width: frames[0].width,
                height: frames[0].height,
                frames,
            }),
        };
    }

    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits());
    let decoded = reader
        .decode()
        .map_err(|e| MediaError::Decode(e.to_string()))?;
    let bounds = budget_bounds((decoded.width(), decoded.height()), 1, max_bounds, budget);
    Ok(DecodedMedia::Static(frame_of(
        downscale_if_needed(decoded, bounds),
        0,
    )))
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

    fn encode_gif(w: u32, h: u32, frames: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let mut encoder = image::codecs::gif::GifEncoder::new(&mut out);
        for i in 0..frames {
            let img: RgbaImage = ImageBuffer::from_pixel(w, h, Rgba([i as u8 * 40, 0, 0, 255]));
            encoder.encode_frame(image::Frame::new(img)).unwrap();
        }
        drop(encoder);
        out
    }

    #[test]
    fn frames_are_shrunk_to_fit_the_byte_budget() {
        let gif = encode_gif(100, 80, 6);
        assert_eq!(gif_frame_count(&gif), 6);
        let budget = 40_000; // the 6 full frames would take 192,000 bytes
        for bounds in [None, Some((90, 90))] {
            let media = decode_within(&gif, bounds, budget).unwrap();
            assert!(media.is_animated());
            assert!(media.byte_len() <= budget, "{}", media.byte_len());
            assert!(media.dimensions().0 >= 40, "not shrunk more than needed");
        }
        assert_eq!(
            decode_within(&gif, None, 1 << 20).unwrap().dimensions(),
            (100, 80)
        );
        let png = decode_within(&encode_png(200, 100), None, 20_000).unwrap();
        assert!(png.byte_len() <= 20_000);
    }

    #[test]
    fn oversized_dimensions_are_refused() {
        assert!(decode_image_bytes(&encode_png(MAX_SOURCE_SIDE + 1, 1), None).is_err());
    }

    #[test]
    fn rejects_empty_and_corrupt_bytes() {
        assert!(decode_image_bytes(&[], None).is_err());
        assert!(decode_image_bytes(b"not an image", None).is_err());
    }
}
