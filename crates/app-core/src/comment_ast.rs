//! Single-pass 4chan HTML comment parser producing a lossless typed AST,
//! extracted quote targets, plain text, HTML entity decoding, and poster ID colors.

use serde::{Deserialize, Serialize};

/// A single node in a parsed 4chan post comment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommentNode {
    Text(String),
    LineBreak,
    WordBreak,
    /// `<span class="quote">` (greentext).
    Quote(Vec<CommentNode>),
    /// `<span class="deadlink">` (quoted post no longer exists on 4chan).
    DeadLink {
        text: String,
        post_no: Option<u64>,
    },
    /// `<a class="quotelink">` (same-thread `#p123` or cross-thread `/g/thread/1#p2`).
    QuoteLink {
        text: String,
        target_no: u64,
        cross_board: Option<String>,
        cross_thread: Option<u64>,
    },
    /// `<s>` or `<span class="spoiler">`.
    Spoiler(Vec<CommentNode>),
    /// `<b>` or `<strong>`.
    Bold(Vec<CommentNode>),
    /// `<i>` or `<em>`.
    Italic(Vec<CommentNode>),
    /// `<u>`.
    Underline(Vec<CommentNode>),
    /// `<span class="abbr">`.
    Abbr(Vec<CommentNode>),
    /// `<span class="sjis">`.
    Sjis(Vec<CommentNode>),
    /// `<pre class="prettyprint">` / `<pre>`.
    CodeBlock(String),
    /// `<span class="fortune" style="color:#...">`.
    Fortune {
        color: Option<String>,
        text: String,
    },
    /// `<table class="exif">` key/value rows.
    ExifTable(Vec<(String, String)>),
    /// Linkified or explicitly allowed external URL.
    ExternalLink {
        text: String,
        href: String,
    },
}

/// Output of [`parse_comment`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedComment {
    pub nodes: Vec<CommentNode>,
    pub quoted_nos: Vec<u64>,
    pub plain_text: String,
}

/// RGB badge color for a 4chan poster ID, matching `posterIdColor` in `src/parser.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PosterIdColor {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub bg: String,
    pub fg: String,
}

const DROPPED_CONTAINERS: &[&str] = &[
    "script", "style", "iframe", "object", "embed", "svg", "math", "video", "audio",
];

const DROPPED_VOID_TAGS: &[&str] = &["img", "input", "source", "track"];

const VOID_TAGS: &[&str] = &[
    "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "param", "source",
    "track", "wbr",
];

fn named_entity(name: &str) -> Option<&'static str> {
    match name {
        "amp" => Some("&"),
        "lt" => Some("<"),
        "gt" => Some(">"),
        "quot" => Some("\""),
        "apos" => Some("'"),
        "nbsp" => Some("\u{00a0}"),
        "ndash" => Some("\u{2013}"),
        "mdash" => Some("\u{2014}"),
        "hellip" => Some("\u{2026}"),
        "lsquo" => Some("\u{2018}"),
        "rsquo" => Some("\u{2019}"),
        "ldquo" => Some("\u{201c}"),
        "rdquo" => Some("\u{201d}"),
        "copy" => Some("\u{00a9}"),
        "reg" => Some("\u{00ae}"),
        "trade" => Some("\u{2122}"),
        "times" => Some("\u{00d7}"),
        "divide" => Some("\u{00f7}"),
        "bull" => Some("\u{2022}"),
        "middot" => Some("\u{00b7}"),
        "laquo" => Some("\u{00ab}"),
        "raquo" => Some("\u{00bb}"),
        "deg" => Some("\u{00b0}"),
        "plusmn" => Some("\u{00b1}"),
        "euro" => Some("\u{20ac}"),
        "pound" => Some("\u{00a3}"),
        "yen" => Some("\u{00a5}"),
        "cent" => Some("\u{00a2}"),
        "sect" => Some("\u{00a7}"),
        "para" => Some("\u{00b6}"),
        "shy" => Some("\u{00ad}"),
        "zwj" => Some("\u{200d}"),
        "zwnj" => Some("\u{200c}"),
        _ => None,
    }
}

