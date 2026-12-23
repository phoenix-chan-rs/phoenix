//! Full-size images for inline expansion and the image hover (Step 4.3).
//!
//! `MediaLoader` fetches the original (disk cache → network, deduplicated) and decodes it on the
//! media pool, downscaled to the size it is drawn at; the frames are converted to BGRA on the
//! blocking pool into one GPUI `RenderImage` (all animation frames in it, painted by index).
//!
//! [`FullMediaStore`] is the bookkeeping, generic over the texture so it is tested without a
//! GPU: a [`TextureBudgetCache`] charged `w × h × 4 × frames`, the loads in flight and the
//! failures. Textures the cache evicts are returned to the caller, which frees them on the GPU;
//! a view that still shows an evicted file finds it missing and loads it again (from the disk
//! cache), as the Step 2.2 contract says. A file larger than the whole budget is kept in a
//! single overflow slot (the newest one) so it can still be shown.
//!
//! Video frames get their own small budget ([`VideoFrameStore`]): one texture per playing
//! video, replaced on every new frame.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use media_engine::{
    DecodedMedia, EvictedTexture, MediaError, MediaKey, MediaLoader, TextureBudgetCache,
    rgba_texture_bytes,
};
use tokio_util::sync::CancellationToken;

/// GPU budget for expanded / hovered originals. With the thumbnails' 192 MiB and the video
/// frames' 32 MiB this keeps every texture inside media-engine's 384 MiB default.
pub const FULL_BUDGET_BYTES: usize = 160 * 1024 * 1024;
/// GPU budget for the current frame of each video.
pub const VIDEO_FRAME_BUDGET_BYTES: usize = 32 * 1024 * 1024;
/// At most this many originals decode at once.
pub const MAX_FULL_IN_FLIGHT: usize = 6;

/// A decoded original ready to draw.
#[derive(Clone, Debug)]
pub struct FullImage<T> {
    pub image: T,
    /// Decoded (texture) size in pixels.
    pub width: u32,
    pub height: u32,
    /// Frame delays (one entry for a static image, `0` delay).
    pub delays: Vec<Duration>,
}

impl<T> FullImage<T> {
    pub fn frames(&self) -> usize {
        self.delays.len().max(1)
    }

    pub fn is_animated(&self) -> bool {
        self.delays.len() > 1
    }

    pub fn bytes(&self) -> usize {
        rgba_texture_bytes(self.width, self.height, self.frames())
    }
}

/// What a view shows for an original.
#[derive(Clone, Debug)]
pub enum FullStatus<T> {
    Missing,
    Loading,
    Ready(FullImage<T>),
    Failed(String),
}

/// Cache + in-flight + failure bookkeeping for originals.
pub struct FullMediaStore<T> {
    cache: TextureBudgetCache<FullImage<T>>,
    /// The newest original larger than the whole budget.
    overflow: Option<(MediaKey, FullImage<T>)>,
    in_flight: HashMap<MediaKey, CancellationToken>,
    failed: HashMap<MediaKey, String>,
    max_in_flight: usize,
    /// Files evicted while a view was showing them (counted for the frame log).
    reloads: u64,
    evicted_keys: HashSet<MediaKey>,
}

impl<T: Clone> FullMediaStore<T> {
    pub fn new(budget_bytes: usize, max_in_flight: usize) -> Self {
        Self {
            cache: TextureBudgetCache::new(budget_bytes),
            overflow: None,
            in_flight: HashMap::new(),
            failed: HashMap::new(),
            max_in_flight: max_in_flight.max(1),
            reloads: 0,
            evicted_keys: HashSet::new(),
        }
    }

    /// Current status; a ready file is marked most-recently-used (call for what is drawn).
    pub fn status(&mut self, key: &MediaKey) -> FullStatus<T> {
        if let Some(img) = self.cache.get(key) {
            return FullStatus::Ready(img.clone());
        }
        if let Some((k, img)) = &self.overflow
            && k == key
        {
            return FullStatus::Ready(img.clone());
        }
        if self.in_flight.contains_key(key) {
            FullStatus::Loading
        } else if let Some(e) = self.failed.get(key) {
            FullStatus::Failed(e.clone())
        } else {
            FullStatus::Missing
        }
    }

