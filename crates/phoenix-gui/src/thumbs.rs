//! Catalog thumbnails: `MediaLoader` (disk cache → network → SIMD decode on the media pool)
//! → BGRA conversion off the UI thread → GPU textures kept in a `TextureBudgetCache`.
//!
//! [`ThumbStore`] is the bookkeeping (pure, generic over the texture handle so it is tested
//! without a GPU): which keys are cached, in flight (with their `CancellationToken`) or failed.
//! Off-screen loads are cancelled when cards scroll away; failures are not retried until the
//! catalog is refreshed.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use media_engine::{DecodedMedia, EvictedTexture, MediaError, MediaKey, TextureBudgetCache};
use tokio_util::sync::CancellationToken;

/// GPU budget for catalog thumbnails (a 250×250 OP thumb is 244 KiB; ~800 fit).
pub const THUMB_BUDGET_BYTES: usize = 192 * 1024 * 1024;
/// At most this many thumbnails load at once; the rest are requested as loads finish.
pub const MAX_IN_FLIGHT: usize = 24;

/// A ready thumbnail: the image and, for spoilered OPs, a blurred + darkened copy shown until
/// hover (`filter: blur(7px) brightness(0.4)`).
#[derive(Clone)]
pub struct ThumbImages<T> {
    pub normal: T,
    pub blurred: Option<T>,
    pub width: u32,
    pub height: u32,
}

/// What a card shows for its thumbnail.
#[derive(Clone)]
pub enum ThumbStatus<T> {
    /// Not requested yet (or cancelled while off-screen).
    Missing,
    Loading,
    Ready(ThumbImages<T>),
    Failed,
}

impl<T> ThumbStatus<T> {
    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }
}

/// Cache + in-flight + failure bookkeeping for thumbnails.
pub struct ThumbStore<T> {
    cache: TextureBudgetCache<ThumbImages<T>>,
    in_flight: HashMap<MediaKey, CancellationToken>,
    failed: HashSet<MediaKey>,
    /// Frame in which each in-flight key was last on screen (or in the overdraw band).
    wanted_frame: HashMap<MediaKey, u64>,
    max_in_flight: usize,
}

impl<T: Clone> ThumbStore<T> {
    pub fn new(budget_bytes: usize, max_in_flight: usize) -> Self {
        Self {
            cache: TextureBudgetCache::new(budget_bytes),
            in_flight: HashMap::new(),
            failed: HashSet::new(),
            wanted_frame: HashMap::new(),
            max_in_flight: max_in_flight.max(1),
        }
    }

    /// Current status; a ready thumbnail is marked most-recently-used.
    pub fn status(&mut self, key: &MediaKey) -> ThumbStatus<T> {
        if let Some(images) = self.cache.get(key) {
            return ThumbStatus::Ready(images.clone());
        }
        if self.in_flight.contains_key(key) {
            ThumbStatus::Loading
        } else if self.failed.contains(key) {
            ThumbStatus::Failed
        } else {
            ThumbStatus::Missing
        }
    }

    /// Records that `key` is wanted in `frame`; returns a token when a new load should start
    /// (not cached, not loading, not failed, and below the in-flight cap).
    pub fn request(&mut self, key: &MediaKey, frame: u64) -> Option<CancellationToken> {
        if self.cache.contains(key) || self.failed.contains(key) {
            return None;
        }
        if self.in_flight.contains_key(key) {
            self.wanted_frame.insert(key.clone(), frame);
            return None;
        }
        if self.in_flight.len() >= self.max_in_flight {
            return None;
        }
        let token = CancellationToken::new();
        self.in_flight.insert(key.clone(), token.clone());
        self.wanted_frame.insert(key.clone(), frame);
        Some(token)
    }

    /// A load finished: caches the images, returning textures evicted to stay in budget
    /// (the caller frees them on the GPU). A thumbnail larger than the whole budget is dropped.
    pub fn finish_ok(&mut self, key: MediaKey, images: ThumbImages<T>) -> Vec<T> {
        self.in_flight.remove(&key);
        self.wanted_frame.remove(&key);
        let frames = if images.blurred.is_some() { 2 } else { 1 };
        match self
            .cache
            .insert_frames(key, images.width, images.height, frames, images)
        {
            Ok(evicted) => flatten(evicted),
            Err(oversized) => {
                let mut out = vec![oversized.value.normal];
                out.extend(oversized.value.blurred);
                out
            }
        }
    }

