//! Inline media of a view (Step 4.3): expanded images, animated GIFs, libmpv videos, sound
//! posts and the image hover, drawn with GPUI.
//!
//! * Originals load through [`crate::full_media`] (shared [`FullMediaStore`] under a byte budget;
//!   evicted files reload on their next draw).
//! * Animated GIFs: every frame is in one `RenderImage`, painted by index. A per-view
//!   [`AnimationScheduler`] keyed by render key is told which ones were painted last frame
//!   (`set_viewport`), `tick`s them and wakes the view at `next_wake()`; animations that were
//!   not painted get no ticks and no wakes.
//! * Videos: one [`MpvPlayer`] (or [`SoundPostPlayer`]) per expanded video, created off the UI
//!   thread once the file is in the disk cache and the video was first drawn. mpv's worker
//!   thread converts each new frame to a `RenderImage` and pings the view, which stores it in
//!   the shared [`VideoFrameStore`] (budgeted; an evicted frame is rebuilt from
//!   `latest_frame()`). At most [`MAX_LIVE_PLAYERS`] players live per view; contracted videos
//!   stay parked (paused) so a re-expand continues or restarts per XT "Restart when Opened".
//! * Every media element records that it was painted (and where) in a [`PaintLog`]; the next
//!   render reads it for the animation viewport, starting players, scroll-into-view and the
//!   seek bar.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use gpui::{
    AnyElement, App, Bounds, Context, Corners, FontWeight, InteractiveElement, IntoElement,
    MouseButton, ParentElement, Pixels, Point, RenderImage, ScrollEvent,
    StatefulInteractiveElement, Styled, Task, Window, canvas, div, img, px,
};
use media_engine::{
    AnimatedImageState, AnimationScheduler, MediaError, MediaKey, MpvPlayer, PlaybackState,
    PlayerOptions, SeekMode, SoundPostPlayer, VideoFrame, VideoPlayerBackend, sound_post_url_for,
};
use storage::AppSettings;
use tokio::sync::mpsc;

use crate::catalog_view::SharedState;
use crate::comment_render::Repaint;
use crate::full_media::{
    FullImage, FullStatus, full_key, load_full, video_frame_image, video_frame_key,
};
use crate::media_model::{
    ExpandSet, MAX_LIVE_PLAYERS, MediaKind, VIDEO_START_DWELL_MS, VideoMode, decode_bounds,
    format_time, image_hover_max, image_hover_position, player_options, players_to_evict,
    seek_target, shows_controls, video_start_remaining, wheel_changes_volume, wheel_volume_step,
};
use crate::quote_model::INLINE_KEY_BIT;
use crate::theme::{CssColor, ThemePalette};
use crate::widgets::tooltip;

/// Render key of the image hover (one at a time).
pub const HOVER_KEY: u64 = INLINE_KEY_BIT | 0x484F_5652_0000_0000;
/// Paint-log key of the seek bar of the video drawn at `key`.
fn seek_key(key: u64) -> u64 {
    key ^ 0x5345_454B_0000_0000
}

fn rgb(c: CssColor) -> gpui::Rgba {
    c.to_gpui()
}

/// A post's file.
#[derive(Debug, Clone, PartialEq)]
pub struct MediaFile {
    pub board: String,
    pub tim: u64,
    pub ext: String,
    /// Size of the original (`w × h` from the API).
    pub native: (u32, u32),
    /// Original file name with extension, entities decoded (sound posts).
    pub filename: String,
    pub kind: MediaKind,
    pub spoiler: bool,
}

impl MediaFile {
    pub fn from_post(board: &str, post: &chan_api::Post) -> Option<Self> {
        let tim = post.tim?;
        let ext = post.ext.clone().filter(|e| !e.is_empty())?;
        if post.filedeleted == Some(1) {
            return None;
        }
        let name = app_core::comment_ast::decode_entities(post.filename.as_deref().unwrap_or(""));
        Some(Self {
            board: board.to_owned(),
            tim,
            kind: MediaKind::from_ext(&ext),
            filename: format!("{name}{ext}"),
            ext,
            native: (post.w.unwrap_or(0), post.h.unwrap_or(0)),
            spoiler: post.spoiler == Some(1),
        })
    }

    /// `{tim}{ext}` on the media server.
    pub fn server_name(&self) -> String {
        format!("{}{}", self.tim, self.ext)
    }

    pub fn native_f32(&self) -> (f32, f32) {
        let (w, h) = self.native;
        if w == 0 || h == 0 {
            (250.0, 250.0)
        } else {
            (w as f32, h as f32)
        }
    }

    /// Validated `[sound=URL]` audio to play with this file (XT sound posts + Allow Sound).
    pub fn sound_url(&self, s: &AppSettings) -> Option<String> {
        sound_post_url_for(&self.filename, s.sound_posts, s.video_allow_sound)
    }
}

/// A libmpv player of one slot.
#[derive(Clone)]
enum PlayerHandle {
    Video(Arc<MpvPlayer>),
    Sound(Arc<SoundPostPlayer>),
}

impl PlayerHandle {
    fn backend(&self) -> &dyn VideoPlayerBackend {
        match self {
            Self::Video(p) => p.as_ref(),
            Self::Sound(p) => p.as_ref(),
        }
    }

    fn latest_frame(&self) -> Option<VideoFrame> {
        match self {
            Self::Video(p) => p.latest_frame(),
            Self::Sound(p) => p.video().and_then(MpvPlayer::latest_frame),
        }
    }
}

struct PendingFrame {
    seq: u64,
    image: Arc<RenderImage>,
    width: u32,
    height: u32,
}

type FrameSlot = Arc<Mutex<Option<PendingFrame>>>;

/// One video (or the sound of a sound post) of the view.
struct VideoSlot {
    file: MediaFile,
    mode: VideoMode,
    player: Option<PlayerHandle>,
    pending: FrameSlot,
    /// Painted last frame: only then does the player's thread convert its frames.
    visible: Arc<AtomicBool>,
    starting: Option<Task<()>>,
    error: Option<String>,
    /// View frame in which it was last painted.
    last_drawn: u64,
    /// When this slot continuously entered the viewport without a player yet.
    drawn_since: Option<Instant>,
    /// Contracted but kept (paused) for a re-expand.
    parked: bool,
    /// Playing when the tab was left (resumed when it comes back).
    was_playing: bool,
    /// Only the `[sound=URL]` audio of a still image (no frames).
    audio_only: bool,
    frame_key: MediaKey,
    frame_bounds: Option<(u32, u32)>,
}

