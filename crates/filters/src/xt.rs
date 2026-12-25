//! 4chan XT filter evaluation with the exact semantics of the Tauri app's `src/filters.ts`
//! (itself a port of XT's `src/Filtering/Filter.ts`).
//!
//! [`crate::FilterEngine`] predates the native GUI and differs from the TypeScript engine in
//! several user-visible ways (hide/top defaults, `reason:`, `file:`, `boards:sfw`, `4:*`,
//! `type:a+b`, the global Stubs default). Views that must behave like the Tauri app (the
//! native catalog, later the thread view) use [`XtFilterEngine`] instead.
//!
//! Field values are supplied by the caller (`app_core::filter_ui::field_values` computes them
//! from a 4chan `Post` exactly like `src/filter_values.ts`), so this crate stays free of the
//! API models.
//!
//! Rules are compiled with the linear-time Rust `regex` crate first. Patterns it rejects
//! (JavaScript look-around, back-references) fall back to `fancy-regex`, which supports them,
//! with a backtracking limit ([`FANCY_BACKTRACK_LIMIT`]) so a pathological rule gives up on a
//! value (no match) instead of freezing the UI.

use std::collections::{BTreeMap, HashMap, HashSet};

use regex::{Regex, RegexBuilder};

/// Backtracking steps a `fancy-regex` rule may take on one value before it counts as no match.
pub const FANCY_BACKTRACK_LIMIT: usize = 100_000;

/// A compiled rule pattern: linear-time `regex`, or `fancy-regex` for JavaScript-only syntax.
#[derive(Debug, Clone)]
pub enum RulePattern {
    Std(Regex),
    Fancy(Box<fancy_regex::Regex>),
}

impl RulePattern {
    /// Compiles `pattern` (already slash-unescaped) with JavaScript-style flags.
    pub fn compile(pattern: &str, flags: &str) -> Option<Self> {
        let std = RegexBuilder::new(pattern)
            .case_insensitive(flags.contains('i'))
            .multi_line(flags.contains('m'))
            .dot_matches_new_line(flags.contains('s'))
            .build();
        if let Ok(re) = std {
            return Some(Self::Std(re));
        }
        let inline: String = ['i', 'm', 's']
            .into_iter()
            .filter(|f| flags.contains(*f))
            .collect();
        let source = if inline.is_empty() {
            pattern.to_owned()
        } else {
            format!("(?{inline}){pattern}")
        };
        fancy_regex::RegexBuilder::new(&source)
            .backtrack_limit(FANCY_BACKTRACK_LIMIT)
            .build()
            .ok()
            .map(|re| Self::Fancy(Box::new(re)))
    }

    /// Whether the pattern matches; a `fancy-regex` run that hits its limit is no match.
    pub fn is_match(&self, value: &str) -> bool {
        match self {
            Self::Std(re) => re.is_match(value),
            Self::Fancy(re) => re.is_match(value).unwrap_or(false),
        }
    }

    /// Whether this pattern needed the `fancy-regex` fallback.
    pub fn is_fancy(&self) -> bool {
        matches!(self, Self::Fancy(_))
    }
}

pub use crate::rules::OpScope;

/// Fields matched as exact strings instead of regular expressions (XT `isstring`).
pub fn is_exact_field(field: &str) -> bool {
    field == "MD5" || field == "uniqueID"
}

/// Fields a `general` rule checks when it has no `type:` option (4chan XT default).
pub const GENERAL_DEFAULT_TYPES: &[&str] = &["subject", "name", "filename", "comment"];

/// RegExp flags accepted in a filter line (`g`/`y` are accepted but dropped).
const ALLOWED_FLAGS: &str = "dgimsuvy";

/// A parsed `boards:` / `exclude:` list (XT `Filter.parseBoards`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoardScope {
    pub boards: HashSet<String>,
    /// `4:*` (or `*`): every board.
    pub all: bool,
    pub sfw: bool,
    pub nsfw: bool,
}

fn is_fourchan_site(site: &str) -> bool {
    let s = site.trim().to_ascii_lowercase();
    s.is_empty() || "4chan.org".starts_with(&s) || "4channel.org".starts_with(&s)
}

