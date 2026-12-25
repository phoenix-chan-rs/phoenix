//! Rich comment renderer: a post's `comment_ast` → styled text blocks → GPUI elements.
//!
//! Reusable by every view that shows a post body (thread posts now; index previews and quote
//! previews later). Two stages:
//!
//! 1. [`layout_comment`] (pure, unit tested) walks the [`CommentNode`] tree once and produces
//!    [`CommentBlock`]s: runs of inline text with a [`RunStyle`] per span, plus the link
//!    targets the spans point at. It applies what `sanitizeComment`, `decorateQuoteLinks`,
//!    `removeTextSpoilers` and `decorateComment` (linkify + `(embed)`) do in the web app:
//!    `(OP)` / `(You)` / `(Dead)` / `(Cross-thread)` marks, the hash link of XT's
//!    "Quote Hash Navigation", linkified URLs (joined across `<wbr>` and line breaks) and
//!    `(embed)` toggles. Code blocks and EXIF tables become their own blocks.
//! 2. [`block_highlights`] maps a block to GPUI highlight ranges for the current palette and
//!    interaction state (hovered spoiler / link, text selection, posts that are hidden), and
//!    [`render_comment`] builds one element per block: an `InteractiveText` (clickable links,
//!    hover-reveal spoilers) inside a wrapper that implements mouse text selection.
//!
//! Text selection works inside one comment (across its blocks): drag, double-click (word) and
//! triple-click (block). [`selected_text`] returns it for `Ctrl+C`, Quick Reply quoting (5.4)
//! and Filter-by-selection (5.3). Selecting across several posts is not supported: GPUI 0.3
//! has no document-wide selection model.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use app_core::comment_ast::CommentNode;
use app_core::links::{find_links, match_embed};
use app_core::quotes::{QuoteMarkOptions, format_quote_label};
use gpui::{
    AnyElement, App, CursorStyle, ElementId, FontStyle, FontWeight, HighlightStyle, Hsla,
    InteractiveElement, InteractiveText, IntoElement, Modifiers, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement, Pixels, Point, StatefulInteractiveElement, StrikethroughStyle,
    Styled, StyledText, TextLayout, UnderlineStyle, Window, div, px,
};
use storage::AppSettings;

use crate::theme::{CssColor, ThemePalette};

/// `pre.prettyprint` font (`ui-monospace, SFMono-Regular, Consolas, monospace`).
pub const CODE_FONT_FAMILY: &str = "Consolas";
/// `pre.prettyprint { font-size: 12px }`.
pub const CODE_FONT_SIZE_PX: f32 = 12.0;

/// The settings that change how a comment is laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommentOptions {
    pub mark_op_quotes: bool,
    pub mark_cross_thread_quotes: bool,
    pub quote_hash_navigation: bool,
    /// XT "Remove Spoilers": spoilers become plain text.
    pub remove_spoilers: bool,
    /// XT "Reveal Spoilers" (text): spoilers always shown (and `[spoiler]` tags around removed
    /// spoilers).
    pub reveal_text_spoilers: bool,
    pub linkify: bool,
    pub embedding: bool,
}

impl Default for CommentOptions {
    fn default() -> Self {
        Self::from_settings(&AppSettings::default())
    }
}

impl CommentOptions {
    pub fn from_settings(s: &AppSettings) -> Self {
        Self {
            mark_op_quotes: s.mark_op_quotes,
            mark_cross_thread_quotes: s.mark_cross_thread_quotes,
            quote_hash_navigation: s.quote_hash_navigation,
            remove_spoilers: s.remove_spoilers,
            reveal_text_spoilers: s.reveal_text_spoilers,
            linkify: s.linkify,
            embedding: s.embedding,
        }
    }
}

/// Where a comment is shown: the thread (for quote marks) and what is known about its posts.
pub struct CommentEnv<'a> {
    pub board: &'a str,
    /// The OP number of the thread the comment is shown in.
    pub thread_no: u64,
    /// Whether a post of this thread exists (missing targets are marked `(Dead)`).
    pub present: &'a dyn Fn(u64) -> bool,
    /// Whether a post is one of yours (`(You)`).
    pub you: &'a dyn Fn(u64) -> bool,
    pub options: CommentOptions,
}

/// What a clickable span does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// `>>123` in the same thread.
    Quote {
        no: u64,
        you: bool,
        op: bool,
        dead: bool,
    },
    /// `>>>/g/123` (another thread or board).
    CrossThread {
        board: String,
        thread_no: u64,
        post_no: u64,
    },
    /// 4chan's own `<span class="deadlink">` (the post is gone from 4chan).
    DeadQuote { post_no: Option<u64> },
    /// A linkified URL.
    Url(String),
    /// The `(embed)` toggle after an embeddable URL.
    Embed {
        href: String,
        key: &'static str,
        uid: String,
    },
    /// The `#` of XT's Quote Hash Navigation.
    Hash(u64),
}

/// Inline style of a run of text (nesting merged).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RunStyle {
    pub greentext: bool,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub sjis: bool,
    /// Spoiler id (unique within the comment).
    pub spoiler: Option<u16>,
    /// `<span class="fortune" style="color:#rrggbb">` as `0xrrggbb`.
    pub fortune: Option<u32>,
    /// Index into [`CommentLayout::links`].
    pub link: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Span {
    pub range: Range<usize>,
    pub style: RunStyle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    /// Inline text (line breaks are `\n`).
    Text,
    /// `[code]` / `pre.prettyprint`: monospace box.
    Code,
    /// `table.exif`: `Key: Value` lines.
    Exif,
}

/// One block of the comment: its text and the spans covering all of it, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentBlock {
    pub kind: BlockKind,
    pub text: String,
    pub spans: Vec<Span>,
}

impl CommentBlock {
    /// Byte ranges of the clickable spans and their link index (adjacent spans of one link
    /// merged).
    pub fn link_ranges(&self) -> Vec<(Range<usize>, u16)> {
        let mut out: Vec<(Range<usize>, u16)> = Vec::new();
        for span in &self.spans {
            let Some(link) = span.style.link else {
                continue;
            };
            match out.last_mut() {
                Some((r, l)) if *l == link && r.end == span.range.start => {
                    r.end = span.range.end;
                }
                _ => out.push((span.range.clone(), link)),
            }
        }
        out
    }

    /// The span style at byte `ix`.
    pub fn style_at(&self, ix: usize) -> Option<RunStyle> {
        self.spans
            .iter()
            .find(|s| s.range.contains(&ix))
            .map(|s| s.style)
    }
}

