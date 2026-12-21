//! Pure rules of the fullscreen gallery (Step 5.1, `src/gallery.ts`): which files it shows and
//! where it starts, how it follows files a thread update appends, next / previous with wrap
//! around, XT gallery fit (Fit width / Fit height / Stretch to Fit), zoom and pan, rotation,
//! the wheel, the edge clicks, the keys, the neighbour prefetch window, the slideshow and the
//! player handoff between the thread view and the gallery.
//!
//! Kept free of GPUI so it is unit tested; [`crate::gallery`] draws with it.

use std::time::{Duration, Instant};

use app_core::comment_ast::decode_entities;
use app_core::format::format_chan_file_size;
use chan_api::Post;
use media_engine::PlaybackState;
use storage::AppSettings;

use crate::media_model::MediaKind;
use crate::shortcuts::Mods;

/// One file of the gallery (`MediaItem` in `src/types.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct GalleryItem {
    pub post_no: u64,
    pub tim: u64,
    /// With the leading dot.
    pub ext: String,
    /// Original name without the extension, entities decoded (the `tim` when empty).
    pub name: String,
    pub fsize: u64,
    pub w: u32,
    pub h: u32,
    pub kind: MediaKind,
    pub spoiler: bool,
    /// Base64 MD5 (sauce links).
    pub md5: Option<String>,
}

impl GalleryItem {
    /// `maybeAddMediaItem`: posts with a file that was not deleted.
    pub fn from_post(post: &Post) -> Option<Self> {
        let tim = post.tim?;
        let ext = post.ext.clone().filter(|e| !e.is_empty())?;
        if post.filedeleted == Some(1) {
            return None;
        }
        let name = decode_entities(post.filename.as_deref().unwrap_or(""));
        Some(Self {
            post_no: post.no,
            tim,
            kind: MediaKind::from_ext(&ext),
            name: if name.is_empty() {
                tim.to_string()
            } else {
                name
            },
            ext,
            fsize: post.fsize.unwrap_or(0),
            w: post.w.unwrap_or(0),
            h: post.h.unwrap_or(0),
            spoiler: post.spoiler == Some(1),
            md5: post.md5.clone(),
        })
    }

    /// `name.ext`, as the top bar shows it.
    pub fn display_name(&self) -> String {
        format!("{}{}", self.name, self.ext)
    }

    pub fn is_pdf(&self) -> bool {
        self.ext.eq_ignore_ascii_case(".pdf")
    }

    /// `1920×1080 · 1.50 MB · No.123`.
    pub fn info_line(&self) -> String {
        format!(
            "{}\u{00D7}{} \u{00B7} {} \u{00B7} No.{}",
            self.w,
            self.h,
            format_chan_file_size(self.fsize),
            self.post_no
        )
    }

    /// Size of the original, a square placeholder when the API gave none.
    pub fn native_f32(&self) -> (f32, f32) {
        if self.w == 0 || self.h == 0 {
            (250.0, 250.0)
        } else {
            (self.w as f32, self.h as f32)
        }
    }
}

/// Every file of a thread, in thread order.
pub fn items_from_posts<'a>(posts: impl IntoIterator<Item = &'a Post>) -> Vec<GalleryItem> {
    posts
        .into_iter()
        .filter_map(GalleryItem::from_post)
        .collect()
}

/// What a thread update did to the gallery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncOutcome {
    Unchanged,
    /// Files were added after the ones the gallery had; the current file stays.
    Appended(usize),
    /// Files went away or moved; the current file is kept when it still exists.
    Changed,
    /// No file left: the gallery closes.
    Empty,
}

/// The files of the gallery and the current one.
#[derive(Debug, Clone, PartialEq)]
pub struct GalleryModel {
    items: Vec<GalleryItem>,
    index: usize,
}

/// XT "PDF in Gallery": PDFs only when the option is on.
fn shown(all: Vec<GalleryItem>, include_pdf: bool) -> Vec<GalleryItem> {
    if include_pdf {
        all
    } else {
        all.into_iter().filter(|m| !m.is_pdf()).collect()
    }
}

impl GalleryModel {
    /// `show(all, startIndex)`: starts at the file of `start_post` (or, when that file is not
    /// shown, the next shown file after it); the first file without one. `None` when there is
    /// nothing to show.
    pub fn open(all: Vec<GalleryItem>, start_post: Option<u64>, include_pdf: bool) -> Option<Self> {
        let start_at = start_post.and_then(|no| all.iter().position(|m| m.post_no == no));
        let start_no = start_at.map(|i| all[i].post_no);
        let items = shown(all, include_pdf);
        if items.is_empty() {
            return None;
        }
        let index = match start_no {
            Some(no) => items
                .iter()
                .position(|m| m.post_no >= no)
                .unwrap_or(items.len() - 1),
            None => 0,
        };
        Some(Self { items, index })
    }

    /// A thread update: keeps the current file (by post) and adopts the new list. A current
    /// file that went away (file deleted) gives way to the next file after it.
    pub fn sync(&mut self, all: Vec<GalleryItem>, include_pdf: bool) -> SyncOutcome {
        let items = shown(all, include_pdf);
        if items == self.items {
            return SyncOutcome::Unchanged;
        }
        if items.is_empty() {
            self.items.clear();
            self.index = 0;
            return SyncOutcome::Empty;
        }
        let appended =
            items.len() > self.items.len() && items[..self.items.len()] == self.items[..];
        let current = self.items.get(self.index).map(|m| m.post_no);
        self.index = match current {
            Some(no) => items
                .iter()
                .position(|m| m.post_no == no)
                .or_else(|| items.iter().position(|m| m.post_no > no))
                .unwrap_or(items.len() - 1),
            None => 0,
        };
        let added = items.len().saturating_sub(self.items.len());
        self.items = items;
        if appended {
            SyncOutcome::Appended(added)
        } else {
            SyncOutcome::Changed
        }
    }