/// Decodes HTML entities (decimal, hex, and common named entities) in a single pass.
pub fn decode_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_owned();
    }
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;

    while i < len {
        if bytes[i] == b'&'
            && let Some((decoded, next_i)) = parse_entity_at(raw, i)
        {
            out.push_str(&decoded);
            i = next_i;
            continue;
        }
        let ch = raw[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn parse_entity_at(raw: &str, start: usize) -> Option<(String, usize)> {
    let rest = &raw[start + 1..];
    let semi = rest.find(';')?;
    if semi == 0 || semi > 13 {
        return None;
    }
    let body = &rest[..semi];
    let next_i = start + 1 + semi + 1;

    if let Some(num) = body.strip_prefix('#') {
        let cp = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
            if hex.is_empty() || hex.len() > 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            u32::from_str_radix(hex, 16).ok()?
        } else {
            if num.is_empty() || num.len() > 7 || !num.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            num.parse::<u32>().ok()?
        };
        if cp == 0 || cp > 0x10_FFFF || (0xD800..=0xDFFF).contains(&cp) {
            return None;
        }
        let ch = char::from_u32(cp)?;
        return Some((ch.to_string(), next_i));
    }

    if body.len() >= 2
        && body.as_bytes()[0].is_ascii_alphabetic()
        && body.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        if let Some(s) = named_entity(body) {
            return Some((s.to_owned(), next_i));
        }
        let lower = body.to_ascii_lowercase();
        if let Some(s) = named_entity(&lower) {
            return Some((s.to_owned(), next_i));
        }
    }

    None
}

fn is_tag_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b':'
}

fn is_space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0C)
}

fn find_tag_end(src: &str, start: usize) -> Option<usize> {
    let bytes = src.as_bytes();
    let mut quote: u8 = 0;
    for (idx, &b) in bytes.iter().enumerate().skip(start + 1) {
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
        } else if b == b'>' {
            return Some(idx);
        }
    }
    None
}

#[derive(Default)]
struct TagAttrs {
    href: String,
    class_name: String,
    style: String,
}

fn parse_tag_attrs(src: &str, start: usize, end: usize) -> TagAttrs {
    let bytes = src.as_bytes();
    let mut attrs = TagAttrs::default();
    let mut i = start;

    while i < end {
        while i < end && (is_space(bytes[i]) || bytes[i] == b'/') {
            i += 1;
        }
        if i >= end {
            break;
        }

        let name_start = i;
        while i < end && !is_space(bytes[i]) && bytes[i] != b'=' && bytes[i] != b'/' {
            i += 1;
        }
        let name = src[name_start..i].to_ascii_lowercase();

        while i < end && is_space(bytes[i]) {
            i += 1;
        }

        let mut val = "";
        if i < end && bytes[i] == b'=' {
            i += 1;
            while i < end && is_space(bytes[i]) {
                i += 1;
            }
            if i < end {
                let q = bytes[i];
                if q == b'"' || q == b'\'' {
                    i += 1;
                    let val_start = i;
                    while i < end && bytes[i] != q {
                        i += 1;
                    }
                    val = &src[val_start..i];
                    if i < end {
                        i += 1;
                    }
                } else {
                    let val_start = i;
                    while i < end && !is_space(bytes[i]) {
                        i += 1;
                    }
                    val = &src[val_start..i];
                }
            }
        }

        match name.as_str() {
            "href" => attrs.href = decode_entities(val),
            "class" => attrs.class_name = decode_entities(val),
            "style" => attrs.style = decode_entities(val),
            _ => {}
        }
    }

    attrs
}

fn has_class_token(class_name: &str, token: &str) -> bool {
    !class_name.is_empty() && class_name.split_whitespace().any(|t| t == token)
}

fn skip_until_closing_tag(src: &str, from: usize, tag: &str) -> usize {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let tag_len = tag.len();
    let mut pos = from;
    while pos < len {
        let Some(rel_lt) = src[pos..].find('<') else {
            return len;
        };
        let lt = pos + rel_lt;
        if lt + 2 + tag_len <= len && bytes[lt + 1] == b'/' {
            let candidate = &src[lt + 2..lt + 2 + tag_len];
            if candidate.eq_ignore_ascii_case(tag) {
                let after = lt + 2 + tag_len;
                if after < len && (bytes[after] == b'>' || is_space(bytes[after])) {
                    return match src[after..].find('>') {
                        Some(rel_gt) => after + rel_gt + 1,
                        None => len,
                    };
                }
            }
        }
        pos = lt + 1;
    }
    len
}

fn parse_same_thread_quote_href(href: &str) -> Option<u64> {
    let digits = href.strip_prefix("#p")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok().filter(|&n| n > 0)
}