/// A laid-out comment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommentLayout {
    pub blocks: Vec<CommentBlock>,
    pub links: Vec<LinkTarget>,
    pub spoilers: u16,
}

impl CommentLayout {
    /// Same-thread posts this comment quotes (for strike-through of hidden targets).
    pub fn quoted(&self) -> impl Iterator<Item = u64> + '_ {
        self.links.iter().filter_map(|l| match l {
            LinkTarget::Quote { no, .. } => Some(*no),
            _ => None,
        })
    }

    /// The whole text, blocks separated by newlines.
    pub fn text(&self) -> String {
        self.blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Lays out a comment (see the module docs).
pub fn layout_comment(nodes: &[CommentNode], env: &CommentEnv<'_>) -> CommentLayout {
    let mut b = Builder {
        env,
        out: CommentLayout::default(),
        text: String::new(),
        spans: Vec::new(),
        skip_leading_break: false,
    };
    b.walk(nodes, RunStyle::default());
    b.flush_text(true);
    b.out
}

struct Builder<'a, 'e> {
    env: &'a CommentEnv<'e>,
    out: CommentLayout,
    text: String,
    spans: Vec<Span>,
    /// Set after a block element: the next line break only ends that block.
    skip_leading_break: bool,
}

fn is_inline_text(n: &CommentNode) -> bool {
    matches!(
        n,
        CommentNode::Text(_) | CommentNode::LineBreak | CommentNode::WordBreak
    )
}

/// `>>123` (a 4chan dead quote that still names a post).
fn names_post(text: &str) -> bool {
    text.strip_prefix(">>")
        .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
}

/// `#rrggbb` / `#rgb` → `0xrrggbb`.
fn parse_hex_color(raw: &str) -> Option<u32> {
    let hex = raw.trim().trim_start_matches('#');
    match hex.len() {
        6 => u32::from_str_radix(hex, 16).ok(),
        3 => {
            let v = u32::from_str_radix(hex, 16).ok()?;
            let (r, g, b) = ((v >> 8) & 0xf, (v >> 4) & 0xf, v & 0xf);
            Some((r * 17) << 16 | (g * 17) << 8 | (b * 17))
        }
        _ => None,
    }
}

impl Builder<'_, '_> {
    fn push(&mut self, s: &str, style: RunStyle) {
        if s.is_empty() {
            return;
        }
        let start = self.text.len();
        self.text.push_str(s);
        let end = self.text.len();
        if let Some(last) = self.spans.last_mut()
            && last.style == style
            && last.range.end == start
        {
            last.range.end = end;
            return;
        }
        self.spans.push(Span {
            range: start..end,
            style,
        });
    }

    fn link(&mut self, target: LinkTarget) -> u16 {
        self.out.links.push(target);
        (self.out.links.len() - 1) as u16
    }

    /// Ends the current text block. A block element (code, EXIF) or the end of the comment
    /// swallows one trailing line break, as a browser does with `text<br><pre>`.
    fn flush_text(&mut self, trim_break: bool) {
        if trim_break && self.text.ends_with('\n') {
            self.text.pop();
            let len = self.text.len();
            if let Some(last) = self.spans.last_mut() {
                last.range.end = last.range.end.min(len);
                if last.range.is_empty() {
                    self.spans.pop();
                }
            }
        }
        if self.text.is_empty() {
            self.spans.clear();
            return;
        }
        self.out.blocks.push(CommentBlock {
            kind: BlockKind::Text,
            text: std::mem::take(&mut self.text),
            spans: std::mem::take(&mut self.spans),
        });
    }

    fn push_block(&mut self, kind: BlockKind, text: String) {
        self.flush_text(true);
        let text = text.trim_end_matches('\n').to_owned();
        if text.is_empty() {
            return;
        }
        let len = text.len();
        self.out.blocks.push(CommentBlock {
            kind,
            text,
            spans: vec![Span {
                range: 0..len,
                style: RunStyle::default(),
            }],
        });
        // A line break right after a block starts the next line, not an empty one.
        self.skip_leading_break = true;
    }

    fn walk(&mut self, nodes: &[CommentNode], style: RunStyle) {
        let mut i = 0;
        while i < nodes.len() {
            if is_inline_text(&nodes[i]) {
                let mut j = i;
                while j < nodes.len() && is_inline_text(&nodes[j]) {
                    j += 1;
                }
                self.inline_run(&nodes[i..j], style);
                i = j;
                continue;
            }
            self.node(&nodes[i], style);
            i += 1;
        }
    }

    fn node(&mut self, node: &CommentNode, style: RunStyle) {
        self.skip_leading_break = false;
        match node {
            CommentNode::Text(_) | CommentNode::LineBreak | CommentNode::WordBreak => {
                self.inline_run(std::slice::from_ref(node), style)
            }
            CommentNode::Quote(children) => self.walk(
                children,
                RunStyle {
                    greentext: true,
                    ..style
                },
            ),
            CommentNode::DeadLink { text, post_no } => {
                let mut label = text.trim().to_owned();
                if names_post(&label) && !label.contains("(Dead)") {
                    label.push_str(" (Dead)");
                }
                let link = self.link(LinkTarget::DeadQuote { post_no: *post_no });
                self.push(
                    &label,
                    RunStyle {
                        link: Some(link),
                        ..style
                    },
                );
            }
            CommentNode::QuoteLink {
                text,
                target_no,
                cross_board,
                cross_thread,
            } => self.quote_link(
                text,
                *target_no,
                cross_board.as_deref(),
                *cross_thread,
                style,
            ),
            CommentNode::Spoiler(children) => {
                if self.env.options.remove_spoilers {
                    let reveal = self.env.options.reveal_text_spoilers;
                    if reveal {
                        self.push("[spoiler]", style);
                    }
                    self.walk(children, style);
                    if reveal {
                        self.push("[/spoiler]", style);
                    }
                } else {
                    let id = self.out.spoilers;
                    self.out.spoilers = self.out.spoilers.saturating_add(1);
                    self.walk(
                        children,
                        RunStyle {
                            spoiler: Some(id),
                            ..style
                        },
                    );
                }
            }
            CommentNode::Bold(children) => self.walk(
                children,
                RunStyle {
                    bold: true,
                    ..style
                },
            ),
            CommentNode::Italic(children) => self.walk(
                children,
                RunStyle {
                    italic: true,
                    ..style
                },
            ),
            CommentNode::Underline(children) => self.walk(
                children,
                RunStyle {
                    underline: true,
                    ..style
                },
            ),
            CommentNode::Abbr(children) => self.walk(children, style),
            CommentNode::Sjis(children) => self.walk(
                children,
                RunStyle {
                    sjis: true,
                    ..style
                },
            ),
            CommentNode::CodeBlock(code) => self.push_block(BlockKind::Code, code.clone()),
            CommentNode::Fortune { color, text } => self.push(
                text,
                RunStyle {
                    fortune: color.as_deref().and_then(parse_hex_color),
                    ..style
                },
            ),
            CommentNode::ExifTable(rows) => {
                let text = rows
                    .iter()
                    .map(|(k, v)| format!("{k}: {v}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                self.push_block(BlockKind::Exif, text);
            }
            CommentNode::ExternalLink { text, href } => {
                let shown = if text.is_empty() { href } else { text };
                self.url(shown, href, style);
            }
        }
    }

    fn quote_link(
        &mut self,
        text: &str,
        target_no: u64,
        cross_board: Option<&str>,
        cross_thread: Option<u64>,
        style: RunStyle,
    ) {
        let opts = QuoteMarkOptions {
            mark_op_quotes: self.env.options.mark_op_quotes,
            mark_cross_thread_quotes: self.env.options.mark_cross_thread_quotes,
        };
        let raw = text.trim();
        if let (Some(board), Some(thread)) = (cross_board, cross_thread)
            && !(board == self.env.board && thread == self.env.thread_no)
        {
            let base = if raw.is_empty() {
                format!(">>>/{board}/{target_no}")
            } else {
                raw.to_owned()
            };
            let same_board = board == self.env.board;
            // Plain text, as on 4chan: no arrow glyph (missing from the UI font) and no italics.
            let label = format_quote_label(&base, false, false, false, same_board, opts);
            let link = self.link(LinkTarget::CrossThread {
                board: board.to_owned(),
                thread_no: thread,
                post_no: target_no,
            });
            self.push(
                &label,
                RunStyle {
                    link: Some(link),
                    ..style
                },
            );
            return;
        }
        let no = target_no;
        let base = if raw.is_empty() {
            format!(">>{no}")
        } else {
            raw.to_owned()
        };
        let op = no == self.env.thread_no;
        let you = (self.env.you)(no);
        let dead = !(self.env.present)(no);
        let label = format_quote_label(&base, op, you, dead, false, opts);
        let link = self.link(LinkTarget::Quote { no, you, op, dead });
        self.push(
            &label,
            RunStyle {
                link: Some(link),
                ..style
            },
        );
        if self.env.options.quote_hash_navigation && !dead {
            self.push(" ", style);
            let hash = self.link(LinkTarget::Hash(no));
            self.push(
                "#",
                RunStyle {
                    link: Some(hash),
                    ..style
                },
            );
        }
    }

    fn url(&mut self, shown: &str, href: &str, style: RunStyle) {
        let link = self.link(LinkTarget::Url(href.to_owned()));
        self.push(
            shown,
            RunStyle {
                link: Some(link),
                ..style
            },
        );
        if self.env.options.embedding
            && let Some(m) = match_embed(href)
        {
            self.push(" ", style);
            let embed = self.link(LinkTarget::Embed {
                href: href.to_owned(),
                key: m.key,
                uid: m.uid,
            });
            self.push(
                "(embed)",
                RunStyle {
                    link: Some(embed),
                    ..style
                },
            );
        }
    }

    /// Consecutive text / `<br>` / `<wbr>` siblings: joined (so links split by `<wbr>` or a
    /// line break are found whole) and linkified.
    fn inline_run(&mut self, nodes: &[CommentNode], style: RunStyle) {
        let mut joined = String::new();
        for n in nodes {
            match n {
                CommentNode::Text(t) => joined.push_str(t),
                CommentNode::LineBreak => joined.push('\n'),
                _ => {}
            }
        }
        if std::mem::take(&mut self.skip_leading_break) && joined.starts_with('\n') {
            joined.remove(0);
        }
        if !self.env.options.linkify || style.link.is_some() {
            self.push(&joined, style);
            return;
        }
        let mut pos = 0;
        for found in find_links(&joined) {
            if found.start < pos || found.end > joined.len() {
                continue;
            }
            self.push(&joined[pos..found.start], style);
            self.url(&joined[found.start..found.end], &found.href, style);
            pos = found.end;
        }
        self.push(&joined[pos..], style);
    }
}

// ------------------------------------------------------------------ styling --

/// Interaction state a block is drawn with.
pub struct HighlightCtx<'a> {
    pub palette: &'static ThemePalette,
    /// XT "Reveal Spoilers" (text).
    pub reveal_spoilers: bool,
    pub hovered_spoiler: Option<u16>,
    pub hovered_link: Option<u16>,
    /// Whether a same-thread post is hidden (its quotes are struck through, `.filtered-quote`).
    pub hidden: &'a dyn Fn(u64) -> bool,
    /// Selected byte range of this block.
    pub selection: Option<Range<usize>>,
    /// Links whose target is inlined (`.inline-open { opacity: .7 }`).
    pub open_links: &'a [u16],
}

fn color(c: CssColor) -> Hsla {
    c.into()
}

fn underline() -> UnderlineStyle {
    UnderlineStyle {
        thickness: px(1.0),
        color: None,
        wavy: false,
    }
}

fn strike() -> StrikethroughStyle {
    StrikethroughStyle {
        thickness: px(1.0),
        color: None,
    }
}

/// The highlight of one span (no selection).
pub fn span_highlight(
    style: RunStyle,
    links: &[LinkTarget],
    ctx: &HighlightCtx<'_>,
) -> HighlightStyle {
    let p = ctx.palette;
    let mut h = HighlightStyle::default();
    if style.greentext {
        h.color = Some(color(p.text_quote));
    }
    if let Some(rgb) = style.fortune {
        h.color = Some(color(CssColor::hex(rgb)));
    }
    if style.bold {
        h.font_weight = Some(FontWeight::BOLD);
    }
    if style.italic {
        h.font_style = Some(FontStyle::Italic);
    }
    if style.underline {
        h.underline = Some(underline());
    }
    if let Some(ix) = style.link
        && let Some(target) = links.get(ix as usize)
    {
        let hovered = ctx.hovered_link == Some(ix);
        if ctx.open_links.contains(&ix) {
            h.fade_out = Some(0.3);
        }
        match target {
            LinkTarget::Quote { no, you, dead, .. } => {
                h.color = Some(color(if *you {
                    p.accent_quoting_you
                } else if hovered {
                    p.text_quotelink_hover
                } else if *dead {
                    p.text_deadlink
                } else {
                    p.text_quotelink
                }));
                // 4chan XT: reply links are underlined only under the mouse.
                if hovered {
                    h.underline = Some(underline());
                }
                if *you {
                    h.font_weight = Some(FontWeight::BOLD);
                }
                if *dead {
                    h.strikethrough = Some(strike());
                }
                if (ctx.hidden)(*no) {
                    h.strikethrough = Some(strike());
                    h.fade_out = Some(0.55);
                }
            }
            LinkTarget::CrossThread { .. } => {
                h.color = Some(color(if hovered {
                    p.text_quotelink_hover
                } else {
                    p.text_quotelink
                }));
                if hovered {
                    h.underline = Some(underline());
                }
            }
            LinkTarget::DeadQuote { .. } => {
                h.color = Some(color(if hovered {
                    p.text_quotelink_hover
                } else {
                    p.text_deadlink
                }));
                h.strikethrough = Some(strike());
            }
            LinkTarget::Url(_) | LinkTarget::Hash(_) => {
                h.color = Some(color(if hovered {
                    p.text_link_hover
                } else {
                    p.text_link
                }));
                h.underline = Some(underline());
            }
            LinkTarget::Embed { .. } => {
                h.color = Some(color(if hovered {
                    p.text_link_hover
                } else {
                    p.text_link
                }));
            }
        }
    }
    if let Some(id) = style.spoiler {
        if ctx.reveal_spoilers || ctx.hovered_spoiler == Some(id) {
            h.background_color = Some(color(p.spoiler_hover_bg));
            h.color = Some(color(p.spoiler_hover_fg));
        } else {
            h.background_color = Some(color(p.spoiler_bg));
            h.color = Some(color(p.spoiler_fg));
            h.underline = None;
            h.strikethrough = None;
            h.fade_out = None;
        }
    }
    h
}

/// Sorted, non-overlapping highlight ranges for a block (default-styled ranges omitted).
pub fn block_highlights(
    block: &CommentBlock,
    links: &[LinkTarget],
    ctx: &HighlightCtx<'_>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let p = ctx.palette;
    let sel = ctx
        .selection
        .clone()
        .filter(|r| !r.is_empty())
        .map(|r| r.start.min(block.text.len())..r.end.min(block.text.len()));
    let mut out: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut push = |range: Range<usize>, h: HighlightStyle| {
        if range.is_empty() || h == HighlightStyle::default() {
            return;
        }
        out.push((range, h));
    };
    for span in &block.spans {
        let base = span_highlight(span.style, links, ctx);
        let r = span.range.clone();
        match &sel {
            Some(s) if s.start < r.end && s.end > r.start => {
                let a = s.start.max(r.start);
                let b = s.end.min(r.end);
                push(r.start..a, base);
                let mut selected = base;
                selected.background_color = Some(color(p.selection_bg));
                selected.color = Some(color(p.selection_fg));
                push(a..b, selected);
                push(b..r.end, base);
            }
            _ => push(r, base),
        }
    }
    out
}

// ---------------------------------------------------------------- selection --

/// A position in a comment: block index + byte offset in that block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPoint {
    pub block: usize,
    pub offset: usize,
}

/// A text selection inside the comment identified by `key` (usually the post number).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextSelection {
    pub key: u64,
    pub anchor: TextPoint,
    pub head: TextPoint,
}

