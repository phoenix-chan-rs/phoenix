//! Pieces shared by the board-level views of Step 3.4 (board index, 4chan archive list, archive
//! search): click → open-mode rules, `.hdr-btn` buttons, the state panel, a list scrollbar, a
//! plain-text post preview built from `app_core::comment_ast`, and thumbnails from either 4chan's
//! CDN (through `MediaLoader`) or an archive's own thumbnail URL.
//!
//! The post preview is deliberately simple (greentext / quotelink / spoiler colors on plain
//! text); Step 4.1 brings the rich `CommentNode` renderer and these views can switch to it.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use app_core::comment_ast::{CommentNode, decode_entities, parse_comment};
use chan_api::Post;
use gpui::{
    AnyElement, App, Div, FontWeight, HighlightStyle, InteractiveElement, IntoElement, ListState,
    MouseButton, ParentElement, RenderImage, SharedString, Stateful, StatefulInteractiveElement,
    Styled, StyledText, WeakEntity, div, img, point, prelude::*, px,
};
use media_engine::{MediaError, MediaKey};
use storage::AppSettings;

use crate::catalog_view::SharedState;
use crate::shell::HEADER_FONT_SIZE_PX;
use crate::theme::ThemePalette;
use crate::thumbs::{self, ThumbImages, ThumbStatus};
use crate::widgets::tooltip;

pub const SCROLLBAR_WIDTH_PX: f32 = 10.0;

/// Board of the pseudo media keys used for archive thumbnails (never a real board slug).
const ARCHIVE_THUMB_BOARD: &str = "~archive";

// ------------------------------------------------------------------ opening --

/// Where a click on a thread link opens it (`installTabInput` + `plainClickOpensTab`):
/// `None` = ignore the click, `Some(None)` = this tab, `Some(Some(background))` = a new tab.
/// Middle or Ctrl click opens a background tab (Shift: foreground); a plain click honours
/// XT "Open threads in a new tab".
pub fn open_mode(
    middle: bool,
    standard: bool,
    ctrl: bool,
    shift: bool,
    alt: bool,
    open_in_new_tab: bool,
) -> Option<Option<bool>> {
    if middle {
        return Some(Some(!shift));
    }
    if !standard || alt {
        return None;
    }
    if ctrl {
        Some(Some(!shift))
    } else if !shift && open_in_new_tab {
        Some(Some(false))
    } else {
        Some(None)
    }
}

/// [`open_mode`] for a GPUI click.
pub fn click_open_mode(e: &gpui::ClickEvent, settings: &AppSettings) -> Option<Option<bool>> {
    let m = e.modifiers();
    open_mode(
        e.is_middle_click(),
        e.standard_click(),
        m.control || m.platform,
        m.shift,
        m.alt,
        settings.open_threads_in_new_tab,
    )
}

// ------------------------------------------------------------------ widgets --

/// A `.hdr-btn`: small bordered button. `current` = highlighted (current page), `disabled` =
/// dimmed and not clickable (the caller only attaches `on_click` when enabled).
pub fn hdr_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    p: &'static ThemePalette,
    current: bool,
    disabled: bool,
) -> Stateful<Div> {
    let mut b = div()
        .id(id)
        .h(px(20.0))
        .px(px(6.0))
        .flex()
        .flex_none()
        .items_center()
        .bg(p.bg_button.to_gpui())
        .border_1()
        .border_color(if current {
            p.border_highlight.to_gpui()
        } else {
            p.border_select.to_gpui()
        })
        .rounded(px(3.0))
        .text_size(px(HEADER_FONT_SIZE_PX))
        .text_color(p.text_primary.to_gpui())
        .whitespace_nowrap()
        .child(label.into());
    if current {
        b = b.font_weight(FontWeight::BOLD);
    }
    if disabled && !current {
        b = b.opacity(0.45);
    } else if !disabled {
        b = b.cursor_pointer().hover(|s| s.bg(p.bg_hover.to_gpui()));
    }
    b
}