impl VideoSlot {
    fn state(&self) -> Option<PlaybackState> {
        self.player.as_ref().map(|p| p.backend().state())
    }
}

/// Render keys painted in the frame being drawn, and where.
#[derive(Default)]
pub struct PaintLog {
    painted: HashSet<u64>,
    bounds: HashMap<u64, Bounds<Pixels>>,
}

impl PaintLog {
    pub(crate) fn record(&mut self, key: u64, bounds: Bounds<Pixels>) {
        self.painted.insert(key);
        self.bounds.insert(key, bounds);
    }
}

/// The image hover of a view.
#[derive(Clone)]
pub struct HoverState {
    pub file: MediaFile,
    /// The thumbnail, drawn while the original loads.
    pub thumb: Option<Arc<RenderImage>>,
    pub pointer: Point<Pixels>,
    /// Render key of the hovered thumbnail.
    pub source: u64,
    /// When the pointer entered the thumbnail.
    pub since: Instant,
    /// The dwell delay is over.
    pub shown: bool,
}

/// Counters for the frame log.
#[derive(Debug, Default, Clone, Copy)]
pub struct MediaStats {
    pub players_started: u64,
    pub video_frames: u64,
    pub anim_ticks: u64,
}

/// Inline media state of one view.
pub struct MediaHost {
    pub expanded: ExpandSet,
    scheduler: AnimationScheduler<u64>,
    paint: Rc<RefCell<PaintLog>>,
    last_painted: HashSet<u64>,
    last_bounds: HashMap<u64, Bounds<Pixels>>,
    videos: HashMap<u64, VideoSlot>,
    visible_videos: Rc<RefCell<HashSet<u64>>>,
    frame_tx: mpsc::UnboundedSender<u64>,
    _frame_task: Task<()>,
    wake: Option<(Instant, Task<()>)>,
    dwell_wake: Option<(Instant, Task<()>)>,
    start_dwell: Duration,
    pub hover: Option<HoverState>,
    hover_task: Option<Task<()>>,
    frame: u64,
    active: bool,
    max_players: usize,
    pub stats: MediaStats,
    hwdec_seen: Option<String>,
}

