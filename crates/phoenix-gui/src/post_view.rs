//! Post rows of the thread view in 4chan XT's layout (`buildPostElement`, `buildPostHeader`,
//! `buildFileElement`, `buildPostStub` in `src/thread.ts`; `.post*` rules of
//! `src/xt_layout.css`), with the owner's preferences: `>>` side arrows, 3px between replies,
//! 2px box padding, `8px 28px` comment margins, 7px after the checkbox, no `[–]` hide button,
//! no `[+]` before backlinks, no WEBM/MP4 badges.
//!
//! A post is drawn in one of three [`PostMode`]s: in the list, inlined under a quote or
//! backlink (XT Quote Inlining, recursive) or in the floating hover preview (no hit boxes, so
//! the preview never takes the pointer from the link under it). Inlined posts and previews can
//! also show posts from outside the thread (archived copies of dead quotes, cross-thread
//! posts), described by a [`PostSrc`].
//!
//! CSS floats do not exist in GPUI: the thumbnail sits in a row beside the comment (text does
//! not flow back under a short thumbnail).

use std::rc::Rc;
use std::sync::Arc;

use app_core::comment_ast::poster_id_color;
use app_core::format::FileInfoPart;
use app_core::quotes::format_backlink;
use gpui::{
    AnyElement, App, FontWeight, InteractiveElement, IntoElement, ParentElement, RenderImage,
    StatefulInteractiveElement, Styled, Window, div, img, prelude::*, px,
};

use crate::comment_render::{
    CommentEnv, CommentLayout, CommentRenderCtx, LinkHandler, LinkHoverHandler, layout_comment,
    render_comment, split_after_links,
};
use crate::media_model::{MediaKind, expand_bounds, fit_size};
use crate::media_view::{self, DrawMode, MediaCtx, MediaFile};
use crate::post_menu::PostAction;
use crate::quote_model::{Fetch, InlineSlot, InlineTarget};
use crate::theme::{CssColor, layout};
use crate::thread_model::{
    CapcodeKind, OP_THUMB_MAX_PX, REPLY_THUMB_MAX_PX, Row, RowKind, ThreadData, ThreadPost,
    file_info_parts, has_file, media_url, post_info, stub_text, thumb_size,
};
use crate::thread_view::{
    PostHost, PreviewTarget, SCROLLBAR_WIDTH_PX, StatusBanner, ThreadEvent, ThreadFrame,
    ThreadView, archived_layout_id, cross_layout_id,
};
use crate::thumbs::{self, ThumbStatus};
use crate::widgets::tooltip;

/// Side-arrow column (`.sideArrows { margin: 0 4px 0 2px }`).
const SIDE_ARROWS_ML_PX: f32 = 2.0;
const SIDE_ARROWS_MR_PX: f32 = 4.0;
/// `.fileText { margin-left: 20px }`, `.fileThumb { margin: 3px 20px 5px }`.
const FILE_MARGIN_X_PX: f32 = 20.0;
/// `.post.op { margin: 2px 0 4px }`.
const OP_MARGIN_TOP_PX: f32 = 2.0;
const OP_MARGIN_BOTTOM_PX: f32 = 4.0;
/// `.post.reply { padding: 2px }`.
const REPLY_PADDING_PX: f32 = 2.0;
/// `.quote-thread-children { margin-left: 22px; padding-left: 10px; border-left: 2px }`.
const THREAD_INDENT_MARGIN_PX: f32 = 22.0;
const THREAD_INDENT_BORDER_PX: f32 = 2.0;
const THREAD_INDENT_PADDING_PX: f32 = 10.0;
pub(crate) const THREAD_INDENT_PX: f32 =
    THREAD_INDENT_MARGIN_PX + THREAD_INDENT_BORDER_PX + THREAD_INDENT_PADDING_PX;
/// `.post.qphl { outline: 2px solid var(--you-highlight) }`.
const QPHL_WIDTH_PX: f32 = 2.0;

fn rgb(c: CssColor) -> gpui::Rgba {
    c.to_gpui()
}

/// Where a post is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PostMode {
    List,
    Inline,
    Preview,
}

/// A rendered instance of a post: its host identity and mode.
#[derive(Clone)]
pub(crate) struct PostCtx {
    pub host: PostHost,
    pub mode: PostMode,
}

impl PostCtx {
    fn interactive(&self) -> bool {
        self.mode != PostMode::Preview
    }
}

/// A post and the thread its links refer to.
pub(crate) struct PostSrc<'a> {
    pub tp: &'a ThreadPost,
    /// The thread the post's quotes, backlinks and poster ID counts refer to.
    pub thread: &'a ThreadData,
    /// Cache key of the comment layout of a post from outside the thread (`None`: a post of
    /// this thread, cached by number).
    pub remote_id: Option<u64>,
    /// `Archived copy from …` / `/g/ thread 123` above the post.
    pub label: Option<String>,
}

impl<'a> PostSrc<'a> {
    pub fn local(tp: &'a ThreadPost, thread: &'a ThreadData) -> Self {
        Self {
            tp,
            thread,
            remote_id: None,
            label: None,
        }
    }
}

fn note(p: &'static crate::theme::ThemePalette, text: impl Into<gpui::SharedString>) -> AnyElement {
    div()
        .px(px(6.0))
        .py(px(2.0))
        .text_size(px(12.0))
        .italic()
        .text_color(rgb(p.text_muted))
        .child(text.into())
        .into_any_element()
}

impl ThreadFrame {
    pub(crate) fn render_item(&self, ix: usize, window: &mut Window, cx: &mut App) -> AnyElement {
        if ix == 0 {
            return self.render_toolbar();
        }
        match self.rows.get(ix - 1) {
            Some(row) => self.render_row(*row, window, cx),
            None => div()
                .h(px(layout::APP_CONTENT_PADDING_BOTTOM_PX))
                .into_any_element(),
        }
    }