/// An input-styled box (`bg-input`, `border-input`) around a child.
pub fn input_box(p: &'static ThemePalette, width: f32, child: impl IntoElement) -> Div {
    div()
        .w(px(width))
        .h(px(20.0))
        .px(px(6.0))
        .flex()
        .flex_none()
        .items_center()
        .bg(p.bg_input.to_gpui())
        .border_1()
        .border_color(p.border_input.to_gpui())
        .rounded(px(3.0))
        .text_size(px(HEADER_FONT_SIZE_PX))
        .child(div().w_full().h(px(18.0)).child(child))
}

/// `.state-panel` (`.error` variant for failures).
pub fn state_panel(p: &'static ThemePalette, text: impl Into<SharedString>, error: bool) -> Div {
    div().w_full().flex().justify_center().pt(px(48.0)).child(
        div()
            .max_w(px(480.0))
            .p(px(20.0))
            .rounded(px(6.0))
            .border_1()
            .text_center()
            .bg(if error {
                p.banner_dead_bg.to_gpui()
            } else {
                p.bg_surface.to_gpui()
            })
            .border_color(if error {
                p.banner_dead_border.to_gpui()
            } else {
                p.border_subtle.to_gpui()
            })
            .text_color(if error {
                p.banner_dead_fg.to_gpui()
            } else {
                p.text_muted.to_gpui()
            })
            .child(text.into()),
    )
}

/// Numbered pages to show in a pager: all of them up to 12, else a window around `current`
/// plus the first and last page (`0` marks a gap).
pub fn pager_pages(current: u32, count: u32) -> Vec<u32> {
    let count = count.max(1);
    let current = current.clamp(1, count);
    if count <= 12 {
        return (1..=count).collect();
    }
    let lo = current.saturating_sub(3).max(2);
    let hi = (current + 3).min(count - 1);
    let mut out = vec![1];
    if lo > 2 {
        out.push(0);
    }
    out.extend(lo..=hi);
    if hi < count - 1 {
        out.push(0);
    }
    out.push(count);
    out
}

/// A thin scrollbar for a GPUI `list` (track click / drag jumps there).
pub fn list_scrollbar(
    id: &'static str,
    list: &ListState,
    drag: Rc<Cell<bool>>,
    p: &'static ThemePalette,
) -> impl IntoElement {
    let viewport = list.viewport_bounds().size.height.as_f32();
    let max = list.max_offset_for_scrollbar().y.as_f32();
    let offset = -list.scroll_px_offset_for_scrollbar().y.as_f32();
    let total = viewport + max;
    let (thumb_h, thumb_top) = if max > 0.0 && total > 0.0 {
        let h = (viewport * viewport / total).max(30.0);
        (h, (viewport - h) * (offset / max).clamp(0.0, 1.0))
    } else {
        (0.0, 0.0)
    };
    let (l1, l2, l3, l4) = (list.clone(), list.clone(), list.clone(), list.clone());
    let (d1, d2, d3, d4) = (drag.clone(), drag.clone(), drag.clone(), drag);
    div()
        .id(id)
        .absolute()
        .top_0()
        .bottom_0()
        .right_0()
        .w(px(SCROLLBAR_WIDTH_PX))
        .bg(p.scrollbar_track.to_gpui())
        .on_mouse_down(MouseButton::Left, move |e, window, cx| {
            d1.set(true);
            l1.scrollbar_drag_started();
            scroll_to_pointer(&l1, e.position.y.as_f32());
            cx.stop_propagation();
            window.refresh();
        })
        .on_mouse_move(move |e, window, _cx| {
            if d2.get() && e.dragging() {
                scroll_to_pointer(&l2, e.position.y.as_f32());
                window.refresh();
            }
        })
        .on_mouse_up(MouseButton::Left, move |_, window, _cx| {
            if d3.replace(false) {
                l3.scrollbar_drag_ended();
                window.refresh();
            }
        })
        .on_mouse_up_out(MouseButton::Left, move |_, window, _cx| {
            if d4.replace(false) {
                l4.scrollbar_drag_ended();
                window.refresh();
            }
        })
        .when(thumb_h > 0.0, |d| {
            d.child(
                div()
                    .absolute()
                    .left(px(2.0))
                    .right(px(2.0))
                    .top(px(thumb_top))
                    .h(px(thumb_h))
                    .rounded(px(3.0))
                    .bg(p.scrollbar_thumb.to_gpui()),
            )
        })
}

