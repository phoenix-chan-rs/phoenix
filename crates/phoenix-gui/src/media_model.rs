//! Pure rules of inline media (Step 4.3): what a file is, how big it is drawn when expanded
//! (XT Fit width / Fit height), which posts Expand All opens, how the list stays anchored when
//! a post expands or contracts, where the image hover goes, how XT's video settings map to a
//! libmpv [`PlayerOptions`], and when the image prefetcher runs.
//!
//! Kept free of GPUI so it is unit tested; [`crate::media_view`] draws with it.

use std::collections::HashSet;

use media_engine::{FramePixelFormat, HwDecode, PlayerOptions, wheel_volume_percent};
use storage::AppSettings;

/// What a post's file is, by extension.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    /// JPG / PNG / WebP / BMP: decoded and drawn as one texture.
    Image,
    /// GIF: decoded; animated GIFs play through the animation scheduler.
    Gif,
    /// WEBM / MP4: libmpv.
    Video,
    /// PDF (and anything else 4chan serves): opened in the system browser, never expanded.
    External,
}

impl MediaKind {
    pub fn from_ext(ext: &str) -> Self {
        match ext.to_ascii_lowercase().as_str() {
            ".jpg" | ".jpeg" | ".png" | ".webp" | ".bmp" => Self::Image,
            ".gif" => Self::Gif,
            ".webm" | ".mp4" => Self::Video,
            _ => Self::External,
        }
    }

    pub fn is_video(self) -> bool {
        self == Self::Video
    }

    /// Expanded inline (everything but PDFs and unknown files).
    pub fn expands(self) -> bool {
        self != Self::External
    }
}

/// `.fileThumb.expanded img { max-width: min(100%, calc(100vw - 90px)) }`.
pub const FIT_WIDTH_VW_MARGIN_PX: f32 = 90.0;
/// `.fileThumb.expanded.fit-height img { max-height: calc(100vh - 70px) }`.
pub const FIT_HEIGHT_VH_MARGIN_PX: f32 = 70.0;
/// Video control bar under an expanded video.
pub const VIDEO_CONTROLS_HEIGHT_PX: f32 = 24.0;
/// `.expand-controls` bar above an expanded file (`− Collapse`, `Gallery`).
pub const EXPAND_CONTROLS_HEIGHT_PX: f32 = 22.0;
/// XT dwell before the image hover loads the original (`pendingImageHoverTimer`).
pub const IMAGE_HOVER_DELAY_MS: u64 = 350;
/// Catalog image hover dwell (`HOVER_DELAY_MS` in `image_options.ts`).
pub const CATALOG_IMAGE_HOVER_DELAY_MS: u64 = 300;
/// `pad` of `positionImageHover`.
pub const IMAGE_HOVER_PAD_PX: f32 = 16.0;

/// Maximum drawn size of an expanded file: `(max_width, max_height)`, `None` = unbounded.
///
/// `container_w` is the width the post leaves for the file, `viewport` the window size.
pub fn expand_bounds(
    viewport: (f32, f32),
    container_w: f32,
    fit_width: bool,
    fit_height: bool,
) -> (Option<f32>, Option<f32>) {
    let (vw, vh) = viewport;
    let w = fit_width.then(|| container_w.min(vw - FIT_WIDTH_VW_MARGIN_PX).max(32.0));
    let h = fit_height.then(|| (vh - FIT_HEIGHT_VH_MARGIN_PX).max(32.0));
    (w, h)
}

/// Drawn size of a `native` sized file inside `bounds` (aspect kept, never upscaled, whole
/// pixels, at least 1×1).
pub fn fit_size(native: (f32, f32), bounds: (Option<f32>, Option<f32>)) -> (f32, f32) {
    let (w, h) = native;
    if w <= 0.0 || h <= 0.0 {
        return (1.0, 1.0);
    }
    let mut scale: f32 = 1.0;
    if let Some(max_w) = bounds.0 {
        scale = scale.min(max_w / w);
    }
    if let Some(max_h) = bounds.1 {
        scale = scale.min(max_h / h);
    }
    ((w * scale).round().max(1.0), (h * scale).round().max(1.0))
}