    fn row_frame(&self, depth: u16) -> gpui::Div {
        let indent = f32::from(depth) * THREAD_INDENT_PX;
        let mut row = div()
            .relative()
            .w_full()
            .flex()
            .flex_row()
            .items_start()
            .pl(px(layout::APP_CONTENT_PADDING_X_PX + indent))
            .pr(px(SCROLLBAR_WIDTH_PX + 2.0));
        // Quote Threading guide lines, one per level (they join across rows).
        for level in 0..depth {
            let left = layout::APP_CONTENT_PADDING_X_PX
                + f32::from(level) * THREAD_INDENT_PX
                + THREAD_INDENT_MARGIN_PX;
            row = row.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(left))
                    .w(px(THREAD_INDENT_BORDER_PX))
                    .bg(rgb(self.palette.border_subtle)),
            );
        }
        row
    }

    fn side_arrows(&self) -> gpui::Div {
        div()
            .flex_none()
            .ml(px(SIDE_ARROWS_ML_PX))
            .mr(px(SIDE_ARROWS_MR_PX))
            .text_color(rgb(self.palette.xt_side_arrows))
            .child(">>")
    }

    fn render_row(&self, row: Row, window: &mut Window, cx: &mut App) -> AnyElement {
        let tp = &self.data.posts[row.post];
        let is_op = row.post == 0;
        let mut frame = self.row_frame(row.depth).id(("post-row", tp.no()));
        if !is_op {
            frame = frame.child(self.side_arrows());
        }
        let body = match row.kind {
            RowKind::Stub => self.render_stub(tp),
            RowKind::Post => self.render_post(
                &PostSrc::local(tp, &self.data),
                &PostCtx {
                    host: PostHost::list(tp.no()),
                    mode: PostMode::List,
                },
                window,
                cx,
            ),
        };
        let frame = frame.child(body);
        let line = self.line_before == Some(tp.no());
        let summary = is_op.then(|| self.prune_summary.clone()).flatten();
        if !line && summary.is_none() {
            return frame.into_any_element();
        }
        let mut col = div().flex().flex_col().w_full();
        if line {
            // XT `#unread-line`: a rule between read and unread posts.
            col = col.child(
                div()
                    .id(("unread-line", tp.no()))
                    .mx(px(layout::APP_CONTENT_PADDING_X_PX))
                    .mr(px(SCROLLBAR_WIDTH_PX + 2.0))
                    .my(px(8.0))
                    .h(px(0.0))
                    .border_t_1()
                    .border_color(rgb(self.palette.accent_quoting_you))
                    .tooltip(tooltip("Unread posts below", self.palette)),
            );
        }
        col = col.child(frame);
        if let Some(text) = summary {
            let view = self.view.clone();
            col = col.child(
                div()
                    .id("prune-summary")
                    .ml(px(layout::APP_CONTENT_PADDING_X_PX + 8.0))
                    .mt(px(4.0))
                    .mb(px(6.0))
                    .text_color(rgb(self.palette.text_muted))
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |v, cx| v.toggle_prune(cx));
                    })
                    .child(text),
            );
        }
        col.into_any_element()
    }

    // -------------------------------------------------------------- toolbar --

    fn bracket_button(
        &self,
        id: &'static str,
        label: impl Into<gpui::SharedString>,
        tip: &'static str,
        active: bool,
        on_click: impl Fn(&mut ThreadView, &mut gpui::Context<ThreadView>) + 'static,
    ) -> AnyElement {
        let p = self.palette;
        let view = self.view.clone();
        let label = label.into();
        div()
            .id(id)
            .flex()
            .flex_row()
            .child("[")
            .child(
                div()
                    .text_color(rgb(p.text_link))
                    .cursor_pointer()
                    .hover(|s| s.text_color(rgb(p.text_link_hover)).underline())
                    .when(active, |d| d.font_weight(FontWeight::BOLD))
                    .child(label),
            )
            .child("]")
            .tooltip(tooltip(tip, p))
            .on_click(move |_, _, cx| {
                let _ = view.update(cx, |v, cx| on_click(v, cx));
            })
            .into_any_element()
    }

    fn render_toolbar(&self) -> AnyElement {
        let p = self.palette;
        let s = &self.stats;
        let mut badges: Vec<&'static str> = Vec::new();
        if s.sticky {
            badges.push("Sticky");
        }
        if s.closed {
            badges.push("Closed");
        }
        if s.archived {
            badges.push("Archived");
        }
        let media = self.data.posts.iter().filter(|p| has_file(&p.post)).count();
        let left = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .child(self.bracket_button(
                "tb-return",
                "Return",
                "Back to the board",
                false,
                |v, cx| v.return_to_board(cx),
            ))
            .child(self.bracket_button(
                "tb-bottom",
                "Bottom",
                "Scroll to the last post",
                false,
                |v, cx| v.scroll_to_bottom(cx),
            ))
            .child(div().text_color(rgb(p.text_muted)).child(s.text()))
            .children(badges.into_iter().map(|b| {
                div()
                    .px(px(4.0))
                    .rounded(px(3.0))
                    .border_1()
                    .border_color(rgb(p.border_strong))
                    .text_color(rgb(p.text_error))
                    .text_size(px(11.0))
                    .child(b)
            }));
        let prune = self.settings.reply_pruning.then(|| {
            let on = self.prune_on;
            self.bracket_button(
                "tb-prune",
                format!("Show last {}", self.settings.max_replies),
                "Reply Pruning: hide old replies in long threads",
                on,
                |v, cx| v.toggle_prune(cx),
            )
        });
        let right = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .children(prune)
            .child(self.bracket_button(
                "tb-threading",
                "Threading",
                "Quote threading: nest replies under the post they quote ( Shift+T )",
                self.settings.quote_threading,
                |v, cx| v.toggle_threading(cx),
            ))
            .child(self.bracket_button(
                "tb-expand",
                if self.media.borrow().expanded.any() {
                    "Contract All"
                } else {
                    "Expand All"
                },
                "Expand or contract all images ( E )",
                false,
                |v, cx| v.toggle_expand_all(cx),
            ))
            .child(self.bracket_button(
                "tb-gallery",
                format!("Gallery ({media})"),
                "Open the gallery ( g )",
                false,
                |v, cx| v.send(ThreadEvent::OpenGallery(None), cx),
            ));
        let mut col = div()
            .flex()
            .flex_col()
            .ml(px(layout::APP_CONTENT_PADDING_X_PX))
            .mr(px(SCROLLBAR_WIDTH_PX + 2.0))
            .pt(px(layout::APP_CONTENT_PADDING_TOP_PX))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .items_center()
                    .flex_wrap()
                    .gap(px(6.0))
                    .pb(px(2.0))
                    .mb(px(4.0))
                    .border_b_1()
                    .border_color(rgb(p.hr_color))
                    .child(left)
                    .child(right),
            );
        if let Some(banner) = &self.banner {
            col = col.child(self.render_banner(banner));
        }
        col.into_any_element()
    }

    /// The archived / 404 banner under the toolbar (`.thread-status-banner`).
    fn render_banner(&self, banner: &StatusBanner) -> AnyElement {
        let p = self.palette;
        let dead = matches!(banner, StatusBanner::Dead404 { .. });
        let link = |id: &'static str, label: String| {
            div()
                .id(id)
                .ml(px(8.0))
                .text_color(rgb(p.text_link))
                .cursor_pointer()
                .hover(|s| s.text_color(rgb(p.text_link_hover)).underline())
                .child(label)
        };
        let mut row = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .mb(px(4.0))
            .px(px(8.0))
            .py(px(4.0))
            .border_1();
        row = if dead {
            row.bg(rgb(p.banner_dead_bg))
                .border_color(rgb(p.banner_dead_border))
                .text_color(rgb(p.banner_dead_fg))
        } else {
            row.bg(rgb(p.banner_arch_bg))
                .border_color(rgb(p.banner_arch_border))
                .text_color(rgb(p.banner_arch_fg))
        };
        match banner {
            StatusBanner::Archived4chan => {
                row = row.child("Thread archived \u{2014} auto-update stopped.");
            }
            StatusBanner::Dead404 { loading, error } => {
                row = row.child("Thread 404 \u{2014} pruned or deleted. Auto-update stopped.");
                let view = self.view.clone();
                row = row.child(
                    link(
                        "banner-archive",
                        if *loading {
                            "Loading from Archive\u{2026}".to_owned()
                        } else {
                            "[Load from Archive]".to_owned()
                        },
                    )
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |v, cx| v.load_archive(cx));
                    }),
                );
                let view = self.view.clone();
                row = row.child(link("banner-retry", "[Retry]".to_owned()).on_click(
                    move |_, _, cx| {
                        let _ = view.update(cx, |v, cx| v.retry_live(cx));
                    },
                ));
                if let Some(e) = error {
                    row = row.child(div().ml(px(8.0)).child(format!("({e})")));
                }
            }
            StatusBanner::ArchivedCopy {
                name,
                live_not_found,
                url,
            } => {
                row = row.child(if *live_not_found {
                    format!(
                        "Thread 404'd on 4chan. Read-only copy from {name} ({} posts).",
                        self.data.posts.len()
                    )
                } else {
                    format!(
                        "Read-only copy from {name} ({} posts).",
                        self.data.posts.len()
                    )
                });
                if let Some(url) = url.clone() {
                    let view = self.view.clone();
                    row = row.child(link("banner-source", format!("[Open on {name}]")).on_click(
                        move |_, _, cx| {
                            let _ = view
                                .update(cx, |v, cx| v.send(ThreadEvent::OpenUrl(url.clone()), cx));
                        },
                    ));
                }
            }
        }
        row.into_any_element()
    }

    // ----------------------------------------------------------------- stub --

    fn render_stub(&self, tp: &ThreadPost) -> AnyElement {
        let p = self.palette;
        let no = tp.no();
        let eff = self.hiding.hidden.get(&no);
        let reason = eff.map(|e| e.reason.as_str()).unwrap_or("");
        let manual = eff.is_some_and(|e| e.manual);
        let (text, tip) = stub_text(&tp.post, reason, self.settings.filter_reason);
        let view = self.view.clone();
        let view_menu = self.view.clone();
        let mut stub = div()
            .id(("post-stub", no))
            .flex()
            .flex_row()
            .items_center()
            .mb(px(layout::REPLY_GAP_PX))
            .p(px(REPLY_PADDING_PX))
            .text_color(rgb(p.text_primary))
            .child(
                div()
                    .id(("stub-reveal", no))
                    .mr(px(3.0))
                    .text_color(rgb(p.text_link))
                    .cursor_pointer()
                    .hover(|s| s.text_color(rgb(p.text_link_hover)))
                    .tooltip(tooltip(
                        if manual { "Unhide post" } else { "Reveal post" },
                        p,
                    ))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let _ = view.update(cx, |v, cx| v.stub_clicked(no, cx));
                    })
                    .child("[+]"),
            )
            .child(div().text_color(rgb(p.text_muted)).child(text))
            .child(
                div()
                    .id(("stub-menu", no))
                    .ml(px(3.0))
                    .px(px(1.0))
                    .flex()
                    .items_center()
                    .opacity(0.6)
                    .cursor_pointer()
                    .hover(|s| s.opacity(1.0))
                    .tooltip(tooltip("Post menu", p))
                    .on_click(move |e, _, cx| {
                        cx.stop_propagation();
                        let at = (e.position().x.as_f32(), e.position().y.as_f32());
                        let _ = view_menu.update(cx, |v, cx| v.open_post_menu(no, at, cx));
                    })
                    .child(crate::icons::angle_down(rgb(p.text_primary).into(), 11.0)),
            );
        if let Some(tip) = tip {
            stub = stub.tooltip(tooltip(tip, p));
        }
        stub.into_any_element()
    }

    // ----------------------------------------------------------------- post --

    /// Whether `src` is a post of (or an archived copy of a post from) this thread.
    fn is_this_thread(&self, src: &PostSrc<'_>) -> bool {
        src.thread.board == self.board && src.thread.thread_no == self.thread_no
    }

    fn comment_layout(&self, src: &PostSrc<'_>) -> Rc<CommentLayout> {
        let no = src.tp.no();
        let cache = match src.remote_id {
            None => &self.layouts,
            Some(_) => &self.remote_layouts,
        };
        let cache_key = src.remote_id.unwrap_or(no);
        if let Some(l) = cache.borrow().get(&cache_key) {
            return Rc::clone(l);
        }
        let data = src.thread;
        let this_thread = self.is_this_thread(src);
        let your = &self.your;
        let present = |n: u64| data.has(n) || n == no;
        let you = |n: u64| this_thread && your.contains(&n);
        let layout = Rc::new(layout_comment(
            &src.tp.parsed.nodes,
            &CommentEnv {
                board: &data.board,
                thread_no: data.thread_no,
                present: &present,
                you: &you,
                options: self.comment_options,
            },
        ));
        cache.borrow_mut().insert(cache_key, Rc::clone(&layout));
        layout
    }

    fn link_handler(&self, host: &PostHost) -> LinkHandler {
        let view = self.view.clone();
        let host = host.clone();
        Rc::new(move |target, link, mods, _window, cx: &mut App| {
            let target = target.clone();
            let _ = view.update(cx, |v, cx| v.on_link(&host, &target, link, mods, cx));
        })
    }

    fn hover_handler(&self, key: u64) -> LinkHoverHandler {
        let view = self.view.clone();
        Rc::new(move |block, link, pos, _window, cx: &mut App| {
            let target = link.map(|(_, t)| t.clone());
            let _ = view.update(cx, |v, cx| {
                v.comment_link_hover(key, block, target, pos, cx)
            });
        })
    }

    pub(crate) fn render_post(
        &self,
        src: &PostSrc<'_>,
        pc: &PostCtx,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let p = self.palette;
        let tp = src.tp;
        let no = tp.no();
        let post = &tp.post;
        let is_op = post.resto == 0 || no == src.thread.thread_no;
        let list = pc.mode == PostMode::List;
        let this_thread = self.is_this_thread(src);
        let is_own = this_thread && self.your.contains(&no);
        let quotes_you = this_thread && tp.parsed.quoted_nos.iter().any(|q| self.your.contains(q));
        let highlighted = list && (self.highlighted == Some(no) || self.selected == Some(no));
        let filter_highlight = list && self.hiding.highlighted.contains(&no);
        let qphl = list && self.quote_target == Some(no);

        let header = self.render_header(src, pc, is_op, cx);
        let backlink_inlines = self.render_backlink_inlines(pc, window, cx);
        let comment = self.render_comment_block(src, pc, window, cx);
        let file = has_file(post).then(|| self.render_file_line(src, pc));
        let show_media = has_file(post) && !self.settings.werk_tyme;
        let expanded = show_media
            .then(|| self.render_expanded(src, pc, is_op, window, cx))
            .flatten();
        let thumb = (show_media && expanded.is_none())
            .then(|| self.render_thumb(src, pc, is_op, window, cx));
        let bottom_backlinks = self.settings.bottom_backlinks;

        let mut content = div().flex().flex_col().min_w_0();
        if let Some(label) = &src.label {
            content = content.child(
                div()
                    .px(px(4.0))
                    .text_size(px(12.0))
                    .text_color(rgb(p.text_muted))
                    .child(label.clone()),
            );
        }
        if is_op {
            // `.op`: file first, then post info and comment beside the thumbnail.
            if let Some(file) = file {
                content = content.child(file);
            }
            // `.fileThumb.expanded { float: none; display: block }`: its own line.
            if let Some(expanded) = expanded {
                content = content.child(expanded);
            }
            let column = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w_0()
                .child(header)
                .children(backlink_inlines)
                .child(comment);
            match thumb {
                Some(thumb) => {
                    content = content.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .child(thumb)
                            .child(column),
                    )
                }
                None => content = content.child(column),
            }
        } else {
            content = content.child(header).children(backlink_inlines);
            if let Some(file) = file {
                content = content.child(file);
            }
            if let Some(expanded) = expanded {
                content = content.child(expanded);
            }
            match thumb {
                Some(thumb) => {
                    content = content.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .child(thumb)
                            .child(div().flex_1().min_w_0().child(comment)),
                    )
                }
                None => content = content.child(comment),
            }
        }
        if bottom_backlinks && let Some(bl) = self.render_backlinks(src, pc) {
            content = content.child(div().mx(px(4.0)).text_size(px(12.0)).child(bl));
        }

        let mut boxed = div().id(("post", no)).relative().min_w_0().child(content);
        match pc.mode {
            PostMode::List if is_op => {
                boxed = boxed
                    .flex_1()
                    .mt(px(OP_MARGIN_TOP_PX))
                    .mb(px(OP_MARGIN_BOTTOM_PX));
                if highlighted {
                    boxed = boxed.bg(rgb(p.bg_highlight));
                }
            }
            PostMode::List => {
                boxed = boxed
                    .flex_shrink_1()
                    .mb(px(layout::REPLY_GAP_PX))
                    .p(px(REPLY_PADDING_PX))
                    .bg(rgb(if highlighted {
                        p.bg_highlight
                    } else {
                        p.bg_surface
                    }))
                    .border_r_1()
                    .border_b_1()
                    .border_color(rgb(if highlighted {
                        p.border_post_highlight
                    } else {
                        p.xt_reply_border
                    }));
            }
            // `.inline-quote-wrap .post { margin: 0 }`; the wrap draws the frame.
            PostMode::Inline => boxed = boxed.p(px(REPLY_PADDING_PX)),
            PostMode::Preview => {}
        }
        // `.quotesYou` solid / `.yourPost` dashed 3px left border (in --you-highlight).
        if quotes_you || is_own {
            let mut bar = div()
                .absolute()
                .top_0()
                .bottom_0()
                .left_0()
                .w(px(3.0))
                .border_l_3()
                .border_color(rgb(p.you_highlight));
            if is_own && !quotes_you {
                bar = bar.border_dashed();
            }
            boxed = boxed.pl(px(REPLY_PADDING_PX + 3.0)).child(bar);
        }
        // `.post-filtered-highlight { box-shadow: inset 5px 0 var(--filter-highlight) }`
        if filter_highlight {
            boxed = boxed.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .w(px(5.0))
                    .bg(rgb(p.filter_highlight)),
            );
        }
        // XT Quote Highlighting (`.qphl`): border only, the background is left alone.
        if qphl {
            boxed = boxed.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .border(px(QPHL_WIDTH_PX))
                    .border_color(rgb(p.you_highlight)),
            );
        }
        boxed.into_any_element()
    }

    fn render_comment_block(
        &self,
        src: &PostSrc<'_>,
        pc: &PostCtx,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let base = self.comment_layout(src);
        let key = pc.host.key;
        let open = if pc.interactive() {
            self.inlines.quote_slots(key)
        } else {
            Vec::new()
        };
        let open_ids: Vec<u16> = open.iter().map(|(l, _)| *l).collect();
        let (layout, after) = if open.is_empty() {
            (base, Vec::new())
        } else {
            let (split, after) = split_after_links(&base, &open_ids);
            (Rc::new(split), after)
        };
        if key != src.tp.no() || !after.is_empty() || src.remote_id.is_some() {
            // What `selected_text` copies from for this rendered instance.
            self.shown.borrow_mut().insert(key, Rc::clone(&layout));
        } else {
            self.shown.borrow_mut().remove(&key);
        }
        let this_thread = self.is_this_thread(src);
        let hiding = Rc::clone(&self.hiding);
        let revealed = Rc::clone(&self.revealed);
        let hidden = move |n: u64| this_thread && hiding.is_hidden(n, &revealed);
        let blocks = render_comment(
            &layout,
            &CommentRenderCtx {
                key,
                palette: self.palette,
                reveal_spoilers: self.settings.reveal_text_spoilers,
                hidden: &hidden,
                interaction: Rc::clone(&self.interaction),
                on_link: self.link_handler(&pc.host),
                repaint: Rc::clone(&self.repaint),
                on_link_hover: pc.interactive().then(|| self.hover_handler(key)),
                open_links: &open_ids,
                interactive: pc.interactive(),
            },
        );
        let mut children: Vec<AnyElement> = Vec::with_capacity(blocks.len() + after.len());
        for (bi, block) in blocks.into_iter().enumerate() {
            children.push(block);
            for (_, link) in after.iter().filter(|(b, _)| *b == bi) {
                if let Some((_, target)) = open.iter().find(|(l, _)| l == link) {
                    children.push(self.render_inline(
                        InlineSlot::quote(key, *link),
                        *target,
                        pc,
                        window,
                        cx,
                    ));
                }
            }
        }
        div()
            .flex()
            .flex_col()
            .my(px(layout::COMMENT_PADDING_Y_PX))
            .mx(px(layout::COMMENT_PADDING_X_PX))
            .children(children)
            .into_any_element()
    }

    /// Inlined backlinks of a rendered post, newest first, right below its post info.
    fn render_backlink_inlines(
        &self,
        pc: &PostCtx,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<AnyElement> {
        if !pc.interactive() {
            return Vec::new();
        }
        self.inlines
            .backlink_slots(pc.host.key)
            .into_iter()
            .map(|(src, target)| {
                self.render_inline(
                    InlineSlot::backlink(pc.host.key, src),
                    target,
                    pc,
                    window,
                    cx,
                )
            })
            .collect()
    }

    /// `.inline-quote-wrap`: a post inlined at `slot` of the post `parent`.
    fn render_inline(
        &self,
        slot: InlineSlot,
        target: InlineTarget,
        parent: &PostCtx,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let p = self.palette;
        let no = match target {
            InlineTarget::Post(n) | InlineTarget::Archived(n) => n,
        };
        let pc = PostCtx {
            host: parent.host.child(slot, no),
            mode: PostMode::Inline,
        };
        let body = match target {
            InlineTarget::Post(n) => match self.data.get(n) {
                Some(tp) => self.render_post(&PostSrc::local(tp, &self.data), &pc, window, cx),
                None => note(p, format!("Post No.{n} is not in this thread")),
            },
            InlineTarget::Archived(n) => self.render_archived(n, &pc, window, cx),
        };
        div()
            .id(("inline", pc.host.key))
            .flex()
            .flex_col()
            .my(px(2.0))
            .px(px(2.0))
            .py(px(1.0))
            .border_1()
            .border_color(rgb(p.xt_inline_border))
            .child(body)
            .into_any_element()
    }

    /// The archived copy of dead quote `no`, or its lookup state.
    fn render_archived(
        &self,
        no: u64,
        pc: &PostCtx,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let p = self.palette;
        let state = self.archived.borrow().get(&no).cloned();
        match state {
            None | Some(Fetch::Loading) => {
                note(p, format!("Looking up >>{no} in the archive\u{2026}"))
            }
            Some(Fetch::Missing(_)) => note(p, format!(">>{no} is not in the archive.")),
            Some(Fetch::Failed(e)) => note(p, format!("Archive lookup of >>{no} failed: {e}")),
            Some(Fetch::Ready(copy)) => {
                let Some(tp) = copy.data.posts.first() else {
                    return note(p, format!(">>{no} is not in the archive."));
                };
                // A post deleted from this thread links like the thread's own posts.
                let thread = if copy.thread_no == self.thread_no {
                    &*self.data
                } else {
                    &*copy.data
                };
                self.render_post(
                    &PostSrc {
                        tp,
                        thread,
                        remote_id: Some(archived_layout_id(&self.board, no)),
                        label: Some(format!("Archived copy from {}", copy.archive_name)),
                    },
                    pc,
                    window,
                    cx,
                )
            }
        }
    }

    /// Content of the floating hover preview for `target`.
    pub(crate) fn render_preview(
        &self,
        target: &PreviewTarget,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let p = self.palette;
        let pc = |no: u64| PostCtx {
            host: PostHost::preview(no),
            mode: PostMode::Preview,
        };
        match target {
            PreviewTarget::Post(no) => match self.data.get(*no) {
                Some(tp) => self.render_post(&PostSrc::local(tp, &self.data), &pc(*no), window, cx),
                None => note(p, format!("Post No.{no} is not in this thread")),
            },
            PreviewTarget::Archived(no) => self.render_archived(*no, &pc(*no), window, cx),
            PreviewTarget::Cross {
                board,
                thread_no,
                post_no,
            } => {
                let state = self
                    .cross
                    .borrow()
                    .get(&(board.clone(), *thread_no))
                    .cloned();
                match state {
                    None | Some(Fetch::Loading) => {
                        note(p, format!("Loading /{board}/ thread {thread_no}\u{2026}"))
                    }
                    Some(Fetch::Missing(_)) => note(
                        p,
                        format!("/{board}/ thread {thread_no} was not found (404)."),
                    ),
                    Some(Fetch::Failed(e)) => note(
                        p,
                        format!("/{board}/ thread {thread_no} could not be loaded: {e}"),
                    ),
                    Some(Fetch::Ready(data)) => match data.get(*post_no) {
                        Some(tp) => self.render_post(
                            &PostSrc {
                                tp,
                                thread: &data,
                                remote_id: Some(cross_layout_id(board, *thread_no, *post_no)),
                                label: Some(format!("/{board}/ thread {thread_no}")),
                            },
                            &pc(*post_no),
                            window,
                            cx,
                        ),
                        None => note(
                            p,
                            format!(
                                "Post No.{post_no} is not in /{board}/ thread {thread_no} (deleted?)."
                            ),
                        ),
                    },
                }
            }
        }
    }

    /// `.postInfo`: ♡, checkbox, subject, name block, date, `No.`, `▼`, backlinks.
    fn render_header(
        &self,
        src: &PostSrc<'_>,
        pc: &PostCtx,
        is_op: bool,
        cx: &mut App,
    ) -> AnyElement {
        let p = self.palette;
        let no = src.tp.no();
        let post = &src.tp.post;
        let list = pc.mode == PostMode::List;
        let interactive = pc.interactive();
        let this_thread = self.is_this_thread(src);
        let info = post_info(
            post,
            &src.thread.board,
            &self.settings,
            self.tz_offset,
            self.now_ms,
        );
        let mut row = div().flex().flex_row().flex_wrap().items_center().min_w_0();

        if is_op && list {
            let watched = self.watched;
            let view = self.view.clone();
            row = row.child(
                div()
                    .id("op-watch")
                    .mr(px(2.0))
                    .text_size(px(11.0 * 96.0 / 72.0))
                    .line_height(px(15.0))
                    .text_color(rgb(if watched { p.text_error } else { p.text_muted }))
                    .cursor_pointer()
                    .hover(|s| s.text_color(rgb(p.text_error)))
                    .tooltip(tooltip(
                        if watched {
                            "Unwatch thread"
                        } else {
                            "Watch thread"
                        },
                        p,
                    ))
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |v, cx| v.watch_op(cx));
                    })
                    .child(if watched { "\u{2665}" } else { "\u{2661}" }),
            );
        }

        // `.postCheckbox { margin: 3px 7px 3px 4px }` (list posts only).
        if list {
            let checked = self.checked.contains(&no);
            let view = self.view.clone();
            row = row.child(
                div()
                    .id(("post-check", no))
                    .flex_none()
                    .w(px(13.0))
                    .h(px(13.0))
                    .my(px(3.0))
                    .ml(px(4.0))
                    .mr(px(layout::POST_CHECKBOX_GAP_PX))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(2.0))
                    .border_1()
                    .border_color(rgb(p.border_select))
                    .bg(rgb(p.bg_input))
                    .text_size(px(10.0))
                    .text_color(rgb(p.text_primary))
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |v, cx| v.toggle_checked(no, cx));
                    })
                    .when(checked, |d| d.child("\u{2713}")),
            );
        } else {
            row = row.child(div().w(px(4.0)));
        }

        let gap = || div().w(px(4.0));
        if let Some(sub) = info.subject {
            row = row
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgb(p.text_subject))
                        .child(sub),
                )
                .child(gap());
        }
        row = row.child(
            div()
                .font_weight(FontWeight::BOLD)
                .text_color(rgb(p.text_name))
                .child(info.name),
        );
        if let Some(trip) = info.trip {
            row = row
                .child(gap())
                .child(div().text_color(rgb(p.text_trip)).child(trip));
        }
        if let Some((label, kind)) = info.capcode {
            let c = match kind {
                CapcodeKind::Mod => p.badge_mod,
                CapcodeKind::Admin => p.badge_admin,
                CapcodeKind::Founder => p.badge_founder,
                CapcodeKind::Developer => p.badge_developer,
                CapcodeKind::Manager => p.badge_manager,
                CapcodeKind::Verified => p.badge_verified,
                CapcodeKind::Other => p.badge_capcode,
            };
            row = row.child(gap()).child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_color(rgb(c))
                    .child(label),
            );
        }
        if this_thread && self.your.contains(&no) {
            row = row
                .child(gap())
                .child(div().text_color(rgb(p.badge_you)).child("(You)"));
        }
        // XT Mark New IPs: `(N)` on posts from a new IP.
        if this_thread
            && let Some(app_core::xt_config::IpMark::New(n)) = self.ip_marks.get(&no).copied()
        {
            let mut counter = div()
                .id(("ip-counter", no))
                .text_color(rgb(p.text_muted))
                .child(format!("({n})"));
            if interactive {
                counter = counter.tooltip(tooltip(
                    format!(
                        "This is the {} IP in the thread.",
                        app_core::xt_config::ordinal(n)
                    ),
                    p,
                ));
            }
            row = row.child(gap()).child(counter);
        }
        if let Some(id) = info.poster_id {
            let colors = poster_id_color(&id);
            let count = src.thread.id_counts.get(&id).copied().unwrap_or(1);
            let mut badge = div()
                .id(("poster-id", no))
                .px(px(4.0))
                .rounded(px(6.0))
                .bg(gpui::Rgba {
                    r: f32::from(colors.r) / 255.0,
                    g: f32::from(colors.g) / 255.0,
                    b: f32::from(colors.b) / 255.0,
                    a: 1.0,
                })
                .text_color(if colors.fg == "#111" {
                    rgb(CssColor::hex(0x111111))
                } else {
                    rgb(CssColor::hex(0xf5f5f5))
                })
                .child(format!("ID: {id}"));
            if interactive && self.settings.count_posts_by_id {
                let s = if count == 1 { "" } else { "s" };
                badge = badge.tooltip(tooltip(format!("{count} post{s} by this ID"), p));
            }
            row = row.child(gap()).child(badge);
        }
        if let Some(flag) = info.flag {
            row = row.child(gap()).child(self.render_flag(
                no,
                &flag.url,
                flag.title,
                interactive,
                cx,
            ));
        }
        row = row.child(gap());
        let mut date = div().id(("post-date", no)).child(info.date_text);
        if interactive && !info.date_title.is_empty() {
            date = date.tooltip(tooltip(info.date_title, p));
        }
        row = row.child(date).child(gap());

        // `No.` (link to the post) + number (quote into the Quick Reply, Step 5.4).
        let view_no = self.view.clone();
        let view_num = self.view.clone();
        let post_no_clickable = interactive && this_thread && self.data.has(no);
        row = row.child(
            div()
                .flex()
                .flex_row()
                .text_color(rgb(p.xt_postnum))
                .child(
                    div()
                        .id(("post-no", no))
                        .when(post_no_clickable, |d| {
                            d.cursor_pointer()
                                .hover(|s| s.text_color(rgb(p.text_link_hover)))
                                .tooltip(tooltip("Link to this post", p))
                                .on_click(move |_, _, cx| {
                                    let _ = view_no.update(cx, |v, cx| v.jump_to_post(no, cx));
                                })
                        })
                        .child("No."),
                )
                .child(
                    div()
                        .id(("post-num", no))
                        .when(post_no_clickable, |d| {
                            d.cursor_pointer()
                                .hover(|s| s.text_color(rgb(p.text_link_hover)))
                                .tooltip(tooltip("Reply to this post", p))
                                .on_click(move |_, _, cx| {
                                    let _ = view_num.update(cx, |v, cx| v.quote_in_qr(no, cx));
                                })
                        })
                        .child(no.to_string()),
                ),
        );

        // Deleted on 4chan since loaded (thread updater), file deleted.
        if this_thread && src.thread.deleted.contains(&no) {
            row = row
                .child(gap())
                .child(div().text_color(rgb(p.text_error)).child("[Deleted]"));
        }
        if post.filedeleted == Some(1) && post.tim.is_some() {
            row = row
                .child(gap())
                .child(div().text_color(rgb(p.text_muted)).child("[File deleted]"));
        }
        // XT `▼` post menu (Step 5.3). No `[–]` hide button.
        if interactive && this_thread {
            let view_menu = self.view.clone();
            row = row.child(
                div()
                    .id(("post-menu", no))
                    .ml(px(3.0))
                    .px(px(1.0))
                    .flex()
                    .items_center()
                    .opacity(0.6)
                    .cursor_pointer()
                    .hover(|s| s.opacity(1.0))
                    .tooltip(tooltip("Post menu (Filter, Hide, Archive, Copy)", p))
                    .on_click(move |e, _, cx| {
                        let at = (e.position().x.as_f32(), e.position().y.as_f32());
                        let _ = view_menu.update(cx, |v, cx| v.open_post_menu(no, at, cx));
                    })
                    .child(crate::icons::angle_down(rgb(p.text_primary).into(), 11.0)),
            );
        }
        // `.backlink` sits inline right after `No.` and the menu, each link wrapping on
        // its own like the page's inline spans (not as one block that drops a line).
        if !self.settings.bottom_backlinks
            && let Some(items) = self.backlink_items(src, pc)
        {
            row = row.child(div().w(px(3.0))).children(items);
        }
        row.into_any_element()
    }

    /// XT backlinks `>>123` (no `[+]`) in their own wrapping row (Bottom Backlinks).
    fn render_backlinks(&self, src: &PostSrc<'_>, pc: &PostCtx) -> Option<AnyElement> {
        let items = self.backlink_items(src, pc)?;
        Some(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .children(items)
                .into_any_element(),
        )
    }

    /// XT backlinks `>>123` (no `[+]`): hover previews, a click inlines (or jumps).
    fn backlink_items(&self, src: &PostSrc<'_>, pc: &PostCtx) -> Option<Vec<AnyElement>> {
        let no = src.tp.no();
        let list = src.thread.backlinks.get(&no)?;
        let p = self.palette;
        let fmt = &self.settings.backlink_format;
        let show_filtered = self.settings.filtered_backlinks;
        let this_thread = self.is_this_thread(src);
        let interactive = pc.interactive() && this_thread;
        let key = pc.host.key;
        let mut items = Vec::new();
        for &bl in list {
            let hidden = this_thread && self.hiding.is_hidden(bl, &self.revealed);
            if hidden && !show_filtered {
                continue;
            }
            let you = this_thread && self.your.contains(&bl);
            let mut text = format_backlink(fmt, bl);
            if you {
                text.push_str(" (You)");
            }
            let open = interactive && self.inlines.is_open(&InlineSlot::backlink(key, bl));
            let mut item = div()
                .id(("backlink", key.wrapping_mul(1 << 20).wrapping_add(bl)))
                .mr(px(5.0))
                .whitespace_nowrap()
                .text_color(rgb(p.text_quotelink))
                .child(text);
            if interactive {
                let view = self.view.clone();
                let view_hover = self.view.clone();
                let host = pc.host.clone();
                item = item
                    .cursor_pointer()
                    .hover(|s| s.text_color(rgb(p.text_quotelink_hover)).underline())
                    .on_click(move |_, _, cx| {
                        let host = host.clone();
                        let _ = view.update(cx, |v, cx| v.backlink_clicked(&host, bl, cx));
                    })
                    .on_hover(move |hovered, window, cx| {
                        let pos = window.mouse_position();
                        let hovered = *hovered;
                        let _ = view_hover
                            .update(cx, |v, cx| v.backlink_hover(key, bl, hovered, pos, cx));
                    });
            }
            if you {
                item = item.font_weight(FontWeight::BOLD);
            }
            if open {
                // `.backlink.inline-open { opacity: .7 }`
                item = item.opacity(0.7);
            }
            if hidden {
                item = item.line_through().opacity(0.45);
            }
            items.push(item.into_any_element());
        }
        (!items.is_empty()).then_some(items)
    }

    fn render_flag(
        &self,
        no: u64,
        url: &str,
        title: String,
        interactive: bool,
        cx: &mut App,
    ) -> AnyElement {
        let p = self.palette;
        let (image, start) = self.flags.borrow_mut().get_or_start(url);
        if start {
            let (core, handle) = {
                let s = self.shared.borrow();
                (s.core.clone(), s.runtime.clone())
            };
            if let (Some(core), Some(handle)) = (core, handle) {
                let url = url.to_owned();
                let flags = Rc::clone(&self.flags);
                let view = self.view.clone();
                let task = crate::runtime::spawn_on(
                    &handle,
                    crate::flags::load_flag(core.chan.clone(), url.clone()),
                );
                cx.spawn(async move |cx| {
                    let result = task.await.ok().and_then(Result::ok);
                    cx.update(|cx| {
                        flags.borrow_mut().finish(&url, result);
                        let _ = view.update(cx, |_, cx| cx.notify());
                    });
                })
                .detach();
            }
        }
        let el = match image {
            Some(img_data) => img(img_data).w(px(16.0)).h(px(11.0)).into_any_element(),
            None => div().w(px(16.0)).h(px(11.0)).into_any_element(),
        };
        div()
            .id(("flag", no))
            .when(interactive, |d| d.tooltip(tooltip(title, p)))
            .child(el)
            .into_any_element()
    }

    /// `.fileText`: `File: name.ext (12 KB, 800x600)` in XT's File Info Formatting.
    fn render_file_line(&self, src: &PostSrc<'_>, pc: &PostCtx) -> AnyElement {
        let p = self.palette;
        let post = &src.tp.post;
        let no = src.tp.no();
        let interactive = pc.interactive();
        let full = media_url(
            &src.thread.board,
            post.tim.unwrap_or(0),
            post.ext.as_deref().unwrap_or(""),
        );
        let mut line = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .ml(px(FILE_MARGIN_X_PX))
            .text_color(rgb(p.text_primary));
        for (i, part) in file_info_parts(post, &self.settings)
            .into_iter()
            .enumerate()
        {
            match part {
                FileInfoPart::Text { text } => line = line.child(text),
                FileInfoPart::Link { text, title } => {
                    let view = self.view.clone();
                    let url = full.clone();
                    line = line.child(
                        div()
                            .id(("file-link", no.wrapping_mul(16).wrapping_add(i as u64)))
                            .text_color(rgb(p.xt_file_link))
                            .underline()
                            .when(interactive, |d| {
                                d.cursor_pointer()
                                    .hover(|s| s.text_color(rgb(p.text_link_hover)))
                                    .tooltip(tooltip(title, p))
                                    .on_click(move |_, _, cx| {
                                        let url = url.clone();
                                        let _ = view.update(cx, |v, cx| {
                                            v.send(ThreadEvent::OpenUrl(url), cx)
                                        });
                                    })
                            })
                            .child(text),
                    );
                }
                FileInfoPart::Download => {
                    let view = self.view.clone();
                    line = line.child(
                        div()
                            .id(("file-dl", no))
                            .mx(px(3.0))
                            .flex()
                            .items_center()
                            .opacity(0.8)
                            .when(interactive, |d| {
                                d.cursor_pointer()
                                    .tooltip(tooltip("Download file", p))
                                    .on_click(move |_, _, cx| {
                                        let _ = view.update(cx, |v, cx| {
                                            v.run_post_action(no, PostAction::DownloadFile, cx)
                                        });
                                    })
                            })
                            .when(interactive, |d| d.hover(|s| s.opacity(1.0)))
                            .child(crate::icons::download(rgb(p.xt_file_link).into(), 11.0)),
                    );
                }
            }
        }
        line.into_any_element()
    }

    /// `.fileThumb`: the thumbnail (spoilers blurred until hovered unless Reveal Spoilers).
    fn render_thumb(
        &self,
        src: &PostSrc<'_>,
        pc: &PostCtx,
        is_op: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let p = self.palette;
        let post = &src.tp.post;
        let no = src.tp.no();
        let interactive = pc.interactive();
        // `.inline-quote-wrap .fileThumb img { max: 125px }`
        let max = if is_op && pc.mode != PostMode::Inline {
            OP_THUMB_MAX_PX
        } else {
            REPLY_THUMB_MAX_PX
        };
        let (w, h) = thumb_size(post, max);
        let blur = post.spoiler == Some(1) && !self.settings.reveal_spoilers;
        let px_max = (max * window.scale_factor()).ceil() as u32;
        let mut ready: Option<Arc<RenderImage>> = None;
        let image: AnyElement = match post
            .tim
            .map(|tim| self.thumb_status(&src.thread.board, tim, px_max, blur, cx))
        {
            Some(ThumbStatus::Ready(images)) => {
                ready = Some(images.normal.clone());
                let mut wrap = div()
                    .relative()
                    .w(px(w))
                    .h(px(h))
                    .child(img(images.normal.clone()).w(px(w)).h(px(h)));
                if let Some(blurred) = images.blurred.clone() {
                    let mut over = div().absolute().top_0().left_0();
                    if interactive {
                        over = over.group_hover("file-thumb", |s| s.opacity(0.));
                    }
                    wrap = wrap.child(over.child(img(blurred).w(px(w)).h(px(h))));
                }
                wrap.into_any_element()
            }
            Some(ThumbStatus::Failed) => div()
                .w(px(w))
                .h(px(h))
                .flex()
                .items_center()
                .justify_center()
                .bg(rgb(p.bg_page))
                .text_color(rgb(p.text_muted))
                .child("\u{d7}")
                .into_any_element(),
            _ => div()
                .w(px(w))
                .h(px(h))
                .bg(rgb(if is_op { p.bg_surface } else { p.bg_page }))
                .into_any_element(),
        };
        let view = self.view.clone();
        let view_hover = self.view.clone();
        let key = pc.host.key;
        let this_thread = self.is_this_thread(src) && self.data.has(no);
        div()
            .id(("file-thumb", key))
            .flex_none()
            .mt(px(3.0))
            .mb(px(5.0))
            .mx(px(FILE_MARGIN_X_PX))
            .when(interactive, |d| {
                d.group("file-thumb")
                    .cursor_pointer()
                    .tooltip(tooltip(
                        "Click to expand \u{b7} Shift+Click to quick-filter MD5",
                        p,
                    ))
                    .on_click(move |e, _, cx| {
                        cx.stop_propagation();
                        let shift = e.modifiers().shift;
                        let _ = view.update(cx, |v, cx| {
                            if shift {
                                v.quick_filter_md5(no, cx)
                            } else if this_thread {
                                v.toggle_expand(key, no, cx)
                            }
                        });
                    })
                    .when(this_thread, |d| {
                        d.on_hover(move |hovered, window, cx| {
                            let pos = window.mouse_position();
                            let (hovered, thumb) = (*hovered, ready.clone());
                            let _ = view_hover.update(cx, |v, cx| {
                                v.thumb_hover(key, no, hovered, pos, thumb, cx)
                            });
                        })
                    })
            })
            .child(image)
            .into_any_element()
    }

    /// Width a post leaves for an expanded file (`100%` of `.fileThumb.expanded`'s box).
    fn expand_container_width(&self, pc: &PostCtx, viewport_w: f32) -> f32 {
        let chrome = 2.0 * layout::APP_CONTENT_PADDING_X_PX
            + SCROLLBAR_WIDTH_PX
            + 2.0
            + 24.0 // side arrows
            + 2.0 * FILE_MARGIN_X_PX
            + 2.0 * REPLY_PADDING_PX
            + 2.0;
        let nested = pc.host.depth as f32 * 10.0;
        match pc.mode {
            PostMode::Preview => {
                crate::quote_model::preview_max_width(viewport_w) - 2.0 * FILE_MARGIN_X_PX - 8.0
            }
            _ => viewport_w - chrome - nested,
        }
    }

    /// `.fileThumb.expanded`: the original (image, animated GIF or video) at its XT Fit size,
    /// with `− Collapse` / `Gallery` above it. `None` when the file is not expanded here.
    fn render_expanded(
        &self,
        src: &PostSrc<'_>,
        pc: &PostCtx,
        is_op: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<AnyElement> {
        let no = src.tp.no();
        if !self.is_this_thread(src) || !self.data.has(no) || src.remote_id.is_some() {
            return None;
        }
        let file = MediaFile::from_post(&src.thread.board, &src.tp.post)?;
        if !file.kind.expands() {
            return None;
        }
        // Previews show the list post's expanded file, still.
        let (key, mode) = match pc.mode {
            PostMode::Preview => (no, DrawMode::Static),
            _ => (pc.host.key, DrawMode::Expanded),
        };
        if !self.media.borrow().expanded.is_expanded(key) {
            return None;
        }
        let p = self.palette;
        let vp = window.viewport_size();
        let (vw, vh) = (vp.width.as_f32(), vp.height.as_f32());
        let bounds = expand_bounds(
            (vw, vh),
            self.expand_container_width(pc, vw),
            self.settings.expand_fit_width,
            self.settings.expand_fit_height,
        );
        let size = fit_size(file.native_f32(), bounds);
        // The thumbnail (if loaded) stands in while the original loads.
        let thumb = {
            let max = if is_op && pc.mode != PostMode::Inline {
                OP_THUMB_MAX_PX
            } else {
                REPLY_THUMB_MAX_PX
            };
            let key = thumbs::thumb_key(
                &file.board,
                file.tim,
                (max * window.scale_factor()).ceil() as u32,
            );
            match self.shared.borrow_mut().thumbs.status(&key) {
                ThumbStatus::Ready(i) => Some(i.normal),
                _ => None,
            }
        };
        let ctx = MediaCtx {
            host: &self.media,
            shared: &self.shared,
            settings: &self.settings,
            palette: p,
            repaint: &self.repaint,
        };
        let media: AnyElement = match file.kind {
            MediaKind::Video => {
                media_view::render_video(&ctx, &file, key, size, thumb, mode, window, cx)
            }
            _ => {
                let image =
                    media_view::render_image(&ctx, &file, key, size, thumb, mode, window, cx);
                let sound = (mode == DrawMode::Expanded)
                    .then(|| media_view::render_sound_bar(&ctx, &file, key, size.0))
                    .flatten();
                if mode == DrawMode::Expanded {
                    let view = self.view.clone();
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .id(("expanded-img", key))
                                .cursor_pointer()
                                .on_click(move |e, _, cx| {
                                    cx.stop_propagation();
                                    let shift = e.modifiers().shift;
                                    let _ = view.update(cx, |v, cx| {
                                        if shift {
                                            v.quick_filter_md5(no, cx)
                                        } else {
                                            v.toggle_expand(key, no, cx)
                                        }
                                    });
                                })
                                .child(image),
                        )
                        .children(sound)
                        .into_any_element()
                } else {
                    image
                }
            }
        };
        let mut block = div()
            .id(("expanded", key))
            .flex()
            .flex_col()
            .items_start()
            .mt(px(3.0))
            .mb(px(5.0))
            .mx(px(FILE_MARGIN_X_PX));
        if mode == DrawMode::Expanded {
            let view_c = self.view.clone();
            let view_g = self.view.clone();
            let button = |id: &'static str, label: &'static str| {
                div()
                    .id((id, key))
                    .px(px(7.0))
                    .rounded(px(3.0))
                    .border_1()
                    .border_color(rgb(p.border_subtle))
                    .bg(rgb(p.bg_surface))
                    .text_size(px(11.5))
                    .cursor_pointer()
                    .hover(|s| s.border_color(rgb(p.border_highlight)))
                    .child(label)
            };
            block = block.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .py(px(2.0))
                    .mb(px(2.0))
                    .bg(rgb(p.bg_elevated))
                    .border_b_1()
                    .border_color(rgb(p.border_subtle))
                    .child(button("collapse-media", "\u{2212} Collapse").on_click(
                        move |_, _, cx| {
                            cx.stop_propagation();
                            let _ = view_c.update(cx, |v, cx| v.toggle_expand(key, no, cx));
                        },
                    ))
                    .child(
                        button("media-gallery", "Gallery").on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let _ = view_g
                                .update(cx, |v, cx| v.send(ThreadEvent::OpenGallery(Some(no)), cx));
                        }),
                    ),
            );
        }
        Some(block.child(media).into_any_element())
    }

    /// Current thumbnail state; starts a background load when it is missing.
    fn thumb_status(
        &self,
        board: &str,
        tim: u64,
        max_px: u32,
        blur: bool,
        cx: &mut App,
    ) -> ThumbStatus<Arc<RenderImage>> {
        let key = thumbs::thumb_key(board, tim, max_px);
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
            let view = self.view.clone();
            let task = crate::runtime::spawn_on(
                &handle,
                thumbs::load_thumb(loader, key.clone(), blur, token),
            );
            cx.spawn(async move |cx| {
                let result = task.await;
                cx.update(|cx| {
                    let freed = {
                        let mut s = shared.borrow_mut();
                        match result {
                            Ok(Ok(images)) => s.thumbs.finish_ok(key, images),
                            Ok(Err(media_engine::MediaError::Cancelled)) | Err(_) => {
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
            return ThumbStatus::Loading;
        }
        status
    }
}