fn scroll_to_pointer(list: &ListState, y: f32) {
    let bounds = list.viewport_bounds();
    let h = bounds.size.height.as_f32();
    let max = list.max_offset_for_scrollbar().y.as_f32();
    if h <= 0.0 || max <= 0.0 {
        return;
    }
    let frac = crate::catalog_model::scroll_fraction(y - bounds.origin.y.as_f32(), h);
    list.set_offset_from_scrollbar(point(px(0.), px(-(frac * max))));
}

/// `PageUp` / `PageDown` on a list.
pub fn page_list(list: &ListState, dir: f32) {
    let h = list.viewport_bounds().size.height;
    let step = if h > px(0.) { h * 0.9 } else { px(600.) };
    list.scroll_by(step * dir);
}

// ------------------------------------------------------------- post preview --

/// How a run of comment text is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanKind {
    Plain,
    Quote,
    QuoteLink,
    DeadLink,
    Spoiler,
    Bold,
    Italic,
    Code,
    Link,
}

/// A comment flattened to plain text plus non-overlapping styled runs (innermost style wins).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommentSpans {
    pub text: String,
    pub spans: Vec<(Range<usize>, SpanKind)>,
    pub truncated: bool,
}

struct SpanBuilder {
    out: CommentSpans,
    max_chars: usize,
    chars: usize,
}

impl SpanBuilder {
    fn push(&mut self, text: &str, kind: SpanKind) {
        if self.out.truncated || text.is_empty() {
            return;
        }
        let room = self.max_chars.saturating_sub(self.chars);
        let take: String = text.chars().take(room).collect();
        let n = take.chars().count();
        self.chars += n;
        let start = self.out.text.len();
        self.out.text.push_str(&take);
        let end = self.out.text.len();
        if kind != SpanKind::Plain && end > start {
            match self.out.spans.last_mut() {
                Some((r, k)) if *k == kind && r.end == start => r.end = end,
                _ => self.out.spans.push((start..end, kind)),
            }
        }
        if n < text.chars().count() {
            self.out.truncated = true;
            self.out.text.push('…');
        }
    }

    fn walk(&mut self, nodes: &[CommentNode], kind: SpanKind) {
        for node in nodes {
            match node {
                CommentNode::Text(t) if t.contains(['\n', '\r']) => {
                    // Raw newlines are HTML whitespace (FoolFuuka writes `<br />\n`): only
                    // `<br>` breaks lines.
                    let t = t.replace("\r\n", "\n").replace('\r', "\n");
                    let at_line_start = self.out.text.is_empty() || self.out.text.ends_with('\n');
                    let t = if at_line_start {
                        t.trim_start_matches('\n').replace('\n', " ")
                    } else {
                        t.replace('\n', " ")
                    };
                    self.push(&t, kind)
                }
                CommentNode::Text(t) => self.push(t, kind),
                CommentNode::LineBreak => self.push("\n", SpanKind::Plain),
                CommentNode::WordBreak => {}
                CommentNode::Quote(c) => self.walk(c, inner(kind, SpanKind::Quote)),
                CommentNode::DeadLink { text, .. } => self.push(text, SpanKind::DeadLink),
                CommentNode::QuoteLink { text, .. } => self.push(text, SpanKind::QuoteLink),
                CommentNode::Spoiler(c) => self.walk(c, SpanKind::Spoiler),
                CommentNode::Bold(c) => self.walk(c, inner(kind, SpanKind::Bold)),
                CommentNode::Italic(c) => self.walk(c, inner(kind, SpanKind::Italic)),
                CommentNode::Underline(c) | CommentNode::Abbr(c) | CommentNode::Sjis(c) => {
                    self.walk(c, kind)
                }
                CommentNode::CodeBlock(code) => {
                    if !self.out.text.is_empty() && !self.out.text.ends_with('\n') {
                        self.push("\n", SpanKind::Plain);
                    }
                    self.push(code, SpanKind::Code);
                    self.push("\n", SpanKind::Plain);
                }
                CommentNode::Fortune { text, .. } => self.push(text, SpanKind::Bold),
                CommentNode::ExifTable(_) => {}
                CommentNode::ExternalLink { text, .. } => self.push(text, SpanKind::Link),
            }
        }
    }
}