impl TextSelection {
    pub fn caret(key: u64, at: TextPoint) -> Self {
        Self {
            key,
            anchor: at,
            head: at,
        }
    }

    pub fn ordered(&self) -> (TextPoint, TextPoint) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// The selected byte range of block `block` (of `len` bytes), if any.
    pub fn block_range(&self, block: usize, len: usize) -> Option<Range<usize>> {
        let (start, end) = self.ordered();
        if block < start.block || block > end.block || self.is_empty() {
            return None;
        }
        let a = if block == start.block {
            start.offset
        } else {
            0
        };
        let b = if block == end.block { end.offset } else { len };
        let r = a.min(len)..b.min(len);
        (!r.is_empty()).then_some(r)
    }
}

/// The selected text of `layout` (blocks joined by newlines).
pub fn selected_text(layout: &CommentLayout, sel: &TextSelection) -> String {
    let mut parts = Vec::new();
    for (i, block) in layout.blocks.iter().enumerate() {
        if let Some(r) = sel.block_range(i, block.text.len())
            && let Some(s) = block.text.get(r)
        {
            parts.push(s.to_owned());
        }
    }
    parts.join("\n")
}

/// Word around byte `ix` (double-click).
pub fn word_range(text: &str, ix: usize) -> Range<usize> {
    let ix = ix.min(text.len());
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut start = ix;
    for (i, c) in text[..ix].char_indices().rev() {
        if !is_word(c) {
            break;
        }
        start = i;
    }
    let mut end = ix;
    for (i, c) in text[ix..].char_indices() {
        if !is_word(c) {
            break;
        }
        end = ix + i + c.len_utf8();
    }
    if start == end
        && let Some(c) = text[ix..].chars().next()
    {
        end = ix + c.len_utf8();
    }
    start..end
}