/// Pixel bounds to decode a file shown at `display` logical pixels with `scale` device
/// pixels per logical pixel: rounded up to 256 so a small window resize reuses the texture.
/// `None` (full resolution) when the file is not shrunk.
pub fn decode_bounds(native: (u32, u32), display: (f32, f32), scale: f32) -> Option<(u32, u32)> {
    let want_w = (display.0 * scale).ceil().max(1.0) as u32;
    let want_h = (display.1 * scale).ceil().max(1.0) as u32;
    if native.0 == 0 || native.1 == 0 || (want_w >= native.0 && want_h >= native.1) {
        return None;
    }
    let round = |v: u32| v.div_ceil(256) * 256;
    let (bw, bh) = (round(want_w), round(want_h));
    if bw >= native.0 && bh >= native.1 {
        None
    } else {
        Some((bw.min(native.0), bh.min(native.1)))
    }
}

/// One file as Expand All sees it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExpandCandidate {
    /// Render key of the post (its number in the list).
    pub key: u64,
    pub kind: MediaKind,
    pub spoiler: bool,
    /// Index of its row in the list (rows above the viewport top are `< first_visible`).
    pub row: usize,
}

/// XT `setExpandAll(true)`: the files to open. Spoilers need "Expand spoilers", videos "Expand
/// videos", PDFs never; "Expand from here" skips rows above the top of the screen.
pub fn expand_all_targets(
    candidates: &[ExpandCandidate],
    settings: &AppSettings,
    first_visible_row: usize,
) -> Vec<u64> {
    candidates
        .iter()
        .filter(|c| c.kind.expands())
        .filter(|c| !c.spoiler || settings.expand_spoilers)
        .filter(|c| !c.kind.is_video() || settings.expand_videos)
        .filter(|c| !settings.expand_from_here || c.row >= first_visible_row)
        .map(|c| c.key)
        .collect()
}

/// The expanded files of one view, by render key (a list post, or an inlined copy).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExpandSet {
    keys: HashSet<u64>,
}

impl ExpandSet {
    pub fn is_expanded(&self, key: u64) -> bool {
        self.keys.contains(&key)
    }

    /// Flips `key`; returns whether it is expanded now.
    pub fn toggle(&mut self, key: u64) -> bool {
        if self.keys.remove(&key) {
            false
        } else {
            self.keys.insert(key);
            true
        }
    }

    pub fn insert(&mut self, key: u64) -> bool {
        self.keys.insert(key)
    }

    pub fn remove(&mut self, key: u64) -> bool {
        self.keys.remove(&key)
    }

    /// Contract All; returns the keys that were open.
    pub fn clear(&mut self) -> Vec<u64> {
        self.keys.drain().collect()
    }

    pub fn any(&self) -> bool {
        !self.keys.is_empty()
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn keys(&self) -> impl Iterator<Item = u64> + '_ {
        self.keys.iter().copied()
    }
}

/// The list's scroll top as `(item, offset in item)`.
pub type ListTop = (usize, f32);

/// Where the list should scroll after the file of the post at list item `item` contracts.
///
/// GPUI keeps the top item and its offset; when that item is the contracted post and part of
/// it was scrolled above the window, the offset may now point past its (shorter) end. Like XT's
/// contract, the post's top is brought back to the top of the list instead. `None`: leave it.
pub fn anchor_after_contract(top: ListTop, item: usize) -> Option<ListTop> {
    (top.0 == item && top.1 > 0.0).then_some((item, 0.0))
}

/// XT "Scroll into view" (`scrollExpandedIntoView`): how far to scroll down so an expanded
/// file's bottom (plus 25 px) is on screen, never pushing its top above the list's top.
pub fn scroll_into_view_delta(
    media_top: f32,
    media_bottom: f32,
    view_top: f32,
    view_bottom: f32,
) -> f32 {
    let overflow = media_bottom + 25.0 - view_bottom;
    if overflow <= 0.0 {
        return 0.0;
    }
    overflow.min(media_top - view_top).max(0.0)
}

/// `showImageHover`: the box's maximum size for a pointer at `pointer_x`.
pub fn image_hover_max(pointer_x: f32, viewport: (f32, f32)) -> (f32, f32) {
    let (vw, vh) = viewport;
    let pad = IMAGE_HOVER_PAD_PX;
    let right = vw - pointer_x - pad * 2.0;
    let left = pointer_x - pad * 2.0;
    let max_w = (if right >= left { right } else { left }).max(180.0);
    (max_w, (vh - pad * 2.0).max(180.0))
}

