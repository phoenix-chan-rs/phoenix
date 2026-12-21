//! Fullscreen Gallery Lightbox (Step 5.1, `src/gallery.ts`).
//!
//! Renders full-resolution images, animated GIFs, and hardware-decoded videos (with playback
//! controls, seek bar, volume, and handoff from `ThreadView`) over the active window.
//! Pure rules live in [`crate::gallery_model`].

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Instant;

use app_core::sauce::{SauceAnchor, SauceFile, parse_sauces, sauce_links_for};
use gpui::{
    AnyElement, App, Context, Corners, EventEmitter, FontWeight, InteractiveElement, IntoElement,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point,
    Render, RenderImage, ScrollEvent, StatefulInteractiveElement, Styled, Task, Window, canvas,
    div, img, px,
};
use media_engine::MediaError;
use storage::AppSettings;

use crate::catalog_view::SharedState;
use crate::comment_render::Repaint;
use crate::full_media::{FullStatus, full_key, load_full};
use crate::gallery_model::{
    CLICK_SLOP_PX, Fit, GALLERY_MAX_PLAYERS, GalleryCmd, GalleryItem, GalleryModel, PREFETCH_AHEAD,
    PREFETCH_BEHIND, STRIP_HEIGHT_PX, STRIP_SLOT_PX, StageClick, SyncOutcome, TOPBAR_HEIGHT_PX,
    ViewState, WHEEL_STEP_PX, WheelAction, WheelStepper, ZOOM_STEP, base_size, gallery_key,
    handoff_seek, prefetch_window, rotate_bgra_bytes, slide_delay, slide_due, stage_click,
    stage_frame, strip_start,
};
use crate::media_model::{VideoMode, decode_bounds};
use crate::media_view::{
    MediaCtx, MediaFile, MediaHost, frame_bounds, paint_marker, render_controls, render_sound_bar,
    sync_players,
};
use crate::theme::{CssColor, ThemePalette};
use crate::thread_model::media_url;
use crate::thumbs::{self, ThumbStatus};
use crate::widgets::tooltip;

fn rgb(c: CssColor) -> gpui::Rgba {
    c.to_gpui()
}

/// Events emitted by [`GalleryView`] to [`crate::shell::PhoenixShell`].
#[derive(Debug, Clone)]
pub enum GalleryEvent {
    Close,
    JumpToPost(u64),
    ScrollToPost(u64),
    OpenUrl(String),
    Toast(String, bool),
    SetFit(Fit),
    SetHideThumbnails(bool),
}

struct RotatedCache {
    image_id: gpui::ImageId,
    rotation: u8,
    rotated: Arc<RenderImage>,
}

use std::sync::Arc;

fn rotate_render_image(src: &Arc<RenderImage>, rotation: u8) -> Arc<RenderImage> {
    let rot = rotation % 4;
    if rot == 0 {
        return Arc::clone(src);
    }
    let count = src.frame_count();
    let mut frames = Vec::with_capacity(count);
    for i in 0..count {
        let sz = src.size(i);
        let (w, h) = (sz.width.0.max(0) as u32, sz.height.0.max(0) as u32);
        if let Some(bytes) = src.as_bytes(i)
            && let Some((nw, nh, rotated)) = rotate_bgra_bytes(bytes, w, h, rot)
            && let Some(buf) = image::RgbaImage::from_raw(nw, nh, rotated)
        {
            frames.push(image::Frame::from_parts(buf, 0, 0, src.delay(i)));
        }
    }
    if frames.is_empty() {
        Arc::clone(src)
    } else {
        Arc::new(RenderImage::new(frames))
    }
}

/// Fullscreen gallery lightbox view.
pub struct GalleryView {
    board: String,
    model: GalleryModel,
    shared: SharedState,
    settings: AppSettings,
    palette: &'static ThemePalette,
    worksafe: Option<bool>,
    view: ViewState,
    wheel: WheelStepper,
    media: Rc<RefCell<MediaHost>>,
    slideshow: bool,
    slideshow_started: Instant,
    slideshow_task: Option<Task<()>>,
    show_strip: bool,
    pending_handoff: HashMap<u64, f64>,
    handoff_applied: HashSet<u64>,
    drag_start: Option<Point<Pixels>>,
    drag_last: Option<Point<Pixels>>,
    drag_moved: bool,
    rotated_cache: Option<RotatedCache>,
    last_stage_size: (f32, f32),
    last_stage_origin: (f32, f32),
    last_scale: f32,
    frame: u64,
    fullscreen_applied: bool,
}

impl EventEmitter<GalleryEvent> for GalleryView {}