impl MediaHost {
    /// A host whose video frames repaint the view `V`.
    pub fn new<V: 'static>(cx: &mut Context<V>) -> Self {
        let mut host = Self::with_max_players(cx, MAX_LIVE_PLAYERS);
        host.start_dwell = Duration::from_millis(VIDEO_START_DWELL_MS);
        host
    }

    /// A host with a custom cap on simultaneous live libmpv players (e.g. `GALLERY_MAX_PLAYERS`).
    pub fn with_max_players<V: 'static>(cx: &mut Context<V>, max_players: usize) -> Self {
        let (frame_tx, mut rx) = mpsc::unbounded_channel::<u64>();
        let visible_videos: Rc<RefCell<HashSet<u64>>> = Rc::default();
        let visible = Rc::clone(&visible_videos);
        let frame_task = cx.spawn(async move |this, cx| {
            while let Some(first) = rx.recv().await {
                let mut on_screen = visible.borrow().contains(&first);
                while let Ok(k) = rx.try_recv() {
                    on_screen |= visible.borrow().contains(&k);
                }
                // Frames of videos that were not painted wait in their slot until they are.
                if on_screen && this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });
        Self {
            expanded: ExpandSet::default(),
            scheduler: AnimationScheduler::new(),
            paint: Rc::default(),
            last_painted: HashSet::new(),
            last_bounds: HashMap::new(),
            videos: HashMap::new(),
            visible_videos,
            frame_tx,
            _frame_task: frame_task,
            wake: None,
            dwell_wake: None,
            start_dwell: Duration::ZERO,
            hover: None,
            hover_task: None,
            frame: 0,
            active: true,
            max_players: max_players.max(1),
            stats: MediaStats::default(),
            hwdec_seen: None,
        }
    }

    pub fn paint_log(&self) -> Rc<RefCell<PaintLog>> {
        Rc::clone(&self.paint)
    }

    /// Start of a render: what was painted last frame drives the animation viewport and the
    /// players; due animations advance.
    pub fn begin_frame(&mut self, now: Instant) {
        self.frame += 1;
        let (painted, bounds) = {
            let mut log = self.paint.borrow_mut();
            (
                std::mem::take(&mut log.painted),
                std::mem::take(&mut log.bounds),
            )
        };
        self.scheduler.set_viewport(painted.iter(), now);
        let changed = self.scheduler.tick(now);
        self.stats.anim_ticks += changed.len() as u64;
        for (k, v) in self.videos.iter_mut() {
            let drawn = painted.contains(k);
            if drawn {
                v.last_drawn = self.frame;
                if v.player.is_none()
                    && v.starting.is_none()
                    && !v.parked
                    && v.drawn_since.is_none()
                {
                    v.drawn_since = Some(now);
                }
            } else {
                v.drawn_since = None;
            }
            v.visible.store(drawn, Ordering::Relaxed);
        }
        *self.visible_videos.borrow_mut() = painted
            .iter()
            .filter(|k| self.videos.contains_key(k))
            .copied()
            .collect();
        self.last_painted = painted;
        self.last_bounds = bounds;
    }

    /// Wakes the view `V` when the next visible animation frame is due.
    pub fn schedule_wake<V: 'static>(&mut self, cx: &mut Context<V>) {
        match self.scheduler.next_wake() {
            None => self.wake = None,
            Some(at) => {
                if self.wake.as_ref().is_some_and(|(t, _)| *t == at) {
                    return;
                }
                let delay = at.saturating_duration_since(Instant::now());
                let task = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(delay).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                });
                self.wake = Some((at, task));
            }
        }
    }

    /// Was `key` painted in the last frame?
    pub fn was_painted(&self, key: u64) -> bool {
        self.last_painted.contains(&key)
    }

    /// Where `key` was painted last (window coordinates).
    pub fn painted_bounds(&self, key: u64) -> Option<Bounds<Pixels>> {
        self.paint
            .borrow()
            .bounds
            .get(&key)
            .copied()
            .or_else(|| self.last_bounds.get(&key).copied())
    }

    /// Visible animations (for tests and the frame log).
    pub fn visible_animations(&self) -> usize {
        self.scheduler.visible_count()
    }

    pub fn animation_ticks(&self, key: u64) -> Option<u64> {
        self.scheduler.get(&key).map(AnimatedImageState::tick_count)
    }

    pub fn live_players(&self) -> usize {
        self.videos.values().filter(|v| v.player.is_some()).count()
    }

    /// The hwdec mpv reported for the first decoding video (`d3d11va-copy`, `no`, ...).
    pub fn hwdec(&self) -> Option<&str> {
        self.hwdec_seen.as_deref()
    }

    /// Current frame of the animation drawn at `key`, registering it on first use.
    pub fn animation_frame(
        &mut self,
        key: u64,
        image: &FullImage<Arc<RenderImage>>,
    ) -> (usize, bool) {
        if !image.is_animated() {
            return (0, true);
        }
        if self
            .scheduler
            .get(&key)
            .is_none_or(|s| s.frame_count() != image.frames())
        {
            self.scheduler
                .insert(key, AnimatedImageState::new(image.delays.iter().copied()));
        }
        let state = self.scheduler.get(&key).expect("just inserted");
        (
            state.current_frame().min(image.frames() - 1),
            state.is_visible(),
        )
    }

    /// The file at `key` was expanded: an animation (re)opens per XT Restart when Opened, a
    /// parked video comes back.
    pub fn opened(&mut self, key: u64, settings: &AppSettings) {
        let now = Instant::now();
        self.scheduler
            .on_open(&key, now, settings.restart_when_opened);
        if let Some(slot) = self.videos.get_mut(&key)
            && slot.parked
        {
            slot.parked = false;
            if let Some(p) = &slot.player {
                let b = p.backend();
                if settings.video_autoplay {
                    let _ = b.reopen(settings.restart_when_opened);
                } else if settings.restart_when_opened {
                    let _ = b.seek(0.0, SeekMode::Absolute);
                }
            }
        }
    }

    /// The file at `key` was contracted: its video pauses and is parked.
    pub fn contracted(&mut self, key: u64) {
        if let Some(slot) = self.videos.get_mut(&key) {
            slot.parked = true;
            if let Some(p) = &slot.player {
                let _ = p.backend().set_paused(true);
            }
        }
        self.scheduler.set_visible(&key, false, Instant::now());
    }

    /// Removes the video at `key` (its frame texture is returned to free).
    fn drop_video(&mut self, key: u64, shared: &SharedState) -> Option<Arc<RenderImage>> {
        let slot = self.videos.remove(&key)?;
        if let Some(p) = &slot.player {
            p.backend().set_frame_listener(None);
        }
        shared.borrow_mut().video_frames.remove(&slot.frame_key)
    }

    /// Drops every video and animation (thread reloaded with other posts, view closed).
    pub fn clear(&mut self, shared: &SharedState, cx: &mut App) {
        let keys: Vec<u64> = self.videos.keys().copied().collect();
        for k in keys {
            if let Some(img) = self.drop_video(k, shared) {
                cx.drop_image(img, None);
            }
        }
        self.expanded.clear();
        self.scheduler = AnimationScheduler::new();
    }

    /// The view is going away: its players stop and their frame textures leave the shared
    /// store (GPUI frees atlas tiles of dropped images).
    pub fn release(&mut self, shared: &SharedState) {
        let keys: Vec<u64> = self.videos.keys().copied().collect();
        for k in keys {
            self.drop_video(k, shared);
        }
    }

    /// Pauses all live players and returns `key -> position` for videos with a valid position.
    pub fn pause_all_and_positions(&self) -> HashMap<u64, f64> {
        let mut out = HashMap::new();
        for (&k, slot) in &self.videos {
            if let Some(p) = &slot.player {
                let b = p.backend();
                if let Some(pos) = b.state().position {
                    out.insert(k, pos);
                }
                let _ = b.set_paused(true);
            }
        }
        out
    }

    pub fn video_state(&self, key: u64) -> Option<PlaybackState> {
        self.videos.get(&key).and_then(VideoSlot::state)
    }

    pub fn set_video_paused(&self, key: u64, paused: bool) -> bool {
        if let Some(slot) = self.videos.get(&key)
            && let Some(p) = &slot.player
        {
            let _ = p.backend().set_paused(paused);
            return true;
        }
        false
    }

    pub fn toggle_video_pause(&self, key: u64) -> Option<bool> {
        let p = self.videos.get(&key)?.player.as_ref()?;
        let next = !p.backend().state().paused;
        let _ = p.backend().set_paused(next);
        Some(next)
    }

    pub fn seek_video(&self, key: u64, secs: f64) {
        if let Some(slot) = self.videos.get(&key)
            && let Some(p) = &slot.player
        {
            let _ = p.backend().seek(secs, SeekMode::Absolute);
        }
    }

    pub fn set_video_looping(&self, key: u64, looping: bool) {
        if let Some(slot) = self.videos.get(&key)
            && let Some(p) = &slot.player
        {
            let _ = p.backend().set_looping(looping);
        }
    }

    pub fn wheel_volume(&self, key: u64, settings: &AppSettings, mods: bool, dy: f32) -> bool {
        let Some(p) = self.videos.get(&key).and_then(|s| s.player.as_ref()) else {
            return false;
        };
        let st = p.backend().state();
        if wheel_changes_volume(settings, st.muted, true, mods, dy) {
            let _ = p.backend().set_volume(wheel_volume_step(st.volume, dy));
            return true;
        }
        false
    }

    /// Ensures the video slot for `key` and returns its current frame image, state, and error.
    #[allow(clippy::too_many_arguments)]
    pub fn prepare_video(
        &mut self,
        key: u64,
        file: &MediaFile,
        mode: VideoMode,
        audio_only: bool,
        frame_bounds: Option<(u32, u32)>,
        shared: &SharedState,
        cx: &mut App,
    ) -> (
        Option<Arc<RenderImage>>,
        Option<PlaybackState>,
        Option<String>,
    ) {
        self.ensure_slot(key, file, mode, audio_only, frame_bounds);
        let slot = self.videos.get(&key).expect("slot just ensured");
        let fkey = slot.frame_key.clone();
        let cached = shared
            .borrow_mut()
            .video_frames
            .get(&fkey)
            .map(|(img, _)| Arc::clone(img));
        let frame_img = cached.or_else(|| {
            let f = slot.player.as_ref()?.latest_frame()?;
            let img = video_frame_image(&f)?;
            let (w, h) = f.dimensions();
            let freed = shared
                .borrow_mut()
                .video_frames
                .put(fkey, f.seq, w, h, Arc::clone(&img));
            for old in freed {
                cx.drop_image(old, None);
            }
            Some(img)
        });
        (frame_img, slot.state(), slot.error.clone())
    }

    /// The tab was shown / hidden: players pause while it is hidden and resume after.
    pub fn set_active(&mut self, active: bool) {
        if self.active == active {
            return;
        }
        self.active = active;
        for slot in self.videos.values_mut() {
            let Some(p) = &slot.player else { continue };
            let b = p.backend();
            if active {
                if slot.was_playing {
                    let _ = b.set_paused(false);
                }
            } else {
                slot.was_playing = b.state().is_playing();
                let _ = b.set_paused(true);
            }
        }
    }

    fn ensure_slot(
        &mut self,
        key: u64,
        file: &MediaFile,
        mode: VideoMode,
        audio_only: bool,
        frame_bounds: Option<(u32, u32)>,
    ) {
        if let Some(slot) = self.videos.get(&key)
            && slot.file == *file
        {
            return;
        }
        self.videos.insert(
            key,
            VideoSlot {
                file: file.clone(),
                mode,
                player: None,
                pending: Arc::new(Mutex::new(None)),
                visible: Arc::new(AtomicBool::new(true)),
                starting: None,
                error: None,
                last_drawn: self.frame,
                drawn_since: None,
                parked: false,
                was_playing: false,
                audio_only,
                frame_key: video_frame_key(&file.board, file.tim, &file.ext, key),
                frame_bounds,
            },
        );
    }

    // ------------------------------------------------------------------ hover --

    /// The pointer entered a thumbnail: show its original after the dwell delay.
    pub fn hover_enter<V: 'static>(
        &mut self,
        source: u64,
        file: MediaFile,
        thumb: Option<Arc<RenderImage>>,
        pointer: Point<Pixels>,
        delay: Duration,
        cx: &mut Context<V>,
    ) {
        if self.hover.as_ref().is_some_and(|h| h.source == source) {
            return;
        }
        self.hover = Some(HoverState {
            file,
            thumb,
            pointer,
            source,
            since: Instant::now(),
            shown: false,
        });
        self.hover_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
    }

    /// The pointer left the thumbnail `source` (or the hover is cancelled with `None`).
    pub fn hover_leave(&mut self, source: Option<u64>, shared: &SharedState, cx: &mut App) -> bool {
        if self
            .hover
            .as_ref()
            .is_none_or(|h| source.is_some_and(|s| s != h.source))
        {
            return false;
        }
        self.hover = None;
        self.hover_task = None;
        if let Some(img) = self.drop_video(HOVER_KEY, shared) {
            cx.drop_image(img, None);
        }
        true
    }

    /// Follows the pointer; returns whether the hover moved.
    pub fn hover_move(&mut self, pointer: Point<Pixels>) -> bool {
        match self.hover.as_mut() {
            Some(h) if h.pointer != pointer => {
                h.pointer = pointer;
                h.shown
            }
            _ => false,
        }
    }

    /// Marks the hover shown once its delay is over (called at render).
    fn hover_due(&mut self, delay: Duration) -> bool {
        let Some(h) = self.hover.as_mut() else {
            return false;
        };
        // The dwell task notifies the view when the delay is over.
        if !h.shown && h.since.elapsed() + Duration::from_millis(5) >= delay {
            h.shown = true;
        }
        h.shown
    }
}