/// XT `Filter.parseBoards`: `a,jp`, `4:a,jp`, `4:*`, `sfw`, `nsfw`.
pub fn parse_board_scope(raw: &str) -> BoardScope {
    let mut scope = BoardScope::default();
    for raw_tok in raw.split(',') {
        let mut tok = raw_tok.trim();
        if tok.is_empty() {
            continue;
        }
        if tok.contains(':') {
            let parts: Vec<&str> = tok.split(':').collect();
            let site = parts[parts.len() - 2];
            tok = parts[parts.len() - 1].trim();
            if !is_fourchan_site(site) {
                continue;
            }
        }
        let b = tok.trim_matches('/').to_lowercase();
        match b.as_str() {
            "" => {}
            "*" => scope.all = true,
            "sfw" => scope.sfw = true,
            "nsfw" => scope.nsfw = true,
            _ => {
                scope.boards.insert(b);
            }
        }
    }
    scope
}

impl BoardScope {
    /// Whether `board` (lowercase) is in the scope; `worksafe` is the board's `ws_board` flag.
    pub fn contains(&self, board: &str, worksafe: Option<bool>) -> bool {
        if self.all || self.boards.contains(board) {
            return true;
        }
        match worksafe {
            Some(true) => self.sfw,
            Some(false) => self.nsfw,
            None => false,
        }
    }
}

/// `file:only` / `file:no`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FileScope {
    #[default]
    Any,
    Only,
    No,
}

/// One compiled filter line.
#[derive(Debug, Clone)]
pub struct XtRule {
    pub field: String,
    pub raw: String,
    /// Text between the slashes.
    pub pattern: String,
    /// Flags as JavaScript would report them (`g`/`y` dropped, canonical order).
    pub flags: String,
    regex: Option<RulePattern>,
    /// MD5 and uniqueID rules compare exact strings.
    pub exact: Option<String>,
    /// Fields a `general` rule checks (`type:`); each entry may join fields with `+`.
    pub types: Option<Vec<String>>,
    pub file: FileScope,
    pub boards: Option<BoardScope>,
    pub exclude: Option<BoardScope>,
    pub op: OpScope,
    pub hide: bool,
    /// Phoenix extension: `show` un-hides posts other rules hide.
    pub show: bool,
    /// `stub:yes|no`; `None` means the global Stubs setting.
    pub stub: Option<bool>,
    pub highlight: bool,
    pub highlight_class: Option<String>,
    pub top: bool,
    pub notify: bool,
    pub poster: bool,
    pub replies: bool,
    pub reason: Option<String>,
}

impl XtRule {
    /// Whether the rule matches `value` (exact compare for MD5/uniqueID, regex otherwise).
    pub fn matches_value(&self, value: &str) -> bool {
        match (&self.exact, &self.regex) {
            (Some(exact), _) => exact == value,
            (None, Some(re)) => re.is_match(value),
            (None, None) => false,
        }
    }

    /// Whether the rule needed the `fancy-regex` fallback (look-around, back-references).
    pub fn uses_fallback_regex(&self) -> bool {
        self.regex.as_ref().is_some_and(RulePattern::is_fancy)
    }

    /// `regex.source` as JavaScript reports it (unescaped `/` escaped, empty → `(?:)`).
    fn js_source(&self) -> String {
        if self.pattern.is_empty() {
            return "(?:)".to_owned();
        }
        let mut out = String::with_capacity(self.pattern.len() + 4);
        let mut escaped = false;
        for ch in self.pattern.chars() {
            if escaped {
                out.push(ch);
                escaped = false;
                continue;
            }
            match ch {
                '\\' => {
                    out.push(ch);
                    escaped = true;
                }
                '/' => out.push_str("\\/"),
                _ => out.push(ch),
            }
        }
        out
    }

    /// The stub / tooltip reason when the line has no `reason:` (`defaultReason`).
    pub fn default_reason(&self) -> String {
        let pat = match &self.exact {
            Some(e) => e.clone(),
            None => format!("/{}/{}", self.js_source(), self.flags),
        };
        let pat = if pat.chars().count() > 60 {
            let head: String = pat.chars().take(57).collect();
            format!("{head}…")
        } else {
            pat
        };
        format!("Filtered {} {pat}", self.field)
    }
}

