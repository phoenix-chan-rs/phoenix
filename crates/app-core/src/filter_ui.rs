//! Pure UI helpers for extracting filterable post field values, building Post Menu filter lines,
//! and editing/testing raw 4chan X filter rule lines.

use std::sync::OnceLock;

use chan_api::Post;
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

use crate::comment_ast::decode_entities;

/// Filter fields that have values per post (or per file).
pub const POST_VALUE_FIELDS: &[&str] = &[
    "name",
    "uniqueID",
    "tripcode",
    "capcode",
    "pass",
    "email",
    "subject",
    "comment",
    "flag",
    "filename",
    "dimensions",
    "filesize",
    "MD5",
    "postID",
];

/// Menu labels used by XT's Filter submenu.
pub fn field_menu_label(field: &str) -> &'static str {
    match field {
        "name" => "Name",
        "uniqueID" => "Unique ID",
        "tripcode" => "Tripcode",
        "capcode" => "Capcode",
        "pass" => "Pass Date",
        "email" => "Email",
        "subject" => "Subject",
        "comment" => "Comment",
        "flag" => "Flag",
        "filename" => "Filename",
        "dimensions" => "Image dimensions",
        "filesize" => "Filesize",
        "MD5" => "Image MD5",
        "postID" => "Post number",
        "general" => "General",
        _ => "Unknown",
    }
}

/// Fields matched as exact strings instead of regular expressions (XT `isstring`).
pub fn is_string_field(field: &str) -> bool {
    matches!(field, "MD5" | "uniqueID")
}

/// True when the post carries a file (including deleted files).
pub fn post_has_file(post: &Post) -> bool {
    post.tim.is_some() || post.md5.is_some() || post.filedeleted == Some(1)
}

/// The capcode label 4chan prints after `## ` (`"Mod"`, `"Admin"`, `"Developer"`, ...).
pub fn capcode_label(capcode: Option<&str>) -> Option<String> {
    let raw = capcode?;
    let base = raw
        .strip_suffix("_highlight")
        .or_else(|| {
            if raw.len() >= 10 && raw[raw.len() - 10..].eq_ignore_ascii_case("_highlight") {
                Some(&raw[..raw.len() - 10])
            } else {
                None
            }
        })
        .unwrap_or(raw);
    if base.is_empty() {
        return None;
    }
    let mut chars = base.chars();
    let first = chars.next()?;
    let mut out = first.to_uppercase().to_string();
    out.push_str(chars.as_str());
    Some(out)
}

/// 4chan's file size format tested by XT's `filesize` filter (`"512 B"`, `"193 KB"`, `"1.52 MB"`).
pub fn chan_file_size(bytes: Option<u64>) -> Option<String> {
    let b = bytes?;
    if b >= 1_048_576 {
        let mb = ((b as f64 / 1_048_576.0) * 100.0).round() / 100.0;
        let s = if (mb - mb.round()).abs() < 1e-9 {
            format!("{} MB", mb.round() as u64)
        } else {
            let f = format!("{mb:.2}");
            format!("{} MB", f.trim_end_matches('0'))
        };
        return Some(s);
    }
    if b >= 1024 {
        let kb = ((b as f64) / 1024.0).round() as u64;
        return Some(format!("{kb} KB"));
    }
    Some(format!("{b} B"))
}