fn parse_cross_thread_quote_href(href: &str) -> Option<(String, u64, u64)> {
    let rest = href.strip_prefix('/')?;
    let (board, after_board) = rest.split_once("/thread/")?;
    if board.is_empty()
        || !board
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return None;
    }
    let (thread_str, post_opt) = match after_board.split_once("#p") {
        Some((t, p)) => (t, Some(p)),
        None => (after_board, None),
    };
    if thread_str.is_empty() || !thread_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let thread_no: u64 = thread_str.parse().ok()?;
    let post_no = match post_opt {
        Some(p) => {
            if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            p.parse().ok()?
        }
        None => thread_no,
    };
    Some((board.to_owned(), thread_no, post_no))
}

fn parse_quote_text_no(text: &str) -> Option<u64> {
    let digits = text.trim().strip_prefix(">>")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok().filter(|&n| n > 0)
}

fn extract_style_color(style: &str) -> Option<String> {
    for decl in style.split(';') {
        if let Some((prop, val)) = decl.split_once(':')
            && prop.trim().eq_ignore_ascii_case("color")
        {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn parse_exif_table(table_html: &str) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    let lower = table_html.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(rel_tr) = lower[pos..].find("<tr") {
        let tr_start = pos + rel_tr;
        let Some(tr_gt) = find_tag_end(table_html, tr_start) else {
            break;
        };
        let tr_end = skip_until_closing_tag(table_html, tr_gt + 1, "tr");
        let tr_body = &table_html[tr_gt + 1..tr_end];
        let mut cells = Vec::new();
        let tr_lower = tr_body.to_ascii_lowercase();
        let mut cpos = 0;
        while let Some(rel_td) = tr_lower[cpos..].find("<td") {
            let td_start = cpos + rel_td;
            let Some(td_gt) = find_tag_end(tr_body, td_start) else {
                break;
            };
            let td_end = skip_until_closing_tag(tr_body, td_gt + 1, "td");
            let inner = &tr_body[td_gt + 1..td_end];
            // Strip trailing </td>
            let inner = inner.rfind('<').map_or(inner, |idx| &inner[..idx]);
            cells.push(strip_html_to_text(inner));
            cpos = td_end;
        }
        if cells.len() >= 2 && !cells[0].is_empty() {
            rows.push((cells[0].clone(), cells[1].clone()));
        }
        pos = tr_end;
    }
    rows
}

enum FrameKind {
    Root,
    Passthrough,
    Quote,
    DeadLink,
    Spoiler,
    Bold,
    Italic,
    Underline,
    Abbr,
    Sjis,
    CodeBlock,
    Fortune(Option<String>),
}

struct Frame {
    tag: String,
    kind: FrameKind,
    children: Vec<CommentNode>,
    raw_text: String,
}

struct PendingAnchor {
    href: String,
    class_name: String,
    text: String,
}

fn append_plain_text(node: &CommentNode, out: &mut String) {
    match node {
        CommentNode::Text(s) => out.push_str(s),
        CommentNode::LineBreak => out.push('\n'),
        CommentNode::WordBreak => {}
        CommentNode::Quote(children)
        | CommentNode::Spoiler(children)
        | CommentNode::Bold(children)
        | CommentNode::Italic(children)
        | CommentNode::Underline(children)
        | CommentNode::Abbr(children)
        | CommentNode::Sjis(children) => {
            for c in children {
                append_plain_text(c, out);
            }
        }
        CommentNode::DeadLink { text, .. }
        | CommentNode::QuoteLink { text, .. }
        | CommentNode::CodeBlock(text)
        | CommentNode::Fortune { text, .. }
        | CommentNode::ExternalLink { text, .. } => out.push_str(text),
        CommentNode::ExifTable(rows) => {
            for (k, v) in rows {
                out.push_str(k);
                out.push_str(": ");
                out.push_str(v);
                out.push('\n');
            }
        }
    }
}

fn push_node_into(frame: &mut Frame, node: CommentNode) {
    match frame.kind {
        FrameKind::CodeBlock | FrameKind::DeadLink | FrameKind::Fortune(_) => {
            append_plain_text(&node, &mut frame.raw_text);
        }
        _ => {
            if let CommentNode::Text(ref new_s) = node
                && let Some(CommentNode::Text(prev)) = frame.children.last_mut()
            {
                prev.push_str(new_s);
                return;
            }
            frame.children.push(node);
        }
    }
}

fn finish_frame(frame: Frame, parent: &mut Frame, plain_text: &mut String) {
    let built = match frame.kind {
        FrameKind::Root => return,
        FrameKind::Passthrough => {
            for child in frame.children {
                push_node_into(parent, child);
            }
            return;
        }
        FrameKind::Quote => CommentNode::Quote(frame.children),
        FrameKind::DeadLink => {
            let post_no = parse_quote_text_no(&frame.raw_text);
            CommentNode::DeadLink {
                text: frame.raw_text,
                post_no,
            }
        }
        FrameKind::Spoiler => CommentNode::Spoiler(frame.children),
        FrameKind::Bold => CommentNode::Bold(frame.children),
        FrameKind::Italic => CommentNode::Italic(frame.children),
        FrameKind::Underline => CommentNode::Underline(frame.children),
        FrameKind::Abbr => CommentNode::Abbr(frame.children),
        FrameKind::Sjis => CommentNode::Sjis(frame.children),
        FrameKind::CodeBlock => {
            plain_text.push('\n');
            CommentNode::CodeBlock(frame.raw_text)
        }
        FrameKind::Fortune(color) => CommentNode::Fortune {
            color,
            text: frame.raw_text,
        },
    };
    push_node_into(parent, built);
}

/// Parses raw 4chan `com` HTML into a lossless [`ParsedComment`] AST, deduplicated
/// same-thread `quoted_nos`, and normalized `plain_text`.
pub fn parse_comment(raw_html: &str, thread_no: u64) -> ParsedComment {
    if raw_html.is_empty() {
        return ParsedComment::default();
    }

    let mut quoted_nos: Vec<u64> = Vec::new();
    let mut plain_text = String::with_capacity(raw_html.len());
    let mut stack: Vec<Frame> = vec![Frame {
        tag: "#root".to_owned(),
        kind: FrameKind::Root,
        children: Vec::new(),
        raw_text: String::new(),
    }];
    let mut pending_anchor: Option<PendingAnchor> = None;

    let push_text = |raw_chunk: &str,
                     pending: &mut Option<PendingAnchor>,
                     stack: &mut [Frame],
                     plain: &mut String| {
        if raw_chunk.is_empty() {
            return;
        }
        let decoded = decode_entities(raw_chunk);
        if decoded.is_empty() {
            return;
        }
        if let Some(anchor) = pending.as_mut() {
            anchor.text.push_str(&decoded);
        } else {
            plain.push_str(&decoded);
            if let Some(top) = stack.last_mut() {
                push_node_into(top, CommentNode::Text(decoded));
            }
        }
    };

    let flush_anchor = |pending: &mut Option<PendingAnchor>,
                        stack: &mut [Frame],
                        quoted: &mut Vec<u64>,
                        plain: &mut String| {
        let Some(anchor) = pending.take() else {
            return;
        };
        let Some(top) = stack.last_mut() else {
            return;
        };
        let trimmed = anchor.text.trim();
        let is_quote_class = has_class_token(&anchor.class_name, "quotelink");

        if is_quote_class && let Some(target_no) = parse_same_thread_quote_href(&anchor.href) {
            if !quoted.contains(&target_no) {
                quoted.push(target_no);
            }
            let text = if trimmed.is_empty() {
                format!(">>{target_no}")
            } else {
                trimmed.to_owned()
            };
            let plain_label = if target_no == thread_no && !text.contains("(OP)") {
                format!("{text} (OP)")
            } else {
                text.clone()
            };
            plain.push_str(&plain_label);
            push_node_into(
                top,
                CommentNode::QuoteLink {
                    text,
                    target_no,
                    cross_board: None,
                    cross_thread: None,
                },
            );
            return;
        }

        if is_quote_class
            && let Some((board, cross_thread, target_no)) =
                parse_cross_thread_quote_href(&anchor.href)
        {
            let text = if trimmed.is_empty() {
                format!(">>>/{board}/{target_no}")
            } else {
                trimmed.to_owned()
            };
            plain.push_str(&text);
            push_node_into(
                top,
                CommentNode::QuoteLink {
                    text,
                    target_no,
                    cross_board: Some(board),
                    cross_thread: Some(cross_thread),
                },
            );
            return;
        }

        if is_quote_class && let Some(target_no) = parse_quote_text_no(trimmed) {
            if !quoted.contains(&target_no) {
                quoted.push(target_no);
            }
            let text = format!(">>{target_no}");
            let plain_label = if target_no == thread_no {
                format!("{text} (OP)")
            } else {
                text.clone()
            };
            plain.push_str(&plain_label);
            push_node_into(
                top,
                CommentNode::QuoteLink {
                    text,
                    target_no,
                    cross_board: None,
                    cross_thread: None,
                },
            );
            return;
        }

        // Untrusted <a> tags: preserve text safely without turning into a clickable href.
        if !anchor.text.is_empty() {
            plain.push_str(&anchor.text);
            push_node_into(top, CommentNode::Text(anchor.text));
        }
    };

    let bytes = raw_html.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        let Some(rel_lt) = raw_html[i..].find('<') else {
            push_text(
                &raw_html[i..],
                &mut pending_anchor,
                &mut stack,
                &mut plain_text,
            );
            break;
        };
        let lt = i + rel_lt;
        if lt > i {
            push_text(
                &raw_html[i..lt],
                &mut pending_anchor,
                &mut stack,
                &mut plain_text,
            );
        }

        // HTML comment `<!-- ... -->`
        if lt + 3 < len && &bytes[lt + 1..lt + 4] == b"!--" {
            i = match raw_html[lt + 4..].find("-->") {
                Some(rel_end) => lt + 4 + rel_end + 3,
                None => len,
            };
            continue;
        }

        if lt + 1 >= len {
            push_text("<", &mut pending_anchor, &mut stack, &mut plain_text);
            break;
        }

        let is_closing = bytes[lt + 1] == b'/';
        let name_start = if is_closing { lt + 2 } else { lt + 1 };
        if name_start >= len || !bytes[name_start].is_ascii_alphabetic() {
            push_text("<", &mut pending_anchor, &mut stack, &mut plain_text);
            i = lt + 1;
            continue;
        }

        let Some(gt) = find_tag_end(raw_html, lt) else {
            push_text(
                &raw_html[lt..],
                &mut pending_anchor,
                &mut stack,
                &mut plain_text,
            );
            break;
        };

        let mut name_end = name_start;
        while name_end < gt && is_tag_name_byte(bytes[name_end]) {
            name_end += 1;
        }
        let tag = raw_html[name_start..name_end].to_ascii_lowercase();
        let self_closing = bytes[gt - 1] == b'/';
        i = gt + 1;

        if is_closing {
            if tag == "a" && pending_anchor.is_some() {
                flush_anchor(
                    &mut pending_anchor,
                    &mut stack,
                    &mut quoted_nos,
                    &mut plain_text,
                );
                continue;
            }
            if pending_anchor.is_some() {
                continue;
            }
            if let Some(match_idx) = (1..stack.len()).rev().find(|&idx| stack[idx].tag == tag) {
                while stack.len() > match_idx {
                    let popped = stack.pop().unwrap();
                    if let Some(parent) = stack.last_mut() {
                        finish_frame(popped, parent, &mut plain_text);
                    }
                }
            }
            continue;
        }

        if let Some(anchor) = pending_anchor.as_mut() {
            if tag == "a" {
                flush_anchor(
                    &mut pending_anchor,
                    &mut stack,
                    &mut quoted_nos,
                    &mut plain_text,
                );
            } else if DROPPED_CONTAINERS.contains(&tag.as_str()) {
                if !self_closing {
                    i = skip_until_closing_tag(raw_html, i, &tag);
                }
                continue;
            } else {
                if tag == "br" {
                    anchor.text.push('\n');
                }
                continue;
            }
        }

        if DROPPED_CONTAINERS.contains(&tag.as_str()) {
            if !self_closing {
                i = skip_until_closing_tag(raw_html, i, &tag);
            }
            continue;
        }
        if DROPPED_VOID_TAGS.contains(&tag.as_str()) {
            continue;
        }

        match tag.as_str() {
            "br" => {
                plain_text.push('\n');
                if let Some(top) = stack.last_mut() {
                    push_node_into(top, CommentNode::LineBreak);
                }
            }
            "wbr" => {
                if let Some(top) = stack.last_mut() {
                    push_node_into(top, CommentNode::WordBreak);
                }
            }
            "b" | "strong" => {
                if !self_closing {
                    stack.push(Frame {
                        tag,
                        kind: FrameKind::Bold,
                        children: Vec::new(),
                        raw_text: String::new(),
                    });
                }
            }
            "i" | "em" => {
                if !self_closing {
                    stack.push(Frame {
                        tag,
                        kind: FrameKind::Italic,
                        children: Vec::new(),
                        raw_text: String::new(),
                    });
                }
            }
            "u" => {
                if !self_closing {
                    stack.push(Frame {
                        tag,
                        kind: FrameKind::Underline,
                        children: Vec::new(),
                        raw_text: String::new(),
                    });
                }
            }
            "s" => {
                if !self_closing {
                    stack.push(Frame {
                        tag,
                        kind: FrameKind::Spoiler,
                        children: Vec::new(),
                        raw_text: String::new(),
                    });
                }
            }
            "pre" => {
                if !self_closing {
                    stack.push(Frame {
                        tag,
                        kind: FrameKind::CodeBlock,
                        children: Vec::new(),
                        raw_text: String::new(),
                    });
                } else {
                    plain_text.push('\n');
                }
            }
            "table" => {
                let attrs = parse_tag_attrs(raw_html, name_end, gt);
                if has_class_token(&attrs.class_name, "exif") && !self_closing {
                    let end = skip_until_closing_tag(raw_html, i, "table");
                    let rows = parse_exif_table(&raw_html[i..end]);
                    i = end;
                    if !rows.is_empty() {
                        for (k, v) in &rows {
                            plain_text.push_str(k);
                            plain_text.push_str(": ");
                            plain_text.push_str(v);
                            plain_text.push('\n');
                        }
                        if let Some(top) = stack.last_mut() {
                            push_node_into(top, CommentNode::ExifTable(rows));
                        }
                    }
                } else if !self_closing {
                    stack.push(Frame {
                        tag,
                        kind: FrameKind::Passthrough,
                        children: Vec::new(),
                        raw_text: String::new(),
                    });
                }
            }
            "span" => {
                let attrs = parse_tag_attrs(raw_html, name_end, gt);
                let kind = if has_class_token(&attrs.class_name, "quote") {
                    FrameKind::Quote
                } else if has_class_token(&attrs.class_name, "deadlink") {
                    FrameKind::DeadLink
                } else if has_class_token(&attrs.class_name, "spoiler") {
                    FrameKind::Spoiler
                } else if has_class_token(&attrs.class_name, "abbr") {
                    FrameKind::Abbr
                } else if has_class_token(&attrs.class_name, "sjis") {
                    FrameKind::Sjis
                } else if has_class_token(&attrs.class_name, "fortune") {
                    FrameKind::Fortune(extract_style_color(&attrs.style))
                } else {
                    FrameKind::Passthrough
                };
                if !self_closing {
                    stack.push(Frame {
                        tag,
                        kind,
                        children: Vec::new(),
                        raw_text: String::new(),
                    });
                }
            }
            "a" => {
                let attrs = parse_tag_attrs(raw_html, name_end, gt);
                pending_anchor = Some(PendingAnchor {
                    href: attrs.href,
                    class_name: attrs.class_name,
                    text: String::new(),
                });
                if self_closing {
                    flush_anchor(
                        &mut pending_anchor,
                        &mut stack,
                        &mut quoted_nos,
                        &mut plain_text,
                    );
                }
            }
            _ => {
                if !self_closing && !VOID_TAGS.contains(&tag.as_str()) {
                    stack.push(Frame {
                        tag,
                        kind: FrameKind::Passthrough,
                        children: Vec::new(),
                        raw_text: String::new(),
                    });
                }
            }
        }
    }

    flush_anchor(
        &mut pending_anchor,
        &mut stack,
        &mut quoted_nos,
        &mut plain_text,
    );

    // Unwind any unclosed tags cleanly into root.
    while stack.len() > 1 {
        let popped = stack.pop().unwrap();
        if let Some(parent) = stack.last_mut() {
            finish_frame(popped, parent, &mut plain_text);
        }
    }

    let nodes = stack.pop().map(|f| f.children).unwrap_or_default();
    ParsedComment {
        nodes,
        quoted_nos,
        plain_text: plain_text.trim().to_owned(),
    }
}

/// Safely decodes HTML entities and strips tags to plain text (for catalog snippets,
/// watcher teasers, search indexing, and filter matching).
pub fn strip_html_to_text(raw_html: &str) -> String {
    if raw_html.is_empty() {
        return String::new();
    }
    if !raw_html.contains('<') {
        return collapse_space_before_newlines(&decode_entities(raw_html));
    }

    let bytes = raw_html.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;

    while i < len {
        let Some(rel_lt) = raw_html[i..].find('<') else {
            out.push_str(&raw_html[i..]);
            break;
        };
        let lt = i + rel_lt;
        if lt > i {
            out.push_str(&raw_html[i..lt]);
        }

        if lt + 3 < len && &bytes[lt + 1..lt + 4] == b"!--" {
            i = match raw_html[lt + 4..].find("-->") {
                Some(rel_end) => lt + 4 + rel_end + 3,
                None => len,
            };
            continue;
        }

        if lt + 1 >= len {
            out.push('<');
            break;
        }
        let is_closing = bytes[lt + 1] == b'/';
        let name_start = if is_closing { lt + 2 } else { lt + 1 };
        if name_start >= len || !bytes[name_start].is_ascii_alphabetic() {
            out.push('<');
            i = lt + 1;
            continue;
        }

        let Some(gt) = find_tag_end(raw_html, lt) else {
            out.push_str(&raw_html[lt..]);
            break;
        };

        let mut name_end = name_start;
        while name_end < gt && is_tag_name_byte(bytes[name_end]) {
            name_end += 1;
        }
        let tag = raw_html[name_start..name_end].to_ascii_lowercase();
        let self_closing = bytes[gt - 1] == b'/';
        i = gt + 1;

        if !is_closing && DROPPED_CONTAINERS.contains(&tag.as_str()) {
            if !self_closing {
                i = skip_until_closing_tag(raw_html, i, &tag);
            }
            continue;
        }

        if (!is_closing && tag == "br")
            || (is_closing && matches!(tag.as_str(), "p" | "div" | "pre"))
        {
            out.push('\n');
        }
    }

    collapse_space_before_newlines(&decode_entities(&out))
}

fn collapse_space_before_newlines(text: &str) -> String {
    // Matches JS `.replace(/\s+\n/g, "\n").trim()`
    let mut out = String::with_capacity(text.len());
    let mut pending_ws = String::new();
    for ch in text.chars() {
        if ch == '\n' {
            pending_ws.clear();
            out.push('\n');
        } else if ch.is_whitespace() {
            pending_ws.push(ch);
        } else {
            out.push_str(&pending_ws);
            pending_ws.clear();
            out.push(ch);
        }
    }
    out.trim().to_owned()
}

/// Fast extraction of same-thread quoted post numbers (`#p12345`) from raw 4chan `com` HTML.
pub fn extract_quoted_nos(raw_html: &str) -> Vec<u64> {
    if raw_html.is_empty() || !raw_html.contains("#p") {
        return Vec::new();
    }
    let bytes = raw_html.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0;

    while i < len {
        let Some(rel_lt) = raw_html[i..].find('<') else {
            break;
        };
        let lt = i + rel_lt;
        if lt + 2 < len
            && (bytes[lt + 1] == b'a' || bytes[lt + 1] == b'A')
            && is_space(bytes[lt + 2])
        {
            let Some(gt) = find_tag_end(raw_html, lt) else {
                break;
            };
            let attrs = parse_tag_attrs(raw_html, lt + 2, gt);
            if has_class_token(&attrs.class_name, "quotelink")
                && let Some(no) = parse_same_thread_quote_href(&attrs.href)
                && !out.contains(&no)
            {
                out.push(no);
            }
            i = gt + 1;
        } else {
            i = lt + 1;
        }
    }
    out
}

/// Returns true if `ext` is a 4chan video extension (`.webm` or `.mp4`, case-insensitive).
pub fn is_video_ext(ext: Option<&str>) -> bool {
    ext.is_some_and(|e| e.eq_ignore_ascii_case(".webm") || e.eq_ignore_ascii_case(".mp4"))
}

/// Computes the exact RGB background & foreground badge colors for a 4chan poster ID,
/// matching `posterIdColor` in `src/parser.ts` byte-for-byte.
pub fn poster_id_color(id: &str) -> PosterIdColor {
    let mut hash: i32 = 0;
    for unit in id.encode_utf16() {
        hash = hash
            .wrapping_shl(5)
            .wrapping_sub(hash)
            .wrapping_add(i32::from(unit));
    }
    let u = hash as u32;
    let r = ((u >> 16) & 0xff) as u8;
    let g = ((u >> 8) & 0xff) as u8;
    let b = (u & 0xff) as u8;
    let luminance = 0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b);
    let fg = if luminance > 140.0 {
        "#111".to_owned()
    } else {
        "#f5f5f5".to_owned()
    };
    PosterIdColor {
        r,
        g,
        b,
        bg: format!("rgb({r}, {g}, {b})"),
        fg,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_entities_handles_named_decimal_hex_and_invalid() {
        assert_eq!(decode_entities("plain text"), "plain text");
        assert_eq!(
            decode_entities("&gt;&gt;123 &amp; &lt;tag&gt; &quot;hi&quot; &#039;ok&#39;"),
            ">>123 & <tag> \"hi\" 'ok'"
        );
        assert_eq!(decode_entities("&#x1F600; &mdash; &hellip;"), "😀 — …");
        // Surrogates, zero, and unknown entities are left untouched.
        assert_eq!(
            decode_entities("&#0; &#xD800; &unknown;"),
            "&#0; &#xD800; &unknown;"
        );
    }

    #[test]
    fn parse_comment_handles_quotes_spoilers_greentext_deadlinks_and_wbr() {
        let html = concat!(
            "<a href=\"#p100\" class=\"quotelink\">&gt;&gt;100</a><br>",
            "<a href=\"/v/thread/500#p505\" class=\"quotelink\">&gt;&gt;&gt;/v/505</a><br>",
            "<span class=\"deadlink\">&gt;&gt;999</span><br>",
            "<span class=\"quote\">&gt;implying <s>hidden <wbr>truth</s></span>"
        );
        let parsed = parse_comment(html, 100);
        assert_eq!(parsed.quoted_nos, vec![100]);
        assert_eq!(
            parsed.nodes,
            vec![
                CommentNode::QuoteLink {
                    text: ">>100".into(),
                    target_no: 100,
                    cross_board: None,
                    cross_thread: None,
                },
                CommentNode::LineBreak,
                CommentNode::QuoteLink {
                    text: ">>>/v/505".into(),
                    target_no: 505,
                    cross_board: Some("v".into()),
                    cross_thread: Some(500),
                },
                CommentNode::LineBreak,
                CommentNode::DeadLink {
                    text: ">>999".into(),
                    post_no: Some(999),
                },
                CommentNode::LineBreak,
                CommentNode::Quote(vec![
                    CommentNode::Text(">implying ".into()),
                    CommentNode::Spoiler(vec![
                        CommentNode::Text("hidden ".into()),
                        CommentNode::WordBreak,
                        CommentNode::Text("truth".into()),
                    ]),
                ]),
            ]
        );
        assert_eq!(
            parsed.plain_text,
            ">>100 (OP)\n>>>/v/505\n>>999\n>implying hidden truth"
        );
    }

    #[test]
    fn parse_comment_drops_scripts_and_untrusted_links_and_preserves_code_blocks() {
        let html = concat!(
            "<script>alert(1)</script>",
            "<a href=\"javascript:alert(1)\">click me</a>",
            "<pre class=\"prettyprint\">fn main() {<br>    println!(&quot;hi&quot;);<br>}</pre>",
            "<span class=\"fortune\" style=\"color:#e7890c\"><b>Your fortune: Good Luck</b></span>"
        );
        let parsed = parse_comment(html, 1);
        assert_eq!(
            parsed.nodes,
            vec![
                CommentNode::Text("click me".into()),
                CommentNode::CodeBlock("fn main() {\n    println!(\"hi\");\n}".into()),
                CommentNode::Fortune {
                    color: Some("#e7890c".into()),
                    text: "Your fortune: Good Luck".into(),
                },
            ]
        );
        assert!(!parsed.plain_text.contains("alert"));
    }

    #[test]
    fn parse_comment_parses_exif_table() {
        let html = "Check this<table class=\"exif\"><tr><td colspan=\"2\"><b>EXIF</b></td></tr><tr><td>Camera</td><td>Canon &amp; Co</td></tr></table>";
        let parsed = parse_comment(html, 1);
        assert_eq!(
            parsed.nodes,
            vec![
                CommentNode::Text("Check this".into()),
                CommentNode::ExifTable(vec![("Camera".into(), "Canon & Co".into())]),
            ]
        );
    }

    #[test]
    fn strip_html_to_text_and_extract_quoted_nos_match_parser_ts() {
        let html = "<a href=\"#p42\" class=\"quotelink\">&gt;&gt;42</a>  <br>hello &amp; <script>bad()</script>world<!-- comment -->";
        assert_eq!(strip_html_to_text(html), ">>42\nhello & world");
        assert_eq!(extract_quoted_nos(html), vec![42]);
        assert!(is_video_ext(Some(".webm")));
        assert!(is_video_ext(Some(".MP4")));
        assert!(!is_video_ext(Some(".jpg")));
        assert!(!is_video_ext(None));
    }

    #[test]
    fn poster_id_color_matches_parser_ts_exact_hash() {
        // Cross-checked directly against `src/parser.ts::posterIdColor`.
        let cases = [
            ("Heaven", (154, 18, 59), "rgb(154, 18, 59)", "#f5f5f5"),
            ("Ab12Cd34", (205, 19, 196), "rgb(205, 19, 196)", "#f5f5f5"),
            ("Mod", (1, 46, 226), "rgb(1, 46, 226)", "#f5f5f5"),
            ("z9K2mPqR", (129, 104, 74), "rgb(129, 104, 74)", "#f5f5f5"),
            ("", (0, 0, 0), "rgb(0, 0, 0)", "#f5f5f5"),
        ];
        for (id, rgb, bg, fg) in cases {
            let c = poster_id_color(id);
            assert_eq!((c.r, c.g, c.b), rgb, "id={id}");
            assert_eq!(c.bg, bg, "id={id}");
            assert_eq!(c.fg, fg, "id={id}");
        }
    }
}