/// XT `line.match(/\/(.*)\/(\w*)/)`: pattern from the first `/` to the last `/`, then the
/// word characters after it; options are the line with that match removed.
fn split_line(line: &str) -> Option<(&str, &str, String)> {
    let first = line.find('/')?;
    let last = line.rfind('/')?;
    if last <= first {
        return None;
    }
    let after = &line[last + 1..];
    let flags_len = after
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    let mut options = String::with_capacity(line.len());
    options.push_str(&line[..first]);
    options.push_str(&after[flags_len..]);
    Some((&line[first + 1..last], &after[..flags_len], options))
}

/// `(?:^|;)\s*name:([^;]*)`, case-insensitive, first match.
fn option_value<'a>(options: &'a str, name: &str) -> Option<&'a str> {
    options.split(';').find_map(|seg| {
        let s = seg.trim_start();
        let head = s.get(..name.len())?;
        if head.eq_ignore_ascii_case(name) && s[name.len()..].starts_with(':') {
            Some(s[name.len() + 1..].trim())
        } else {
            None
        }
    })
}

/// `(?:^|;)\s*name(?:;|:|\s|$)`, case-insensitive.
fn has_option(options: &str, name: &str) -> bool {
    options.split(';').any(|seg| {
        let s = seg.trim_start();
        match s.get(..name.len()) {
            Some(head) if head.eq_ignore_ascii_case(name) => {
                let rest = &s[name.len()..];
                rest.is_empty() || rest.starts_with(':') || rest.starts_with(char::is_whitespace)
            }
            _ => false,
        }
    })
}