/// Comment text as XT filters read it: `<br>` as newlines, quotes as `>>123`,
/// entities decoded, without `<span class="abbr">` or `<table class="exif">`.
pub fn comment_text(html: Option<&str>) -> String {
    static ABBR_RE: OnceLock<Regex> = OnceLock::new();
    static EXIF_RE: OnceLock<Regex> = OnceLock::new();
    static BR_RE: OnceLock<Regex> = OnceLock::new();
    static WBR_RE: OnceLock<Regex> = OnceLock::new();
    static TAG_RE: OnceLock<Regex> = OnceLock::new();

    let Some(raw) = html.filter(|s| !s.is_empty()) else {
        return String::new();
    };
    let stripped = if raw.contains('<') {
        let s = ABBR_RE
            .get_or_init(|| Regex::new(r#"(?is)<span class="abbr">.*?</span>"#).unwrap())
            .replace_all(raw, "");
        let s = EXIF_RE
            .get_or_init(|| Regex::new(r#"(?is)<table class="exif".*?</table>"#).unwrap())
            .replace_all(&s, "");
        let s = BR_RE
            .get_or_init(|| Regex::new(r"(?i)<br\s*/?>").unwrap())
            .replace_all(&s, "\n");
        let s = WBR_RE
            .get_or_init(|| Regex::new(r"(?i)<wbr\s*/?>").unwrap())
            .replace_all(&s, "");
        TAG_RE
            .get_or_init(|| Regex::new(r"<[^>]*>").unwrap())
            .replace_all(&s, "")
            .into_owned()
    } else {
        raw.to_owned()
    };
    decode_entities(&stripped).trim_end_matches('\n').to_owned()
}

/// Values XT tests for `field` on `post`. Empty means the post has no value for that field.
pub fn field_values(post: &Post, field: &str, is_op: bool) -> Vec<String> {
    match field {
        "postID" => vec![post.no.to_string()],
        "name" => {
            let n = post
                .name
                .as_deref()
                .map(decode_entities)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "Anonymous".to_owned());
            vec![n]
        }
        "uniqueID" => vec![post.id.clone().unwrap_or_default()],
        "tripcode" => post
            .trip
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|t| vec![decode_entities(t)])
            .unwrap_or_default(),
        "capcode" => capcode_label(post.capcode.as_deref())
            .map(|c| vec![c])
            .unwrap_or_default(),
        "pass" => post
            .since4pass
            .map(|p| vec![p.to_string()])
            .unwrap_or_default(),
        "email" => post
            .email
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|e| vec![decode_entities(e)])
            .unwrap_or_default(),
        "subject" => {
            let sub = post.sub.as_deref().map(decode_entities).unwrap_or_default();
            if !sub.is_empty() {
                vec![sub]
            } else if is_op {
                vec![String::new()]
            } else {
                Vec::new()
            }
        }
        "comment" => vec![comment_text(post.com.as_deref())],
        "flag" => post
            .country_name
            .as_deref()
            .or(post.flag_name.as_deref())
            .filter(|s| !s.is_empty())
            .map(|f| vec![decode_entities(f)])
            .unwrap_or_default(),
        "filename" => {
            if post.filedeleted != Some(1)
                && let Some(name) = post.filename.as_deref().filter(|s| !s.is_empty())
            {
                let ext = post.ext.as_deref().unwrap_or("");
                vec![format!("{}{ext}", decode_entities(name))]
            } else {
                Vec::new()
            }
        }
        "dimensions" => {
            if post.filedeleted != Some(1)
                && let (Some(w), Some(h)) = (post.w, post.h)
                && w > 0
                && h > 0
            {
                vec![format!("{w}x{h}")]
            } else {
                Vec::new()
            }
        }
        "filesize" => {
            if post.filedeleted == Some(1) || post.tim.is_none() {
                return Vec::new();
            }
            chan_file_size(post.fsize)
                .map(|s| vec![s])
                .unwrap_or_default()
        }
        "MD5" => {
            if post.filedeleted != Some(1)
                && let Some(md5) = post.md5.as_deref().filter(|s| !s.is_empty())
            {
                vec![md5.to_owned()]
            } else {
                Vec::new()
            }
        }
        _ => Vec::new(),
    }
}

/// XT `Filter.escape`: escapes regex metacharacters and newlines for `/.../`.
pub fn filter_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '/' | '\\' | '^' | '$' | '.' | '(' | ')' | '{' | '}' | '[' | ']' | '?' | '*' | '+'
            | '|' => {
                out.push('\\');
                out.push(ch);
            }
            other => out.push(other),
        }
    }
    out
}

/// Builds the rule line XT's post menu adds for `(field, value)`.
pub fn build_filter_line(field: &str, value: &str, substring: bool) -> String {
    if is_string_field(field) {
        return format!("/{value}/");
    }
    let escaped = filter_escape(value);
    if substring {
        format!("/{escaped}/")
    } else {
        format!("/^{escaped}$/")
    }
}