/// `positionImageHover`: top-left of a `size` box beside the pointer (right of it when there
/// is more room there), vertically centred on it and kept inside the window.
pub fn image_hover_position(
    pointer: (f32, f32),
    size: (f32, f32),
    viewport: (f32, f32),
) -> (f32, f32) {
    let (x, y) = pointer;
    let (w, h) = size;
    let (vw, vh) = viewport;
    let pad = IMAGE_HOVER_PAD_PX;
    let show_right = vw - x - pad * 2.0 >= x - pad * 2.0;
    let left = if show_right {
        x + pad
    } else {
        (x - w - pad).max(pad)
    };
    let top = pad.max((vh - h - pad).min(y - h / 2.0));
    (left, top)
}

/// Where a video plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoMode {
    /// Inline expansion (XT `configureVideo(.., "expand")`).
    Expand,
    /// Image hover: always autoplays, never shows controls.
    Hover,
}

/// XT video settings → libmpv options (`configureVideo`): autoplay, loop, sound, volume and
/// Restart when Opened; GPU decoding (D3D11VA); BGRA frames scaled to `frame_bounds` device
/// pixels for GPUI.
pub fn player_options(
    s: &AppSettings,
    mode: VideoMode,
    frame_bounds: Option<(u32, u32)>,
) -> PlayerOptions {
    PlayerOptions {
        hwdec: HwDecode::D3d11va,
        loop_file: s.video_loop,
        muted: !s.video_allow_sound,
        volume: f64::from(s.video_volume.min(100)),
        paused: match mode {
            VideoMode::Expand => !s.video_autoplay,
            VideoMode::Hover => false,
        },
        audio: true,
        video: true,
        max_frame_size: frame_bounds,
        pixel_format: FramePixelFormat::Bgra,
        restart_on_open: s.restart_when_opened,
        audio_output: None,
        terminal_log: false,
    }
}

/// Whether the video bar is drawn (XT Show Controls; hover previews never have one).
pub fn shows_controls(s: &AppSettings, mode: VideoMode) -> bool {
    mode == VideoMode::Expand && s.video_controls
}

/// XT Mouse Wheel Volume: a plain wheel step over an audible video changes its volume
/// instead of scrolling the page.
pub fn wheel_changes_volume(
    s: &AppSettings,
    muted: bool,
    has_audio: bool,
    modifiers: bool,
    delta_y: f32,
) -> bool {
    s.mouse_wheel_volume && !muted && has_audio && !modifiers && delta_y != 0.0
}

/// Volume after one wheel event of `delta_y` pixels (GPUI: positive is towards the top of the
/// page, the opposite of the DOM's `deltaY`), on mpv's 0..=100 scale.
pub fn wheel_volume_step(volume: f64, gpui_delta_y: f32) -> f64 {
    // A wheel "up" (louder) is a negative DOM deltaY.
    wheel_volume_percent(volume, -f64::from(gpui_delta_y.signum()))
}

/// Seek target for a click at `x` on a seek bar spanning `left..left+width`.
pub fn seek_target(x: f32, left: f32, width: f32, duration: f64) -> Option<f64> {
    if width <= 0.0 || !duration.is_finite() || duration <= 0.0 {
        return None;
    }
    let frac = f64::from(((x - left) / width).clamp(0.0, 1.0));
    Some(frac * duration)
}