/// Line of byte `ix` (triple-click).
pub fn line_range(text: &str, ix: usize) -> Range<usize> {
    let ix = ix.min(text.len());
    let start = text[..ix].rfind('\n').map_or(0, |i| i + 1);
    let end = text[ix..].find('\n').map_or(text.len(), |i| ix + i);
    start..end
}

/// Hover and selection state shared by the comments of one view.
#[derive(Debug, Default)]
pub struct CommentInteraction {
    pub hovered_spoiler: Option<(u64, u16)>,
    /// `(key, block, link)`.
    pub hovered_link: Option<(u64, usize, u16)>,
    pub selection: Option<TextSelection>,
    /// A drag selection is in progress.
    pub dragging: bool,
}

impl CommentInteraction {
    /// The non-empty selection, if any.
    pub fn active_selection(&self) -> Option<TextSelection> {
        self.selection.filter(|s| !s.is_empty())
    }

    /// Ends a drag (mouse up anywhere).
    pub fn end_drag(&mut self) {
        self.dragging = false;
    }
}

pub type SharedInteraction = Rc<RefCell<CommentInteraction>>;

/// Called with a clicked link, its index in [`CommentLayout::links`] and the modifiers held.
pub type LinkHandler = Rc<dyn Fn(&LinkTarget, u16, Modifiers, &mut Window, &mut App)>;
/// Called when the link under the pointer changes in block `block` of a comment: the link
/// (index and target), or `None` when the pointer left it; with the pointer position in window
/// coordinates (quote hover previews, Step 4.2).
pub type LinkHoverHandler =
    Rc<dyn Fn(usize, Option<(u16, &LinkTarget)>, Point<Pixels>, &mut Window, &mut App)>;