    /// A load failed. Cancelled loads may be requested again; real failures are remembered.
    pub fn finish_err(&mut self, key: &MediaKey, cancelled: bool) {
        self.in_flight.remove(key);
        self.wanted_frame.remove(key);
        if !cancelled {
            self.failed.insert(key.clone());
        }
    }

    /// Cancels in-flight loads not wanted since `oldest_frame`. Returns how many.
    pub fn cancel_stale(&mut self, oldest_frame: u64) -> usize {
        let stale: Vec<MediaKey> = self
            .wanted_frame
            .iter()
            .filter(|(_, f)| **f < oldest_frame)
            .map(|(k, _)| k.clone())
            .collect();
        for key in &stale {
            if let Some(token) = self.in_flight.remove(key) {
                token.cancel();
            }
            self.wanted_frame.remove(key);
        }
        stale.len()
    }

    /// Refresh: failed thumbnails may be tried again.
    pub fn clear_failed(&mut self) {
        self.failed.clear();
    }

    pub fn in_flight(&self) -> usize {
        self.in_flight.len()
    }

    pub fn cached(&self) -> usize {
        self.cache.len()
    }

    pub fn used_bytes(&self) -> usize {
        self.cache.used_bytes()
    }
}

fn flatten<T>(evicted: Vec<EvictedTexture<ThumbImages<T>>>) -> Vec<T> {
    let mut out = Vec::new();
    for e in evicted {
        out.push(e.value.normal);
        out.extend(e.value.blurred);
    }
    out
}

/// Cache key of a catalog thumbnail decoded to fit `max_px` (150 px × the window scale).
pub fn thumb_key(board: &str, tim: u64, max_px: u32) -> MediaKey {
    MediaKey::thumb(board, tim, Some((max_px, max_px)))
}

/// RGBA8 → BGRA8 in place (GPUI's `RenderImage` frames are BGRA).
pub fn rgba_to_bgra(pixels: &mut [u8]) {
    for px in pixels.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
}

/// `blur(7px) brightness(0.4)` on an RGBA image.
pub fn spoiler_version(rgba: &image::RgbaImage) -> image::RgbaImage {
    let mut out = image::imageops::blur(rgba, 7.0);
    for px in out.pixels_mut() {
        for c in &mut px.0[..3] {
            *c = (f32::from(*c) * 0.4).round() as u8;
        }
    }
    out
}

/// First frame of a decoded thumbnail as an RGBA image.
pub fn first_frame(media: &DecodedMedia) -> Option<image::RgbaImage> {
    let frame = match media {
        DecodedMedia::Static(f) => f,
        DecodedMedia::Animated { frames, .. } => frames.first()?,
    };
    image::RgbaImage::from_raw(frame.width, frame.height, frame.rgba.as_ref().clone())
}

/// Builds GPU-ready images from a decoded thumbnail (runs on a blocking worker).
pub fn build_render_images(
    media: &DecodedMedia,
    blur: bool,
) -> Result<ThumbImages<Arc<gpui::RenderImage>>, MediaError> {
    let rgba = first_frame(media).ok_or_else(|| MediaError::Decode("empty thumbnail".into()))?;
    let (width, height) = rgba.dimensions();
    let to_render = |mut img: image::RgbaImage| {
        rgba_to_bgra(&mut img);
        Arc::new(gpui::RenderImage::new(vec![image::Frame::new(img)]))
    };
    let blurred = blur.then(|| to_render(spoiler_version(&rgba)));
    Ok(ThumbImages {
        normal: to_render(rgba),
        blurred,
        width,
        height,
    })
}

