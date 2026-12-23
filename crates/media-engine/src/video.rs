//! Hardware-accelerated video playback behind [`VideoPlayerBackend`], implemented with `libmpv`.
//!
//! * Decoding: `hwdec` defaults to D3D11VA with mpv's safe automatic fallback (see
//!   [`HwDecode`]); [`PlaybackState::hwdec_current`] reports what mpv actually uses.
//! * Frame delivery: mpv's render API with the **software** backend (`MPV_RENDER_API_TYPE_SW`)
//!   renders each new frame into a bounded double-buffered RGBA/BGRA staging buffer
//!   ([`FrameMailbox`]); the GUI takes the newest frame as a [`DecodedFrame`] and uploads it like
//!   any decoded image (compatible with [`crate::TextureBudgetCache`]). Decoding still runs on the
//!   GPU (`d3d11va-copy`), only the final scaled frame crosses to system memory. A zero-copy path
//!   (mpv's D3D11 render backend drawing straight into a texture shared with the GUI) is the
//!   documented follow-up; it needs `render_d3d11.h` and access to the GUI's D3D11 device.
//! * Threading: every player owns one worker thread that drains mpv events and renders frames.
//!   All control calls are asynchronous mpv requests, so the GUI thread never waits on mpv.
//! * Sound posts: [`SoundPostPlayer`] plays a `[sound=URL]` track as the master clock and keeps a
//!   muted video (or nothing, for static images) following it, matching XT `Audio.setupSync`.

mod libmpv;
mod mpv_player;
mod sound_post;

use std::sync::{Arc, Mutex, PoisonError};

use crate::MediaError;
use crate::decoder::{DecodedFrame, DecodedMedia};
use crate::metadata::wheel_volume;

pub use libmpv::{
    LIBMPV_DIR_ENV, LIBMPV_FILE_NAME, libmpv_available, libmpv_info, libmpv_search_paths,
};
pub use mpv_player::MpvPlayer;
pub use mpv_player::StateListener;
pub use sound_post::{SoundPostPlayer, SoundSync, SyncAction, sound_post_url_for};

/// Hardware decoding preference.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum HwDecode {
    /// D3D11VA on the GPU, falling back to mpv's safe automatic choice, then software.
    #[default]
    D3d11va,
    /// mpv's `auto-safe` whitelist only.
    AutoSafe,
    /// Software decoding.
    Disabled,
    /// A raw mpv `hwdec` value (advanced / debugging).
    Custom(String),
}

impl HwDecode {
    /// The mpv `hwdec` option value.
    ///
    /// With the software frame path frames must be readable from system memory, so the
    /// `-copy` variants are used: decoding happens on the GPU and mpv copies the decoded surface
    /// back. (Plain `d3d11va` would need a GPU render backend to map the D3D11 surface; with the
    /// software renderer mpv would reject it and decode on the CPU.)
    pub fn mpv_value(&self) -> String {
        match self {
            Self::D3d11va => "d3d11va-copy,auto-copy-safe".to_owned(),
            Self::AutoSafe => "auto-copy-safe".to_owned(),
            Self::Disabled => "no".to_owned(),
            Self::Custom(v) => v.clone(),
        }
    }
}

/// Pixel layout of delivered frames (alpha is always 255).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FramePixelFormat {
    /// R, G, B, A byte order (matches [`DecodedFrame`] / `image::RgbaImage`).
    #[default]
    Rgba,
    /// B, G, R, A byte order (what GPUI's `RenderImage` stores; avoids a swizzle on upload).
    Bgra,
}

impl FramePixelFormat {
    /// mpv software-renderer format name. The 4th byte is undefined and forced to 255 after render.
    pub(crate) fn mpv_sw_format(self) -> &'static std::ffi::CStr {
        match self {
            Self::Rgba => c"rgb0",
            Self::Bgra => c"bgr0",
        }
    }
}