/// Starts, parks, evicts and feeds the players of `host` (call once per render, after
/// [`MediaHost::begin_frame`]). `V` is the view repainted when a player is ready.
pub fn sync_players<V: 'static>(
    host_rc: &Rc<RefCell<MediaHost>>,
    shared: &SharedState,
    settings: &AppSettings,
    cx: &mut Context<V>,
) {
    let mut freed: Vec<Arc<RenderImage>> = Vec::new();
    let mut to_start: Vec<u64> = Vec::new();
    let mut next_dwell: Option<Instant> = None;
    let now = Instant::now();
    {
        let mut host = host_rc.borrow_mut();
        let frame = host.frame;
        // New frames from the players' threads.
        let mut got = 0u64;
        for slot in host.videos.values() {
            let pending = slot.pending.lock().ok().and_then(|mut p| p.take());
            if let Some(f) = pending {
                got += 1;
                let mut s = shared.borrow_mut();
                freed.extend(s.video_frames.put(
                    slot.frame_key.clone(),
                    f.seq,
                    f.width,
                    f.height,
                    f.image,
                ));
            }
        }
        host.stats.video_frames += got;
        if host.hwdec_seen.is_none() {
            let seen = host
                .videos
                .values()
                .filter(|v| !v.audio_only)
                .find_map(|v| v.state().and_then(|s| s.hwdec_current));
            host.hwdec_seen = seen;
        }
        // At most `host.max_players` players; the least recently drawn are shut down.
        let live: Vec<(u64, u64)> = host
            .videos
            .iter()
            .filter(|(_, v)| v.player.is_some())
            .map(|(k, v)| (*k, v.last_drawn))
            .collect();
        for key in players_to_evict(&live, host.max_players, frame) {
            if let Some(slot) = host.videos.get_mut(&key)
                && let Some(p) = slot.player.take()
            {
                p.backend().set_frame_listener(None);
            }
        }
        if host.active {
            for (key, slot) in &host.videos {
                if slot.player.is_none()
                    && slot.starting.is_none()
                    && slot.error.is_none()
                    && !slot.parked
                    && slot.last_drawn == frame
                {
                    let dwell = match slot.mode {
                        VideoMode::Hover => Duration::ZERO,
                        VideoMode::Expand => host.start_dwell,
                    };
                    let rem = video_start_remaining(slot.drawn_since, now, dwell);
                    if rem.is_zero() {
                        to_start.push(*key);
                    } else {
                        let at = now + rem;
                        next_dwell = Some(next_dwell.map_or(at, |prev| prev.min(at)));
                    }
                }
            }
        }
    }
    match next_dwell {
        None => host_rc.borrow_mut().dwell_wake = None,
        Some(at) => {
            let mut host = host_rc.borrow_mut();
            if host
                .dwell_wake
                .as_ref()
                .is_none_or(|(prev, _)| at + Duration::from_millis(2) < *prev)
            {
                let delay = at.saturating_duration_since(now);
                let task = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(delay).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                });
                host.dwell_wake = Some((at, task));
            }
        }
    }
    for image in freed {
        cx.drop_image(image, None);
    }
    for key in to_start {
        start_player(host_rc, key, shared, settings, cx);
    }
}