/// Repaints the owning view.
pub type Repaint = Rc<dyn Fn(&mut App)>;

/// What [`render_comment`] needs besides the layout.
pub struct CommentRenderCtx<'a> {
    /// Identifies the comment (post number) for ids, hover and selection.
    pub key: u64,
    pub palette: &'static ThemePalette,
    pub reveal_spoilers: bool,
    pub hidden: &'a dyn Fn(u64) -> bool,
    pub interaction: SharedInteraction,
    pub on_link: LinkHandler,
    pub repaint: Repaint,
    /// Hover previews of quote links.
    pub on_link_hover: Option<LinkHoverHandler>,
    /// Links whose target is inlined (`.inline-open`, drawn faded).
    pub open_links: &'a [u16],
    /// `false` for hover previews: plain text without hit boxes (the preview must not take
    /// the pointer from the post under it).
    pub interactive: bool,
}

fn index_at(layout: &TextLayout, pos: gpui::Point<gpui::Pixels>, len: usize) -> usize {
    layout
        .index_for_position(pos)
        .unwrap_or_else(|i| i)
        .min(len)
}

/// Builds one element per block of `layout`.
pub fn render_comment(layout: &Rc<CommentLayout>, ctx: &CommentRenderCtx<'_>) -> Vec<AnyElement> {
    let key = ctx.key;
    let p = ctx.palette;
    let (hovered_spoiler, hovered_link, selection) = {
        let i = ctx.interaction.borrow();
        (i.hovered_spoiler, i.hovered_link, i.active_selection())
    };
    let mut out = Vec::with_capacity(layout.blocks.len());
    for (bi, block) in layout.blocks.iter().enumerate() {
        let len = block.text.len();
        let hctx = HighlightCtx {
            palette: p,
            reveal_spoilers: ctx.reveal_spoilers,
            hovered_spoiler: hovered_spoiler.filter(|(k, _)| *k == key).map(|(_, s)| s),
            hovered_link: hovered_link
                .filter(|(k, b, _)| *k == key && *b == bi)
                .map(|(_, _, l)| l),
            hidden: ctx.hidden,
            selection: selection
                .filter(|s| s.key == key)
                .and_then(|s| s.block_range(bi, len)),
            open_links: ctx.open_links,
        };
        let highlights = block_highlights(block, &layout.links, &hctx);
        let styled = StyledText::new(block.text.clone()).with_highlights(highlights);
        if !ctx.interactive {
            out.push(static_block(block.kind, p, styled.into_any_element()));
            continue;
        }
        let text_layout = styled.layout().clone();
        let id = key.wrapping_mul(64).wrapping_add(bi as u64);
        let link_ranges = block.link_ranges();
        let mut text = InteractiveText::new(ElementId::NamedInteger("comment".into(), id), styled);
        if !link_ranges.is_empty() {
            let ranges: Vec<Range<usize>> = link_ranges.iter().map(|(r, _)| r.clone()).collect();
            let ids: Vec<u16> = link_ranges.iter().map(|(_, l)| *l).collect();
            let layout = Rc::clone(layout);
            let on_link = Rc::clone(&ctx.on_link);
            text = text.on_click(ranges, move |ix, window, cx| {
                if let Some(&l) = ids.get(ix)
                    && let Some(target) = layout.links.get(l as usize)
                {
                    let mods = window.modifiers();
                    on_link(target, l, mods, window, cx);
                }
            });
        }
        {
            // Hover: reveal the spoiler / color the link under the pointer. InteractiveText
            // repaints the view itself when the hovered character changes.
            let interaction = Rc::clone(&ctx.interaction);
            let block_styles: Vec<(Range<usize>, RunStyle)> = block
                .spans
                .iter()
                .map(|s| (s.range.clone(), s.style))
                .collect();
            let on_link_hover = ctx.on_link_hover.clone();
            let layout = Rc::clone(layout);
            text = text.on_hover(move |ix, event, window, cx| {
                let style = ix.and_then(|ix| {
                    block_styles
                        .iter()
                        .find(|(r, _)| r.contains(&ix))
                        .map(|(_, s)| *s)
                });
                let link = style.and_then(|s| s.link);
                let changed = {
                    let mut i = interaction.borrow_mut();
                    i.hovered_spoiler = style.and_then(|s| s.spoiler).map(|s| (key, s));
                    let new = link.map(|l| (key, bi, l));
                    let changed = i.hovered_link != new;
                    i.hovered_link = new;
                    changed
                };
                if changed && let Some(handler) = on_link_hover.as_ref() {
                    let target = link.and_then(|l| Some((l, layout.links.get(l as usize)?)));
                    handler(bi, target, event.position, window, cx);
                }
            });
        }

        let down_layout = text_layout.clone();
        let move_layout = text_layout;
        let down_inter = Rc::clone(&ctx.interaction);
        let move_inter = Rc::clone(&ctx.interaction);
        let hover_inter = Rc::clone(&ctx.interaction);
        let down_repaint = Rc::clone(&ctx.repaint);
        let move_repaint = Rc::clone(&ctx.repaint);
        let hover_repaint = Rc::clone(&ctx.repaint);
        let hover_link = ctx.on_link_hover.clone();
        let down_text = block.text.clone();
        let wrapper = div()
            .id(ElementId::NamedInteger("comment-block".into(), id))
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, move |e: &MouseDownEvent, _window, cx| {
                let ix = index_at(&down_layout, e.position, len);
                let range = match e.click_count {
                    2 => word_range(&down_text, ix),
                    n if n >= 3 => line_range(&down_text, ix),
                    _ => ix..ix,
                };
                let mut i = down_inter.borrow_mut();
                i.selection = Some(TextSelection {
                    key,
                    anchor: TextPoint {
                        block: bi,
                        offset: range.start,
                    },
                    head: TextPoint {
                        block: bi,
                        offset: range.end,
                    },
                });
                i.dragging = e.click_count < 2;
                drop(i);
                down_repaint(cx);
            })
            .on_mouse_move(move |e: &MouseMoveEvent, _window, cx| {
                if !e.dragging() {
                    return;
                }
                let mut i = move_inter.borrow_mut();
                if !i.dragging {
                    return;
                }
                let Some(sel) = i.selection.as_mut().filter(|s| s.key == key) else {
                    return;
                };
                let head = TextPoint {
                    block: bi,
                    offset: index_at(&move_layout, e.position, len),
                };
                if sel.head != head {
                    sel.head = head;
                    drop(i);
                    move_repaint(cx);
                }
            })
            .on_hover(move |hovered, window, cx| {
                if *hovered {
                    return;
                }
                let mut i = hover_inter.borrow_mut();
                let mut changed = false;
                let mut left_link = false;
                if i.hovered_spoiler.is_some_and(|(k, _)| k == key) {
                    i.hovered_spoiler = None;
                    changed = true;
                }
                if i.hovered_link.is_some_and(|(k, b, _)| k == key && b == bi) {
                    i.hovered_link = None;
                    changed = true;
                    left_link = true;
                }
                drop(i);
                if left_link && let Some(handler) = hover_link.as_ref() {
                    handler(bi, None, window.mouse_position(), window, cx);
                }
                if changed {
                    hover_repaint(cx);
                }
            })
            .child(text);

        out.push(static_block(block.kind, p, wrapper.into_any_element()));
    }
    out
}