    /// `step(delta)`: next / previous, wrapping around. Returns whether the file changed.
    pub fn step(&mut self, delta: isize) -> bool {
        let n = self.items.len() as isize;
        if n <= 1 {
            return false;
        }
        let next = (self.index as isize + delta).rem_euclid(n) as usize;
        self.go(next)
    }

    /// `showIndex(idx)`. Returns whether the file changed.
    pub fn go(&mut self, index: usize) -> bool {
        if index >= self.items.len() || index == self.index {
            return false;
        }
        self.index = index;
        true
    }

    pub fn first(&mut self) -> bool {
        self.go(0)
    }

    pub fn last(&mut self) -> bool {
        self.go(self.items.len().saturating_sub(1))
    }

    pub fn current(&self) -> Option<&GalleryItem> {
        self.items.get(self.index)
    }

    pub fn index(&self) -> usize {
        self.index
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn items(&self) -> &[GalleryItem] {
        &self.items
    }

    pub fn get(&self, index: usize) -> Option<&GalleryItem> {
        self.items.get(index)
    }

    /// `1 / 12`.
    pub fn counter(&self) -> String {
        format!("{} / {}", self.index + 1, self.items.len())
    }
}

/// Files decoded / cached ahead of the current one: next ones first, then the previous one
/// (wrapping around like next / previous). Never the current file, never twice.
pub fn prefetch_window(index: usize, len: usize, ahead: usize, behind: usize) -> Vec<usize> {
    let mut out = Vec::new();
    if len <= 1 || index >= len {
        return out;
    }
    let mut push = |i: usize| {
        if i != index && !out.contains(&i) {
            out.push(i);
        }
    };
    for d in 1..=ahead.max(behind) {
        if d <= ahead {
            push((index + d) % len);
        }
        if d <= behind {
            push((index + len - d % len) % len);
        }
    }
    out
}

/// Files decoded ahead (next) and kept behind (previous) the current one.
pub const PREFETCH_AHEAD: usize = 2;
pub const PREFETCH_BEHIND: usize = 1;
/// At most this many libmpv players live in the gallery (the current video and the one
/// before it, for a quick step back); the thread view keeps its own (paused) ones.
pub const GALLERY_MAX_PLAYERS: usize = 2;

// ------------------------------------------------------------------ layout --

/// `.gallery-topbar` height.
pub const TOPBAR_HEIGHT_PX: f32 = 34.0;
/// `.gallery-strip` height (48 px thumbs, 2 px borders and padding, 8 px top / bottom).
pub const STRIP_HEIGHT_PX: f32 = 70.0;
/// `.gallery-stage-wrap { padding: 14px 56px }`.
pub const STAGE_PAD_X_PX: f32 = 56.0;
pub const STAGE_PAD_Y_PX: f32 = 14.0;
/// One strip slot: a 64 px thumb, its 2 px padding and borders, and the 6 px gap.
pub const STRIP_SLOT_PX: f32 = 64.0 + 8.0 + 6.0;

/// The box files are fitted into for a `viewport` sized window.
pub fn stage_frame(viewport: (f32, f32), strip_shown: bool) -> (f32, f32) {
    let strip = if strip_shown { STRIP_HEIGHT_PX } else { 0.0 };
    (
        (viewport.0 - 2.0 * STAGE_PAD_X_PX).max(64.0),
        (viewport.1 - TOPBAR_HEIGHT_PX - strip - 2.0 * STAGE_PAD_Y_PX).max(64.0),
    )
}

/// XT gallery fit options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fit {
    pub width: bool,
    pub height: bool,
    /// XT Stretch to Fit: small files grow to fill the frame.
    pub stretch: bool,
}

impl Fit {
    pub fn from_settings(s: &AppSettings) -> Self {
        Self {
            width: s.gallery_fit_width,
            height: s.gallery_fit_height,
            stretch: s.gallery_stretch_to_fit,
        }
    }
}

/// Swaps width and height for a quarter turn.
pub fn rotated_dims(size: (f32, f32), rotation: u8) -> (f32, f32) {
    if rotation % 2 == 1 {
        (size.1, size.0)
    } else {
        size
    }
}

/// Size a file is drawn at before zooming (screen space, after rotation): fitted into
/// `frame` per Fit width / Fit height, never upscaled unless Stretch to Fit (which grows it to
/// the largest size that fits the frame, `stretchMinSize`).
pub fn base_size(native: (f32, f32), frame: (f32, f32), fit: Fit, rotation: u8) -> (f32, f32) {
    let (w, h) = rotated_dims(native, rotation);
    if w <= 0.0 || h <= 0.0 {
        return (1.0, 1.0);
    }
    let mut scale: f32 = 1.0;
    if fit.width {
        scale = scale.min(frame.0 / w);
    }
    if fit.height {
        scale = scale.min(frame.1 / h);
    }
    if fit.stretch {
        let contain = (frame.0 / w).min(frame.1 / h);
        scale = scale.max(contain.min(if fit.width || fit.height {
            contain
        } else {
            f32::INFINITY
        }));
    }
    ((w * scale).round().max(1.0), (h * scale).round().max(1.0))
}