fn start_player<V: 'static>(
    host_rc: &Rc<RefCell<MediaHost>>,
    key: u64,
    shared: &SharedState,
    settings: &AppSettings,
    cx: &mut Context<V>,
) {
    let (loader, handle) = {
        let s = shared.borrow();
        (s.loader.clone(), s.runtime.clone())
    };
    let (Some(loader), Some(handle)) = (loader, handle) else {
        return;
    };
    let (file, mode, audio_only, bounds, pending, visible, tx) = {
        let host = host_rc.borrow();
        let Some(slot) = host.videos.get(&key) else {
            return;
        };
        (
            slot.file.clone(),
            slot.mode,
            slot.audio_only,
            slot.frame_bounds,
            Arc::clone(&slot.pending),
            Arc::clone(&slot.visible),
            host.frame_tx.clone(),
        )
    };
    let sound = file.sound_url(settings);
    let options = player_options(settings, mode, bounds);
    let autoplay = !options.paused;
    let cancel = tokio_util::sync::CancellationToken::new();
    let task = crate::runtime::spawn_on(&handle, async move {
        let source = if audio_only {
            None
        } else {
            Some(
                loader
                    .ensure_cached_file(&file.board, &file.server_name(), &cancel)
                    .await?,
            )
        };
        // The sound link is fetched by Phoenix, never opened by libmpv. A video whose sound
        // can't be fetched still plays.
        let sound = match sound {
            Some(url) => match loader.ensure_sound_file(&url, &cancel).await {
                Ok(path) => Some(path.to_string_lossy().into_owned()),
                Err(e) if source.is_none() => return Err(e),
                Err(e) => {
                    eprintln!("[phoenix-gui] playing without sound: {e}");
                    None
                }
            },
            None => None,
        };
        tokio::task::spawn_blocking(move || {
            create_player(source, sound, options, key, pending, visible, tx)
        })
        .await
        .map_err(|e| MediaError::Video(e.to_string()))?
    });
    let host_weak = Rc::downgrade(host_rc);
    let start = cx.spawn(async move |this, cx| {
        let result = task.await;
        let Some(host_rc) = host_weak.upgrade() else {
            return;
        };
        let _ = this.update(cx, |_, cx| {
            let mut host = host_rc.borrow_mut();
            let active = host.active;
            let Some(slot) = host.videos.get_mut(&key) else {
                return;
            };
            slot.starting = None;
            let started = match result {
                Ok(Ok(player)) => {
                    // The tab was left (or the file contracted) while the player started.
                    if !active || slot.parked {
                        let _ = player.backend().set_paused(true);
                        slot.was_playing = !slot.parked && autoplay;
                    }
                    slot.player = Some(player);
                    true
                }
                Ok(Err(e)) => {
                    slot.error = Some(e.to_string());
                    false
                }
                Err(e) => {
                    slot.error = Some(e.to_string());
                    false
                }
            };
            if started {
                host.stats.players_started += 1;
            }
            cx.notify();
        });
    });
    if let Some(slot) = host_rc.borrow_mut().videos.get_mut(&key) {
        slot.starting = Some(start);
    }
}

/// Creates the player on a blocking worker and wires its frames to the view.
fn create_player(
    source: Option<PathBuf>,
    sound: Option<String>,
    options: PlayerOptions,
    key: u64,
    pending: FrameSlot,
    visible: Arc<AtomicBool>,
    tx: mpsc::UnboundedSender<u64>,
) -> Result<PlayerHandle, MediaError> {
    let handle = match (&source, sound) {
        (src, Some(url)) => {
            let src = src.as_ref().map(|p| p.to_string_lossy().into_owned());
            PlayerHandle::Sound(Arc::new(SoundPostPlayer::new(
                &url,
                src.as_deref(),
                options,
            )?))
        }
        (Some(path), None) => {
            let p = Arc::new(MpvPlayer::new(options)?);
            p.load(&path.to_string_lossy())?;
            PlayerHandle::Video(p)
        }
        (None, None) => return Err(MediaError::Video("nothing to play".into())),
    };
    let weak: Weak<dyn VideoPlayerBackend> = match &handle {
        PlayerHandle::Video(p) => {
            let d: Arc<dyn VideoPlayerBackend> = p.clone();
            Arc::downgrade(&d)
        }
        PlayerHandle::Sound(p) => {
            let d: Arc<dyn VideoPlayerBackend> = p.clone();
            Arc::downgrade(&d)
        }
    };
    let listener: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        // Off screen: leave the frame in the player's mailbox (no copy); it is shown from
        // `latest_frame()` when the video scrolls back.
        if !visible.load(Ordering::Relaxed) {
            return;
        }
        let Some(player) = weak.upgrade() else {
            return;
        };
        let Some(frame) = player.take_frame() else {
            return;
        };
        let (width, height) = frame.dimensions();
        if let Some(image) = video_frame_image(&frame)
            && let Ok(mut slot) = pending.lock()
        {
            *slot = Some(PendingFrame {
                seq: frame.seq,
                image,
                width,
                height,
            });
            let _ = tx.send(key);
        }
    });
    handle.backend().set_frame_listener(Some(listener));
    Ok(handle)
}

// ----------------------------------------------------------------- drawing --

/// How a media element is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawMode {
    /// Expanded in the list or an inlined post: plays, takes clicks.
    Expanded,
    /// Expanded post shown inside a quote preview: first frame only, no hit boxes.
    Static,
    /// The image hover.
    Hover,
}

/// Everything media drawing needs from the view.
pub struct MediaCtx<'a> {
    pub host: &'a Rc<RefCell<MediaHost>>,
    pub shared: &'a SharedState,
    pub settings: &'a AppSettings,
    pub palette: &'static ThemePalette,
    pub repaint: &'a Repaint,
}

/// Records the paint of `key` (and its bounds) when the element is painted.
pub(crate) fn paint_marker(log: Rc<RefCell<PaintLog>>, key: u64) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), _window, _cx| log.borrow_mut().record(key, bounds),
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