/// Fields and non-empty values offered in the Post Menu Filter submenu, in XT's order.
pub fn menu_filter_values(post: &Post, is_op: bool) -> Vec<(&'static str, Vec<String>)> {
    const ORDER: &[&str] = &[
        "name",
        "uniqueID",
        "tripcode",
        "capcode",
        "pass",
        "email",
        "subject",
        "comment",
        "flag",
        "filename",
        "dimensions",
        "filesize",
        "MD5",
    ];
    let mut out = Vec::new();
    for &field in ORDER {
        let values: Vec<String> = field_values(post, field, is_op)
            .into_iter()
            .filter(|v| !v.is_empty())
            .collect();
        if !values.is_empty() {
            out.push((field, values));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Raw filter rule line editor helpers (`filter_text.ts`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    Rule,
    Disabled,
    Comment,
    Blank,
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleLine {
    pub index: usize,
    pub text: String,
    pub kind: LineKind,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LineCounts {
    pub enabled: usize,
    pub disabled: usize,
    pub invalid: usize,
}

pub fn split_lines(raw: Option<&str>) -> Vec<String> {
    let Some(s) = raw.filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    s.split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l).to_owned())
        .collect()
}

pub fn join_lines(lines: &[String]) -> String {
    let mut end = lines.len();
    while end > 0 && lines[end - 1].trim().is_empty() {
        end -= 1;
    }
    lines[..end].join("\n")
}

/// Extracts the rule from a commented-out rule (`#/foo/i;boards:g` → `/foo/i;boards:g`).
pub fn uncommented(line: &str) -> Option<&str> {
    let t = line.trim();
    if !t.starts_with('#') {
        return None;
    }
    let rest = t.trim_start_matches('#').trim_start();
    if rest.starts_with('/') && rest.rfind('/').is_some_and(|i| i > 0) {
        Some(rest)
    } else {
        None
    }
}

fn split_pattern_and_flags(line: &str) -> Option<(&str, &str)> {
    let start = line.find('/')?;
    let after = &line[start + 1..];
    let last_rel = after.rfind('/')?;
    let pattern = &after[..last_rel];
    let after_end = &after[last_rel + 1..];
    let flags_len = after_end
        .bytes()
        .take_while(|b| b.is_ascii_alphabetic())
        .count();
    let flags = &after_end[..flags_len];
    Some((pattern, flags))
}

/// Validates a single non-comment rule line for `field`, returning an error string if invalid.
pub fn filter_line_error(field: &str, line: &str) -> Option<String> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let Some((pattern, flags)) = split_pattern_and_flags(trimmed) else {
        return Some("Rule must contain a /pattern/".to_owned());
    };
    if is_string_field(field) {
        if pattern.is_empty() {
            return Some("Pattern cannot be empty".to_owned());
        }
        return None;
    }
    if let Err(err) = RegexBuilder::new(pattern)
        .case_insensitive(flags.contains('i'))
        .multi_line(flags.contains('m'))
        .dot_matches_new_line(flags.contains('s'))
        .build()
    {
        return Some(err.to_string());
    }
    None
}

pub fn classify_line(field: &str, line: &str) -> (LineKind, Option<String>) {
    let t = line.trim();
    if t.is_empty() {
        return (LineKind::Blank, None);
    }
    if t.starts_with('#') {
        return match uncommented(t) {
            None => (LineKind::Comment, None),
            Some(rule) => (LineKind::Disabled, filter_line_error(field, rule)),
        };
    }
    match filter_line_error(field, t) {
        Some(err) => (LineKind::Invalid, Some(err)),
        None => (LineKind::Rule, None),
    }
}

pub fn describe_lines(field: &str, lines: &[String]) -> Vec<RuleLine> {
    lines
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let (kind, error) = classify_line(field, text);
            RuleLine {
                index,
                text: text.clone(),
                kind,
                error,
            }
        })
        .collect()
}

/// Enables or disables a rule line by removing or prefixing `#`.
pub fn set_line_enabled(line: &str, enabled: bool) -> String {
    let t = line.trim();
    if enabled {
        uncommented(t).unwrap_or(t).to_owned()
    } else if t.starts_with('#') {
        t.to_owned()
    } else {
        format!("#{t}")
    }
}