    /// Returns a token when a load of `key` should start.
    pub fn request(&mut self, key: &MediaKey) -> Option<CancellationToken> {
        if self.cache.contains(key)
            || self.overflow.as_ref().is_some_and(|(k, _)| k == key)
            || self.failed.contains_key(key)
            || self.in_flight.contains_key(key)
            || self.in_flight.len() >= self.max_in_flight
        {
            return None;
        }
        if self.evicted_keys.remove(key) {
            self.reloads += 1;
        }
        let token = CancellationToken::new();
        self.in_flight.insert(key.clone(), token.clone());
        Some(token)
    }

    /// A load finished: caches the image and returns the textures to free.
    pub fn finish_ok(&mut self, key: MediaKey, image: FullImage<T>) -> Vec<T> {
        self.in_flight.remove(&key);
        let (w, h, frames) = (image.width, image.height, image.frames());
        match self.cache.insert_frames(key, w, h, frames, image) {
            Ok(evicted) => self.note_evicted(evicted),
            Err(oversized) => {
                let previous = self.overflow.replace((oversized.key, oversized.value));
                previous.map(|(_, img)| vec![img.image]).unwrap_or_default()
            }
        }
    }

    fn note_evicted(&mut self, evicted: Vec<EvictedTexture<FullImage<T>>>) -> Vec<T> {
        evicted
            .into_iter()
            .map(|e| {
                self.evicted_keys.insert(e.key);
                e.value.image
            })
            .collect()
    }

    /// A load failed (cancelled loads may be requested again).
    pub fn finish_err(&mut self, key: &MediaKey, error: Option<String>) {
        self.in_flight.remove(key);
        if let Some(e) = error {
            self.failed.insert(key.clone(), e);
        }
    }

    /// Cancels the load of `key` (nobody shows it any more).
    pub fn cancel(&mut self, key: &MediaKey) {
        if let Some(token) = self.in_flight.remove(key) {
            token.cancel();
        }
    }

    /// Refresh: failed originals may be tried again.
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

    pub fn capacity_bytes(&self) -> usize {
        self.cache.capacity_bytes()
    }

    /// Evicted originals that had to be loaded again.
    pub fn reloads(&self) -> u64 {
        self.reloads
    }
}

/// The current frame of each playing video, under its own byte budget.
pub struct VideoFrameStore<T> {
    cache: TextureBudgetCache<T>,
    /// Sequence number of the frame cached per key.
    seqs: HashMap<MediaKey, u64>,
}

impl<T> VideoFrameStore<T> {
    pub fn new(budget_bytes: usize) -> Self {
        Self {
            cache: TextureBudgetCache::new(budget_bytes),
            seqs: HashMap::new(),
        }
    }

    /// Stores a new frame for `key`, returning the textures to free (its previous frame and any
    /// frames of other videos evicted to stay in budget). A frame larger than the whole budget
    /// is returned too and nothing is cached.
    pub fn put(&mut self, key: MediaKey, seq: u64, width: u32, height: u32, frame: T) -> Vec<T> {
        match self.cache.insert(key.clone(), width, height, frame) {
            Ok(evicted) => {
                let freed = evicted
                    .into_iter()
                    .map(|e| {
                        if e.key != key {
                            self.seqs.remove(&e.key);
                        }
                        e.value
                    })
                    .collect();
                self.seqs.insert(key, seq);
                freed
            }
            Err(oversized) => {
                self.seqs.remove(&key);
                vec![oversized.value]
            }
        }
    }

    /// The frame of `key` (marked most-recently-used) and its sequence number.
    pub fn get(&mut self, key: &MediaKey) -> Option<(&T, u64)> {
        let seq = *self.seqs.get(key)?;
        self.cache.get(key).map(|t| (t, seq))
    }

    pub fn remove(&mut self, key: &MediaKey) -> Option<T> {
        self.seqs.remove(key);
        self.cache.remove(key).map(|e| e.value)
    }

    pub fn used_bytes(&self) -> usize {
        self.cache.used_bytes()
    }

    pub fn len(&self) -> usize {
        self.cache.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cache.is_empty()
    }
}

/// Key of the original of `{tim}{ext}` decoded to fit `bounds` (`None` = full resolution).
pub fn full_key(board: &str, tim: u64, ext: &str, bounds: Option<(u32, u32)>) -> MediaKey {
    MediaKey::full(board, tim, ext, bounds)
}