/// Paints frame `frame` of `image` into the element's bounds.
fn image_canvas(
    image: Arc<RenderImage>,
    frame: usize,
    needs_wake: bool,
    log: Rc<RefCell<PaintLog>>,
    key: u64,
    size: (f32, f32),
) -> AnyElement {
    canvas(
        |_, _, _| {},
        move |bounds, (), window, _cx| {
            log.borrow_mut().record(key, bounds);
            let _ = window.paint_image(bounds, bounds, Corners::default(), image, frame, false);
            if needs_wake {
                // Painted while the scheduler thinks it is hidden: start it next frame.
                window.request_animation_frame();
            }
        },
    )
    .w(px(size.0))
    .h(px(size.1))
    .into_any_element()
}

/// Status of the original of `file` decoded for `display` size; starts the load if `start`.
pub fn full_status(
    ctx: &MediaCtx<'_>,
    file: &MediaFile,
    display: (f32, f32),
    scale: f32,
    start: bool,
    cx: &mut App,
) -> FullStatus<Arc<RenderImage>> {
    let bounds = decode_bounds(file.native, display, scale);
    let key = full_key(&file.board, file.tim, &file.ext, bounds);
    let (status, job) = {
        let mut s = ctx.shared.borrow_mut();
        let status = s.full.status(&key);
        let job = match status {
            FullStatus::Missing if start => s
                .full
                .request(&key)
                .and_then(|token| Some((token, s.loader.clone()?, s.runtime.clone()?))),
            _ => None,
        };
        (status, job)
    };
    if let Some((token, loader, handle)) = job {
        let shared = Rc::clone(ctx.shared);
        let repaint = Rc::clone(ctx.repaint);
        let task = crate::runtime::spawn_on(&handle, load_full(loader, key.clone(), token));
        cx.spawn(async move |cx| {
            let result = task.await;
            cx.update(|cx| {
                let freed = {
                    let mut s = shared.borrow_mut();
                    match result {
                        Ok(Ok(image)) => s.full.finish_ok(key, image),
                        Ok(Err(MediaError::Cancelled)) | Err(_) => {
                            s.full.finish_err(&key, None);
                            Vec::new()
                        }
                        Ok(Err(e)) => {
                            s.full.finish_err(&key, Some(e.to_string()));
                            Vec::new()
                        }
                    }
                };
                for image in freed {
                    cx.drop_image(image, None);
                }
                repaint(cx);
            });
        })
        .detach();
        return FullStatus::Loading;
    }
    status
}

/// The thumbnail stretched to `size` (or a plain box) while the original loads.
fn placeholder(
    p: &'static ThemePalette,
    thumb: Option<Arc<RenderImage>>,
    size: (f32, f32),
    note: Option<String>,
) -> AnyElement {
    let mut boxed = div()
        .relative()
        .w(px(size.0))
        .h(px(size.1))
        .bg(rgb(p.bg_surface));
    if let Some(t) = thumb {
        boxed = boxed.child(img(t).w(px(size.0)).h(px(size.1)).opacity(0.6));
    }
    if let Some(n) = note {
        boxed = boxed.child(
            div()
                .absolute()
                .top(px(4.0))
                .left(px(4.0))
                .px(px(4.0))
                .rounded(px(3.0))
                .bg(rgb(p.bg_elevated))
                .text_size(px(11.0))
                .text_color(rgb(p.text_muted))
                .child(n),
        );
    }
    boxed.into_any_element()
}

/// An image / GIF original at `size`.
#[allow(clippy::too_many_arguments)]
pub fn render_image(
    ctx: &MediaCtx<'_>,
    file: &MediaFile,
    key: u64,
    size: (f32, f32),
    thumb: Option<Arc<RenderImage>>,
    mode: DrawMode,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let start = mode != DrawMode::Static;
    let log = ctx.host.borrow().paint_log();
    match full_status(ctx, file, size, window.scale_factor(), start, cx) {
        FullStatus::Ready(image) => {
            let (frame, visible) = if mode == DrawMode::Static {
                (0, true)
            } else {
                ctx.host.borrow_mut().animation_frame(key, &image)
            };
            let animated = image.is_animated();
            image_canvas(image.image, frame, animated && !visible, log, key, size)
        }
        FullStatus::Failed(e) => div()
            .relative()
            .child(placeholder(
                ctx.palette,
                thumb,
                size,
                Some(format!("Could not load the file: {e}")),
            ))
            .child(paint_marker(log, key))
            .into_any_element(),
        FullStatus::Loading | FullStatus::Missing => div()
            .relative()
            .child(placeholder(
                ctx.palette,
                thumb,
                size,
                (mode != DrawMode::Static).then(|| "Loading\u{2026}".to_owned()),
            ))
            .child(paint_marker(log, key))
            .into_any_element(),
    }
}

/// Device-pixel bounds of video frames drawn at `size`.
pub(crate) fn frame_bounds(size: (f32, f32), scale: f32) -> Option<(u32, u32)> {
    Some((
        (size.0 * scale).ceil().max(2.0) as u32,
        (size.1 * scale).ceil().max(2.0) as u32,
    ))
}