pub const MIN_ZOOM: f32 = 0.25;
pub const MAX_ZOOM: f32 = 8.0;
pub const ZOOM_STEP: f32 = 1.25;

/// Zoom, pan and rotation of the current file (reset when the file changes, like XT's
/// rotation).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewState {
    /// Relative to [`base_size`].
    pub zoom: f32,
    /// Centre of the file relative to the centre of the stage, in logical pixels.
    pub offset: (f32, f32),
    /// Quarter turns clockwise (0..=3).
    pub rotation: u8,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            offset: (0.0, 0.0),
            rotation: 0,
        }
    }
}

/// Keeps a `drawn` sized file inside a `stage` sized box: centred on an axis where it fits,
/// otherwise never leaving a gap at either edge.
pub fn clamp_offset(offset: (f32, f32), drawn: (f32, f32), stage: (f32, f32)) -> (f32, f32) {
    let axis = |o: f32, d: f32, s: f32| {
        let room = ((d - s) / 2.0).max(0.0);
        o.clamp(-room, room)
    };
    (
        axis(offset.0, drawn.0, stage.0),
        axis(offset.1, drawn.1, stage.1),
    )
}

impl ViewState {
    pub fn drawn(&self, base: (f32, f32)) -> (f32, f32) {
        (base.0 * self.zoom, base.1 * self.zoom)
    }

    /// Whether the drawn file is larger than the stage (it can be panned).
    pub fn overflows(&self, base: (f32, f32), stage: (f32, f32)) -> (bool, bool) {
        let d = self.drawn(base);
        (d.0 > stage.0 + 0.5, d.1 > stage.1 + 0.5)
    }

    /// Zooms by `factor` keeping the point under `anchor` (relative to the stage centre; the
    /// centre when `None`) where it is.
    pub fn zoom_by(
        &mut self,
        factor: f32,
        anchor: Option<(f32, f32)>,
        base: (f32, f32),
        stage: (f32, f32),
    ) {
        let old = self.zoom;
        let new = (old * factor).clamp(MIN_ZOOM, MAX_ZOOM);
        if (new - old).abs() < f32::EPSILON {
            return;
        }
        let (ax, ay) = anchor.unwrap_or((0.0, 0.0));
        let k = new / old;
        self.offset = (ax - (ax - self.offset.0) * k, ay - (ay - self.offset.1) * k);
        self.zoom = new;
        self.offset = clamp_offset(self.offset, self.drawn(base), stage);
    }

    /// Back to the fitted size, centred.
    pub fn reset_zoom(&mut self) {
        self.zoom = 1.0;
        self.offset = (0.0, 0.0);
    }

    /// Moves the file by `(dx, dy)`, kept inside the stage.
    pub fn pan_by(&mut self, delta: (f32, f32), base: (f32, f32), stage: (f32, f32)) {
        self.offset = clamp_offset(
            (self.offset.0 + delta.0, self.offset.1 + delta.1),
            self.drawn(base),
            stage,
        );
    }

    /// `rotate(quarterTurns)`: also re-centres (the fitted size changes).
    pub fn rotate(&mut self, quarter_turns: i8) {
        self.rotation = (i16::from(self.rotation) + i16::from(quarter_turns)).rem_euclid(4) as u8;
        self.reset_zoom();
    }

    /// Top-left of the drawn file inside a stage whose top-left is `origin`.
    pub fn image_origin(
        &self,
        origin: (f32, f32),
        stage: (f32, f32),
        base: (f32, f32),
    ) -> (f32, f32) {
        let d = self.drawn(base);
        (
            origin.0 + (stage.0 - d.0) / 2.0 + self.offset.0,
            origin.1 + (stage.1 - d.1) / 2.0 + self.offset.1,
        )
    }
}

/// What a wheel event over the stage does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum WheelAction {
    /// Ctrl+wheel: zoom by this factor at the pointer.
    Zoom(f32),
    /// The file is larger than the stage on that axis: pan it.
    Pan(f32, f32),
    /// Next (+1) / previous (-1) file.
    Step(isize),
    None,
}

/// Wheel pixels that make one step to the next / previous file.
pub const WHEEL_STEP_PX: f32 = 40.0;
/// A pause this long between wheel events starts a new gesture.
pub const WHEEL_GESTURE_GAP: Duration = Duration::from_millis(300);

/// Turns wheel events into zoom, pan or steps. GPUI deltas are positive towards the top of the
/// page, so a wheel "down" (negative) goes to the next file.
#[derive(Debug, Clone, Default)]
pub struct WheelStepper {
    accum: f32,
    last: Option<Instant>,
}