/// `m:ss` (or `h:mm:ss`) for a position in seconds.
pub fn format_time(secs: f64) -> String {
    let t = if secs.is_finite() && secs > 0.0 {
        secs.floor() as u64
    } else {
        0
    };
    let (h, m, s) = (t / 3600, (t / 60) % 60, t % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// XT Image Prefetching runs for the thread view of the active tab with the option on.
pub fn prefetch_enabled(s: &AppSettings, thread_view_active: bool) -> bool {
    s.image_prefetching && thread_view_active
}

/// At most this many libmpv players live per view; the least recently drawn one beyond it
/// is shut down (it keeps its last frame and position and restarts when drawn again).
pub const MAX_LIVE_PLAYERS: usize = 4;

/// Dwell before spawning a new `MpvPlayer` for a newly-scrolled-in inline video so fast
/// flick-scrolling past webms does not spin up and destroy libmpv instances.
pub const VIDEO_START_DWELL_MS: u64 = 150;

/// Remaining dwell before a video first painted at `drawn_since` may start its player at
/// `now` (`Duration::ZERO` = ready now).
pub fn video_start_remaining(
    drawn_since: Option<std::time::Instant>,
    now: std::time::Instant,
    dwell: std::time::Duration,
) -> std::time::Duration {
    if dwell.is_zero() {
        return std::time::Duration::ZERO;
    }
    let Some(since) = drawn_since else {
        return dwell;
    };
    dwell.saturating_sub(now.saturating_duration_since(since))
}

/// Which live players to shut down so that at most `cap` remain: the least recently drawn
/// ones, never one drawn in `current_frame`. `players` is `(key, last drawn frame)`.
pub fn players_to_evict(players: &[(u64, u64)], cap: usize, current_frame: u64) -> Vec<u64> {
    if players.len() <= cap {
        return Vec::new();
    }
    let mut sorted: Vec<(u64, u64)> = players.to_vec();
    sorted.sort_by_key(|(key, frame)| (*frame, *key));
    let excess = players.len() - cap;
    sorted
        .into_iter()
        .filter(|(_, frame)| *frame < current_frame)
        .take(excess)
        .map(|(key, _)| key)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> AppSettings {
        AppSettings::default()
    }

    #[test]
    fn kinds_by_extension() {
        assert_eq!(MediaKind::from_ext(".JPG"), MediaKind::Image);
        assert_eq!(MediaKind::from_ext(".png"), MediaKind::Image);
        assert_eq!(MediaKind::from_ext(".gif"), MediaKind::Gif);
        assert_eq!(MediaKind::from_ext(".webm"), MediaKind::Video);
        assert_eq!(MediaKind::from_ext(".MP4"), MediaKind::Video);
        assert_eq!(MediaKind::from_ext(".pdf"), MediaKind::External);
        assert!(!MediaKind::External.expands() && MediaKind::Video.expands());
    }

    #[test]
    fn fit_width_and_height_follow_xt_css() {
        // fit width: min(container, 100vw - 90px)
        let b = expand_bounds((1200.0, 800.0), 1000.0, true, false);
        assert_eq!(b, (Some(1000.0), None));
        let b = expand_bounds((1000.0, 800.0), 1000.0, true, false);
        assert_eq!(b, (Some(910.0), None));
        // fit height: 100vh - 70px
        assert_eq!(
            expand_bounds((1200.0, 800.0), 1000.0, false, true),
            (None, Some(730.0))
        );
        assert_eq!(
            expand_bounds((1200.0, 800.0), 1000.0, false, false),
            (None, None)
        );

        // never upscaled
        assert_eq!(
            fit_size((300.0, 200.0), (Some(1000.0), Some(730.0))),
            (300.0, 200.0)
        );
        // width-limited
        assert_eq!(
            fit_size((2000.0, 1000.0), (Some(1000.0), None)),
            (1000.0, 500.0)
        );
        // height-limited wins when tighter
        assert_eq!(
            fit_size((2000.0, 3000.0), (Some(1000.0), Some(730.0))),
            (487.0, 730.0)
        );
        // no fit: native size
        assert_eq!(fit_size((4000.0, 3000.0), (None, None)), (4000.0, 3000.0));
        // unknown size
        assert_eq!(fit_size((0.0, 10.0), (Some(5.0), None)), (1.0, 1.0));
    }

    #[test]
    fn decode_bounds_shrink_only_and_round_up() {
        assert_eq!(decode_bounds((800, 600), (800.0, 600.0), 1.0), None);
        assert_eq!(
            decode_bounds((4000, 3000), (1000.0, 750.0), 1.0),
            Some((1024, 768))
        );
        assert_eq!(
            decode_bounds((4000, 3000), (1000.0, 750.0), 1.5),
            Some((1536, 1280))
        );
        // rounding up past the native size: full resolution
        assert_eq!(decode_bounds((1000, 700), (900.0, 630.0), 1.0), None);
        assert_eq!(decode_bounds((0, 0), (10.0, 10.0), 1.0), None);
    }

    #[test]
    fn expand_all_rules() {
        let c = |key, kind, spoiler, row| ExpandCandidate {
            key,
            kind,
            spoiler,
            row,
        };
        let cands = [
            c(1, MediaKind::Image, false, 0),
            c(2, MediaKind::Video, false, 1),
            c(3, MediaKind::Gif, true, 2),
            c(4, MediaKind::External, false, 3),
            c(5, MediaKind::Image, false, 4),
        ];
        let mut s = settings();
        assert_eq!(expand_all_targets(&cands, &s, 0), vec![1, 2, 3, 5]);
        s.expand_spoilers = false;
        s.expand_videos = false;
        assert_eq!(expand_all_targets(&cands, &s, 0), vec![1, 5]);
        s.expand_from_here = true;
        assert_eq!(expand_all_targets(&cands, &s, 2), vec![5]);
    }

    #[test]
    fn expand_set_toggles() {
        let mut e = ExpandSet::default();
        assert!(!e.any());
        assert!(e.toggle(7));
        assert!(e.is_expanded(7));
        assert!(!e.toggle(7));
        e.insert(1);
        e.insert(2);
        let mut open = e.clear();
        open.sort_unstable();
        assert_eq!(open, vec![1, 2]);
        assert!(e.is_empty());
    }

    #[test]
    fn anchoring_and_scroll_into_view() {
        // the contracted post is the top item, partly scrolled away: back to its top
        assert_eq!(anchor_after_contract((5, 340.0), 5), Some((5, 0.0)));
        // its top is on screen, or another item is on top: leave the list alone
        assert_eq!(anchor_after_contract((5, 0.0), 5), None);
        assert_eq!(anchor_after_contract((4, 120.0), 5), None);

        // fits: no scroll
        assert_eq!(scroll_into_view_delta(100.0, 500.0, 50.0, 800.0), 0.0);
        // bottom below the window: scroll it on (+25)
        assert_eq!(scroll_into_view_delta(300.0, 900.0, 50.0, 800.0), 125.0);
        // taller than the window: stop with its top at the list top
        assert_eq!(scroll_into_view_delta(300.0, 2000.0, 50.0, 800.0), 250.0);
        // top already above the list top: never scrolls up
        assert_eq!(scroll_into_view_delta(10.0, 2000.0, 50.0, 800.0), 0.0);
    }

    #[test]
    fn image_hover_placement() {
        let vp = (1200.0, 800.0);
        // pointer on the left: room on the right
        assert_eq!(image_hover_max(200.0, vp), (968.0, 768.0));
        assert_eq!(
            image_hover_position((200.0, 400.0), (400.0, 300.0), vp),
            (216.0, 250.0)
        );
        // pointer on the right: box left of it
        assert_eq!(image_hover_max(1000.0, vp), (968.0, 768.0));
        assert_eq!(
            image_hover_position((1000.0, 400.0), (400.0, 300.0), vp),
            (584.0, 250.0)
        );
        // clamped vertically
        assert_eq!(
            image_hover_position((200.0, 20.0), (400.0, 300.0), vp).1,
            16.0
        );
        assert_eq!(
            image_hover_position((200.0, 790.0), (400.0, 300.0), vp).1,
            484.0
        );
        // tiny windows keep a usable box
        assert_eq!(image_hover_max(50.0, (100.0, 100.0)), (180.0, 180.0));
    }

    #[test]
    fn video_options_map_xt_settings() {
        let mut s = settings();
        let o = player_options(&s, VideoMode::Expand, Some((640, 360)));
        assert!(o.loop_file && !o.muted && !o.paused);
        assert_eq!(o.volume, 100.0);
        assert_eq!(o.hwdec, HwDecode::D3d11va);
        assert_eq!(o.pixel_format, FramePixelFormat::Bgra);
        assert_eq!(o.max_frame_size, Some((640, 360)));
        assert!(!o.restart_on_open);

        s.video_autoplay = false;
        s.video_loop = false;
        s.video_allow_sound = false;
        s.video_volume = 250;
        s.restart_when_opened = true;
        let o = player_options(&s, VideoMode::Expand, None);
        assert!(o.paused && !o.loop_file && o.muted && o.restart_on_open);
        assert_eq!(o.volume, 100.0);
        // hover always autoplays and has no controls
        let o = player_options(&s, VideoMode::Hover, None);
        assert!(!o.paused);
        assert!(shows_controls(&settings(), VideoMode::Expand));
        assert!(!shows_controls(&settings(), VideoMode::Hover));
        s.video_controls = false;
        assert!(!shows_controls(&s, VideoMode::Expand));
    }

    #[test]
    fn wheel_volume_and_seek() {
        let s = settings();
        assert!(wheel_changes_volume(&s, false, true, false, 3.0));
        assert!(!wheel_changes_volume(&s, true, true, false, 3.0), "muted");
        assert!(
            !wheel_changes_volume(&s, false, false, false, 3.0),
            "no audio"
        );
        assert!(
            !wheel_changes_volume(&s, false, true, true, 3.0),
            "modifier"
        );
        assert!(!wheel_changes_volume(&s, false, true, false, 0.0));
        let mut off = settings();
        off.mouse_wheel_volume = false;
        assert!(!wheel_changes_volume(&off, false, true, false, 3.0));

        // GPUI positive delta (wheel up) is louder
        assert!(wheel_volume_step(50.0, 3.0) > 50.0);
        assert!(wheel_volume_step(50.0, -3.0) < 50.0);
        assert_eq!(wheel_volume_step(100.0, 3.0), 100.0);

        assert_eq!(seek_target(150.0, 100.0, 200.0, 10.0), Some(2.5));
        assert_eq!(seek_target(50.0, 100.0, 200.0, 10.0), Some(0.0));
        assert_eq!(seek_target(400.0, 100.0, 200.0, 10.0), Some(10.0));
        assert_eq!(seek_target(150.0, 100.0, 0.0, 10.0), None);
        assert_eq!(seek_target(150.0, 100.0, 200.0, f64::NAN), None);
        assert_eq!(format_time(0.0), "0:00");
        assert_eq!(format_time(65.9), "1:05");
        assert_eq!(format_time(3725.0), "1:02:05");
        assert_eq!(format_time(f64::NAN), "0:00");
    }

    #[test]
    fn prefetch_rules() {
        let mut s = settings();
        assert!(prefetch_enabled(&s, true));
        assert!(!prefetch_enabled(&s, false), "inactive tab / not a thread");
        s.image_prefetching = false;
        assert!(!prefetch_enabled(&s, true));
    }

    #[test]
    fn player_eviction_keeps_recent_and_drawn() {
        let players = [(1, 10), (2, 50), (3, 30), (4, 60), (5, 61)];
        assert_eq!(players_to_evict(&players, 4, 61), vec![1]);
        assert_eq!(players_to_evict(&players, 2, 61), vec![1, 3, 2]);
        assert!(players_to_evict(&players, 5, 61).is_empty());
        // everything was drawn this frame: nothing is shut down
        let drawn = [(1, 9), (2, 9)];
        assert!(players_to_evict(&drawn, 1, 9).is_empty());
    }

    #[test]
    fn video_start_dwell_waits_for_steady_viewport() {
        use std::time::{Duration, Instant};
        let dwell = Duration::from_millis(VIDEO_START_DWELL_MS);
        let t0 = Instant::now();
        // Not yet painted: full dwell remains.
        assert_eq!(video_start_remaining(None, t0, dwell), dwell);
        // Zero dwell (hover / gallery): starts immediately.
        assert_eq!(
            video_start_remaining(None, t0, Duration::ZERO),
            Duration::ZERO
        );
        // Mid-dwell during fast scroll: still waiting.
        let rem = video_start_remaining(Some(t0), t0 + Duration::from_millis(60), dwell);
        assert_eq!(rem, Duration::from_millis(90));
        // Past dwell: ready to spawn MpvPlayer.
        assert_eq!(
            video_start_remaining(Some(t0), t0 + Duration::from_millis(150), dwell),
            Duration::ZERO
        );
        assert_eq!(
            video_start_remaining(Some(t0), t0 + Duration::from_millis(300), dwell),
            Duration::ZERO
        );
    }
}