/// The video at `key` (expanded or in the hover) with its control bar.
#[allow(clippy::too_many_arguments)]
pub fn render_video(
    ctx: &MediaCtx<'_>,
    file: &MediaFile,
    key: u64,
    size: (f32, f32),
    thumb: Option<Arc<RenderImage>>,
    mode: DrawMode,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let p = ctx.palette;
    let log = ctx.host.borrow().paint_log();
    if mode == DrawMode::Static {
        // Previews never play: the current frame if there is one, else the thumbnail.
        let frame = {
            let mut s = ctx.shared.borrow_mut();
            let fkey = video_frame_key(&file.board, file.tim, &file.ext, key);
            s.video_frames.get(&fkey).map(|(img, _)| Arc::clone(img))
        };
        return match frame {
            Some(img_data) => img(img_data).w(px(size.0)).h(px(size.1)).into_any_element(),
            None => placeholder(p, thumb, size, None),
        };
    }
    let vmode = if mode == DrawMode::Hover {
        VideoMode::Hover
    } else {
        VideoMode::Expand
    };
    let (frame_img, state, error) = {
        let mut host = ctx.host.borrow_mut();
        host.ensure_slot(
            key,
            file,
            vmode,
            false,
            frame_bounds(size, window.scale_factor()),
        );
        let slot = host.videos.get(&key).expect("slot just ensured");
        let fkey = slot.frame_key.clone();
        let cached = ctx
            .shared
            .borrow_mut()
            .video_frames
            .get(&fkey)
            .map(|(img, _)| Arc::clone(img));
        // Evicted while paused: rebuild from the player's newest frame.
        let frame_img = cached.or_else(|| {
            let f = slot.player.as_ref()?.latest_frame()?;
            let img = video_frame_image(&f)?;
            let (w, h) = f.dimensions();
            let freed =
                ctx.shared
                    .borrow_mut()
                    .video_frames
                    .put(fkey, f.seq, w, h, Arc::clone(&img));
            for old in freed {
                cx.drop_image(old, None);
            }
            Some(img)
        });
        (frame_img, slot.state(), slot.error.clone())
    };
    let note = match (&error, &state) {
        (Some(e), _) => Some(format!("Video failed: {e}")),
        (None, None) => Some("Loading\u{2026}".to_owned()),
        (None, Some(s)) if s.buffering => Some("Buffering\u{2026}".to_owned()),
        _ => None,
    };
    let picture: AnyElement = match frame_img {
        Some(image) => image_canvas(image, 0, false, Rc::clone(&log), key, size),
        None => div()
            .relative()
            .child(placeholder(p, thumb, size, note.clone()))
            .child(paint_marker(Rc::clone(&log), key))
            .into_any_element(),
    };
    if mode == DrawMode::Hover {
        return picture;
    }

    let host = Rc::clone(ctx.host);
    let repaint = Rc::clone(ctx.repaint);
    let host_wheel = Rc::clone(ctx.host);
    let repaint_wheel = Rc::clone(ctx.repaint);
    let settings = Rc::new(ctx.settings.clone());
    let s_wheel = Rc::clone(&settings);
    let mut col = div().flex().flex_col().child(
        div()
            .id(("video", key))
            .relative()
            .cursor_pointer()
            .child(picture)
            // XT Click Passthrough / the task: a click pauses or resumes.
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                if let Some(pl) = player_of(&host, key) {
                    let paused = pl.backend().state().paused;
                    let _ = pl.backend().set_paused(!paused);
                    repaint(cx);
                }
            })
            .on_scroll(move |e: &ScrollEvent, _, cx| {
                let Some(pl) = player_of(&host_wheel, key) else {
                    return;
                };
                let st = pl.backend().state();
                let dy = e.delta.pixel_delta(px(16.0)).y.as_f32();
                let mods = e.modifiers.shift
                    || e.modifiers.alt
                    || e.modifiers.control
                    || e.modifiers.platform;
                if wheel_changes_volume(&s_wheel, st.muted, true, mods, dy) {
                    let _ = pl.backend().set_volume(wheel_volume_step(st.volume, dy));
                    cx.stop_propagation();
                    repaint_wheel(cx);
                }
            }),
    );
    if shows_controls(ctx.settings, vmode) {
        col = col.child(render_controls(ctx, key, size.0, state.as_ref(), note));
    }
    col.into_any_element()
}

/// The `[sound=URL]` audio bar of an expanded still image.
pub fn render_sound_bar(
    ctx: &MediaCtx<'_>,
    file: &MediaFile,
    key: u64,
    width: f32,
) -> Option<AnyElement> {
    file.sound_url(ctx.settings)?;
    let state = {
        let mut host = ctx.host.borrow_mut();
        host.ensure_slot(key, file, VideoMode::Expand, true, None);
        host.videos.get(&key).and_then(VideoSlot::state)
    };
    let note = state.is_none().then(|| "Loading sound\u{2026}".to_owned());
    let log = ctx.host.borrow().paint_log();
    Some(
        div()
            .relative()
            .child(render_controls(ctx, key, width, state.as_ref(), note))
            .child(paint_marker(log, key))
            .into_any_element(),
    )
}

fn player_of(host: &Rc<RefCell<MediaHost>>, key: u64) -> Option<PlayerHandle> {
    host.borrow().videos.get(&key)?.player.clone()
}