/// Spoilers keep their own style; inside a spoiler nothing overrides it.
fn inner(outer: SpanKind, kind: SpanKind) -> SpanKind {
    if outer == SpanKind::Spoiler {
        outer
    } else {
        kind
    }
}

/// Flattens a 4chan comment (`com` HTML) to styled plain text, at most `max_chars` characters.
pub fn comment_spans(html: &str, thread_no: u64, max_chars: usize) -> CommentSpans {
    let parsed = parse_comment(html, thread_no);
    let mut b = SpanBuilder {
        out: CommentSpans::default(),
        max_chars,
        chars: 0,
    };
    b.walk(&parsed.nodes, SpanKind::Plain);
    let trimmed = b.out.text.trim_end().len();
    b.out.text.truncate(trimmed);
    for (r, _) in &mut b.out.spans {
        r.end = r.end.min(trimmed);
    }
    b.out.spans.retain(|(r, _)| r.start < r.end);
    b.out
}

/// GPUI text for [`CommentSpans`].
pub fn styled_comment(c: &CommentSpans, p: &'static ThemePalette, reveal: bool) -> StyledText {
    let hl = |kind: SpanKind| -> HighlightStyle {
        let color = |c: crate::theme::CssColor| Some(c.to_gpui().into());
        match kind {
            SpanKind::Plain => HighlightStyle::default(),
            SpanKind::Quote => HighlightStyle {
                color: color(p.text_quote),
                ..Default::default()
            },
            SpanKind::QuoteLink => HighlightStyle {
                color: color(p.text_quotelink),
                underline: Some(gpui::UnderlineStyle {
                    thickness: px(1.0),
                    ..Default::default()
                }),
                ..Default::default()
            },
            SpanKind::DeadLink => HighlightStyle {
                color: color(p.text_deadlink),
                strikethrough: Some(gpui::StrikethroughStyle {
                    thickness: px(1.0),
                    ..Default::default()
                }),
                ..Default::default()
            },
            SpanKind::Spoiler if reveal => HighlightStyle {
                background_color: Some(p.spoiler_hover_bg.to_gpui().into()),
                color: color(p.spoiler_hover_fg),
                ..Default::default()
            },
            SpanKind::Spoiler => HighlightStyle {
                background_color: Some(p.spoiler_bg.to_gpui().into()),
                color: color(p.spoiler_fg),
                ..Default::default()
            },
            SpanKind::Bold => HighlightStyle {
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            },
            SpanKind::Italic => HighlightStyle {
                font_style: Some(gpui::FontStyle::Italic),
                ..Default::default()
            },
            SpanKind::Code => HighlightStyle {
                background_color: Some(p.bg_code.to_gpui().into()),
                ..Default::default()
            },
            SpanKind::Link => HighlightStyle {
                color: color(p.text_link),
                ..Default::default()
            },
        }
    };
    StyledText::new(c.text.clone())
        .with_highlights(c.spans.iter().map(|(r, k)| (r.clone(), hl(*k))))
}

/// `File: name.ext (123 KB, 1920x1080)` text of a post with a file.
pub fn file_info_text(post: &Post) -> Option<String> {
    let ext = post.ext.as_deref()?;
    let name = format!(
        "{}{ext}",
        decode_entities(post.filename.as_deref().unwrap_or("file"))
    );
    let mut meta = Vec::new();
    if let Some(size) = post.fsize {
        meta.push(app_core::format::format_chan_file_size(size));
    }
    if let (Some(w), Some(h)) = (post.w, post.h)
        && w > 0
        && h > 0
    {
        meta.push(format!("{w}x{h}"));
    }
    Some(if meta.is_empty() {
        name
    } else {
        format!("{name} ({})", meta.join(", "))
    })
}

/// A thumbnail's displayed size: `tn_w × tn_h` scaled down to fit `max` (4chan: 250 OP, 125
/// replies).
pub fn thumb_size(post: &Post, max: f32) -> (f32, f32) {
    let (w, h) = match (post.tn_w, post.tn_h) {
        (Some(w), Some(h)) if w > 0 && h > 0 => (w as f32, h as f32),
        _ => (max, max),
    };
    let scale = (max / w).min(max / h).min(1.0);
    ((w * scale).round().max(1.0), (h * scale).round().max(1.0))
}