/// Options applied when a player is created.
#[derive(Debug, Clone, PartialEq)]
pub struct PlayerOptions {
    pub hwdec: HwDecode,
    /// `loop-file=inf` when true (XT `video_loop`, default on).
    pub loop_file: bool,
    /// Start muted (XT: `!video_allow_sound`).
    pub muted: bool,
    /// Volume `0..=100` (XT `video_volume`); clamped.
    pub volume: f64,
    /// Start paused (XT: `!video_autoplay`).
    pub paused: bool,
    /// Decode and play audio. `false` sets `aid=no` (muted sound-post videos).
    pub audio: bool,
    /// Decode and render video. `false` sets `vid=no` and creates no render context (audio players).
    pub video: bool,
    /// Downscale delivered frames to fit these bounds (`None` = native display size).
    pub max_frame_size: Option<(u32, u32)>,
    pub pixel_format: FramePixelFormat,
    /// Seek to the start when a cached player is shown again (XT `restart_when_opened`).
    pub restart_on_open: bool,
    /// mpv audio output driver override (e.g. `"null"` for tests); `None` = default device.
    pub audio_output: Option<String>,
    /// Let mpv print its log to the terminal (debugging).
    pub terminal_log: bool,
}

impl Default for PlayerOptions {
    fn default() -> Self {
        Self {
            hwdec: HwDecode::default(),
            loop_file: true,
            muted: false,
            volume: 100.0,
            paused: false,
            audio: true,
            video: true,
            max_frame_size: None,
            pixel_format: FramePixelFormat::default(),
            restart_on_open: false,
            audio_output: None,
            terminal_log: false,
        }
    }
}

fn yes_no(b: bool) -> String {
    if b { "yes" } else { "no" }.to_owned()
}

impl PlayerOptions {
    /// mpv options (`name`, `value`) set before `mpv_initialize`, in order.
    pub fn mpv_options(&self) -> Vec<(&'static str, String)> {
        let mut o: Vec<(&'static str, String)> = vec![
            // Embedded player: no config files, terminal, key bindings, OSC or youtube-dl.
            ("config", yes_no(false)),
            ("terminal", yes_no(self.terminal_log)),
            ("input-default-bindings", yes_no(false)),
            ("input-vo-keyboard", yes_no(false)),
            ("osc", yes_no(false)),
            ("ytdl", yes_no(false)),
            ("load-scripts", yes_no(false)),
            // Only local files are played; a file must not pull in others (playlists).
            ("access-references", yes_no(false)),
            // Stay alive without a file so the player can be reused (`load`).
            ("idle", yes_no(true)),
            ("keep-open", yes_no(false)),
            ("hwdec", self.hwdec.mpv_value()),
            (
                "loop-file",
                if self.loop_file { "inf" } else { "no" }.to_owned(),
            ),
            ("mute", yes_no(self.muted)),
            ("volume", format_volume(clamp_volume(self.volume))),
            ("pause", yes_no(self.paused)),
            ("audio-display", yes_no(false)),
        ];
        if self.terminal_log {
            o.push(("msg-level", "all=v".to_owned()));
        }
        if self.video {
            o.push(("vo", "libmpv".to_owned()));
        } else {
            o.push(("vid", yes_no(false)));
        }
        if !self.audio {
            o.push(("aid", yes_no(false)));
        }
        if let Some(ao) = &self.audio_output {
            o.push(("ao", ao.clone()));
        }
        o
    }
}

/// Clamps a volume to mpv's `0..=100` range (NaN becomes 0).
pub fn clamp_volume(volume: f64) -> f64 {
    if volume.is_nan() {
        0.0
    } else {
        volume.clamp(0.0, 100.0)
    }
}

