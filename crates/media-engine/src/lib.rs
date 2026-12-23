//! Hardware-ready media pipeline for Phoenix: deduplicated async fetching, atomic disk cache,
//! SIMD image & animated GIF decoding, WebM/sound-post metadata parsing, VRAM-budgeted texture
//! management, and hardware-accelerated video playback (`libmpv` D3D11VA).

pub mod animation;
pub mod decoder;
pub mod loader;
pub mod metadata;
pub mod prefetch;
mod sound;
pub mod texture_cache;
pub mod video;

use thiserror::Error;

pub use animation::{AnimatedImageState, AnimationScheduler, Clock, ManualClock, SystemClock};
pub use decoder::{DecodedFrame, DecodedMedia, decode_image_bytes};
pub use loader::{MediaKey, MediaLoader};
pub use metadata::{parse_sound_post_url, parse_webm_title, stretch_min_size, wheel_volume};
pub use prefetch::{ImagePrefetcher, PrefetchFetcher, PrefetchFuture, PrefetchStats};
pub use texture_cache::{
    DEFAULT_TEXTURE_BUDGET_BYTES, EvictedTexture, OversizedTexture, TextureBudgetCache,
    rgba_texture_bytes,
};
pub use video::{
    FrameMailbox, FramePixelFormat, HwDecode, MpvPlayer, PlaybackState, PlayerOptions, SeekMode,
    SoundPostPlayer, SoundSync, SyncAction, VideoFrame, VideoPlayerBackend, libmpv_available,
    sound_post_url_for, wheel_volume_percent,
};

/// Errors produced by `media-engine`.
#[derive(Debug, Error)]
pub enum MediaError {
    #[error("invalid media path: {0}")]
    InvalidPath(&'static str),
    #[error("media request cancelled")]
    Cancelled,
    #[error("failed to fetch media: {0}")]
    Fetch(String),
    #[error("failed to decode media: {0}")]
    Decode(String),
    #[error("disk cache I/O error: {0}")]
    Io(String),
    #[error("failed to initialize decode thread pool: {0}")]
    Pool(String),
    #[error("video backend error: {0}")]
    Video(String),
}