/// The post info line pieces of a post (`.postInfo`): subject, name, tripcode, capcode,
/// poster ID, date and number. `extra` comes after the number (`[Reply]`, `▼`).
pub fn post_info(post: &Post, p: &'static ThemePalette) -> Div {
    let mut row = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(4.0));
    let sub = decode_entities(post.sub.as_deref().unwrap_or(""))
        .trim()
        .to_owned();
    if !sub.is_empty() {
        row = row.child(
            div()
                .font_weight(FontWeight::BOLD)
                .text_color(p.text_subject.to_gpui())
                .child(sub),
        );
    }
    let name = decode_entities(post.name.as_deref().unwrap_or("Anonymous"));
    row = row.child(
        div()
            .font_weight(FontWeight::BOLD)
            .text_color(p.text_name.to_gpui())
            .child(name),
    );
    if let Some(trip) = post.trip.as_deref().filter(|t| !t.is_empty()) {
        row = row.child(
            div()
                .text_color(p.text_trip.to_gpui())
                .child(trip.to_owned()),
        );
    }
    if let Some(cap) = post.capcode.as_deref().filter(|c| !c.is_empty()) {
        row = row.child(
            div()
                .font_weight(FontWeight::BOLD)
                .text_color(p.badge_capcode.to_gpui())
                .child(format!("## {}", capitalize(cap))),
        );
    }
    if let Some(id) = post.id.as_deref().filter(|i| !i.is_empty()) {
        let c = app_core::comment_ast::poster_id_color(id);
        let bg = gpui::rgb((u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b));
        let fg =
            if (u32::from(c.r) * 299 + u32::from(c.g) * 587 + u32::from(c.b) * 114) / 1000 > 125 {
                gpui::black()
            } else {
                gpui::white()
            };
        row = row.child(
            div()
                .px(px(4.0))
                .rounded(px(6.0))
                .bg(bg)
                .text_color(fg)
                .child(format!("ID: {id}")),
        );
    }
    if let Some(now) = post.now.as_deref().filter(|n| !n.is_empty()) {
        row = row.child(div().child(now.to_owned()));
    }
    row.child(
        div()
            .text_color(p.xt_postnum.to_gpui())
            .child(format!("No.{}", post.no)),
    )
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

// --------------------------------------------------------------- thumbnails --

/// Where a thumbnail comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThumbSource {
    /// 4chan's CDN (`i.4cdn.org/{board}/{tim}s.jpg`) through `MediaLoader` and its disk cache.
    Chan { board: String, tim: u64 },
    /// An archive's own thumbnail URL (`media.thumb_link`), fetched without a disk cache.
    Url(String),
}

impl ThumbSource {
    pub fn key(&self, max_px: u32) -> MediaKey {
        match self {
            ThumbSource::Chan { board, tim } => thumbs::thumb_key(board, *tim, max_px),
            ThumbSource::Url(url) => MediaKey {
                board: ARCHIVE_THUMB_BOARD.to_owned(),
                filename: url.clone(),
                max_bounds: Some((max_px, max_px)),
            },
        }
    }
}

/// Starts a new thumbnail frame (call once per render of the view that shows thumbnails):
/// loads for thumbnails not drawn in the previous frame are cancelled.
pub fn begin_thumb_frame(shared: &SharedState) -> u64 {
    let mut s = shared.borrow_mut();
    s.frame += 1;
    let oldest = s.frame.saturating_sub(1);
    s.thumbs.cancel_stale(oldest);
    s.frame
}