fn is_safe_class(s: &str) -> bool {
    let mut chars = s.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_' || first == '-')
        && s.len() <= 49
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// JavaScript `RegExp` flag validation + canonical order (`flags` getter), `g`/`y` dropped.
fn js_flags(raw: &str) -> Option<String> {
    let mut seen = HashSet::new();
    for ch in raw.chars() {
        if !ALLOWED_FLAGS.contains(ch) || !seen.insert(ch) {
            return None;
        }
    }
    if seen.contains(&'u') && seen.contains(&'v') {
        return None;
    }
    Some("dimsuv".chars().filter(|c| seen.contains(c)).collect())
}

/// Turns JavaScript `\/` escapes into `/` for the Rust regex engine.
fn unescape_slashes(pattern: &str) -> String {
    let mut out = String::with_capacity(pattern.len());
    let mut chars = pattern.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('/') => out.push('/'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Parses one filter line (`parseFilterLine` in `src/filters.ts`).
pub fn parse_xt_rule(field: &str, line: &str) -> Option<XtRule> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let exact_field = is_exact_field(field);
    let (pattern, raw_flags, options) = match split_line(trimmed) {
        Some((p, f, o)) => (p.to_owned(), f.to_owned(), o),
        None if exact_field => {
            // Phoenix extension: a bare hash / ID per line.
            let (p, o) = match trimmed.find(';') {
                Some(i) => (trimmed[..i].trim(), trimmed[i..].to_owned()),
                None => (trimmed, String::new()),
            };
            (p.to_owned(), String::new(), o)
        }
        None => return None,
    };

    let (regex, exact, flags) = if exact_field {
        if pattern.is_empty() {
            return None;
        }
        (None, Some(pattern.clone()), String::new())
    } else {
        let flags = js_flags(&raw_flags)?;
        let re = RulePattern::compile(&unescape_slashes(&pattern), &flags)?;
        (Some(re), None, flags)
    };

    let opts = options.as_str();
    let lower = |name: &str| option_value(opts, name).map(str::to_ascii_lowercase);
    let hl_raw = option_value(opts, "highlight");
    let highlight = hl_raw.is_some() || has_option(opts, "highlight");
    let highlight_class = hl_raw.filter(|c| is_safe_class(c)).map(str::to_owned);
    let notify = has_option(opts, "notify");
    let explicit_hide = has_option(opts, "hide");
    let show = has_option(opts, "show");
    // XT: `hide = hide || !(hl || noti)`; top only matters for highlights and defaults to yes.
    let hide = !show && (explicit_hide || !(highlight || notify));
    let top = highlight && lower("top").as_deref() != Some("no");
    let stub = match lower("stub").as_deref() {
        Some("yes" | "true") => Some(true),
        Some("no" | "false") => Some(false),
        _ => None,
    };
    let op = match lower("op").as_deref() {
        Some("only") => OpScope::Only,
        Some("no" | "false") => OpScope::No,
        _ => OpScope::Both,
    };
    let file = match lower("file").as_deref() {
        Some("only") => FileScope::Only,
        Some("no") => FileScope::No,
        _ => FileScope::Any,
    };
    let types = option_value(opts, "type")
        .map(|t| {
            t.split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .filter(|t| !t.is_empty());

    Some(XtRule {
        field: field.to_owned(),
        raw: trimmed.to_owned(),
        pattern,
        flags,
        regex,
        exact,
        types,
        file,
        boards: option_value(opts, "boards").map(parse_board_scope),
        exclude: option_value(opts, "exclude").map(parse_board_scope),
        op,
        hide,
        show,
        stub,
        highlight,
        highlight_class,
        top,
        notify,
        poster: has_option(opts, "poster"),
        replies: has_option(opts, "replies"),
        reason: option_value(opts, "reason")
            .filter(|r| !r.is_empty())
            .map(str::to_owned),
    })
}

/// Result of [`XtFilterEngine::evaluate`] (`FilterMatchResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XtMatch {
    pub hidden: bool,
    /// Hidden posts only: whether a stub is shown.
    pub stub: bool,
    pub highlight: bool,
    /// Every custom highlight class of the matching rules.
    pub highlight_classes: Vec<String>,
    /// OPs only: pinned to the top of the catalog / index.
    pub top: bool,
    pub notify: bool,
    pub poster: bool,
    pub replies: bool,
    /// Hidden posts only: `reason:` of the first hiding rule, or its default reason.
    pub reason: Option<String>,
}

impl XtMatch {
    pub fn is_match(&self) -> bool {
        self.hidden || self.highlight || self.top || self.notify || self.poster || self.replies
    }
}

/// Per-call options (`EvaluateOptions`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvalOptions {
    /// False for posts that must not be hidden (your own posts, the OP inside a thread).
    pub hideable: bool,
    /// The global Stubs setting.
    pub default_stub: bool,
}

impl Default for EvalOptions {
    fn default() -> Self {
        Self {
            hideable: true,
            default_stub: true,
        }
    }
}

/// The post being tested.
pub struct XtPost<'a> {
    pub board: &'a str,
    pub is_op: bool,
    /// XT `post.file` (a file, an MD5 or a deleted file).
    pub has_file: bool,
    /// Values XT tests for a field (`fieldValues`); empty = no such value.
    pub values: &'a dyn Fn(&str) -> Vec<String>,
}

/// Compiled filter set (`FilterEngine` in `src/filters.ts`).
#[derive(Debug, Default)]
pub struct XtFilterEngine {
    rules: Vec<XtRule>,
    /// Exact-match rules by field, then value → rule indices into `exact_rules`.
    exact: Vec<(String, HashMap<String, Vec<usize>>)>,
    exact_rules: Vec<XtRule>,
    worksafe: HashMap<String, bool>,
}

impl XtFilterEngine {
    /// Compiles every valid line of a field → rules-text map (the stored `filters`).
    pub fn new(filters: &BTreeMap<String, String>) -> Self {
        let mut engine = Self::default();
        for (field, raw) in filters {
            for line in raw.lines() {
                let Some(rule) = parse_xt_rule(field, line) else {
                    continue;
                };
                if let Some(value) = rule.exact.clone() {
                    let idx = engine.exact_rules.len();
                    engine.exact_rules.push(rule);
                    let pos = match engine.exact.iter().position(|(f, _)| f == field) {
                        Some(p) => p,
                        None => {
                            engine.exact.push((field.clone(), HashMap::new()));
                            engine.exact.len() - 1
                        }
                    };
                    engine.exact[pos].1.entry(value).or_default().push(idx);
                } else {
                    engine.rules.push(rule);
                }
            }
        }
        engine
    }

    /// Lets `boards:sfw` / `boards:nsfw` know which boards are work-safe (`ws_board`).
    pub fn set_worksafe(&mut self, worksafe: HashMap<String, bool>) {
        self.worksafe = worksafe;
    }

    pub fn has_rules(&self) -> bool {
        !self.rules.is_empty() || !self.exact_rules.is_empty()
    }

    /// How many compiled regex rules needed the `fancy-regex` fallback.
    pub fn fallback_rule_count(&self) -> usize {
        self.rules
            .iter()
            .filter(|r| r.uses_fallback_regex())
            .count()
    }

    pub fn rule_count(&self) -> usize {
        self.rules.len() + self.exact_rules.len()
    }

    /// XT `Filter.test`.
    pub fn evaluate(&self, post: &XtPost<'_>, options: EvalOptions) -> XtMatch {
        if !self.has_rules() {
            return XtMatch::default();
        }
        let board = post.board.to_lowercase();
        let ws = self.worksafe.get(&board).copied();
        let mut cache: HashMap<String, Vec<String>> = HashMap::new();
        let mut values_of = |field: &str| -> Vec<String> {
            if let Some(v) = cache.get(field) {
                return v.clone();
            }
            let v = (post.values)(field);
            cache.insert(field.to_owned(), v.clone());
            v
        };

        let mut m = XtMatch::default();
        let mut hidden = false;
        let mut force_show = false;
        let mut stub = true;
        let mut reason: Option<String> = None;
        let mut apply = |rule: &XtRule, m: &mut XtMatch| {
            if let Some(scope) = &rule.boards
                && !scope.contains(&board, ws)
            {
                return;
            }
            if let Some(scope) = &rule.exclude
                && scope.contains(&board, ws)
            {
                return;
            }
            match rule.op {
                OpScope::Only if !post.is_op => return,
                OpScope::No if post.is_op => return,
                _ => {}
            }
            match rule.file {
                FileScope::Only if !post.has_file => return,
                FileScope::No if post.has_file => return,
                _ => {}
            }
            if rule.show {
                force_show = true;
            }
            if rule.hide && options.hideable {
                if !hidden {
                    reason = Some(rule.reason.clone().unwrap_or_else(|| rule.default_reason()));
                }
                hidden = true;
                if stub {
                    stub = rule.stub.unwrap_or(options.default_stub);
                }
            }
            if rule.highlight {
                m.highlight = true;
                if let Some(cls) = &rule.highlight_class
                    && !m.highlight_classes.contains(cls)
                {
                    m.highlight_classes.push(cls.clone());
                }
            }
            if rule.top && post.is_op {
                m.top = true;
            }
            m.notify |= rule.notify;
            m.poster |= rule.poster;
            m.replies |= rule.replies;
        };

        for (field, by_value) in &self.exact {
            for value in values_of(field) {
                if let Some(list) = by_value.get(&value) {
                    for &idx in list {
                        apply(&self.exact_rules[idx], &mut m);
                    }
                }
            }
        }

        for rule in &self.rules {
            let matched = if rule.field == "general" {
                let defaults: Vec<String>;
                let types: &[String] = match &rule.types {
                    Some(t) => t,
                    None => {
                        defaults = GENERAL_DEFAULT_TYPES
                            .iter()
                            .map(|s| (*s).to_owned())
                            .collect();
                        &defaults
                    }
                };
                types.iter().any(|t| {
                    if t.contains('+') {
                        let joined = t
                            .split('+')
                            .map(|f| values_of(f.trim()).join("\n"))
                            .collect::<Vec<_>>()
                            .join("\n");
                        rule.matches_value(&joined)
                    } else {
                        values_of(t).iter().any(|v| rule.matches_value(v))
                    }
                })
            } else {
                values_of(&rule.field).iter().any(|v| rule.matches_value(v))
            };
            if matched {
                apply(rule, &mut m);
            }
        }

        // Phoenix: an OP pinned to the top (a general) is never hidden by another filter rule,
        // e.g. a flag filter. Replies inside it are still filtered one by one.
        if force_show || m.top {
            hidden = false;
        }
        if !hidden && !m.is_match() {
            return XtMatch::default();
        }
        m.hidden = hidden;
        m.stub = hidden && stub;
        m.reason = if hidden { reason } else { None };
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn engine(pairs: &[(&str, &str)]) -> XtFilterEngine {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(f, t)| ((*f).to_owned(), (*t).to_owned()))
            .collect();
        XtFilterEngine::new(&map)
    }

    fn eval(
        e: &XtFilterEngine,
        board: &str,
        is_op: bool,
        fields: &[(&str, &str)],
        opts: EvalOptions,
    ) -> XtMatch {
        let owned: Vec<(String, String)> = fields
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect();
        let values = move |f: &str| -> Vec<String> {
            owned
                .iter()
                .filter(|(k, _)| k == f)
                .map(|(_, v)| v.clone())
                .collect()
        };
        e.evaluate(
            &XtPost {
                board,
                is_op,
                has_file: fields.iter().any(|(k, _)| *k == "MD5"),
                values: &values,
            },
            opts,
        )
    }

    /// The generals pinned and highlighted on the owner's boards (synthetic posts).
    #[test]
    fn generals_are_pinned_and_highlighted_on_their_board_only() {
        let e = engine(&[
            (
                "subject",
                "/\\/(hor|dex)\\//i;boards:tv;op:only;top:yes;highlight\n\
                 /\\/vcg\\//i;boards:g;op:only;top:yes;highlight\n\
                 /\\/(ftl|ftlcx|ftl-cx)\\//i;boards:bant;op:only;top:yes;highlight",
            ),
            (
                "comment",
                "/\\/(hor|dex)\\//i;boards:tv;op:only;top:yes;highlight",
            ),
        ]);
        let o = EvalOptions::default();
        for (board, subject) in [
            ("tv", "/hor/ - Horror General"),
            ("tv", "/DEX/ Dexter General"),
            ("g", "/vcg/ - Vibe Coding General"),
            ("bant", "/ftl/ thread"),
            ("bant", "/ftl-cx/ #12"),
            ("bant", "/ftlcx/"),
        ] {
            let m = eval(&e, board, true, &[("subject", subject)], o);
            assert!(m.top && m.highlight && !m.hidden, "{board} {subject}");
        }
        // Another board, a reply, or a near miss: nothing.
        assert!(!eval(&e, "g", true, &[("subject", "/hor/")], o).is_match());
        assert!(!eval(&e, "tv", false, &[("subject", "/hor/")], o).is_match());
        assert!(!eval(&e, "tv", true, &[("subject", "horror general")], o).is_match());
        // The tag in the OP comment only.
        let m = eval(&e, "tv", true, &[("comment", "Welcome to /hor/!")], o);
        assert!(m.top && m.highlight);
    }

    /// A pinned general wins over hide rules (the owner's choice): the OP stays visible,
    /// pinned and highlighted, while a reply matching the same hide rule is still hidden.
    #[test]
    fn pinned_generals_override_hide_filters() {
        let e = engine(&[
            (
                "subject",
                "/\\/ftlcx\\//i;boards:bant;op:only;top:yes;highlight",
            ),
            ("flag", "/^Canada$/"),
        ]);
        let o = EvalOptions::default();
        let m = eval(
            &e,
            "bant",
            true,
            &[("subject", "/ftlcx/ #150"), ("flag", "Canada")],
            o,
        );
        assert!(m.top && m.highlight && !m.hidden && !m.stub);
        let reply = eval(&e, "bant", false, &[("flag", "Canada")], o);
        assert!(reply.hidden);
        let other = eval(
            &e,
            "bant",
            true,
            &[("subject", "random"), ("flag", "Canada")],
            o,
        );
        assert!(other.hidden);
    }

    #[test]
    fn parses_like_the_typescript_engine() {
        let r = parse_xt_rule("comment", "/foo\\/bar/gi;boards:g,4:A;highlight:hl-x").unwrap();
        assert_eq!(r.pattern, "foo\\/bar");
        assert_eq!(r.flags, "i");
        assert!(r.highlight && r.top && !r.hide);
        assert_eq!(r.highlight_class.as_deref(), Some("hl-x"));
        let b = r.boards.as_ref().unwrap();
        assert!(b.boards.contains("g") && b.boards.contains("a"));
        assert!(r.matches_value("x FOO/BAR y"));

        // top only with highlight; bare rules hide.
        let r = parse_xt_rule("comment", "/x/;top:yes").unwrap();
        assert!(r.hide && !r.top);
        let r = parse_xt_rule("comment", "/x/;highlight;top:no").unwrap();
        assert!(!r.hide && !r.top);
        let r = parse_xt_rule("comment", "/x/;highlight;hide;stub:no;reason:Spam").unwrap();
        assert!(r.hide && r.highlight && r.stub == Some(false));
        assert_eq!(r.reason.as_deref(), Some("Spam"));
        let r = parse_xt_rule("comment", "/x/;notify;show").unwrap();
        assert!(!r.hide && r.show && r.notify);
        let r = parse_xt_rule("comment", "/x/;op:only;file:no;type:subject+comment,name").unwrap();
        assert_eq!(r.op, OpScope::Only);
        assert_eq!(r.file, FileScope::No);
        assert_eq!(
            r.types,
            Some(vec!["subject+comment".to_owned(), "name".to_owned()])
        );
        // invalid flags / duplicate flags / no slashes on regex fields
        assert!(parse_xt_rule("comment", "/x/q").is_none());
        assert!(parse_xt_rule("comment", "/x/ii").is_none());
        assert!(parse_xt_rule("comment", "/x/uv").is_none());
        assert!(parse_xt_rule("comment", "plain").is_none());
        assert!(parse_xt_rule("comment", "# /x/").is_none());
        // exact fields: slashes kept (greedy split), bare literals accepted.
        let r = parse_xt_rule("MD5", "/ab/c+d==/;stub:no").unwrap();
        assert_eq!(r.exact.as_deref(), Some("ab/c+d=="));
        let r = parse_xt_rule("MD5", "abc==;highlight").unwrap();
        assert_eq!(r.exact.as_deref(), Some("abc=="));
        assert!(r.highlight);
        // unsafe highlight class still highlights
        let r = parse_xt_rule("comment", "/x/;highlight:bad class!").unwrap();
        assert!(r.highlight && r.highlight_class.is_none());
    }

    #[test]
    fn javascript_only_syntax_falls_back_to_fancy_regex() {
        // plain patterns stay on the linear-time engine
        let r = parse_xt_rule("comment", "/foo bar/i").unwrap();
        assert!(!r.uses_fallback_regex());

        // negative lookahead
        let r = parse_xt_rule("comment", "/^(?!.*\\bok\\b).*spam/i").unwrap();
        assert!(r.uses_fallback_regex());
        assert!(r.matches_value("buy SPAM now"));
        assert!(!r.matches_value("spam is ok here"));

        // lookbehind
        let r = parse_xt_rule("name", "/(?<=Mr\\. )Smith/").unwrap();
        assert!(r.uses_fallback_regex());
        assert!(r.matches_value("Mr. Smith"));
        assert!(!r.matches_value("Ms. Smith"));

        // back-reference with flags carried over
        let r = parse_xt_rule("comment", "/(\\w)\\1{4}/i").unwrap();
        assert!(r.uses_fallback_regex());
        assert!(r.matches_value("aaaaa"));
        assert!(r.matches_value("AaAaA"));
        assert!(!r.matches_value("abcde"));

        // multi-line + dotall flags reach the fallback engine
        let r = parse_xt_rule("comment", "/^b(?=x)/m").unwrap();
        assert!(r.matches_value("a\nbx"));
        let r = parse_xt_rule("comment", "/a.(?=c)/s").unwrap();
        assert!(r.matches_value("a\nc"));

        // still-invalid syntax is skipped
        assert!(parse_xt_rule("comment", "/(?<=a+/").is_none());

        let mut map = BTreeMap::new();
        map.insert(
            "comment".to_owned(),
            "/plain/\n/(?!x)y/\n/(a)\\1/\n/[broken/".to_owned(),
        );
        let engine = XtFilterEngine::new(&map);
        assert_eq!(engine.rule_count(), 3);
        assert_eq!(engine.fallback_rule_count(), 2);
    }

    #[test]
    fn catastrophic_fallback_rule_gives_up_instead_of_hanging() {
        // exponential backtracking: the back-reference forces fancy-regex
        let r = parse_xt_rule("comment", "/^(\\w+\\s?)*\\1$/").unwrap();
        assert!(r.uses_fallback_regex());
        let evil = format!("{}!", "a".repeat(40));
        let start = std::time::Instant::now();
        assert!(!r.matches_value(&evil));
        assert!(start.elapsed() < std::time::Duration::from_secs(2));
    }

    #[test]
    fn board_scopes() {
        let s = parse_board_scope("4chan.org:g, /v/ ,reddit:x,4:*");
        assert!(s.all && s.boards.contains("g") && s.boards.contains("v"));
        assert!(!s.boards.contains("x"));
        let s = parse_board_scope("sfw");
        assert!(s.contains("g", Some(true)));
        assert!(!s.contains("b", Some(false)));
        assert!(!s.contains("g", None));
        assert!(parse_board_scope("nsfw").contains("b", Some(false)));
    }

    #[test]
    fn default_reason_matches_js_source() {
        let r = parse_xt_rule("comment", "/a/b/gi").unwrap();
        assert_eq!(r.default_reason(), "Filtered comment /a\\/b/i");
        let r = parse_xt_rule("subject", "//").unwrap();
        assert_eq!(r.default_reason(), "Filtered subject /(?:)/");
        let long = format!("/{}/", "x".repeat(80));
        let r = parse_xt_rule("comment", &long).unwrap();
        let reason = r.default_reason();
        assert!(reason.ends_with('…'));
        assert_eq!(reason.chars().count(), "Filtered comment ".len() + 58);
        let r = parse_xt_rule("MD5", "abc").unwrap();
        assert_eq!(r.default_reason(), "Filtered MD5 abc");
    }

    #[test]
    fn evaluation_matches_filter_ts() {
        let e = engine(&[
            (
                "comment",
                "/spam/i\n/keep/;show\n/good/;highlight:hl\n/nostub/;stub:no",
            ),
            ("subject", "/^$/;op:only;highlight;top:yes"),
            ("MD5", "abc==;reason:Bad image"),
            ("general", "/bob/;type:name+comment"),
        ]);
        let none = EvalOptions::default();

        let m = eval(&e, "g", true, &[("comment", "SPAM here")], none);
        assert!(m.hidden && m.stub);
        assert_eq!(m.reason.as_deref(), Some("Filtered comment /spam/i"));

        // show wins over hide
        let m = eval(&e, "g", true, &[("comment", "spam keep")], none);
        assert!(!m.hidden && m.reason.is_none() && !m.is_match());

        // global stubs default and stub:no
        let off = EvalOptions {
            default_stub: false,
            ..none
        };
        assert!(!eval(&e, "g", true, &[("comment", "spam")], off).stub);
        let m = eval(&e, "g", true, &[("comment", "spam nostub")], none);
        assert!(m.hidden && !m.stub, "stub:no sticks once a rule clears it");

        // highlight + top for OPs only; empty subject on OP matches ^$
        let m = eval(&e, "g", true, &[("comment", "good"), ("subject", "")], none);
        assert!(m.highlight && m.top && !m.hidden);
        assert_eq!(m.highlight_classes, vec!["hl"]);
        let m = eval(&e, "g", false, &[("comment", "good")], none);
        assert!(m.highlight && !m.top);

        // exact MD5 with reason, processed before regex rules
        let m = eval(
            &e,
            "g",
            true,
            &[("MD5", "abc=="), ("comment", "spam")],
            none,
        );
        assert_eq!(m.reason.as_deref(), Some("Bad image"));

        // type:name+comment joins values with \n
        let m = eval(&e, "g", true, &[("name", "x"), ("comment", "bob")], none);
        assert!(m.hidden);

        // hideable: false never hides but still highlights
        let own = EvalOptions {
            hideable: false,
            ..none
        };
        assert!(!eval(&e, "g", true, &[("comment", "spam")], own).hidden);

        assert!(!eval(&e, "g", true, &[("comment", "fine")], none).is_match());
    }

    #[test]
    fn scope_and_file_checks() {
        let mut e = engine(&[(
            "comment",
            "/x/;boards:sfw\n/y/;exclude:g\n/z/;file:only\n/w/;op:no",
        )]);
        e.set_worksafe(HashMap::from([
            ("g".to_owned(), true),
            ("b".to_owned(), false),
        ]));
        let o = EvalOptions::default();
        assert!(eval(&e, "g", true, &[("comment", "x")], o).hidden);
        assert!(!eval(&e, "b", true, &[("comment", "x")], o).hidden);
        assert!(!eval(&e, "G", true, &[("comment", "y")], o).hidden);
        assert!(eval(&e, "v", true, &[("comment", "y")], o).hidden);
        assert!(!eval(&e, "v", true, &[("comment", "z")], o).hidden);
        assert!(eval(&e, "v", true, &[("comment", "z"), ("MD5", "q")], o).hidden);
        assert!(!eval(&e, "v", true, &[("comment", "w")], o).hidden);
        assert!(eval(&e, "v", false, &[("comment", "w")], o).hidden);
        assert_eq!(e.rule_count(), 4);
    }
}