impl WheelStepper {
    pub fn on_wheel(
        &mut self,
        delta: (f32, f32),
        ctrl: bool,
        shift: bool,
        overflow: (bool, bool),
        now: Instant,
    ) -> WheelAction {
        if ctrl {
            self.accum = 0.0;
            return match delta.1 {
                d if d > 0.0 => WheelAction::Zoom(ZOOM_STEP),
                d if d < 0.0 => WheelAction::Zoom(1.0 / ZOOM_STEP),
                _ => WheelAction::None,
            };
        }
        // Shift+wheel scrolls sideways, as in a browser.
        let (dx, dy) = if shift && delta.0 == 0.0 {
            (delta.1, 0.0)
        } else {
            delta
        };
        if (overflow.1 && dy != 0.0) || (overflow.0 && dx != 0.0) {
            self.accum = 0.0;
            return WheelAction::Pan(
                if overflow.0 { dx } else { 0.0 },
                if overflow.1 { dy } else { 0.0 },
            );
        }
        let d = if dy != 0.0 { dy } else { dx };
        if d == 0.0 {
            return WheelAction::None;
        }
        if self
            .last
            .is_none_or(|t| now.saturating_duration_since(t) > WHEEL_GESTURE_GAP)
            || self.accum.signum() != d.signum()
        {
            self.accum = 0.0;
        }
        self.last = Some(now);
        self.accum += d;
        if self.accum.abs() >= WHEEL_STEP_PX {
            let step = if self.accum < 0.0 { 1 } else { -1 };
            self.accum = 0.0;
            WheelAction::Step(step)
        } else {
            WheelAction::None
        }
    }
}

/// Where a click on the stage (outside the file) lands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageClick {
    Prev,
    Next,
    /// The middle of the backdrop closes the gallery (`e.target === stageEl`).
    Close,
}

/// The left and right quarter of the stage go back / forward.
pub fn stage_click(x: f32, left: f32, width: f32) -> StageClick {
    if width <= 0.0 {
        return StageClick::Close;
    }
    let f = (x - left) / width;
    if f < 0.25 {
        StageClick::Prev
    } else if f > 0.75 {
        StageClick::Next
    } else {
        StageClick::Close
    }
}

/// Pointer travel below which a press and release on the stage count as a click, not a drag.
pub const CLICK_SLOP_PX: f32 = 4.0;

/// The first strip slot shown so the current file sits in the middle of `slots` slots.
pub fn strip_start(index: usize, len: usize, slots: usize) -> usize {
    if len <= slots {
        return 0;
    }
    index.saturating_sub(slots / 2).min(len - slots)
}

// -------------------------------------------------------------------- keys --

/// What the gallery does for a key or a button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GalleryCmd {
    Next,
    Prev,
    First,
    Last,
    /// XT "Advance Gallery": play a paused video, else the next file.
    Advance,
    TogglePause,
    Slideshow,
    /// Quarter turns (+1 clockwise).
    Rotate(i8),
    Download,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    Fullscreen,
    ToggleThumbnails,
    JumpToPost,
    OpenOriginal,
    Close,
}

/// XT keybind actions that run while the gallery is open (`app_hotkeys.ts`).
pub fn xt_gallery_command(id: &str) -> Option<GalleryCmd> {
    Some(match id {
        "Next Gallery Image" => GalleryCmd::Next,
        "Previous Gallery Image" => GalleryCmd::Prev,
        "Advance Gallery" => GalleryCmd::Advance,
        "Pause" => GalleryCmd::TogglePause,
        "Slideshow" => GalleryCmd::Slideshow,
        "Rotate image clockwise" => GalleryCmd::Rotate(1),
        "Rotate image anticlockwise" => GalleryCmd::Rotate(-1),
        "Download Gallery Image" => GalleryCmd::Download,
        // "Open Gallery" closes an open gallery; "Close" (Esc) too.
        "Open Gallery" | "Close" => GalleryCmd::Close,
        _ => return None,
    })
}

/// Gallery keys that are not XT keybinds (`handleKeyDown`: Home / End) plus the lightbox
/// keys of the runbook: `A` / `D`, `+` / `-` / `0` zoom, `R` rotate, `F` fullscreen, `Space`
/// slideshow, `T` thumbnails. Only consulted when no keybind took the key.
pub fn extra_key(key: &str, mods: Mods) -> Option<GalleryCmd> {
    if mods.ctrl || mods.alt || mods.meta {
        return match key {
            "=" | "+" if mods.ctrl => Some(GalleryCmd::ZoomIn),
            "-" if mods.ctrl => Some(GalleryCmd::ZoomOut),
            "0" if mods.ctrl => Some(GalleryCmd::ZoomReset),
            _ => None,
        };
    }
    Some(match key {
        "home" => GalleryCmd::First,
        "end" => GalleryCmd::Last,
        "a" | "pageup" | "up" => GalleryCmd::Prev,
        "d" | "pagedown" | "down" => GalleryCmd::Next,
        "+" | "=" => GalleryCmd::ZoomIn,
        "-" => GalleryCmd::ZoomOut,
        "0" => GalleryCmd::ZoomReset,
        "r" if mods.shift => GalleryCmd::Rotate(-1),
        "r" => GalleryCmd::Rotate(1),
        "R" => GalleryCmd::Rotate(-1),
        "f" => GalleryCmd::Fullscreen,
        "space" => GalleryCmd::Slideshow,
        "t" => GalleryCmd::ToggleThumbnails,
        "escape" => GalleryCmd::Close,
        _ => return None,
    })
}

// ------------------------------------------------------------- slideshow --

/// XT Slide Delay (at least half a second).
pub fn slide_delay(s: &AppSettings) -> Duration {
    Duration::from_millis(u64::from(s.gallery_slide_delay_ms.max(500)))
}

/// A video that was loaded has reached its end (mpv `keep-open=no`: the file is unloaded).
pub fn video_ended(state: &PlaybackState) -> bool {
    !state.loaded && state.loads > 0
}