/// Tests whether the rule on `line` (enabled or disabled) matches `text` for `field`.
/// Returns `None` if `line` is not a valid rule.
pub fn line_matches_text(field: &str, line: &str, text: &str) -> Option<bool> {
    let t = line.trim();
    let rule_text = if t.starts_with('#') {
        uncommented(t)?
    } else {
        t
    };
    let (pattern, flags) = split_pattern_and_flags(rule_text)?;
    if is_string_field(field) {
        return Some(pattern == text);
    }
    let re = RegexBuilder::new(pattern)
        .case_insensitive(flags.contains('i'))
        .multi_line(flags.contains('m'))
        .dot_matches_new_line(flags.contains('s'))
        .build()
        .ok()?;
    if field == "general" {
        Some(text.lines().any(|l| re.is_match(l)) || re.is_match(text))
    } else {
        Some(re.is_match(text))
    }
}

pub fn append_line(raw: Option<&str>, line: &str) -> String {
    let body = join_lines(&split_lines(raw));
    if body.is_empty() {
        line.to_owned()
    } else {
        format!("{body}\n{line}")
    }
}

pub fn count_lines(field: &str, raw: Option<&str>) -> LineCounts {
    let mut counts = LineCounts::default();
    for line in split_lines(raw) {
        match classify_line(field, &line).0 {
            LineKind::Rule => counts.enabled += 1,
            LineKind::Disabled => counts.disabled += 1,
            LineKind::Invalid => counts.invalid += 1,
            LineKind::Comment | LineKind::Blank => {}
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn field_values_and_menu_lines_match_xt() {
        let post = Post {
            no: 42,
            name: Some("Anon &amp; Co".into()),
            trip: Some("!Trip".into()),
            capcode: Some("mod_highlight".into()),
            id: Some("Ab12Cd34".into()),
            since4pass: Some(2020),
            email: Some("sage".into()),
            sub: Some("Topic".into()),
            com: Some("hi<br><span class=\"abbr\">Comment too long</span>".into()),
            country_name: Some("United States".into()),
            tim: Some(12345),
            filename: Some("cat[1]".into()),
            ext: Some(".jpg".into()),
            w: Some(800),
            h: Some(600),
            fsize: Some(1_593_836),
            md5: Some("abc+123==".into()),
            ..Post::default()
        };

        assert_eq!(field_values(&post, "name", true), vec!["Anon & Co"]);
        assert_eq!(field_values(&post, "capcode", true), vec!["Mod"]);
        assert_eq!(field_values(&post, "pass", true), vec!["2020"]);
        assert_eq!(field_values(&post, "flag", true), vec!["United States"]);
        assert_eq!(field_values(&post, "comment", true), vec!["hi"]);
        assert_eq!(field_values(&post, "filename", true), vec!["cat[1].jpg"]);
        assert_eq!(field_values(&post, "dimensions", true), vec!["800x600"]);
        assert_eq!(field_values(&post, "filesize", true), vec!["1.52 MB"]);
        assert_eq!(field_values(&post, "MD5", true), vec!["abc+123=="]);

        assert_eq!(build_filter_line("MD5", "abc+123==", false), "/abc+123==/");
        assert_eq!(
            build_filter_line("filename", "cat[1].jpg", false),
            r"/^cat\[1\]\.jpg$/"
        );
        assert_eq!(build_filter_line("comment", "a/b\nc", true), r"/a\/b\nc/");

        let menu = menu_filter_values(&post, true);
        assert!(menu.iter().any(|(f, _)| *f == "MD5"));
        assert!(menu.iter().any(|(f, _)| *f == "flag"));
    }

    #[test]
    fn filter_text_helpers_classify_toggle_and_match() {
        let raw = "# heading\n/spam/i;boards:g\n#/off/i\nnot a rule\n\n";
        let counts = count_lines("comment", Some(raw));
        assert_eq!(
            counts,
            LineCounts {
                enabled: 1,
                disabled: 1,
                invalid: 1,
            }
        );
        assert_eq!(set_line_enabled("/spam/i", false), "#/spam/i");
        assert_eq!(set_line_enabled("# /spam/i", true), "/spam/i");
        assert_eq!(
            line_matches_text("comment", "/spam/i", "SPAM here"),
            Some(true)
        );
        assert_eq!(
            line_matches_text("comment", "#/spam/i", "clean"),
            Some(false)
        );
        assert_eq!(line_matches_text("MD5", "/abc==/", "abc=="), Some(true));
        assert_eq!(line_matches_text("comment", "# just a note", "x"), None);
        assert_eq!(append_line(Some("/a/\n\n"), "/b/"), "/a/\n/b/");
    }
}