/// Key of the frame texture of the video drawn at render key `instance`.
pub fn video_frame_key(board: &str, tim: u64, ext: &str, instance: u64) -> MediaKey {
    MediaKey {
        board: board.to_owned(),
        filename: format!("{tim}{ext}#{instance:x}"),
        max_bounds: None,
    }
}

/// RGBA frames → one BGRA `RenderImage` with every frame (runs on a blocking worker). The
/// pixels are swizzled where they are; they are only copied if someone else still holds them.
pub fn build_full_image(
    media: Arc<DecodedMedia>,
) -> Result<FullImage<Arc<gpui::RenderImage>>, MediaError> {
    let (frames, delays) = match Arc::unwrap_or_clone(media) {
        DecodedMedia::Static(f) => (vec![f], vec![Duration::ZERO]),
        DecodedMedia::Animated { frames, .. } => {
            let delays = frames
                .iter()
                .map(|f| Duration::from_millis(u64::from(f.delay_ms)))
                .collect();
            (frames, delays)
        }
    };
    let first = frames
        .first()
        .ok_or_else(|| MediaError::Decode("no frames".into()))?;
    let (width, height) = (first.width, first.height);
    let mut out = Vec::with_capacity(frames.len());
    for f in frames {
        let mut px = Arc::unwrap_or_clone(f.rgba);
        crate::thumbs::rgba_to_bgra(&mut px);
        let img = image::RgbaImage::from_raw(f.width, f.height, px)
            .ok_or_else(|| MediaError::Decode("frame size mismatch".into()))?;
        out.push(image::Frame::new(img));
    }
    Ok(FullImage {
        image: Arc::new(gpui::RenderImage::new(out)),
        width,
        height,
        delays,
    })
}

/// Loads one original on the background runtime: fetch + decode through `loader`, then the
/// BGRA conversion on the blocking pool.
pub async fn load_full(
    loader: MediaLoader,
    key: MediaKey,
    cancel: CancellationToken,
) -> Result<FullImage<Arc<gpui::RenderImage>>, MediaError> {
    let media = loader.load(key, cancel.clone()).await?;
    if cancel.is_cancelled() {
        return Err(MediaError::Cancelled);
    }
    tokio::task::spawn_blocking(move || build_full_image(media))
        .await
        .map_err(|e| MediaError::Decode(e.to_string()))?
}