/// Current state of a thumbnail; starts a background load when it is missing. `view` is
/// repainted when the load finishes.
pub fn thumb_status<V: 'static>(
    shared: &SharedState,
    source: &ThumbSource,
    max_px: u32,
    blur: bool,
    view: WeakEntity<V>,
    cx: &mut App,
) -> ThumbStatus<Arc<RenderImage>> {
    let key = source.key(max_px);
    let (status, start) = {
        let mut s = shared.borrow_mut();
        let frame = s.frame;
        let status = s.thumbs.status(&key);
        let start = match status {
            ThumbStatus::Missing | ThumbStatus::Loading => s
                .thumbs
                .request(&key, frame)
                .and_then(|token| Some((token, s.loader.clone()?, s.runtime.clone()?))),
            _ => None,
        };
        (status, start)
    };
    let Some((token, loader, handle)) = start else {
        return status;
    };
    let shared = Rc::clone(shared);
    let task = match source.clone() {
        ThumbSource::Chan { .. } => crate::runtime::spawn_on(
            &handle,
            thumbs::load_thumb(loader, key.clone(), blur, token),
        ),
        ThumbSource::Url(url) => {
            crate::runtime::spawn_on(&handle, load_url_thumb(url, max_px, blur, token))
        }
    };
    cx.spawn(async move |cx| {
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
            for image in freed {
                cx.drop_image(image, None);
            }
            let _ = view.update(cx, |_, cx| cx.notify());
        });
    })
    .detach();
    ThumbStatus::Loading
}

/// Fetches and decodes an archive thumbnail URL on the background runtime.
async fn load_url_thumb(
    url: String,
    max_px: u32,
    blur: bool,
    cancel: tokio_util::sync::CancellationToken,
) -> Result<ThumbImages<Arc<RenderImage>>, MediaError> {
    let bytes = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(MediaError::Cancelled),
        r = archive::fetch_archive_media(&url) => r.map_err(|e| MediaError::Decode(e.to_string()))?,
    };
    if cancel.is_cancelled() {
        return Err(MediaError::Cancelled);
    }
    tokio::task::spawn_blocking(move || {
        let media = media_engine::decode_image_bytes(&bytes, Some((max_px, max_px)))?;
        thumbs::build_render_images(&media, blur)
    })
    .await
    .map_err(|e| MediaError::Decode(e.to_string()))?
}

/// A thumbnail box of `w × h` for a status (placeholder while loading, `×` on failure, a
/// blurred copy on top for spoilers until hovered inside `group`).
pub fn thumb_element(
    status: ThumbStatus<Arc<RenderImage>>,
    w: f32,
    h: f32,
    group: &'static str,
    p: &'static ThemePalette,
) -> AnyElement {
    match status {
        ThumbStatus::Ready(images) => {
            let mut wrap = div()
                .relative()
                .w(px(w))
                .h(px(h))
                .child(img(images.normal.clone()).w(px(w)).h(px(h)));
            if let Some(blurred) = images.blurred.clone() {
                wrap = wrap.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .group_hover(group, |s| s.opacity(0.))
                        .child(img(blurred).w(px(w)).h(px(h))),
                );
            }
            wrap.into_any_element()
        }
        ThumbStatus::Failed => div()
            .w(px(w))
            .h(px(h))
            .flex()
            .items_center()
            .justify_center()
            .bg(p.bg_surface.to_gpui())
            .border_1()
            .border_color(p.border_subtle.to_gpui())
            .text_color(p.text_muted.to_gpui())
            .text_size(px(10.0))
            .child("×")
            .into_any_element(),
        ThumbStatus::Missing | ThumbStatus::Loading => div()
            .w(px(w))
            .h(px(h))
            .bg(p.bg_surface.to_gpui())
            .into_any_element(),
    }
}