/// Wraps a block's text element in its code / EXIF box.
fn static_block(kind: BlockKind, p: &'static ThemePalette, inner: AnyElement) -> AnyElement {
    match kind {
        BlockKind::Text => inner,
        BlockKind::Code => div()
            .my(px(6.0))
            .px(px(10.0))
            .py(px(8.0))
            .bg(p.bg_code.to_gpui())
            .border_1()
            .border_color(p.border_code.to_gpui())
            .rounded(px(4.0))
            .font_family(CODE_FONT_FAMILY)
            .text_size(px(CODE_FONT_SIZE_PX))
            .child(inner)
            .into_any_element(),
        BlockKind::Exif => div()
            .my(px(4.0))
            .text_size(px(11.0))
            .text_color(p.text_muted.to_gpui())
            .child(inner)
            .into_any_element(),
    }
}

/// Splits the text blocks of `layout` at the end of the line holding each link in `links`, so
/// inline quotes can be shown right under the line of their quote link (XT inserts the
/// inlined post after the link). Returns the new layout and, for each link of `links` found,
/// the index of the block it is shown after. Link indices, spans and text are unchanged; the
/// line break at a split point becomes the block boundary.
pub fn split_after_links(
    layout: &CommentLayout,
    links: &[u16],
) -> (CommentLayout, Vec<(usize, u16)>) {
    let mut out = CommentLayout {
        blocks: Vec::with_capacity(layout.blocks.len() + links.len()),
        links: layout.links.clone(),
        spoilers: layout.spoilers,
    };
    let mut after: Vec<(usize, u16)> = Vec::new();
    for block in &layout.blocks {
        // (cut byte, link) for each wanted link in this block; cut = end of its line.
        let mut cuts: Vec<(usize, u16)> = Vec::new();
        for (range, l) in block.link_ranges() {
            if !links.contains(&l) || cuts.iter().any(|(_, c)| *c == l) {
                continue;
            }
            let cut = if block.kind == BlockKind::Text {
                block.text[range.end..]
                    .find('\n')
                    .map_or(block.text.len(), |i| range.end + i)
            } else {
                block.text.len()
            };
            cuts.push((cut, l));
        }
        if cuts.is_empty() {
            out.blocks.push(block.clone());
            continue;
        }
        cuts.sort_by_key(|(c, _)| *c);
        let mut start = 0usize;
        let mut i = 0;
        while i < cuts.len() {
            let cut = cuts[i].0;
            let piece = slice_block(block, start..cut);
            out.blocks.push(piece);
            let at = out.blocks.len() - 1;
            while i < cuts.len() && cuts[i].0 == cut {
                after.push((at, cuts[i].1));
                i += 1;
            }
            // skip the line break the block boundary replaces
            start = cut + 1;
        }
        if start < block.text.len() {
            out.blocks.push(slice_block(block, start..block.text.len()));
        }
    }
    // keep the order the links were given in for links after the same block
    after.sort_by_key(|(b, l)| (*b, links.iter().position(|x| x == l).unwrap_or(usize::MAX)));
    (out, after)
}