impl GalleryView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        board: String,
        model: GalleryModel,
        shared: SharedState,
        settings: AppSettings,
        palette: &'static ThemePalette,
        worksafe: Option<bool>,
        handoff_positions: HashMap<u64, f64>,
        cx: &mut Context<Self>,
    ) -> Self {
        let media = Rc::new(RefCell::new(MediaHost::with_max_players(
            cx,
            GALLERY_MAX_PLAYERS,
        )));
        let show_strip = !settings.gallery_hide_thumbnails;
        let mut view = Self {
            board,
            model,
            shared,
            settings,
            palette,
            worksafe,
            view: ViewState::default(),
            wheel: WheelStepper::default(),
            media,
            slideshow: false,
            slideshow_started: Instant::now(),
            slideshow_task: None,
            show_strip,
            pending_handoff: handoff_positions,
            handoff_applied: HashSet::new(),
            drag_start: None,
            drag_last: None,
            drag_moved: false,
            rotated_cache: None,
            last_stage_size: (1168.0, 668.0),
            last_stage_origin: (56.0, TOPBAR_HEIGHT_PX + 14.0),
            last_scale: 1.0,
            frame: 0,
            fullscreen_applied: false,
        };
        view.on_item_changed(cx);
        view
    }

    pub fn update_env(
        &mut self,
        settings: AppSettings,
        palette: &'static ThemePalette,
        worksafe: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        self.settings = settings;
        self.palette = palette;
        self.worksafe = worksafe;
        cx.notify();
    }

    /// Syncs items from an updated thread; returns `false` if no files remain (caller should close).
    pub fn sync_items(&mut self, all: Vec<GalleryItem>, cx: &mut Context<Self>) -> bool {
        let prev_post = self.model.current().map(|m| m.post_no);
        match self.model.sync(all, self.settings.gallery_pdf) {
            SyncOutcome::Empty => return false,
            SyncOutcome::Unchanged => return true,
            SyncOutcome::Appended(_) | SyncOutcome::Changed => {
                if self.model.current().map(|m| m.post_no) != prev_post {
                    self.on_item_changed(cx);
                } else {
                    self.prefetch_neighbours(cx);
                }
                cx.notify();
            }
        }
        true
    }

    /// Releases live players and video frame textures when closing.
    pub fn release(&mut self, cx: &mut App) {
        self.slideshow = false;
        self.slideshow_task = None;
        self.media.borrow_mut().clear(&self.shared, cx);
    }

    pub fn run_command(&mut self, cmd: GalleryCmd, window: &mut Window, cx: &mut Context<Self>) {
        if cmd == GalleryCmd::Fullscreen {
            window.toggle_fullscreen();
            return;
        }
        self.run_command_no_window(cmd, cx);
    }

    pub fn run_command_no_window(&mut self, cmd: GalleryCmd, cx: &mut Context<Self>) {
        match cmd {
            GalleryCmd::Next => self.step(1, cx),
            GalleryCmd::Prev => self.step(-1, cx),
            GalleryCmd::First => {
                if self.model.first() {
                    self.on_item_changed(cx);
                    cx.notify();
                }
            }
            GalleryCmd::Last => {
                if self.model.last() {
                    self.on_item_changed(cx);
                    cx.notify();
                }
            }
            GalleryCmd::Advance => {
                if let Some(item) = self.model.current()
                    && item.kind.is_video()
                {
                    let key = gallery_key(item.post_no);
                    if let Some(st) = self.media.borrow().video_state(key)
                        && st.paused
                        && st.loaded
                    {
                        self.media.borrow().set_video_paused(key, false);
                        cx.notify();
                        return;
                    }
                }
                self.step(1, cx);
            }
            GalleryCmd::TogglePause => {
                if let Some(item) = self.model.current()
                    && item.kind.is_video()
                {
                    let key = gallery_key(item.post_no);
                    self.media.borrow().toggle_video_pause(key);
                    cx.notify();
                }
            }
            GalleryCmd::Slideshow => self.toggle_slideshow(cx),
            GalleryCmd::Rotate(turns) => {
                self.view.rotate(turns);
                self.rotated_cache = None;
                cx.notify();
            }
            GalleryCmd::Download => self.download(cx),
            GalleryCmd::ZoomIn => self.zoom_by(ZOOM_STEP, None, cx),
            GalleryCmd::ZoomOut => self.zoom_by(1.0 / ZOOM_STEP, None, cx),
            GalleryCmd::ZoomReset => {
                self.view.reset_zoom();
                cx.notify();
            }
            GalleryCmd::Fullscreen => {}
            GalleryCmd::ToggleThumbnails => {
                self.show_strip = !self.show_strip;
                cx.emit(GalleryEvent::SetHideThumbnails(!self.show_strip));
                cx.notify();
            }
            GalleryCmd::JumpToPost => {
                if let Some(item) = self.model.current() {
                    let no = item.post_no;
                    cx.emit(GalleryEvent::JumpToPost(no));
                }
            }
            GalleryCmd::OpenOriginal => {
                if let Some(item) = self.model.current() {
                    let url = media_url(&self.board, item.tim, &item.ext);
                    cx.emit(GalleryEvent::OpenUrl(url));
                }
            }
            GalleryCmd::Close => {
                cx.emit(GalleryEvent::Close);
            }
        }
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.model.step(delta) {
            self.on_item_changed(cx);
            cx.notify();
        }
    }

    fn go(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.model.go(index) {
            self.on_item_changed(cx);
            cx.notify();
        }
    }

    fn current_base_size(&self, item: &GalleryItem) -> (f32, f32) {
        let fit = Fit::from_settings(&self.settings);
        base_size(
            item.native_f32(),
            self.last_stage_size,
            fit,
            self.view.rotation,
        )
    }

    fn zoom_by(&mut self, factor: f32, anchor: Option<(f32, f32)>, cx: &mut Context<Self>) {
        let Some(item) = self.model.current() else {
            return;
        };
        let base = self.current_base_size(item);
        self.view
            .zoom_by(factor, anchor, base, self.last_stage_size);
        cx.notify();
    }

    fn on_item_changed(&mut self, cx: &mut Context<Self>) {
        // Pause any previous video when stepping away.
        for item in self.model.items() {
            let k = gallery_key(item.post_no);
            if self
                .model
                .current()
                .is_none_or(|c| c.post_no != item.post_no)
            {
                self.media.borrow().set_video_paused(k, true);
            }
        }
        self.view = ViewState::default();
        self.rotated_cache = None;
        self.slideshow_started = Instant::now();
        if let Some(item) = self.model.current().cloned() {
            let key = gallery_key(item.post_no);
            self.media.borrow_mut().opened(key, &self.settings);
            if self.slideshow && item.kind.is_video() {
                let media = &self.media;
                media.borrow().set_video_looping(key, false);
                media.borrow().set_video_paused(key, false);
            }
            if self.settings.gallery_scroll_to_post {
                cx.emit(GalleryEvent::ScrollToPost(item.post_no));
            }
        }
        self.prefetch_neighbours(cx);
        if self.slideshow {
            self.schedule_slideshow(cx);
        }
    }

    fn toggle_slideshow(&mut self, cx: &mut Context<Self>) {
        self.slideshow = !self.slideshow;
        if self.slideshow {
            self.slideshow_started = Instant::now();
            if let Some(item) = self.model.current()
                && item.kind.is_video()
            {
                let key = gallery_key(item.post_no);
                self.media.borrow().set_video_looping(key, false);
                self.media.borrow().set_video_paused(key, false);
            }
            self.schedule_slideshow(cx);
        } else {
            self.slideshow_task = None;
            if let Some(item) = self.model.current()
                && item.kind.is_video()
            {
                let key = gallery_key(item.post_no);
                self.media
                    .borrow()
                    .set_video_looping(key, self.settings.video_loop);
            }
        }
        cx.notify();
    }

    fn schedule_slideshow(&mut self, cx: &mut Context<Self>) {
        if !self.slideshow {
            self.slideshow_task = None;
            return;
        }
        let Some(item) = self.model.current() else {
            return;
        };
        if item.kind.is_video() {
            // Videos advance on `video_ended(state)` checked in render/poll.
            let task = cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(120))
                        .await;
                    let keep = this
                        .update(cx, |g, cx| {
                            if !g.slideshow {
                                return false;
                            }
                            g.check_slideshow_due(cx);
                            true
                        })
                        .unwrap_or(false);
                    if !keep {
                        break;
                    }
                }
            });
            self.slideshow_task = Some(task);
        } else {
            let delay = slide_delay(&self.settings);
            let task = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(delay).await;
                let _ = this.update(cx, |g, cx| {
                    g.check_slideshow_due(cx);
                });
            });
            self.slideshow_task = Some(task);
        }
    }

    fn check_slideshow_due(&mut self, cx: &mut Context<Self>) {
        if !self.slideshow {
            return;
        }
        let Some(item) = self.model.current() else {
            return;
        };
        let is_video = item.kind.is_video();
        let st = if is_video {
            self.media.borrow().video_state(gallery_key(item.post_no))
        } else {
            None
        };
        let delay = slide_delay(&self.settings);
        if slide_due(
            is_video,
            st.as_ref(),
            self.slideshow_started.elapsed(),
            delay,
        ) {
            self.step(1, cx);
        }
    }

    fn prefetch_neighbours(&self, cx: &mut App) {
        let indices = prefetch_window(
            self.model.index(),
            self.model.len(),
            PREFETCH_AHEAD,
            PREFETCH_BEHIND,
        );
        let fit = Fit::from_settings(&self.settings);
        let scale = self.last_scale;
        let stage = self.last_stage_size;
        for idx in indices {
            let Some(item) = self.model.get(idx) else {
                continue;
            };
            if item.is_pdf() {
                continue;
            }
            if item.kind.is_video() {
                let (loader, runtime) = {
                    let s = self.shared.borrow();
                    (s.loader.clone(), s.runtime.clone())
                };
                if let (Some(loader), Some(runtime)) = (loader, runtime) {
                    let board = self.board.clone();
                    let server = format!("{}{}", item.tim, item.ext);
                    crate::runtime::spawn_on(&runtime, async move {
                        let cancel = tokio_util::sync::CancellationToken::new();
                        let _ = loader.ensure_cached_file(&board, &server, &cancel).await;
                    });
                }
                continue;
            }
            let display = base_size(item.native_f32(), stage, fit, 0);
            let bounds = decode_bounds((item.w, item.h), display, scale);
            let key = full_key(&self.board, item.tim, &item.ext, bounds);
            let job = {
                let mut s = self.shared.borrow_mut();
                if matches!(s.full.status(&key), FullStatus::Missing) {
                    s.full
                        .request(&key)
                        .and_then(|token| Some((token, s.loader.clone()?, s.runtime.clone()?)))
                } else {
                    None
                }
            };
            if let Some((token, loader, runtime)) = job {
                let shared = Rc::clone(&self.shared);
                let task =
                    crate::runtime::spawn_on(&runtime, load_full(loader, key.clone(), token));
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
                        for img in freed {
                            cx.drop_image(img, None);
                        }
                    });
                })
                .detach();
            }
        }
    }

    fn download(&mut self, cx: &mut Context<Self>) {
        let Some(item) = self.model.current().cloned() else {
            return;
        };
        let (loader, runtime) = {
            let s = self.shared.borrow();
            (s.loader.clone(), s.runtime.clone())
        };
        let (Some(loader), Some(runtime)) = (loader, runtime) else {
            cx.emit(GalleryEvent::Toast("Media loader not ready".into(), true));
            return;
        };
        let board = self.board.clone();
        let filename = item.display_name();
        let server_name = format!("{}{}", item.tim, item.ext);
        let task = crate::runtime::spawn_on(&runtime, async move {
            let cancel = tokio_util::sync::CancellationToken::new();
            let path = loader
                .ensure_cached_file(&board, &server_name, &cancel)
                .await
                .map_err(|e| e.to_string())?;
            tokio::task::spawn_blocking(move || std::fs::read(&path).map_err(|e| e.to_string()))
                .await
                .map_err(|e| e.to_string())?
        });
        cx.spawn(async move |this, cx| {
            let file = rfd::AsyncFileDialog::new()
                .set_file_name(&filename)
                .save_file()
                .await;
            let Some(handle) = file else {
                return;
            };
            match task.await {
                Ok(Ok(bytes)) => {
                    let msg = match handle.write(&bytes).await {
                        Ok(()) => (format!("Saved {filename}"), false),
                        Err(e) => (format!("Save failed: {e}"), true),
                    };
                    let _ = this.update(cx, |_, cx| {
                        cx.emit(GalleryEvent::Toast(msg.0, msg.1));
                    });
                }
                Ok(Err(e)) => {
                    let _ = this.update(cx, |_, cx| {
                        cx.emit(GalleryEvent::Toast(format!("Download failed: {e}"), true));
                    });
                }
                Err(e) => {
                    let _ = this.update(cx, |_, cx| {
                        cx.emit(GalleryEvent::Toast(format!("Download failed: {e}"), true));
                    });
                }
            }
        })
        .detach();
    }

    fn media_file(&self, item: &GalleryItem) -> MediaFile {
        MediaFile {
            board: self.board.clone(),
            tim: item.tim,
            ext: item.ext.clone(),
            native: (item.w, item.h),
            filename: item.display_name(),
            kind: item.kind,
            spoiler: item.spoiler,
        }
    }

    fn rotated_image(&mut self, src: &Arc<RenderImage>) -> Arc<RenderImage> {
        let rot = self.view.rotation % 4;
        if rot == 0 {
            return Arc::clone(src);
        }
        if let Some(c) = &self.rotated_cache
            && c.image_id == src.id
            && c.rotation == rot
        {
            return Arc::clone(&c.rotated);
        }
        let rotated = rotate_render_image(src, rot);
        self.rotated_cache = Some(RotatedCache {
            image_id: src.id,
            rotation: rot,
            rotated: Arc::clone(&rotated),
        });
        rotated
    }

    fn sauce_links(&self, item: &GalleryItem) -> Vec<SauceAnchor> {
        if !self.settings.sauce {
            return Vec::new();
        }
        let links = parse_sauces(&self.settings.sauces);
        if links.is_empty() {
            return Vec::new();
        }
        let name = item.display_name();
        let file = SauceFile {
            board: &self.board,
            tim: item.tim,
            ext: &item.ext,
            name: &name,
            md5: item.md5.as_deref(),
        };
        let ws = self.worksafe;
        let lookup = move |_: &str| ws;
        sauce_links_for(&links, &file, &self.settings.image_host, Some(&lookup))
    }

    fn thumb_status(
        &self,
        tim: u64,
        max_px: u32,
        cx: &mut Context<Self>,
    ) -> ThumbStatus<Arc<RenderImage>> {
        let key = thumbs::thumb_key(&self.board, tim, max_px);
        let (status, start) = {
            let mut s = self.shared.borrow_mut();
            let status = s.thumbs.status(&key);
            let start = match status {
                ThumbStatus::Missing | ThumbStatus::Loading => s
                    .thumbs
                    .request(&key, self.frame)
                    .and_then(|token| Some((token, s.loader.clone()?, s.runtime.clone()?))),
                _ => None,
            };
            (status, start)
        };
        if let Some((token, loader, handle)) = start {
            let shared = Rc::clone(&self.shared);
            let task = crate::runtime::spawn_on(
                &handle,
                thumbs::load_thumb(loader, key.clone(), false, token),
            );
            cx.spawn(async move |this, cx| {
                let result = task.await;
                cx.update(|cx| {
                    let freed = {
                        let mut s = shared.borrow_mut();
                        match result {
                            Ok(Ok(images)) => s.thumbs.finish_ok(key, images),
                            Ok(Err(MediaError::Cancelled)) | Err(_) => {
                                s.thumbs.finish_err(&key, true);
                                Vec::new()
                            }
                            Ok(Err(_)) => {
                                s.thumbs.finish_err(&key, false);
                                Vec::new()
                            }
                        }
                    };
                    for img in freed {
                        cx.drop_image(img, None);
                    }
                    let _ = this.update(cx, |_, cx| cx.notify());
                });
            })
            .detach();
        }
        status
    }

    fn render_topbar(&self, item: &GalleryItem, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let fit = Fit::from_settings(&self.settings);
        let zoom_pct = (self.view.zoom * 100.0).round() as u32;
        let btn = |id: &'static str, label: &'static str, tip: &'static str, active: bool| {
            let mut d = div()
                .id(id)
                .flex_none()
                .px(px(6.0))
                .py(px(2.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(rgb(if active {
                    p.border_highlight
                } else {
                    p.border_subtle
                }))
                .bg(rgb(if active { p.bg_elevated } else { p.bg_surface }))
                .text_color(rgb(if active { p.text_link } else { p.text_primary }))
                .text_size(px(11.5))
                .cursor_pointer()
                .hover(|s| s.border_color(rgb(p.border_highlight)))
                .tooltip(tooltip(tip, p))
                .child(label);
            if active {
                d = d.font_weight(FontWeight::SEMIBOLD);
            }
            d
        };

        let mut left = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .min_w_0()
            .flex_1()
            .child(
                div()
                    .flex_none()
                    .text_color(rgb(p.text_muted))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.model.counter()),
            )
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(rgb(p.text_primary))
                    .font_weight(FontWeight::MEDIUM)
                    .child(item.display_name()),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(rgb(p.text_muted))
                    .child(item.info_line()),
            );

        let sauces = self.sauce_links(item);
        if !sauces.is_empty() {
            let mut sauce_row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .flex_none();
            for (idx, s) in sauces.into_iter().enumerate() {
                let href = s.href;
                sauce_row = sauce_row.child(
                    div()
                        .id(("gal-sauce", idx))
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .text_color(rgb(p.text_link))
                        .hover(|st| st.text_color(rgb(p.text_link_hover)).underline())
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(GalleryEvent::OpenUrl(href.clone()));
                        }))
                        .child(s.text),
                );
            }
            left = left.child(sauce_row);
        }

        let controls = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .flex_none()
            .child(
                btn("gal-zoom-out", "\u{2212}", "Zoom out ( - )", false).on_click(
                    cx.listener(|this, _, w, cx| this.run_command(GalleryCmd::ZoomOut, w, cx)),
                ),
            )
            .child(
                div()
                    .id("gal-zoom-reset")
                    .px(px(4.0))
                    .text_size(px(11.0))
                    .text_color(rgb(p.text_muted))
                    .cursor_pointer()
                    .hover(|s| s.text_color(rgb(p.text_primary)))
                    .tooltip(tooltip("Reset zoom ( 0 )", p))
                    .on_click(
                        cx.listener(|this, _, w, cx| {
                            this.run_command(GalleryCmd::ZoomReset, w, cx)
                        }),
                    )
                    .child(format!("{zoom_pct}%")),
            )
            .child(btn("gal-zoom-in", "+", "Zoom in ( + )", false).on_click(
                cx.listener(|this, _, w, cx| this.run_command(GalleryCmd::ZoomIn, w, cx)),
            ))
            .child(
                btn(
                    "gal-rot-ccw",
                    "\u{21BA}",
                    "Rotate anticlockwise ( Shift+R )",
                    false,
                )
                .on_click(
                    cx.listener(|this, _, w, cx| this.run_command(GalleryCmd::Rotate(-1), w, cx)),
                ),
            )
            .child(
                btn("gal-rot-cw", "\u{21BB}", "Rotate clockwise ( R )", false).on_click(
                    cx.listener(|this, _, w, cx| this.run_command(GalleryCmd::Rotate(1), w, cx)),
                ),
            )
            .child(
                btn("gal-fit-w", "Fit W", "Fit width", fit.width).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let next = Fit {
                            width: !fit.width,
                            ..fit
                        };
                        cx.emit(GalleryEvent::SetFit(next));
                        this.settings.gallery_fit_width = next.width;
                        cx.notify();
                    },
                )),
            )
            .child(
                btn("gal-fit-h", "Fit H", "Fit height", fit.height).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let next = Fit {
                            height: !fit.height,
                            ..fit
                        };
                        cx.emit(GalleryEvent::SetFit(next));
                        this.settings.gallery_fit_height = next.height;
                        cx.notify();
                    },
                )),
            )
            .child(
                btn(
                    "gal-stretch",
                    "Stretch",
                    "Stretch small files to fit",
                    fit.stretch,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let next = Fit {
                        stretch: !fit.stretch,
                        ..fit
                    };
                    cx.emit(GalleryEvent::SetFit(next));
                    this.settings.gallery_stretch_to_fit = next.stretch;
                    cx.notify();
                })),
            )
            .child(
                btn(
                    "gal-slide",
                    if self.slideshow {
                        "\u{23F8} Slide"
                    } else {
                        "\u{25B6} Slide"
                    },
                    "Slideshow ( Space )",
                    self.slideshow,
                )
                .on_click(
                    cx.listener(|this, _, w, cx| this.run_command(GalleryCmd::Slideshow, w, cx)),
                ),
            )
            .child(
                btn(
                    "gal-thumbs",
                    "Thumbs",
                    "Toggle thumbnail strip ( T )",
                    self.show_strip,
                )
                .on_click(cx.listener(|this, _, w, cx| {
                    this.run_command(GalleryCmd::ToggleThumbnails, w, cx)
                })),
            )
            .child(btn("gal-jump", "Jump", "Jump to post", false).on_click(
                cx.listener(|this, _, w, cx| this.run_command(GalleryCmd::JumpToPost, w, cx)),
            ))
            .child(
                btn("gal-save", "Save", "Save file as\u{2026}", false).on_click(
                    cx.listener(|this, _, w, cx| this.run_command(GalleryCmd::Download, w, cx)),
                ),
            )
            .child(
                btn("gal-open", "Open", "Open original in browser", false).on_click(
                    cx.listener(|this, _, w, cx| this.run_command(GalleryCmd::OpenOriginal, w, cx)),
                ),
            )
            .child(
                btn("gal-fs", "\u{26F6}", "Toggle fullscreen ( F )", false).on_click(
                    cx.listener(|this, _, w, cx| this.run_command(GalleryCmd::Fullscreen, w, cx)),
                ),
            )
            .child(
                btn("gal-close", "\u{00D7}", "Close gallery ( Esc / G )", false).on_click(
                    cx.listener(|this, _, w, cx| this.run_command(GalleryCmd::Close, w, cx)),
                ),
            );

        div()
            .id("gallery-topbar")
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .w_full()
            .h(px(TOPBAR_HEIGHT_PX))
            .px(px(12.0))
            .bg(rgb(p.bg_elevated))
            .border_b_1()
            .border_color(rgb(p.border_subtle))
            .text_size(px(12.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(left)
            .child(controls)
            .into_any_element()
    }

    fn render_stage(
        &mut self,
        item: &GalleryItem,
        stage_size: (f32, f32),
        stage_origin: (f32, f32),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette;
        let fit = Fit::from_settings(&self.settings);
        let base = base_size(item.native_f32(), stage_size, fit, self.view.rotation);
        let drawn = self.view.drawn(base);
        let origin = self.view.image_origin((0.0, 0.0), stage_size, base);

        let key = gallery_key(item.post_no);
        let file = self.media_file(item);
        let entity = cx.entity().downgrade();
        let repaint: Repaint = Rc::new(move |cx| {
            let _ = entity.update(cx, |_, cx| cx.notify());
        });

        let thumb = match self.thumb_status(item.tim, 250, cx) {
            ThumbStatus::Ready(imgs) => Some(imgs.normal),
            _ => None,
        };

        let content: AnyElement = if item.is_pdf() {
            div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .w(px(320.0))
                .h(px(160.0))
                .bg(rgb(p.bg_elevated))
                .border_1()
                .border_color(rgb(p.border_subtle))
                .rounded(px(4.0))
                .child(
                    div()
                        .text_color(rgb(p.text_primary))
                        .child(item.display_name()),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(rgb(p.text_muted))
                        .child("PDF document — click Open to view"),
                )
                .into_any_element()
        } else if item.kind.is_video() {
            self.render_stage_video(&file, item.post_no, key, drawn, thumb, &repaint, window, cx)
        } else {
            self.render_stage_image(&file, key, drawn, thumb, &repaint, window, cx)
        };

        let overflow = self.view.overflows(base, stage_size);
        let is_video = item.kind.is_video();
        let stage_x = stage_origin.0;
        let stage_w = stage_size.0;

        div()
            .id("gallery-stage")
            .relative()
            .flex_1()
            .w_full()
            .overflow_hidden()
            .px(px(crate::gallery_model::STAGE_PAD_X_PX))
            .py(px(crate::gallery_model::STAGE_PAD_Y_PX))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.drag_start = Some(e.position);
                    this.drag_last = Some(e.position);
                    this.drag_moved = false;
                }),
            )
            .on_mouse_move(cx.listener(move |this, e: &MouseMoveEvent, _, cx| {
                if !e.dragging() {
                    return;
                }
                let Some(start) = this.drag_start else {
                    return;
                };
                let dist = ((e.position.x.as_f32() - start.x.as_f32()).powi(2)
                    + (e.position.y.as_f32() - start.y.as_f32()).powi(2))
                .sqrt();
                if dist > CLICK_SLOP_PX {
                    this.drag_moved = true;
                }
                if let Some(last) = this.drag_last {
                    let dx = e.position.x.as_f32() - last.x.as_f32();
                    let dy = e.position.y.as_f32() - last.y.as_f32();
                    if let Some(cur) = this.model.current().cloned() {
                        let base = this.current_base_size(&cur);
                        this.view.pan_by((dx, dy), base, this.last_stage_size);
                        cx.notify();
                    }
                }
                this.drag_last = Some(e.position);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseUpEvent, _, cx| {
                    let was_drag = this.drag_moved;
                    this.drag_start = None;
                    this.drag_last = None;
                    this.drag_moved = false;
                    if was_drag {
                        return;
                    }
                    match stage_click(e.position.x.as_f32(), stage_x, stage_w) {
                        StageClick::Prev => this.step(-1, cx),
                        StageClick::Next => this.step(1, cx),
                        StageClick::Close => cx.emit(GalleryEvent::Close),
                    }
                }),
            )
            .on_scroll(cx.listener(move |this, e: &ScrollEvent, _, cx| {
                cx.stop_propagation();
                let delta = e.delta.pixel_delta(px(WHEEL_STEP_PX));
                let (dx, dy) = (delta.x.as_f32(), delta.y.as_f32());
                let ctrl = e.modifiers.control || e.modifiers.platform;
                let shift = e.modifiers.shift;
                if is_video
                    && !ctrl
                    && !overflow.0
                    && !overflow.1
                    && let Some(cur) = this.model.current()
                {
                    let mods = e.modifiers.shift
                        || e.modifiers.alt
                        || e.modifiers.control
                        || e.modifiers.platform;
                    if this.media.borrow().wheel_volume(
                        gallery_key(cur.post_no),
                        &this.settings,
                        mods,
                        dy,
                    ) {
                        cx.notify();
                        return;
                    }
                }
                match this
                    .wheel
                    .on_wheel((dx, dy), ctrl, shift, overflow, Instant::now())
                {
                    WheelAction::Zoom(factor) => {
                        let center = (
                            stage_origin.0 + stage_size.0 / 2.0,
                            stage_origin.1 + stage_size.1 / 2.0,
                        );
                        let anchor = (
                            e.position.x.as_f32() - center.0,
                            e.position.y.as_f32() - center.1,
                        );
                        this.zoom_by(factor, Some(anchor), cx);
                    }
                    WheelAction::Pan(pdx, pdy) => {
                        if let Some(cur) = this.model.current().cloned() {
                            let base = this.current_base_size(&cur);
                            this.view.pan_by((pdx, pdy), base, this.last_stage_size);
                            cx.notify();
                        }
                    }
                    WheelAction::Step(dir) => this.step(dir, cx),
                    WheelAction::None => {}
                }
            }))
            .child(
                div().relative().w_full().h_full().child(
                    div()
                        .absolute()
                        .left(px(origin.0))
                        .top(px(origin.1))
                        .child(content),
                ),
            )
            // Subtle edge navigation buttons
            .child(
                div()
                    .id("gal-prev-edge")
                    .absolute()
                    .left(px(8.0))
                    .top(gpui::relative(0.5))
                    .mt(px(-22.0))
                    .w(px(36.0))
                    .h(px(44.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .bg(rgb(p.bg_elevated))
                    .border_1()
                    .border_color(rgb(p.border_subtle))
                    .text_size(px(20.0))
                    .text_color(rgb(p.text_primary))
                    .opacity(0.65)
                    .hover(|s| s.opacity(1.0).border_color(rgb(p.border_highlight)))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.step(-1, cx);
                    }))
                    .child("\u{2039}"),
            )
            .child(
                div()
                    .id("gal-next-edge")
                    .absolute()
                    .right(px(8.0))
                    .top(gpui::relative(0.5))
                    .mt(px(-22.0))
                    .w(px(36.0))
                    .h(px(44.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.0))
                    .bg(rgb(p.bg_elevated))
                    .border_1()
                    .border_color(rgb(p.border_subtle))
                    .text_size(px(20.0))
                    .text_color(rgb(p.text_primary))
                    .opacity(0.65)
                    .hover(|s| s.opacity(1.0).border_color(rgb(p.border_highlight)))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.step(1, cx);
                    }))
                    .child("\u{203A}"),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_stage_image(
        &mut self,
        file: &MediaFile,
        key: u64,
        drawn: (f32, f32),
        thumb: Option<Arc<RenderImage>>,
        repaint: &Repaint,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let log = self.media.borrow().paint_log();
        let status = {
            let ctx = MediaCtx {
                host: &self.media,
                shared: &self.shared,
                settings: &self.settings,
                palette: self.palette,
                repaint,
            };
            crate::media_view::full_status(&ctx, file, drawn, window.scale_factor(), true, cx)
        };
        let picture: AnyElement = match status {
            FullStatus::Ready(image) => {
                let (frame, visible) = self.media.borrow_mut().animation_frame(key, &image);
                let animated = image.is_animated();
                let render_img = self.rotated_image(&image.image);
                let log_c = Rc::clone(&log);
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, _cx| {
                        log_c.borrow_mut().record(key, bounds);
                        let _ = window.paint_image(
                            bounds,
                            bounds,
                            Corners::default(),
                            render_img,
                            frame,
                            false,
                        );
                        if animated && !visible {
                            window.request_animation_frame();
                        }
                    },
                )
                .w(px(drawn.0))
                .h(px(drawn.1))
                .into_any_element()
            }
            FullStatus::Failed(e) => {
                self.stage_placeholder(thumb, drawn, Some(format!("Load failed: {e}")), log, key)
            }
            FullStatus::Loading | FullStatus::Missing => {
                self.stage_placeholder(thumb, drawn, Some("Loading\u{2026}".to_owned()), log, key)
            }
        };

        let mut wrap = div()
            .id(("gal-img", key))
            .flex()
            .flex_col()
            .items_center()
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                // Allow drag pan, but stop backdrop close unless it's not a drag.
                let _ = cx;
            })
            .child(picture);

        let sound = {
            let ctx = MediaCtx {
                host: &self.media,
                shared: &self.shared,
                settings: &self.settings,
                palette: self.palette,
                repaint,
            };
            render_sound_bar(&ctx, file, key, drawn.0)
        };
        if let Some(sound) = sound {
            wrap = wrap.child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(sound),
            );
        }
        wrap.into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_stage_video(
        &mut self,
        file: &MediaFile,
        post_no: u64,
        key: u64,
        drawn: (f32, f32),
        thumb: Option<Arc<RenderImage>>,
        repaint: &Repaint,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let log = self.media.borrow().paint_log();
        let (frame_img, state, error) = self.media.borrow_mut().prepare_video(
            key,
            file,
            VideoMode::Expand,
            false,
            frame_bounds(drawn, window.scale_factor()),
            &self.shared,
            cx,
        );

        // Apply handoff seek once the player loads.
        if state.as_ref().is_some_and(|s| s.loaded) && !self.handoff_applied.contains(&post_no) {
            self.handoff_applied.insert(post_no);
            if let Some(pos) = self.pending_handoff.remove(&post_no)
                && let Some(seek_to) = handoff_seek(Some(pos), self.settings.restart_when_opened)
            {
                self.media.borrow().seek_video(key, seek_to);
            }
            if self.slideshow {
                self.media.borrow().set_video_looping(key, false);
                self.media.borrow().set_video_paused(key, false);
            }
        }

        let note = match (&error, &state) {
            (Some(e), _) => Some(format!("Video failed: {e}")),
            (None, None) => Some("Loading\u{2026}".to_owned()),
            (None, Some(s)) if s.buffering => Some("Buffering\u{2026}".to_owned()),
            _ => None,
        };

        let picture: AnyElement = match frame_img {
            Some(image) => {
                let render_img = self.rotated_image(&image);
                let log_c = Rc::clone(&log);
                canvas(
                    |_, _, _| {},
                    move |bounds, (), window, _cx| {
                        log_c.borrow_mut().record(key, bounds);
                        let _ = window.paint_image(
                            bounds,
                            bounds,
                            Corners::default(),
                            render_img,
                            0,
                            false,
                        );
                    },
                )
                .w(px(drawn.0))
                .h(px(drawn.1))
                .into_any_element()
            }
            None => self.stage_placeholder(thumb, drawn, note.clone(), Rc::clone(&log), key),
        };

        let ctx = MediaCtx {
            host: &self.media,
            shared: &self.shared,
            settings: &self.settings,
            palette: self.palette,
            repaint,
        };

        let controls = render_controls(&ctx, key, drawn.0, state.as_ref(), note);

        div()
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .id(("gal-video", key))
                    .relative()
                    .cursor_pointer()
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if this.drag_moved {
                                return;
                            }
                            cx.stop_propagation();
                            this.drag_start = None;
                            this.drag_last = None;
                            this.media.borrow().toggle_video_pause(key);
                            cx.notify();
                        }),
                    )
                    .child(picture),
            )
            .child(
                div()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(controls),
            )
            .into_any_element()
    }

    fn stage_placeholder(
        &self,
        thumb: Option<Arc<RenderImage>>,
        size: (f32, f32),
        note: Option<String>,
        log: Rc<RefCell<crate::media_view::PaintLog>>,
        key: u64,
    ) -> AnyElement {
        let p = self.palette;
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
                    .top(px(8.0))
                    .left(px(8.0))
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded(px(3.0))
                    .bg(rgb(p.bg_elevated))
                    .text_size(px(11.5))
                    .text_color(rgb(p.text_muted))
                    .child(n),
            );
        }
        boxed.child(paint_marker(log, key)).into_any_element()
    }

    fn render_strip(&mut self, viewport_w: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let slots = ((viewport_w - 24.0) / STRIP_SLOT_PX).floor().max(1.0) as usize;
        let start = strip_start(self.model.index(), self.model.len(), slots);
        let end = (start + slots).min(self.model.len());
        let active_idx = self.model.index();
        let items: Vec<(usize, u64, String, bool)> = (start..end)
            .filter_map(|i| {
                let it = self.model.get(i)?;
                Some((i, it.tim, it.display_name(), it.kind.is_video()))
            })
            .collect();

        let mut row = div()
            .id("gallery-strip")
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(6.0))
            .w_full()
            .h(px(STRIP_HEIGHT_PX))
            .px(px(12.0))
            .bg(rgb(p.bg_elevated))
            .border_t_1()
            .border_color(rgb(p.border_subtle))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        for (idx, tim, name, is_vid) in items {
            let active = idx == active_idx;
            let thumb_el: AnyElement = match self.thumb_status(tim, 128, cx) {
                ThumbStatus::Ready(imgs) => {
                    img(imgs.normal).w(px(64.0)).h(px(48.0)).into_any_element()
                }
                _ => div()
                    .w(px(64.0))
                    .h(px(48.0))
                    .bg(rgb(p.bg_surface))
                    .into_any_element(),
            };
            let mut slot = div()
                .id(("gal-thumb", idx))
                .relative()
                .p(px(2.0))
                .rounded(px(3.0))
                .border_2()
                .border_color(rgb(if active {
                    p.border_highlight
                } else {
                    p.border_subtle
                }))
                .bg(rgb(p.bg_surface))
                .cursor_pointer()
                .hover(|s| s.border_color(rgb(p.border_highlight)))
                .tooltip(tooltip(name, p))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.go(idx, cx);
                }))
                .child(thumb_el);
            if is_vid {
                slot = slot.child(
                    div()
                        .absolute()
                        .bottom(px(3.0))
                        .right(px(4.0))
                        .px(px(3.0))
                        .rounded(px(2.0))
                        .bg(rgb(p.bg_elevated))
                        .text_size(px(9.5))
                        .text_color(rgb(p.text_primary))
                        .child("\u{25B6}"),
                );
            }
            row = row.child(slot);
        }
        row
    }
}