/// A link-colored clickable text span.
pub fn link_text(
    id: impl Into<gpui::ElementId>,
    text: impl Into<SharedString>,
    tip: Option<String>,
    p: &'static ThemePalette,
) -> Stateful<Div> {
    let mut d = div()
        .id(id)
        .flex_none()
        .text_color(p.text_link.to_gpui())
        .cursor_pointer()
        .hover(|s| s.text_color(p.text_link_hover.to_gpui()).underline())
        .child(text.into());
    if let Some(t) = tip {
        d = d.tooltip(tooltip(t, p));
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_mode_rules() {
        // middle: background tab, Shift+middle: foreground
        assert_eq!(
            open_mode(true, false, false, false, false, false),
            Some(Some(true))
        );
        assert_eq!(
            open_mode(true, false, false, true, false, false),
            Some(Some(false))
        );
        // ctrl: background, ctrl+shift: foreground
        assert_eq!(
            open_mode(false, true, true, false, false, false),
            Some(Some(true))
        );
        assert_eq!(
            open_mode(false, true, true, true, false, false),
            Some(Some(false))
        );
        // plain click: this tab, or a foreground tab with "open threads in new tab"
        assert_eq!(
            open_mode(false, true, false, false, false, false),
            Some(None)
        );
        assert_eq!(
            open_mode(false, true, false, false, false, true),
            Some(Some(false))
        );
        // shift overrides the setting; alt / right clicks are ignored
        assert_eq!(open_mode(false, true, false, true, false, true), Some(None));
        assert_eq!(open_mode(false, true, false, false, true, false), None);
        assert_eq!(open_mode(false, false, false, false, false, false), None);
    }

    #[test]
    fn pager_windows() {
        assert_eq!(pager_pages(1, 10), (1..=10).collect::<Vec<_>>());
        assert_eq!(pager_pages(1, 0), vec![1]);
        assert_eq!(pager_pages(1, 40), vec![1, 2, 3, 4, 0, 40]);
        assert_eq!(
            pager_pages(20, 40),
            vec![1, 0, 17, 18, 19, 20, 21, 22, 23, 0, 40]
        );
        assert_eq!(pager_pages(40, 40), vec![1, 0, 37, 38, 39, 40]);
        assert_eq!(pager_pages(99, 40).last(), Some(&40));
    }

    #[test]
    fn comment_spans_flatten_and_style() {
        let html = "<a href=\"#p11\" class=\"quotelink\">&gt;&gt;11</a><br><span class=\"quote\">&gt;implying</span><br>plain <s>secret</s> &amp; <b>bold</b>";
        let c = comment_spans(html, 10, 1000);
        assert_eq!(c.text, ">>11\n>implying\nplain secret & bold");
        let kinds: Vec<_> = c
            .spans
            .iter()
            .map(|(r, k)| (&c.text[r.clone()], *k))
            .collect();
        assert_eq!(
            kinds,
            vec![
                (">>11", SpanKind::QuoteLink),
                (">implying", SpanKind::Quote),
                ("secret", SpanKind::Spoiler),
                ("bold", SpanKind::Bold),
            ]
        );
        assert!(!c.truncated);
    }

    #[test]
    fn comment_spans_treat_raw_newlines_as_whitespace() {
        let c = comment_spans(
            "<span class=\"greentext\">&gt;a</span><br />\n<span class=\"greentext\">&gt;b</span><br />\nc\nd",
            1,
            500,
        );
        assert_eq!(c.text, ">a\n>b\nc d");
    }

    #[test]
    fn comment_spans_truncate_on_char_boundaries() {
        let c = comment_spans("héllo wörld<br>more", 1, 7);
        assert_eq!(c.text, "héllo w…");
        assert!(c.truncated);
        let dead = comment_spans("<span class=\"deadlink\">&gt;&gt;5</span>", 1, 100);
        assert_eq!(dead.spans, vec![(0..3, SpanKind::DeadLink)]);
    }

    #[test]
    fn file_info_and_thumb_size() {
        let post = Post {
            no: 1,
            tim: Some(5),
            ext: Some(".png".into()),
            filename: Some("a&amp;b".into()),
            fsize: Some(2048),
            w: Some(800),
            h: Some(600),
            tn_w: Some(250),
            tn_h: Some(188),
            ..Post::default()
        };
        assert_eq!(file_info_text(&post).unwrap(), "a&b.png (2 KB, 800x600)");
        assert_eq!(thumb_size(&post, 125.0), (125.0, 94.0));
        assert_eq!(thumb_size(&post, 250.0), (250.0, 188.0));
        assert_eq!(file_info_text(&Post::default()), None);
        let src = ThumbSource::Url("https://x/y.jpg".into());
        assert_eq!(src.key(100).board, ARCHIVE_THUMB_BOARD);
        assert_eq!(
            ThumbSource::Chan {
                board: "g".into(),
                tim: 5
            }
            .key(100),
            thumbs::thumb_key("g", 5, 100)
        );
    }
}