/// The part `range` of `block` with its spans clipped and rebased.
fn slice_block(block: &CommentBlock, range: Range<usize>) -> CommentBlock {
    let spans = block
        .spans
        .iter()
        .filter_map(|s| {
            let a = s.range.start.max(range.start);
            let b = s.range.end.min(range.end);
            (a < b).then(|| Span {
                range: a - range.start..b - range.start,
                style: s.style,
            })
        })
        .collect();
    CommentBlock {
        kind: block.kind,
        text: block.text[range].to_owned(),
        spans,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeName;
    use app_core::comment_ast::parse_comment;

    fn env_with<'a>(
        present: &'a dyn Fn(u64) -> bool,
        you: &'a dyn Fn(u64) -> bool,
        options: CommentOptions,
    ) -> CommentEnv<'a> {
        CommentEnv {
            board: "g",
            thread_no: 100,
            present,
            you,
            options,
        }
    }

    fn lay(html: &str, options: CommentOptions) -> CommentLayout {
        let present = |n: u64| n == 100 || n == 101 || n == 102;
        let you = |n: u64| n == 102;
        let parsed = parse_comment(html, 100);
        layout_comment(&parsed.nodes, &env_with(&present, &you, options))
    }

    fn opts() -> CommentOptions {
        CommentOptions {
            mark_op_quotes: true,
            mark_cross_thread_quotes: true,
            quote_hash_navigation: false,
            remove_spoilers: false,
            reveal_text_spoilers: false,
            linkify: true,
            embedding: true,
        }
    }

    fn span_text<'a>(block: &'a CommentBlock, span: &Span) -> &'a str {
        &block.text[span.range.clone()]
    }

    #[test]
    fn greentext_bold_and_line_breaks() {
        let l = lay(
            r#"<span class="quote">&gt;be me</span><br>normal <b>bold</b>"#,
            opts(),
        );
        assert_eq!(l.blocks.len(), 1);
        let b = &l.blocks[0];
        assert_eq!(b.text, ">be me\nnormal bold");
        assert_eq!(span_text(b, &b.spans[0]), ">be me");
        assert!(b.spans[0].style.greentext);
        let bold = b.spans.iter().find(|s| s.style.bold).unwrap();
        assert_eq!(span_text(b, bold), "bold");
        // spans cover the whole text in order
        assert_eq!(b.spans.first().unwrap().range.start, 0);
        assert_eq!(b.spans.last().unwrap().range.end, b.text.len());
        for w in b.spans.windows(2) {
            assert_eq!(w[0].range.end, w[1].range.start);
        }
    }

    #[test]
    fn quote_marks_op_you_dead_and_cross_thread() {
        let html = r##"<a href="#p100" class="quotelink">&gt;&gt;100</a><br><a href="#p102" class="quotelink">&gt;&gt;102</a><br><a href="#p999" class="quotelink">&gt;&gt;999</a><br><a href="/g/thread/500#p505" class="quotelink">&gt;&gt;&gt;/g/505</a><br><a href="/v/thread/7#p8" class="quotelink">&gt;&gt;&gt;/v/8</a>"##;
        let l = lay(html, opts());
        let text = &l.blocks[0].text;
        assert_eq!(
            text,
            ">>100 (OP)\n>>102 (You)\n>>999 (Dead)\n>>>/g/505 (Cross-thread)\n>>>/v/8"
        );
        assert_eq!(
            l.links[0],
            LinkTarget::Quote {
                no: 100,
                you: false,
                op: true,
                dead: false
            }
        );
        assert!(matches!(l.links[1], LinkTarget::Quote { you: true, .. }));
        assert!(matches!(l.links[2], LinkTarget::Quote { dead: true, .. }));
        assert_eq!(
            l.links[3],
            LinkTarget::CrossThread {
                board: "g".into(),
                thread_no: 500,
                post_no: 505
            }
        );
        assert_eq!(l.quoted().collect::<Vec<_>>(), vec![100, 102, 999]);

        let no_op = lay(
            html,
            CommentOptions {
                mark_op_quotes: false,
                mark_cross_thread_quotes: false,
                ..opts()
            },
        );
        assert!(no_op.blocks[0].text.starts_with(">>100\n"));
        assert!(no_op.blocks[0].text.contains(">>>/g/505\n"));
    }

    #[test]
    fn hash_navigation_and_dead_spans() {
        let l = lay(
            r##"<a href="#p101" class="quotelink">&gt;&gt;101</a> <span class="deadlink">&gt;&gt;77</span>"##,
            CommentOptions {
                quote_hash_navigation: true,
                ..opts()
            },
        );
        let b = &l.blocks[0];
        assert_eq!(b.text, ">>101 # >>77 (Dead)");
        assert_eq!(l.links[1], LinkTarget::Hash(101));
        assert_eq!(l.links[2], LinkTarget::DeadQuote { post_no: Some(77) });
        let ranges = b.link_ranges();
        assert_eq!(ranges.len(), 3);
        assert_eq!(&b.text[ranges[1].0.clone()], "#");
    }

    #[test]
    fn spoilers_get_ids_or_are_removed() {
        let l = lay("a <s>one</s> b <s>two</s>", opts());
        assert_eq!(l.spoilers, 2);
        let b = &l.blocks[0];
        let ids: Vec<_> = b.spans.iter().filter_map(|s| s.style.spoiler).collect();
        assert_eq!(ids, vec![0, 1]);

        let removed = lay(
            "a <s>one</s>",
            CommentOptions {
                remove_spoilers: true,
                ..opts()
            },
        );
        assert_eq!(removed.blocks[0].text, "a one");
        assert_eq!(removed.spoilers, 0);
        let tagged = lay(
            "a <s>one</s>",
            CommentOptions {
                remove_spoilers: true,
                reveal_text_spoilers: true,
                ..opts()
            },
        );
        assert_eq!(tagged.blocks[0].text, "a [spoiler]one[/spoiler]");
    }

    #[test]
    fn code_blocks_split_text_and_swallow_breaks() {
        let l = lay(
            r#"look<br><pre class="prettyprint">fn main() {}<br>  x</pre><br>after"#,
            opts(),
        );
        let kinds: Vec<_> = l.blocks.iter().map(|b| b.kind).collect();
        assert_eq!(
            kinds,
            vec![BlockKind::Text, BlockKind::Code, BlockKind::Text]
        );
        assert_eq!(l.blocks[0].text, "look");
        assert_eq!(l.blocks[1].text, "fn main() {}\n  x");
        assert_eq!(l.blocks[2].text, "after");
        assert_eq!(l.text(), "look\nfn main() {}\n  x\nafter");
    }

    #[test]
    fn linkify_joins_wbr_and_adds_embed_toggle() {
        let l = lay(
            "see https://www.youtube.com/watch?v=dQw4w<wbr>9WgXcQ ok",
            opts(),
        );
        let b = &l.blocks[0];
        assert_eq!(
            b.text,
            "see https://www.youtube.com/watch?v=dQw4w9WgXcQ (embed) ok"
        );
        assert_eq!(
            l.links[0],
            LinkTarget::Url("https://www.youtube.com/watch?v=dQw4w9WgXcQ".into())
        );
        assert!(matches!(
            l.links[1],
            LinkTarget::Embed { key: "YouTube", .. }
        ));

        let plain = lay(
            "see https://example.com/x",
            CommentOptions {
                linkify: false,
                ..opts()
            },
        );
        assert!(plain.links.is_empty());
        let no_embed = lay(
            "https://youtu.be/dQw4w9WgXcQ",
            CommentOptions {
                embedding: false,
                ..opts()
            },
        );
        assert_eq!(no_embed.blocks[0].text, "https://youtu.be/dQw4w9WgXcQ");
        assert_eq!(no_embed.links.len(), 1);
    }

    #[test]
    fn fortune_and_exif() {
        let l = lay(
            r#"<span class="fortune" style="color:#0893e1"><br><br><b>Your fortune: Good Luck</b></span>"#,
            opts(),
        );
        assert!(
            l.blocks[0]
                .spans
                .iter()
                .any(|s| s.style.fortune == Some(0x0893e1))
        );
        assert_eq!(parse_hex_color("#abc"), Some(0xaabbcc));
        assert_eq!(parse_hex_color("nope"), None);
    }

    #[test]
    fn highlights_map_styles_links_spoilers_and_selection() {
        let p = ThemeName::Tomorrow.palette();
        let l = lay(
            r##"<span class="quote">&gt;green</span> <s>secret</s> <a href="#p101" class="quotelink">&gt;&gt;101</a>"##,
            opts(),
        );
        let b = &l.blocks[0];
        let hidden_none = |_: u64| false;
        let ctx = HighlightCtx {
            palette: p,
            reveal_spoilers: false,
            hovered_spoiler: None,
            hovered_link: None,
            hidden: &hidden_none,
            selection: None,
            open_links: &[],
        };
        let hs = block_highlights(b, &l.links, &ctx);
        let at = |hs: &[(Range<usize>, HighlightStyle)], needle: &str| {
            let start = b.text.find(needle).unwrap();
            hs.iter()
                .find(|(r, _)| r.contains(&start))
                .map(|(_, h)| *h)
                .unwrap_or_default()
        };
        assert_eq!(at(&hs, "green").color, Some(color(p.text_quote)));
        let spoiler = at(&hs, "secret");
        assert_eq!(spoiler.background_color, Some(color(p.spoiler_bg)));
        assert_eq!(spoiler.color, Some(color(p.spoiler_fg)));
        let quote = at(&hs, ">>101");
        assert_eq!(quote.color, Some(color(p.text_quotelink)));
        // No underline until the mouse is over it (4chan XT).
        assert!(quote.underline.is_none() && quote.strikethrough.is_none());
        // the plain space between spans carries no highlight
        for w in hs.windows(2) {
            assert!(w[0].0.end <= w[1].0.start);
        }

        // hover reveals the spoiler, hidden targets are struck through
        let hidden_101 = |n: u64| n == 101;
        let ctx2 = HighlightCtx {
            hovered_spoiler: Some(0),
            hidden: &hidden_101,
            ..ctx
        };
        let hs2 = block_highlights(b, &l.links, &ctx2);
        assert_eq!(at(&hs2, "secret").color, Some(color(p.spoiler_hover_fg)));
        assert!(at(&hs2, ">>101").strikethrough.is_some());
        let link_ix = l
            .links
            .iter()
            .position(|t| matches!(t, LinkTarget::Quote { no: 101, .. }))
            .unwrap() as u16;
        let hover = HighlightCtx {
            hovered_link: Some(link_ix),
            selection: None,
            ..ctx
        };
        assert!(
            at(&block_highlights(b, &l.links, &hover), ">>101")
                .underline
                .is_some()
        );

        // selection splits spans
        let start = b.text.find("reen").unwrap();
        let ctx3 = HighlightCtx {
            selection: Some(start..start + 4),
            ..ctx
        };
        let hs3 = block_highlights(b, &l.links, &ctx3);
        let sel = at(&hs3, "reen");
        assert_eq!(sel.background_color, Some(color(p.selection_bg)));
        assert_eq!(at(&hs3, ">green").color, Some(color(p.text_quote)));
        assert!(hs3.iter().any(|(r, _)| *r == (start..start + 4)));
    }

    #[test]
    fn open_links_are_faded() {
        let p = ThemeName::Tomorrow.palette();
        let l = lay(
            r##"<a href="#p101" class="quotelink">&gt;&gt;101</a>"##,
            opts(),
        );
        let none = |_: u64| false;
        let ctx = HighlightCtx {
            palette: p,
            reveal_spoilers: false,
            hovered_spoiler: None,
            hovered_link: None,
            hidden: &none,
            selection: None,
            open_links: &[0],
        };
        let hs = block_highlights(&l.blocks[0], &l.links, &ctx);
        assert_eq!(hs[0].1.fade_out, Some(0.3));
    }

    #[test]
    fn split_after_links_cuts_at_line_ends() {
        let html = r##"a <a href="#p101" class="quotelink">&gt;&gt;101</a> b<br>middle<br><a href="#p102" class="quotelink">&gt;&gt;102</a><br>end"##;
        let l = lay(html, opts());
        assert_eq!(l.blocks.len(), 1);
        let (s, after) = split_after_links(&l, &[1, 0]);
        let texts: Vec<&str> = s.blocks.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, vec!["a >>101 b", "middle\n>>102 (You)", "end"]);
        assert_eq!(after, vec![(0, 0), (1, 1)]);
        // spans rebased and still covering every block
        for b in &s.blocks {
            assert_eq!(b.spans.first().unwrap().range.start, 0);
            assert_eq!(b.spans.last().unwrap().range.end, b.text.len());
        }
        let q = &s.blocks[1];
        let (r, link) = q.link_ranges()[0].clone();
        assert_eq!(link, 1);
        assert_eq!(&q.text[r], ">>102 (You)");
        assert_eq!(s.links, l.links);

        // a link on the last line: shown after the whole block, nothing split off
        let (s2, after2) = split_after_links(&l, &[1]);
        assert_eq!(s2.blocks.len(), 2);
        assert_eq!(after2, vec![(0, 1)]);
        assert_eq!(s2.blocks[0].text, "a >>101 b\nmiddle\n>>102 (You)");
        // no wanted links: unchanged
        let (s3, after3) = split_after_links(&l, &[]);
        assert_eq!(s3, l);
        assert!(after3.is_empty());
    }

    #[test]
    fn selection_ranges_and_text() {
        let l = lay(
            r#"first line<br><pre class="prettyprint">code</pre>last"#,
            opts(),
        );
        let sel = TextSelection {
            key: 1,
            anchor: TextPoint {
                block: 2,
                offset: 2,
            },
            head: TextPoint {
                block: 0,
                offset: 6,
            },
        };
        assert_eq!(sel.block_range(0, 10), Some(6..10));
        assert_eq!(sel.block_range(1, 4), Some(0..4));
        assert_eq!(sel.block_range(2, 4), Some(0..2));
        assert_eq!(selected_text(&l, &sel), "line\ncode\nla");
        assert!(TextSelection::caret(1, sel.anchor).is_empty());
        assert_eq!(TextSelection::caret(1, sel.anchor).block_range(2, 4), None);

        assert_eq!(word_range("hello world_x", 8), 6..13);
        assert_eq!(word_range("a, b", 1), 0..1);
        assert_eq!(word_range("a, b", 2), 2..3);
        assert_eq!(line_range("one\ntwo\nthree", 5), 4..7);
    }
}