/// Loads one thumbnail on the background runtime: fetch/decode through `loader`, then the
/// BGRA conversion (and spoiler blur) on the blocking pool.
pub async fn load_thumb(
    loader: media_engine::MediaLoader,
    key: MediaKey,
    blur: bool,
    cancel: CancellationToken,
) -> Result<ThumbImages<Arc<gpui::RenderImage>>, MediaError> {
    let media = loader.load(key, cancel.clone()).await?;
    if cancel.is_cancelled() {
        return Err(MediaError::Cancelled);
    }
    tokio::task::spawn_blocking(move || build_render_images(&media, blur))
        .await
        .map_err(|e| MediaError::Decode(e.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u64) -> MediaKey {
        thumb_key("g", n, 150)
    }

    fn imgs(v: u32, w: u32, blurred: bool) -> ThumbImages<u32> {
        ThumbImages {
            normal: v,
            blurred: blurred.then_some(v + 1000),
            width: w,
            height: w,
        }
    }

    #[test]
    fn missing_loading_ready_transitions() {
        let mut s: ThumbStore<u32> = ThumbStore::new(1 << 20, 4);
        assert!(matches!(s.status(&key(1)), ThumbStatus::Missing));
        let token = s.request(&key(1), 1).expect("starts a load");
        assert!(!token.is_cancelled());
        assert!(matches!(s.status(&key(1)), ThumbStatus::Loading));
        assert!(s.request(&key(1), 2).is_none(), "no duplicate load");
        assert!(s.finish_ok(key(1), imgs(7, 10, false)).is_empty());
        match s.status(&key(1)) {
            ThumbStatus::Ready(i) => assert_eq!(i.normal, 7),
            _ => panic!("expected ready"),
        }
        assert!(s.request(&key(1), 3).is_none(), "cached: nothing to load");
        assert_eq!((s.in_flight(), s.cached()), (0, 1));
    }

    #[test]
    fn failures_stick_until_refresh_but_cancellation_does_not() {
        let mut s: ThumbStore<u32> = ThumbStore::new(1 << 20, 4);
        s.request(&key(1), 1).unwrap();
        s.finish_err(&key(1), false);
        assert!(matches!(s.status(&key(1)), ThumbStatus::Failed));
        assert!(s.request(&key(1), 2).is_none());
        s.clear_failed();
        assert!(s.request(&key(1), 3).is_some());

        s.request(&key(2), 3).unwrap();
        s.finish_err(&key(2), true);
        assert!(matches!(s.status(&key(2)), ThumbStatus::Missing));
        assert!(s.request(&key(2), 4).is_some());
    }

    #[test]
    fn in_flight_cap_and_stale_cancellation() {
        let mut s: ThumbStore<u32> = ThumbStore::new(1 << 20, 2);
        let t1 = s.request(&key(1), 1).unwrap();
        let t2 = s.request(&key(2), 1).unwrap();
        assert!(s.request(&key(3), 1).is_none(), "cap reached");
        // key 2 is still on screen in frame 5, key 1 scrolled away
        assert!(s.request(&key(2), 5).is_none());
        assert_eq!(s.cancel_stale(4), 1);
        assert!(t1.is_cancelled() && !t2.is_cancelled());
        assert!(matches!(s.status(&key(1)), ThumbStatus::Missing));
        assert!(s.request(&key(3), 5).is_some(), "slot freed");
    }

    #[test]
    fn budget_evicts_lru_and_returns_textures_to_free() {
        // 10×10 = 400 B, spoiler pairs 800 B; budget 1000 B.
        let mut s: ThumbStore<u32> = ThumbStore::new(1000, 8);
        for n in 1..=2 {
            s.request(&key(n), 1);
        }
        assert!(s.finish_ok(key(1), imgs(1, 10, false)).is_empty());
        assert!(s.finish_ok(key(2), imgs(2, 10, false)).is_empty());
        let _ = s.status(&key(1)); // touch 1 → 2 is LRU
        s.request(&key(3), 1);
        let freed = s.finish_ok(key(3), imgs(3, 10, true));
        assert_eq!(freed, vec![2, 1]);
        assert!(s.used_bytes() <= 1000);
        // larger than the whole budget: handed straight back
        s.request(&key(4), 1);
        assert_eq!(s.finish_ok(key(4), imgs(4, 100, false)), vec![4]);
    }

    #[test]
    fn pixel_helpers() {
        let mut px = vec![1, 2, 3, 4, 5, 6, 7, 8];
        rgba_to_bgra(&mut px);
        assert_eq!(px, vec![3, 2, 1, 4, 7, 6, 5, 8]);

        let img = image::RgbaImage::from_pixel(8, 8, image::Rgba([200, 100, 50, 255]));
        let s = spoiler_version(&img);
        let [r, g, b, a] = s.get_pixel(4, 4).0;
        assert!(r.abs_diff(80) <= 1 && g.abs_diff(40) <= 1 && b.abs_diff(20) <= 1);
        assert_eq!(a, 255);

        let media = DecodedMedia::Static(media_engine::DecodedFrame {
            width: 2,
            height: 1,
            rgba: Arc::new(vec![10, 20, 30, 255, 40, 50, 60, 255]),
            delay_ms: 0,
        });
        let f = first_frame(&media).unwrap();
        assert_eq!(f.dimensions(), (2, 1));
        let built = build_render_images(&media, true).unwrap();
        assert_eq!((built.width, built.height), (2, 1));
        assert!(built.blurred.is_some());
        assert_eq!(built.normal.as_bytes(0).unwrap()[..4], [30, 20, 10, 255]);
    }
}