fn format_volume(v: f64) -> String {
    let s = format!("{v:.3}");
    s.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// XT mouse-wheel volume on a `0..=100` scale: one wheel step (`delta_y < 0` is louder).
///
/// Uses the same curve as [`wheel_volume`]; the result is rounded to a whole percent and always
/// moves at least one step when not already at the limit.
pub fn wheel_volume_percent(volume: f64, delta_y: f64) -> f64 {
    let current = clamp_volume(volume);
    let next = (wheel_volume(current / 100.0, delta_y) * 100.0).round();
    let next = if delta_y < 0.0 && next <= current && current < 100.0 {
        current.floor() + 1.0
    } else if delta_y > 0.0 && next >= current && current > 0.0 {
        current.ceil() - 1.0
    } else {
        next
    };
    clamp_volume(next)
}

/// Largest size with the aspect ratio of `width x height` that fits `bounds` (never upscales).
pub fn fit_frame_size(width: u32, height: u32, bounds: Option<(u32, u32)>) -> (u32, u32) {
    let Some((max_w, max_h)) = bounds else {
        return (width, height);
    };
    if width == 0 || height == 0 || (width <= max_w && height <= max_h) {
        return (width, height);
    }
    let scale = (f64::from(max_w) / f64::from(width)).min(f64::from(max_h) / f64::from(height));
    let w = ((f64::from(width) * scale).round() as u32).clamp(1, max_w.max(1));
    let h = ((f64::from(height) * scale).round() as u32).clamp(1, max_h.max(1));
    (w, h)
}

/// How [`VideoPlayerBackend::seek`] interprets its argument.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SeekMode {
    /// Seconds from the start.
    #[default]
    Absolute,
    /// Seconds relative to the current position.
    Relative,
}

impl SeekMode {
    pub(crate) fn mpv_flag(self) -> &'static str {
        match self {
            Self::Absolute => "absolute+exact",
            Self::Relative => "relative+exact",
        }
    }
}

/// Snapshot of a player's state, kept current by its worker thread.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct PlaybackState {
    /// A file is loaded (between `file-loaded` and `end-file`).
    pub loaded: bool,
    /// Current position in seconds.
    pub position: Option<f64>,
    pub duration: Option<f64>,
    pub paused: bool,
    /// Stalled waiting for network data (`paused-for-cache`).
    pub buffering: bool,
    pub seeking: bool,
    pub muted: bool,
    pub volume: f64,
    /// Display size of the video (`dwidth` x `dheight`), 0 when unknown / audio-only.
    pub width: u32,
    pub height: u32,
    /// mpv `hwdec-current` (`"d3d11va-copy"`, `"no"`, ...); `None` until a video is decoding.
    pub hwdec_current: Option<String>,
    /// Frames rendered into the staging buffers since the player was created.
    pub frames_rendered: u64,
    /// Increments on every `playback-restart` (after load, seeks, loop wraps).
    pub restarts: u64,
    /// Increments every time a file is loaded.
    pub loads: u64,
    /// Last playback / command error.
    pub error: Option<String>,
}

impl PlaybackState {
    /// Playing audibly/visibly: loaded, not paused and not stalled.
    pub fn is_playing(&self) -> bool {
        self.loaded && !self.paused && !self.buffering
    }
}

/// One rendered video frame.
#[derive(Debug, Clone)]
pub struct VideoFrame {
    /// Monotonic per-player frame sequence number (starts at 1).
    pub seq: u64,
    pub format: FramePixelFormat,
    /// Tightly packed pixels (`width * height * 4`, alpha = 255).
    pub frame: DecodedFrame,
}

impl VideoFrame {
    pub fn dimensions(&self) -> (u32, u32) {
        (self.frame.width, self.frame.height)
    }

    /// The frame as decoded media, e.g. for [`crate::TextureBudgetCache::insert_decoded`].
    pub fn to_decoded_media(&self) -> DecodedMedia {
        DecodedMedia::Static(self.frame.clone())
    }
}

struct MailboxInner {
    latest: Option<VideoFrame>,
    /// Recycled staging buffer.
    spare: Option<Vec<u8>>,
    /// The renderer currently holds a buffer (between `acquire` and `publish`/`release`).
    in_flight: bool,
    seq: u64,
    taken_seq: u64,
    allocations: u64,
}

/// Bounded double-buffered frame handoff between a renderer thread and the GUI.
///
/// The mailbox retains at most **two** staging buffers: the newest published frame and one
/// buffer being rendered into (or a recycled spare). Publishing replaces the previous frame; its
/// buffer is recycled if the GUI no longer references it, otherwise the GUI's reference keeps it
/// alive until dropped (the mailbox itself never holds more than two). Frames the GUI never takes
/// are simply overwritten, so a slow GUI drops frames instead of queueing them.
pub struct FrameMailbox {
    inner: Mutex<MailboxInner>,
}