/// A video frame (BGRA from libmpv) as a `RenderImage`.
pub fn video_frame_image(frame: &media_engine::VideoFrame) -> Option<Arc<gpui::RenderImage>> {
    let f = &frame.frame;
    let mut px = f.rgba.as_ref().clone();
    if frame.format == media_engine::FramePixelFormat::Rgba {
        crate::thumbs::rgba_to_bgra(&mut px);
    }
    let img = image::RgbaImage::from_raw(f.width, f.height, px)?;
    Some(Arc::new(gpui::RenderImage::new(vec![image::Frame::new(
        img,
    )])))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u64) -> MediaKey {
        full_key("g", n, ".png", None)
    }

    fn img(v: u32, side: u32, frames: usize) -> FullImage<u32> {
        FullImage {
            image: v,
            width: side,
            height: side,
            delays: vec![Duration::from_millis(if frames > 1 { 50 } else { 0 }); frames],
        }
    }

    #[test]
    fn load_lifecycle_and_failures() {
        let mut s: FullMediaStore<u32> = FullMediaStore::new(1 << 20, 2);
        assert!(matches!(s.status(&key(1)), FullStatus::Missing));
        let t = s.request(&key(1)).unwrap();
        assert!(matches!(s.status(&key(1)), FullStatus::Loading));
        assert!(s.request(&key(1)).is_none());
        assert!(s.finish_ok(key(1), img(7, 10, 1)).is_empty());
        assert!(matches!(s.status(&key(1)), FullStatus::Ready(i) if i.image == 7));
        assert!(!t.is_cancelled());

        s.request(&key(2)).unwrap();
        s.finish_err(&key(2), Some("404".into()));
        assert!(matches!(s.status(&key(2)), FullStatus::Failed(e) if e == "404"));
        assert!(s.request(&key(2)).is_none());
        s.clear_failed();
        let t3 = s.request(&key(2)).unwrap();
        s.cancel(&key(2));
        assert!(t3.is_cancelled());
        assert!(matches!(s.status(&key(2)), FullStatus::Missing));

        // in-flight cap
        s.request(&key(3)).unwrap();
        s.request(&key(4)).unwrap();
        assert!(s.request(&key(5)).is_none());
    }

    #[test]
    fn eviction_returns_textures_and_counts_reloads() {
        // 10×10 = 400 B; an animated 3-frame 10×10 = 1200 B; budget 1600 B.
        let mut s: FullMediaStore<u32> = FullMediaStore::new(1600, 8);
        for n in 1..=3 {
            s.request(&key(n));
            assert!(s.finish_ok(key(n), img(n as u32, 10, 1)).is_empty());
        }
        let _ = s.status(&key(1)); // drawn: 2 becomes LRU
        s.request(&key(9));
        let freed = s.finish_ok(key(9), img(9, 10, 3));
        assert_eq!(freed, vec![2, 3]);
        assert!(s.used_bytes() <= 1600);
        assert!(matches!(s.status(&key(2)), FullStatus::Missing));
        // shown again: reloaded
        s.request(&key(2)).unwrap();
        assert_eq!(s.reloads(), 1);
    }

    #[test]
    fn oversized_originals_use_the_overflow_slot() {
        let mut s: FullMediaStore<u32> = FullMediaStore::new(1000, 8);
        s.request(&key(1));
        assert!(s.finish_ok(key(1), img(1, 100, 1)).is_empty());
        assert!(matches!(s.status(&key(1)), FullStatus::Ready(i) if i.image == 1));
        assert!(s.request(&key(1)).is_none());
        s.request(&key(2));
        // the newer oversized file replaces the older one, which is freed
        assert_eq!(s.finish_ok(key(2), img(2, 100, 1)), vec![1]);
        assert!(matches!(s.status(&key(1)), FullStatus::Missing));
        assert!(matches!(s.status(&key(2)), FullStatus::Ready(_)));
        assert_eq!(s.used_bytes(), 0);
    }

    #[test]
    fn video_frames_replace_and_evict() {
        // 10×10 frames = 400 B; budget 1000 B.
        let mut v: VideoFrameStore<u32> = VideoFrameStore::new(1000);
        let a = video_frame_key("g", 1, ".webm", 1);
        let b = video_frame_key("g", 2, ".webm", 2);
        let c = video_frame_key("g", 3, ".webm", 3);
        assert!(v.put(a.clone(), 1, 10, 10, 11).is_empty());
        assert_eq!(
            v.put(a.clone(), 2, 10, 10, 12),
            vec![11],
            "previous frame freed"
        );
        assert_eq!(v.get(&a).map(|(t, s)| (*t, s)), Some((12, 2)));
        assert!(v.put(b.clone(), 1, 10, 10, 21).is_empty());
        let _ = v.get(&a);
        assert_eq!(
            v.put(c.clone(), 1, 10, 10, 31),
            vec![21],
            "LRU video evicted"
        );
        assert!(v.get(&b).is_none());
        assert!(v.used_bytes() <= 1000);
        // larger than the budget: handed back
        assert_eq!(v.put(b.clone(), 2, 100, 100, 22), vec![22]);
        assert_eq!(v.remove(&a), Some(12));
        assert_eq!(v.len(), 1);
    }

    #[test]
    fn builds_bgra_frames() {
        let media = DecodedMedia::Animated {
            width: 1,
            height: 1,
            frames: vec![
                media_engine::DecodedFrame {
                    width: 1,
                    height: 1,
                    rgba: Arc::new(vec![1, 2, 3, 255]),
                    delay_ms: 40,
                },
                media_engine::DecodedFrame {
                    width: 1,
                    height: 1,
                    rgba: Arc::new(vec![4, 5, 6, 255]),
                    delay_ms: 60,
                },
            ],
        };
        let built = build_full_image(Arc::new(media)).unwrap();
        assert_eq!((built.width, built.height, built.frames()), (1, 1, 2));
        assert!(built.is_animated());
        assert_eq!(built.delays[1], Duration::from_millis(60));
        assert_eq!(built.image.as_bytes(1).unwrap(), &[6, 5, 4, 255]);
        assert_eq!(built.bytes(), 8);
    }
}