/// Play/pause, time, seek bar, mute and volume (XT Show Controls); the tooltip of the
/// hardware badge names mpv's active decoder.
pub(crate) fn render_controls(
    ctx: &MediaCtx<'_>,
    key: u64,
    width: f32,
    state: Option<&PlaybackState>,
    note: Option<String>,
) -> AnyElement {
    let p = ctx.palette;
    let width = width.max(260.0);
    let paused = state.is_some_and(|s| s.paused);
    let muted = state.is_some_and(|s| s.muted);
    let volume = state.map_or(0.0, |s| s.volume);
    let position = state.and_then(|s| s.position).unwrap_or(0.0);
    let duration = state.and_then(|s| s.duration).unwrap_or(0.0);
    let frac = if duration > 0.0 {
        (position / duration).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let hwdec = state.and_then(|s| s.hwdec_current.clone());
    let button = |id: (&'static str, u64), label: String, tip: &'static str| {
        div()
            .id(id)
            .px(px(5.0))
            .rounded(px(3.0))
            .border_1()
            .border_color(rgb(p.border_subtle))
            .bg(rgb(p.bg_surface))
            .cursor_pointer()
            .hover(|s| s.border_color(rgb(p.border_highlight)))
            .tooltip(tooltip(tip, p))
            .child(label)
    };
    let (host_pp, rp_pp) = (Rc::clone(ctx.host), Rc::clone(ctx.repaint));
    let (host_mute, rp_mute) = (Rc::clone(ctx.host), Rc::clone(ctx.repaint));
    let (host_seek, rp_seek) = (Rc::clone(ctx.host), Rc::clone(ctx.repaint));
    let (host_drag, rp_drag) = (Rc::clone(ctx.host), Rc::clone(ctx.repaint));
    let log = ctx.host.borrow().paint_log();
    let seek_bar = div()
        .id(("seek", key))
        .relative()
        .flex_1()
        .h(px(8.0))
        .mx(px(6.0))
        .rounded(px(4.0))
        .bg(rgb(p.bg_input))
        .border_1()
        .border_color(rgb(p.border_subtle))
        .cursor_pointer()
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(gpui::relative(frac))
                .rounded(px(4.0))
                .bg(rgb(p.text_link)),
        )
        .child(paint_marker(log, seek_key(key)))
        .on_mouse_down(MouseButton::Left, move |e, _, cx| {
            cx.stop_propagation();
            seek_to(&host_seek, key, e.position.x.as_f32());
            rp_seek(cx);
        })
        .on_mouse_move(move |e, _, cx| {
            if e.dragging()
                && host_drag
                    .borrow()
                    .painted_bounds(seek_key(key))
                    .is_some_and(|b| b.contains(&e.position))
            {
                seek_to(&host_drag, key, e.position.x.as_f32());
                rp_drag(cx);
            }
        });
    let hw_label = match hwdec.as_deref() {
        Some("no") | Some("") => "SW",
        Some(_) => "HW",
        None => "\u{2026}",
    };
    let hw_tip: &'static str = match hwdec.as_deref() {
        Some(h) if h.starts_with("d3d11va") => "Hardware decoding (D3D11VA)",
        Some("no") | Some("") => "Software decoding (no hardware decoder for this file)",
        Some(_) => "Hardware decoding",
        None => "Decoder not started yet",
    };
    let mut bar = div()
        .id(("video-bar", key))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .w(px(width))
        .h(px(crate::media_model::VIDEO_CONTROLS_HEIGHT_PX))
        .px(px(4.0))
        .bg(rgb(p.bg_elevated))
        .border_1()
        .border_color(rgb(p.border_subtle))
        .text_size(px(11.5))
        .text_color(rgb(p.text_primary))
        .child(
            button(
                ("video-pp", key),
                if paused {
                    "\u{25B6}"
                } else {
                    "\u{275A}\u{275A}"
                }
                .to_owned(),
                "Play / pause (or click the video)",
            )
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                if let Some(pl) = player_of(&host_pp, key) {
                    let paused = pl.backend().state().paused;
                    let _ = pl.backend().set_paused(!paused);
                    rp_pp(cx);
                }
            }),
        )
        .child(
            div()
                .flex_none()
                .text_color(rgb(p.text_muted))
                .child(format!(
                    "{} / {}",
                    format_time(position),
                    format_time(duration)
                )),
        )
        .child(seek_bar)
        .child(
            button(
                ("video-mute", key),
                if muted { "Unmute" } else { "Mute" }.to_owned(),
                "Mute / unmute (mouse wheel over the video changes the volume)",
            )
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                if let Some(pl) = player_of(&host_mute, key) {
                    let muted = pl.backend().state().muted;
                    let _ = pl.backend().set_muted(!muted);
                    rp_mute(cx);
                }
            }),
        )
        .child(
            div()
                .flex_none()
                .w(px(34.0))
                .text_color(rgb(p.text_muted))
                .child(format!("{:.0}%", volume)),
        )
        .child(
            div()
                .id(("video-hw", key))
                .flex_none()
                .px(px(3.0))
                .text_size(px(10.0))
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(p.text_muted))
                .tooltip(tooltip(hw_tip, p))
                .child(hw_label),
        );
    if let Some(n) = note {
        bar = bar.child(div().text_color(rgb(p.text_muted)).child(n));
    }
    bar.into_any_element()
}

fn seek_to(host: &Rc<RefCell<MediaHost>>, key: u64, x: f32) {
    let (bounds, player) = {
        let h = host.borrow();
        (
            h.painted_bounds(seek_key(key)),
            h.videos.get(&key).and_then(|v| v.player.clone()),
        )
    };
    let (Some(b), Some(pl)) = (bounds, player) else {
        return;
    };
    let duration = pl.backend().state().duration.unwrap_or(0.0);
    if let Some(t) = seek_target(x, b.origin.x.as_f32(), b.size.width.as_f32(), duration) {
        let _ = pl.backend().seek(t, SeekMode::Absolute);
    }
}

/// The floating image hover (`#image-hover`): the original (or video) beside the pointer.
pub fn render_hover_overlay(
    ctx: &MediaCtx<'_>,
    delay: Duration,
    window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    let hover = {
        let mut host = ctx.host.borrow_mut();
        if !host.hover_due(delay) {
            return None;
        }
        host.hover.clone()?
    };
    let vp = window.viewport_size();
    let viewport = (vp.width.as_f32(), vp.height.as_f32());
    let pointer = (hover.pointer.x.as_f32(), hover.pointer.y.as_f32());
    let (max_w, max_h) = image_hover_max(pointer.0, viewport);
    let size = crate::media_model::fit_size(
        hover.file.native_f32(),
        (Some(max_w - 8.0), Some(max_h - 8.0)),
    );
    let content = if hover.file.kind.is_video() {
        render_video(
            ctx,
            &hover.file,
            HOVER_KEY,
            size,
            hover.thumb.clone(),
            DrawMode::Hover,
            window,
            cx,
        )
    } else {
        render_image(
            ctx,
            &hover.file,
            HOVER_KEY,
            size,
            hover.thumb.clone(),
            DrawMode::Hover,
            window,
            cx,
        )
    };
    let boxed = (size.0 + 8.0, size.1 + 8.0);
    let (x, y) = image_hover_position(pointer, boxed, viewport);
    let p = ctx.palette;
    Some(
        gpui::deferred(
            div()
                .absolute()
                .left(px(x))
                .top(px(y))
                .p(px(3.0))
                .bg(rgb(p.bg_elevated))
                .border_1()
                .border_color(rgb(p.border_strong))
                .child(content),
        )
        .with_priority(3)
        .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_file_from_post() {
        let post = chan_api::Post {
            no: 5,
            tim: Some(1700),
            ext: Some(".webm".into()),
            filename: Some("song [sound=files.catbox.moe%2Fabc.mp3] &amp; more".into()),
            w: Some(1280),
            h: Some(720),
            spoiler: Some(1),
            ..Default::default()
        };
        let f = MediaFile::from_post("wsg", &post).unwrap();
        assert_eq!(f.kind, MediaKind::Video);
        assert_eq!(f.server_name(), "1700.webm");
        assert_eq!(f.native, (1280, 720));
        assert!(f.spoiler);
        assert!(f.filename.ends_with("& more.webm"));
        let mut s = AppSettings::default();
        assert_eq!(
            f.sound_url(&s).as_deref(),
            Some("https://files.catbox.moe/abc.mp3")
        );
        s.video_allow_sound = false;
        assert_eq!(f.sound_url(&s), None);

        let deleted = chan_api::Post {
            filedeleted: Some(1),
            ..post.clone()
        };
        assert!(MediaFile::from_post("wsg", &deleted).is_none());
        let none = chan_api::Post { tim: None, ..post };
        assert!(MediaFile::from_post("wsg", &none).is_none());
        assert_ne!(seek_key(7), 7);
        assert_ne!(HOVER_KEY & !INLINE_KEY_BIT, 0);
    }
}