impl Default for FrameMailbox {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameMailbox {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(MailboxInner {
                latest: None,
                spare: None,
                in_flight: false,
                seq: 0,
                taken_seq: 0,
                allocations: 0,
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, MailboxInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Renderer side: a zeroed-or-stale buffer of exactly `len` bytes to render into.
    pub fn acquire(&self, len: usize) -> Vec<u8> {
        let mut inner = self.lock();
        inner.in_flight = true;
        match inner.spare.take() {
            Some(mut buf) => {
                if buf.capacity() < len {
                    inner.allocations += 1;
                }
                buf.resize(len, 0);
                buf.truncate(len);
                buf
            }
            None => {
                inner.allocations += 1;
                vec![0; len]
            }
        }
    }

    /// Renderer side: return an unused buffer (render failed).
    pub fn release(&self, buf: Vec<u8>) {
        let mut inner = self.lock();
        inner.in_flight = false;
        inner.spare = Some(buf);
    }

    /// Renderer side: publish a rendered frame, recycling the previous one when possible.
    pub fn publish(&self, buf: Vec<u8>, width: u32, height: u32, format: FramePixelFormat) -> u64 {
        let mut inner = self.lock();
        inner.in_flight = false;
        inner.seq += 1;
        let frame = VideoFrame {
            seq: inner.seq,
            format,
            frame: DecodedFrame {
                width,
                height,
                rgba: Arc::new(buf),
                delay_ms: 0,
            },
        };
        if let Some(old) = inner.latest.replace(frame)
            && let Ok(old_buf) = Arc::try_unwrap(old.frame.rgba)
        {
            inner.spare = Some(old_buf);
        }
        inner.seq
    }

    /// GUI side: the newest frame if it was not taken yet.
    pub fn take(&self) -> Option<VideoFrame> {
        let mut inner = self.lock();
        let frame = inner
            .latest
            .as_ref()
            .filter(|f| f.seq > inner.taken_seq)?
            .clone();
        inner.taken_seq = frame.seq;
        Some(frame)
    }

    /// GUI side: the newest frame even if already taken (e.g. to redraw after a texture eviction).
    pub fn latest(&self) -> Option<VideoFrame> {
        self.lock().latest.clone()
    }

    /// Drops the published frame and the spare (after `stop`/unload).
    pub fn clear(&self) {
        let mut inner = self.lock();
        inner.latest = None;
        inner.spare = None;
    }

    /// Staging buffers currently owned by the mailbox (published + spare/in-flight); always `<= 2`.
    pub fn retained_buffers(&self) -> usize {
        let inner = self.lock();
        usize::from(inner.latest.is_some()) + usize::from(inner.spare.is_some() || inner.in_flight)
    }

    /// Number of staging buffer allocations so far (recycling keeps this low).
    pub fn allocations(&self) -> u64 {
        self.lock().allocations
    }

    /// Sequence number of the newest published frame (0 = none yet).
    pub fn last_seq(&self) -> u64 {
        self.lock().seq
    }
}

/// Forces the undefined 4th byte of `rgb0`/`bgr0` pixels to opaque.
pub(crate) fn force_opaque(buf: &mut [u8]) {
    for px in buf.as_chunks_mut::<4>().0 {
        px[3] = 0xff;
    }
}

/// Callback invoked from a player's worker thread (never the GUI thread). Keep it cheap: e.g.
/// post a repaint request to the GUI executor.
pub type PlayerCallback = Arc<dyn Fn() + Send + Sync>;

/// A video/audio player usable from the GUI thread. Every method returns without waiting for the
/// playback engine: commands are queued and their effects appear in [`Self::state`].
pub trait VideoPlayerBackend: Send + Sync {
    /// Opens a local path or URL, replacing the current file (playback restarts from 0).
    fn load(&self, source: &str) -> Result<(), MediaError>;
    /// Unloads the current file.
    fn stop(&self) -> Result<(), MediaError>;
    fn set_paused(&self, paused: bool) -> Result<(), MediaError>;
    fn set_muted(&self, muted: bool) -> Result<(), MediaError>;
    /// Sets the volume; clamped to `0..=100`.
    fn set_volume(&self, volume: f64) -> Result<(), MediaError>;
    fn set_looping(&self, looping: bool) -> Result<(), MediaError>;
    fn seek(&self, secs: f64, mode: SeekMode) -> Result<(), MediaError>;
    /// Called when a cached player is shown again (inline expand / gallery / hover). Seeks to the
    /// start when `restart` (XT `restart_when_opened`) and resumes playback.
    fn reopen(&self, restart: bool) -> Result<(), MediaError> {
        if restart {
            self.seek(0.0, SeekMode::Absolute)?;
        }
        self.set_paused(false)
    }
    /// Applies one mouse-wheel step to the volume (see [`wheel_volume_percent`]) and returns it.
    fn wheel_volume(&self, delta_y: f64) -> Result<f64, MediaError> {
        let v = wheel_volume_percent(self.state().volume, delta_y);
        self.set_volume(v)?;
        Ok(v)
    }
    fn state(&self) -> PlaybackState;
    /// The newest rendered frame not yet taken (`None` for audio-only players).
    fn take_frame(&self) -> Option<VideoFrame>;
    /// Registers a callback fired (on a worker thread) when a new frame is ready.
    fn set_frame_listener(&self, listener: Option<PlayerCallback>);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_options_map_to_embedded_hw_looping_player() {
        let opts = PlayerOptions::default().mpv_options();
        let get = |k: &str| opts.iter().find(|(n, _)| *n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("hwdec"), Some("d3d11va-copy,auto-copy-safe"));
        assert_eq!(get("loop-file"), Some("inf"));
        assert_eq!(get("mute"), Some("no"));
        assert_eq!(get("volume"), Some("100"));
        assert_eq!(get("pause"), Some("no"));
        assert_eq!(get("vo"), Some("libmpv"));
        assert_eq!(get("idle"), Some("yes"));
        assert_eq!(get("config"), Some("no"));
        assert_eq!(get("ytdl"), Some("no"));
        assert_eq!(get("access-references"), Some("no"));
        assert_eq!(get("terminal"), Some("no"));
        assert_eq!(get("vid"), None);
        assert_eq!(get("aid"), None);
        assert_eq!(get("ao"), None);
    }

    #[test]
    fn options_map_mute_volume_loop_audio_and_video_switches() {
        let opts = PlayerOptions {
            hwdec: HwDecode::Disabled,
            loop_file: false,
            muted: true,
            volume: 137.5,
            paused: true,
            audio: false,
            video: false,
            audio_output: Some("null".into()),
            ..PlayerOptions::default()
        }
        .mpv_options();
        let get = |k: &str| opts.iter().find(|(n, _)| *n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("hwdec"), Some("no"));
        assert_eq!(get("loop-file"), Some("no"));
        assert_eq!(get("mute"), Some("yes"));
        assert_eq!(get("volume"), Some("100"));
        assert_eq!(get("pause"), Some("yes"));
        assert_eq!(get("vid"), Some("no"));
        assert_eq!(get("vo"), None);
        assert_eq!(get("aid"), Some("no"));
        assert_eq!(get("ao"), Some("null"));

        let opts = PlayerOptions {
            volume: 42.25,
            ..PlayerOptions::default()
        }
        .mpv_options();
        assert!(opts.contains(&("volume", "42.25".to_owned())));
    }

    #[test]
    fn hwdec_values() {
        assert_eq!(HwDecode::AutoSafe.mpv_value(), "auto-copy-safe");
        assert_eq!(HwDecode::Custom("d3d11va".into()).mpv_value(), "d3d11va");
    }

    #[test]
    fn volume_is_clamped() {
        assert_eq!(clamp_volume(-5.0), 0.0);
        assert_eq!(clamp_volume(250.0), 100.0);
        assert_eq!(clamp_volume(f64::NAN), 0.0);
        assert_eq!(clamp_volume(55.5), 55.5);
    }

    #[test]
    fn wheel_volume_percent_follows_xt_curve_and_always_moves() {
        assert!(wheel_volume_percent(50.0, -1.0) > 50.0);
        assert!(wheel_volume_percent(50.0, 1.0) < 50.0);
        assert_eq!(wheel_volume_percent(100.0, -1.0), 100.0);
        assert_eq!(wheel_volume_percent(0.0, 1.0), 0.0);
        assert_eq!(wheel_volume_percent(50.0, 0.0), 50.0);
        assert_eq!(wheel_volume_percent(300.0, 0.0), 100.0);
        // Matches the 0..1 helper on the percent scale.
        assert_eq!(
            wheel_volume_percent(50.0, -1.0),
            (wheel_volume(0.5, -1.0) * 100.0).round()
        );
        // From silence the wheel climbs step by step, and comes back down to 0.
        let mut v = 0.0;
        for _ in 0..200 {
            let n = wheel_volume_percent(v, -1.0);
            assert!(n > v || v == 100.0);
            v = n;
        }
        assert_eq!(v, 100.0);
        for _ in 0..200 {
            let n = wheel_volume_percent(v, 1.0);
            assert!(n < v || v == 0.0);
            v = n;
        }
        assert_eq!(v, 0.0);
    }

    #[test]
    fn frame_size_fits_bounds_without_upscaling() {
        assert_eq!(fit_frame_size(1920, 1080, None), (1920, 1080));
        assert_eq!(fit_frame_size(1920, 1080, Some((960, 960))), (960, 540));
        assert_eq!(fit_frame_size(1080, 1920, Some((960, 960))), (540, 960));
        assert_eq!(fit_frame_size(640, 360, Some((960, 960))), (640, 360));
        assert_eq!(fit_frame_size(0, 0, Some((10, 10))), (0, 0));
        assert_eq!(fit_frame_size(10000, 1, Some((100, 100))), (100, 1));
    }

    #[test]
    fn mailbox_retains_at_most_two_buffers_and_recycles() {
        let mb = FrameMailbox::new();
        assert!(mb.take().is_none());
        assert_eq!(mb.retained_buffers(), 0);

        let len = 4 * 4 * 4;
        for i in 0..50u8 {
            let mut buf = mb.acquire(len);
            assert!(mb.retained_buffers() <= 2);
            buf.fill(i);
            mb.publish(buf, 4, 4, FramePixelFormat::Rgba);
            assert!(mb.retained_buffers() <= 2);
        }
        // Nobody held frames: after the first two, every buffer was recycled.
        assert_eq!(mb.allocations(), 2);
        assert_eq!(mb.last_seq(), 50);

        // Only the newest frame is delivered, once.
        let f = mb.take().expect("frame");
        assert_eq!(f.seq, 50);
        assert_eq!(f.dimensions(), (4, 4));
        assert!(f.frame.rgba.iter().all(|&b| b == 49));
        assert!(mb.take().is_none());
        assert_eq!(mb.latest().map(|f| f.seq), Some(50));

        // While the GUI holds a frame its buffer is not reused; the mailbox still retains <= 2.
        let held = f;
        for _ in 0..10 {
            let buf = mb.acquire(len);
            assert!(mb.retained_buffers() <= 2);
            mb.publish(buf, 4, 4, FramePixelFormat::Rgba);
            assert!(mb.retained_buffers() <= 2);
        }
        assert!(held.frame.rgba.iter().all(|&b| b == 49));
        drop(held);

        // A size change reallocates; a failed render returns the buffer.
        let buf = mb.acquire(8 * 8 * 4);
        assert_eq!(buf.len(), 256);
        mb.release(buf);
        assert!(mb.retained_buffers() <= 2);
        mb.clear();
        assert_eq!(mb.retained_buffers(), 0);
        assert!(mb.latest().is_none());
    }

    #[test]
    fn frames_are_texture_cache_compatible_and_opaque() {
        let mut buf = vec![0u8; 2 * 2 * 4];
        force_opaque(&mut buf);
        assert!(buf.as_chunks::<4>().0.iter().all(|p| *p == [0, 0, 0, 255]));

        let mb = FrameMailbox::new();
        mb.publish(buf, 2, 2, FramePixelFormat::Bgra);
        let frame = mb.take().unwrap();
        assert_eq!(frame.format, FramePixelFormat::Bgra);
        let media = Arc::new(frame.to_decoded_media());
        let mut cache = crate::TextureBudgetCache::new(1024);
        let key = crate::MediaKey::thumb("wsg", 1, None);
        cache.insert_decoded(key.clone(), media).unwrap();
        assert_eq!(cache.bytes_of(&key), Some(16));
    }
}