impl Render for GalleryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.frame += 1;
        if !self.fullscreen_applied && self.settings.gallery_fullscreen {
            self.fullscreen_applied = true;
            if !window.is_fullscreen() {
                window.toggle_fullscreen();
            }
        }

        let vp = window.viewport_size();
        let viewport = (vp.width.as_f32(), vp.height.as_f32());
        self.last_stage_size = stage_frame(viewport, self.show_strip);
        self.last_stage_origin = (
            crate::gallery_model::STAGE_PAD_X_PX,
            TOPBAR_HEIGHT_PX + crate::gallery_model::STAGE_PAD_Y_PX,
        );
        self.last_scale = window.scale_factor();

        self.media.borrow_mut().begin_frame(Instant::now());
        sync_players(&self.media, &self.shared, &self.settings, cx);
        self.media.borrow_mut().schedule_wake(cx);

        if self.slideshow {
            // Check whether a playing video ended.
            if let Some(item) = self.model.current()
                && item.kind.is_video()
            {
                let key = gallery_key(item.post_no);
                let ended = self
                    .media
                    .borrow()
                    .video_state(key)
                    .is_some_and(|st| crate::gallery_model::video_ended(&st));
                if ended {
                    self.step(1, cx);
                }
            }
        }

        let p = self.palette;
        let Some(item) = self.model.current().cloned() else {
            return div()
                .id("gallery-modal")
                .absolute()
                .inset_0()
                .bg(rgb(p.bg_page))
                .into_any_element();
        };

        let topbar = self.render_topbar(&item, cx);
        let stage = self.render_stage(
            &item,
            self.last_stage_size,
            self.last_stage_origin,
            window,
            cx,
        );
        let mut root = div()
            .id("gallery-modal")
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .bg(rgb(p.bg_page))
            .text_color(rgb(p.text_primary))
            .child(topbar)
            .child(stage);

        if self.show_strip {
            root = root.child(self.render_strip(viewport.0, cx));
        }

        root.into_any_element()
    }
}