/// Whether the slideshow moves on now: images after the delay, videos once they end.
pub fn slide_due(
    is_video: bool,
    video: Option<&PlaybackState>,
    shown_for: Duration,
    delay: Duration,
) -> bool {
    if is_video {
        video.is_some_and(video_ended)
    } else {
        shown_for >= delay
    }
}

// --------------------------------------------------------------- handoff --

/// Position to continue a video at when it moves between the thread view and the gallery
/// (`None`: start from the beginning, as XT Restart when Opened asks, or nothing to keep).
pub fn handoff_seek(position: Option<f64>, restart_when_opened: bool) -> Option<f64> {
    if restart_when_opened {
        return None;
    }
    position.filter(|p| p.is_finite() && *p >= 0.5)
}

/// Render key of a file in the gallery's own media host (distinct from the thread's keys,
/// so their frame textures never mix in the shared video frame store).
pub const GALLERY_KEY_BIT: u64 = 1 << 62;

pub fn gallery_key(post_no: u64) -> u64 {
    GALLERY_KEY_BIT | post_no
}

/// Rotates a packed 4-bytes-per-pixel (RGBA/BGRA) buffer by `rotation % 4` quarter turns
/// clockwise. Returns `(new_width, new_height, bytes)`, or `None` if `src.len() != w * h * 4`.
pub fn rotate_bgra_bytes(src: &[u8], w: u32, h: u32, rotation: u8) -> Option<(u32, u32, Vec<u8>)> {
    let wu = w as usize;
    let hu = h as usize;
    let expected = wu.checked_mul(hu)?.checked_mul(4)?;
    if src.len() != expected {
        return None;
    }
    let rot = rotation % 4;
    if rot == 0 || wu == 0 || hu == 0 {
        return Some((w, h, src.to_vec()));
    }
    let (nw, nh) = if rot % 2 == 1 { (h, w) } else { (w, h) };
    let nwu = nw as usize;
    let mut dst = vec![0u8; expected];
    for y in 0..hu {
        for x in 0..wu {
            let (dx, dy) = match rot {
                1 => (hu - 1 - y, x),
                2 => (wu - 1 - x, hu - 1 - y),
                3 => (y, wu - 1 - x),
                _ => unreachable!(),
            };
            let s = (y * wu + x) * 4;
            let d = (dy * nwu + dx) * 4;
            dst[d..d + 4].copy_from_slice(&src[s..s + 4]);
        }
    }
    Some((nw, nh, dst))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(no: u64, ext: Option<&str>) -> Post {
        Post {
            no,
            tim: ext.map(|_| 1_000 + no),
            ext: ext.map(str::to_owned),
            filename: Some(format!("f&amp;{no}")),
            fsize: Some(1536),
            w: Some(800),
            h: Some(600),
            md5: Some("AAAA".into()),
            ..Default::default()
        }
    }

    fn items(spec: &[(u64, &str)]) -> Vec<GalleryItem> {
        let posts: Vec<Post> = spec.iter().map(|(n, e)| post(*n, Some(e))).collect();
        items_from_posts(&posts)
    }

    #[test]
    fn items_follow_xt_media_items() {
        let mut deleted = post(4, Some(".png"));
        deleted.filedeleted = Some(1);
        let posts = vec![
            post(1, Some(".jpg")),
            post(2, None),
            post(3, Some(".webm")),
            deleted,
        ];
        let it = items_from_posts(&posts);
        assert_eq!(it.len(), 2);
        assert_eq!(it[0].display_name(), "f&1.jpg");
        assert_eq!(it[1].kind, MediaKind::Video);
        assert_eq!(it[0].info_line(), "800\u{D7}600 \u{B7} 2 KB \u{B7} No.1");
        let mut nameless = post(9, Some(".gif"));
        nameless.filename = None;
        assert_eq!(GalleryItem::from_post(&nameless).unwrap().name, "1009");
    }

    #[test]
    fn open_starts_at_the_file_and_skips_pdfs() {
        let all = items(&[(1, ".jpg"), (2, ".pdf"), (3, ".png"), (5, ".webm")]);
        let m = GalleryModel::open(all.clone(), Some(3), false).unwrap();
        assert_eq!((m.index(), m.len()), (1, 3));
        assert_eq!(m.counter(), "2 / 3");
        // a PDF start goes to the next shown file
        let m = GalleryModel::open(all.clone(), Some(2), false).unwrap();
        assert_eq!(m.current().unwrap().post_no, 3);
        // PDF in Gallery on
        let m = GalleryModel::open(all.clone(), Some(2), true).unwrap();
        assert_eq!(m.current().unwrap().post_no, 2);
        // no start / unknown start: the first file
        assert_eq!(
            GalleryModel::open(all.clone(), None, false)
                .unwrap()
                .index(),
            0
        );
        assert_eq!(GalleryModel::open(all, Some(99), false).unwrap().index(), 0);
        assert!(GalleryModel::open(items(&[(1, ".pdf")]), None, false).is_none());
        assert!(GalleryModel::open(Vec::new(), None, true).is_none());
    }

    #[test]
    fn next_prev_wrap_and_jumps() {
        let mut m =
            GalleryModel::open(items(&[(1, ".jpg"), (2, ".png"), (3, ".gif")]), None, false)
                .unwrap();
        assert!(m.step(-1));
        assert_eq!(m.index(), 2, "previous of the first wraps to the last");
        assert!(m.step(1));
        assert_eq!(m.index(), 0, "next of the last wraps to the first");
        assert!(m.step(4));
        assert_eq!(m.index(), 1);
        assert!(m.last() && m.index() == 2);
        assert!(!m.last());
        assert!(m.first() && m.index() == 0);
        assert!(!m.go(7));
        let mut one = GalleryModel::open(items(&[(1, ".jpg")]), None, false).unwrap();
        assert!(!one.step(1));
    }

    #[test]
    fn sync_follows_appended_files() {
        let mut m = GalleryModel::open(items(&[(1, ".jpg"), (2, ".png")]), Some(2), false).unwrap();
        assert_eq!(
            m.sync(items(&[(1, ".jpg"), (2, ".png")]), false),
            SyncOutcome::Unchanged
        );
        // the updater appended two files: same current file, more to step to
        assert_eq!(
            m.sync(
                items(&[
                    (1, ".jpg"),
                    (2, ".png"),
                    (7, ".webm"),
                    (8, ".pdf"),
                    (9, ".gif")
                ]),
                false
            ),
            SyncOutcome::Appended(2)
        );
        assert_eq!((m.index(), m.len()), (1, 4));
        assert!(m.step(1));
        assert_eq!(m.current().unwrap().post_no, 7);
        // the current file was deleted: the next file after it
        assert_eq!(
            m.sync(items(&[(1, ".jpg"), (2, ".png"), (9, ".gif")]), false),
            SyncOutcome::Changed
        );
        assert_eq!(m.current().unwrap().post_no, 9);
        // the last file deleted while shown: the new last
        assert_eq!(
            m.sync(items(&[(1, ".jpg"), (2, ".png")]), false),
            SyncOutcome::Changed
        );
        assert_eq!(m.current().unwrap().post_no, 2);
        assert_eq!(m.sync(Vec::new(), false), SyncOutcome::Empty);
        assert!(m.is_empty());
    }

    #[test]
    fn prefetch_window_wraps_and_skips_current() {
        assert_eq!(prefetch_window(0, 10, 2, 1), vec![1, 9, 2]);
        assert_eq!(prefetch_window(9, 10, 2, 1), vec![0, 8, 1]);
        assert_eq!(prefetch_window(1, 3, 2, 1), vec![2, 0]);
        assert_eq!(prefetch_window(0, 2, 2, 1), vec![1]);
        assert!(prefetch_window(0, 1, 2, 1).is_empty());
        assert!(prefetch_window(5, 3, 2, 1).is_empty());
        assert_eq!(prefetch_window(4, 10, 1, 3), vec![5, 3, 2, 1]);
    }

    #[test]
    fn fit_follows_xt_gallery_options() {
        let frame = (1000.0, 600.0);
        let both = Fit {
            width: true,
            height: true,
            stretch: false,
        };
        // large: contained
        assert_eq!(base_size((2000.0, 1000.0), frame, both, 0), (1000.0, 500.0));
        assert_eq!(base_size((1000.0, 2000.0), frame, both, 0), (300.0, 600.0));
        // small: never upscaled
        assert_eq!(base_size((200.0, 100.0), frame, both, 0), (200.0, 100.0));
        // Stretch to Fit grows small files
        let stretch = Fit {
            stretch: true,
            ..both
        };
        assert_eq!(
            base_size((200.0, 100.0), frame, stretch, 0),
            (1000.0, 500.0)
        );
        // fit width only: tall files overflow vertically (panned)
        let w_only = Fit {
            height: false,
            ..both
        };
        assert_eq!(
            base_size((1000.0, 2000.0), frame, w_only, 0),
            (1000.0, 2000.0)
        );
        assert_eq!(
            base_size((2000.0, 4000.0), frame, w_only, 0),
            (1000.0, 2000.0)
        );
        // no fit: native size
        let none = Fit {
            width: false,
            height: false,
            stretch: false,
        };
        assert_eq!(
            base_size((3000.0, 2000.0), frame, none, 0),
            (3000.0, 2000.0)
        );
        // a quarter turn swaps the sides before fitting
        assert_eq!(base_size((2000.0, 1000.0), frame, both, 1), (300.0, 600.0));
        assert_eq!(base_size((0.0, 5.0), frame, both, 0), (1.0, 1.0));
        assert_eq!(stage_frame((1280.0, 800.0), true), (1168.0, 668.0));
        assert_eq!(stage_frame((1280.0, 800.0), false), (1168.0, 738.0));
    }

    #[test]
    fn zoom_and_pan_math() {
        let base = (400.0, 300.0);
        let stage = (800.0, 600.0);
        let mut v = ViewState::default();
        assert_eq!(v.overflows(base, stage), (false, false));
        // fits: pan does nothing
        v.pan_by((50.0, 50.0), base, stage);
        assert_eq!(v.offset, (0.0, 0.0));
        // zoom ×4 at the centre: 1600×1200, still centred
        v.zoom_by(4.0, None, base, stage);
        assert_eq!(v.zoom, 4.0);
        assert_eq!(v.offset, (0.0, 0.0));
        assert_eq!(v.overflows(base, stage), (true, true));
        // pan is clamped to the edges: (1600-800)/2 = 400, (1200-600)/2 = 300
        v.pan_by((1000.0, -1000.0), base, stage);
        assert_eq!(v.offset, (400.0, -300.0));
        // zooming at a point keeps that point still
        let mut z = ViewState::default();
        z.zoom_by(2.0, Some((100.0, 50.0)), stage, stage);
        // the point 100 px right of centre was 100 px right of the image centre; now 200
        assert_eq!(z.offset, (-100.0, -50.0));
        // zooming out re-centres when it fits again
        z.zoom_by(0.5, Some((100.0, 50.0)), stage, stage);
        assert_eq!(z.offset, (0.0, 0.0));
        // limits
        let mut l = ViewState::default();
        for _ in 0..40 {
            l.zoom_by(ZOOM_STEP, None, base, stage);
        }
        assert_eq!(l.zoom, MAX_ZOOM);
        for _ in 0..40 {
            l.zoom_by(1.0 / ZOOM_STEP, None, base, stage);
        }
        assert_eq!(l.zoom, MIN_ZOOM);
        // rotation wraps and re-centres
        l.rotate(-1);
        assert_eq!((l.rotation, l.zoom), (3, 1.0));
        l.rotate(1);
        l.rotate(1);
        assert_eq!(l.rotation, 1);
        assert_eq!(rotated_dims((4.0, 3.0), 1), (3.0, 4.0));
        assert_eq!(rotated_dims((4.0, 3.0), 2), (4.0, 3.0));
        // drawn position
        let v = ViewState::default();
        assert_eq!(v.image_origin((10.0, 20.0), stage, base), (210.0, 170.0));
        assert_eq!(clamp_offset((5.0, 5.0), (100.0, 900.0), stage), (0.0, 5.0));
    }

    #[test]
    fn wheel_steps_pans_and_zooms() {
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let mut w = WheelStepper::default();
        // one notch down (48 px): next file
        assert_eq!(
            w.on_wheel((0.0, -48.0), false, false, (false, false), ms(0)),
            WheelAction::Step(1)
        );
        assert_eq!(
            w.on_wheel((0.0, 48.0), false, false, (false, false), ms(50)),
            WheelAction::Step(-1)
        );
        // touchpad: small deltas add up
        assert_eq!(
            w.on_wheel((0.0, -15.0), false, false, (false, false), ms(100)),
            WheelAction::None
        );
        assert_eq!(
            w.on_wheel((0.0, -15.0), false, false, (false, false), ms(110)),
            WheelAction::None
        );
        assert_eq!(
            w.on_wheel((0.0, -15.0), false, false, (false, false), ms(120)),
            WheelAction::Step(1)
        );
        // a pause starts over
        w.on_wheel((0.0, -30.0), false, false, (false, false), ms(200));
        assert_eq!(
            w.on_wheel((0.0, -30.0), false, false, (false, false), ms(900)),
            WheelAction::None
        );
        // Ctrl zooms
        assert_eq!(
            w.on_wheel((0.0, 3.0), true, false, (false, false), ms(1000)),
            WheelAction::Zoom(ZOOM_STEP)
        );
        assert_eq!(
            w.on_wheel((0.0, -3.0), true, false, (true, true), ms(1001)),
            WheelAction::Zoom(1.0 / ZOOM_STEP)
        );
        // a tall file pans vertically; Shift pans sideways when wide
        assert_eq!(
            w.on_wheel((0.0, -48.0), false, false, (false, true), ms(1100)),
            WheelAction::Pan(0.0, -48.0)
        );
        assert_eq!(
            w.on_wheel((0.0, -48.0), false, true, (true, false), ms(1200)),
            WheelAction::Pan(-48.0, 0.0)
        );
    }

    #[test]
    fn stage_clicks_and_strip() {
        assert_eq!(stage_click(110.0, 100.0, 1000.0), StageClick::Prev);
        assert_eq!(stage_click(600.0, 100.0, 1000.0), StageClick::Close);
        assert_eq!(stage_click(1090.0, 100.0, 1000.0), StageClick::Next);
        assert_eq!(stage_click(5.0, 0.0, 0.0), StageClick::Close);
        assert_eq!(strip_start(0, 100, 10), 0);
        assert_eq!(strip_start(50, 100, 10), 45);
        assert_eq!(strip_start(99, 100, 10), 90);
        assert_eq!(strip_start(3, 5, 10), 0);
    }

    #[test]
    fn keys_map_to_gallery_commands() {
        use crate::shortcuts::{Command, KeyContext, ShortcutDispatcher};
        let d = ShortcutDispatcher::new(&std::collections::BTreeMap::new());
        let gal = KeyContext {
            gallery_open: true,
            view: Some(app_core::hotkeys::HotkeyContext::Thread),
            ..KeyContext::default()
        };
        let none = Mods::default();
        let shift = Mods {
            shift: true,
            ..none
        };
        let ctrl = Mods { ctrl: true, ..none };
        let run = |key: &str, mods: Mods| match d.dispatch(key, mods, gal) {
            Some(Command::Xt(id)) => xt_gallery_command(id),
            _ => extra_key(key, mods),
        };
        assert_eq!(run("right", none), Some(GalleryCmd::Next));
        assert_eq!(run("left", none), Some(GalleryCmd::Prev));
        assert_eq!(run("enter", none), Some(GalleryCmd::Advance));
        assert_eq!(run("p", none), Some(GalleryCmd::TogglePause));
        assert_eq!(run("right", ctrl), Some(GalleryCmd::Slideshow));
        assert_eq!(run("right", shift), Some(GalleryCmd::Rotate(1)));
        assert_eq!(run("left", shift), Some(GalleryCmd::Rotate(-1)));
        assert_eq!(run("j", shift), Some(GalleryCmd::Download));
        assert_eq!(run("escape", none), Some(GalleryCmd::Close));
        assert_eq!(run("g", none), Some(GalleryCmd::Close));
        // not keybinds: the lightbox keys
        assert_eq!(run("home", none), Some(GalleryCmd::First));
        assert_eq!(run("end", none), Some(GalleryCmd::Last));
        assert_eq!(run("d", none), Some(GalleryCmd::Next));
        assert_eq!(run("a", none), Some(GalleryCmd::Prev));
        assert_eq!(run("+", none), Some(GalleryCmd::ZoomIn));
        assert_eq!(run("=", ctrl), Some(GalleryCmd::ZoomIn));
        assert_eq!(run("-", none), Some(GalleryCmd::ZoomOut));
        assert_eq!(run("0", none), Some(GalleryCmd::ZoomReset));
        assert_eq!(run("r", none), Some(GalleryCmd::Rotate(1)));
        assert_eq!(run("f", none), Some(GalleryCmd::Fullscreen));
        assert_eq!(run("space", none), Some(GalleryCmd::Slideshow));
        // thread keybinds stay off while the gallery has the keyboard (f = Fappe Tyme)
        assert_eq!(d.dispatch("f", none, gal), None);
        assert_eq!(d.dispatch("j", none, gal), None);
        assert_eq!(run("x", none), None);
        assert_eq!(extra_key("d", ctrl), None);
        // in the thread view, g opens the gallery
        let thread = KeyContext {
            gallery_open: false,
            ..gal
        };
        assert_eq!(
            d.dispatch("g", none, thread),
            Some(Command::Xt("Open Gallery"))
        );
    }

    #[test]
    fn slideshow_and_handoff_rules() {
        let mut s = AppSettings::default();
        assert_eq!(slide_delay(&s), Duration::from_millis(6000));
        s.gallery_slide_delay_ms = 10;
        assert_eq!(slide_delay(&s), Duration::from_millis(500));
        let d = Duration::from_secs(1);
        assert!(slide_due(false, None, Duration::from_millis(1000), d));
        assert!(!slide_due(false, None, Duration::from_millis(999), d));
        let playing = PlaybackState {
            loaded: true,
            loads: 1,
            ..Default::default()
        };
        let ended = PlaybackState {
            loaded: false,
            loads: 1,
            ..Default::default()
        };
        let starting = PlaybackState::default();
        assert!(!slide_due(true, Some(&playing), Duration::from_secs(60), d));
        assert!(slide_due(true, Some(&ended), Duration::ZERO, d));
        assert!(!slide_due(
            true,
            Some(&starting),
            Duration::from_secs(60),
            d
        ));
        assert!(!slide_due(true, None, Duration::from_secs(60), d));

        assert_eq!(handoff_seek(Some(12.5), false), Some(12.5));
        assert_eq!(handoff_seek(Some(12.5), true), None, "Restart when Opened");
        assert_eq!(handoff_seek(Some(0.1), false), None, "barely started");
        assert_eq!(handoff_seek(Some(f64::NAN), false), None);
        assert_eq!(handoff_seek(None, false), None);
        assert_ne!(gallery_key(5), 5);
        assert_eq!(gallery_key(5) & !GALLERY_KEY_BIT, 5);
        assert_eq!(gallery_key(5) & crate::quote_model::INLINE_KEY_BIT, 0);
    }

    #[test]
    fn rotate_bgra_bytes_turns() {
        // 2x3 image: pixels 1..=6 in R channel
        let px = |v: u8| [v, 0, 0, 255];
        let src: Vec<u8> = [1, 2, 3, 4, 5, 6].into_iter().flat_map(px).collect();
        let (w0, h0, b0) = rotate_bgra_bytes(&src, 2, 3, 0).unwrap();
        assert_eq!((w0, h0), (2, 3));
        assert_eq!(b0, src);

        // 90 deg CW: 3x2, top row is [5, 3, 1], bottom row is [6, 4, 2]
        let (w1, h1, b1) = rotate_bgra_bytes(&src, 2, 3, 1).unwrap();
        assert_eq!((w1, h1), (3, 2));
        let r1: Vec<u8> = b1.as_chunks::<4>().0.iter().map(|c| c[0]).collect();
        assert_eq!(r1, vec![5, 3, 1, 6, 4, 2]);

        // 180 deg: 2x3, reversed
        let (w2, h2, b2) = rotate_bgra_bytes(&src, 2, 3, 2).unwrap();
        assert_eq!((w2, h2), (2, 3));
        let r2: Vec<u8> = b2.as_chunks::<4>().0.iter().map(|c| c[0]).collect();
        assert_eq!(r2, vec![6, 5, 4, 3, 2, 1]);

        // 270 deg CW: 3x2, top row is [2, 4, 6], bottom row is [1, 3, 5]
        let (w3, h3, b3) = rotate_bgra_bytes(&src, 2, 3, 3).unwrap();
        assert_eq!((w3, h3), (3, 2));
        let r3: Vec<u8> = b3.as_chunks::<4>().0.iter().map(|c| c[0]).collect();
        assert_eq!(r3, vec![2, 4, 6, 1, 3, 5]);

        // Invalid length returns None
        assert!(rotate_bgra_bytes(&src[..4], 2, 3, 1).is_none());
    }
}
