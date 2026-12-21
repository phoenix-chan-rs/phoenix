use std::collections::BTreeMap;

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

/// Whether a filter rule applies to OPs, replies, or both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpScope {
    /// Applies to both OPs and replies (4chan X default / `op:yes`).
    #[default]
    Both,
    /// Applies only to OPs (`op:only`).
    Only,
    /// Applies only to replies, never OPs (`op:no`).
    No,
}

/// A parsed 4chan X filter rule line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterRule {
    /// Filter field this rule belongs to (e.g. `"comment"`, `"general"`, `"MD5"`).
    pub field: String,
    /// Trimmed raw source line.
    pub raw: String,
    /// Regular expression pattern (without enclosing `/` delimiters).
    pub pattern: String,
    /// Regular expression flags (e.g. `"i"`, `"im"`).
    pub flags: String,
    /// Board allowlist (`boards:g,a`). Empty means all boards.
    pub boards: Vec<String>,
    /// Board denylist (`exclude:b`).
    pub exclude: Vec<String>,
    /// Optional target field types for `general` rules (`type:comment,subject`).
    pub types: Vec<String>,
    /// Whether this rule applies to OPs, replies, or both.
    pub op: OpScope,
    /// Whether matching posts should be hidden.
    pub hide: bool,
    /// Whether hidden posts render a clickable stub (`None` means default `true`).
    pub stub: Option<bool>,
    /// Optional highlight CSS class (`Some("")` for bare `highlight`, `Some("cls")` for `highlight:cls`).
    pub highlight: Option<String>,
    /// Whether matching threads should be pinned to the top (`top:yes`).
    pub top: bool,
}

impl FilterRule {
    /// Compiles this rule's regex pattern and flags into a [`Regex`].
    pub fn compile(&self) -> Result<Regex, regex::Error> {
        let mut builder = RegexBuilder::new(&self.pattern);
        for flag in self.flags.chars() {
            match flag {
                'i' => {
                    builder.case_insensitive(true);
                }
                'm' => {
                    builder.multi_line(true);
                }
                's' => {
                    builder.dot_matches_new_line(true);
                }
                _ => {}
            }
        }
        builder.build()
    }

    /// Returns whether this rule's pattern compiles as a valid regular expression.
    pub fn is_valid_regex(&self) -> bool {
        self.compile().is_ok()
    }

    /// Returns whether this rule applies to the given board slug.
    pub fn applies_to_board(&self, board: &str) -> bool {
        let normalized = normalize_board_ref(board);
        if !self.boards.is_empty() && !self.boards.iter().any(|b| b == &normalized) {
            return false;
        }
        if self.exclude.iter().any(|b| b == &normalized) {
            return false;
        }
        true
    }

    /// Returns whether this rule applies to a post with the given OP status.
    pub fn applies_to_post_kind(&self, is_op: bool) -> bool {
        match self.op {
            OpScope::Both => true,
            OpScope::Only => is_op,
            OpScope::No => !is_op,
        }
    }

    /// Returns the effective stub setting (`true` by default in 4chan X).
    pub fn show_stub(&self) -> bool {
        self.stub.unwrap_or(true)
    }
}

/// Parses 4chan X filter lines for a single `field`.
///
/// Blank lines and `#` comment lines are ignored. Supports both standard
/// `/pattern/flags;directive:value;...` lines and bare literal lines (such as
/// pasted MD5 hashes).
pub fn parse_filter_rules(field: &str, text: &str) -> Vec<FilterRule> {
    text.lines()
        .filter_map(|line| parse_filter_line(field, line))
        .collect()
}

/// Counts active (non-blank, non-`#`-comment, parseable) filter rules across all fields.
pub fn count_active_rules(filters: &BTreeMap<String, String>) -> usize {
    filters
        .iter()
        .map(|(field, text)| parse_filter_rules(field, text).len())
        .sum()
}

fn parse_filter_line(field: &str, line: &str) -> Option<FilterRule> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }

    let (pattern, flags, rest) = match split_xt_line(trimmed) {
        Some((raw_pattern, flags_raw, options)) => {
            if is_string_field(field) {
                // 4chan X / XT compare MD5 and uniqueID filters as exact strings.
                if raw_pattern.is_empty() {
                    return None;
                }
                (
                    format!("^{}$", regex::escape(raw_pattern)),
                    String::new(),
                    options,
                )
            } else {
                if !flags_raw
                    .bytes()
                    .all(|b| matches!(b, b'g' | b'i' | b'm' | b's' | b'u' | b'y' | b'v' | b'd'))
                {
                    return None;
                }
                (
                    unescape_slashes(raw_pattern),
                    flags_raw.to_string(),
                    options,
                )
            }
        }
        None => {
            // Phoenix extension: bare literal lines (such as pasted MD5 hashes).
            let (literal, rest) = match trimmed.split_once(';') {
                Some((lit, directives)) => (lit.trim(), directives.to_string()),
                None => (trimmed, String::new()),
            };
            if literal.is_empty() {
                return None;
            }
            let pattern = if is_string_field(field) {
                format!("^{}$", regex::escape(literal))
            } else {
                regex::escape(literal)
            };
            (pattern, String::new(), rest)
        }
    };
    let rest = rest.as_str();

    if pattern.is_empty() {
        return None;
    }

    let mut boards = Vec::new();
    let mut exclude = Vec::new();
    let mut types = Vec::new();
    let mut op = OpScope::Both;
    let mut stub = None;
    let mut highlight = None;
    let mut top: Option<bool> = None;
    let mut notify = false;
    let mut explicit_hide = None;
    let mut explicit_show = false;

    for raw_opt in rest.split(';') {
        let opt = raw_opt.trim();
        if opt.is_empty() {
            continue;
        }

        let (key_raw, val_opt) = match opt.split_once(':') {
            Some((k, v)) => (k.trim(), Some(v.trim())),
            None => (opt, None),
        };
        let key = key_raw.to_ascii_lowercase();

        match key.as_str() {
            "boards" => {
                if let Some(val) = val_opt {
                    for b in val.split(',') {
                        let slug = normalize_board_ref(b);
                        if !slug.is_empty() && !boards.contains(&slug) {
                            boards.push(slug);
                        }
                    }
                }
            }
            "exclude" => {
                if let Some(val) = val_opt {
                    for b in val.split(',') {
                        let slug = normalize_board_ref(b);
                        if !slug.is_empty() && !exclude.contains(&slug) {
                            exclude.push(slug);
                        }
                    }
                }
            }
            "type" | "types" => {
                if let Some(val) = val_opt {
                    for t in val.split(',') {
                        let t = t.trim();
                        if !t.is_empty() && !types.iter().any(|existing| existing == t) {
                            types.push(t.to_string());
                        }
                    }
                }
            }
            "op" => match val_opt.unwrap_or("").to_ascii_lowercase().as_str() {
                "only" => op = OpScope::Only,
                "no" | "false" | "0" => op = OpScope::No,
                "yes" | "true" | "1" | "" => op = OpScope::Both,
                _ => {}
            },
            "stub" => match val_opt.unwrap_or("").to_ascii_lowercase().as_str() {
                "no" | "false" | "0" => stub = Some(false),
                "yes" | "true" | "1" | "" => stub = Some(true),
                _ => {}
            },
            "highlight" => match val_opt {
                None | Some("") => highlight = Some(String::new()),
                Some(v) if is_false_word(v) => highlight = None,
                Some(v) => highlight = Some(v.to_string()),
            },
            "top" => match val_opt {
                None | Some("") => top = Some(true),
                Some(v) if is_false_word(v) => top = Some(false),
                Some(v) if is_true_word(v) => top = Some(true),
                _ => {}
            },
            "notify" => notify = true,
            "hide" => match val_opt {
                None | Some("") => explicit_hide = Some(true),
                Some(v) if is_false_word(v) => explicit_hide = Some(false),
                Some(v) if is_true_word(v) => explicit_hide = Some(true),
                _ => {}
            },
            "show" => match val_opt {
                None | Some("") => explicit_show = true,
                Some(v) if is_true_word(v) => explicit_show = true,
                Some(v) if is_false_word(v) => explicit_show = false,
                _ => {}
            },
            _ => {}
        }
    }

    // 4chan X / XT: highlighted OPs go to the top unless `top:no` is given.
    let top = top.unwrap_or(highlight.is_some());
    let hide = if let Some(explicit) = explicit_hide {
        explicit
    } else if explicit_show {
        false
    } else {
        highlight.is_none() && !top && !notify
    };

    Some(FilterRule {
        field: field.to_string(),
        raw: trimmed.to_string(),
        pattern,
        flags,
        boards,
        exclude,
        types,
        op,
        hide,
        stub,
        highlight,
        top,
    })
}

/// Fields that 4chan X / XT match as exact strings rather than regular expressions.
fn is_string_field(field: &str) -> bool {
    field == "MD5" || field == "uniqueID"
}

/// Splits a filter line the way 4chan X / XT do with `line.match(/\/(.*)\/(\w*)/)`:
/// the pattern runs from the first `/` to the *last* `/` (greedy), so MD5 hashes and
/// patterns containing unescaped `/` keep their full text. Returns
/// `(pattern, flags, options)`, where options is the line with the match removed.
fn split_xt_line(line: &str) -> Option<(&str, &str, String)> {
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
    let flags = &after[..flags_len];
    let mut options = String::with_capacity(line.len());
    options.push_str(&line[..first]);
    options.push_str(&after[flags_len..]);
    Some((&line[first + 1..last], flags, options))
}

/// Turns JavaScript-style `\/` escapes into plain `/` for the Rust regex engine.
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

fn normalize_board_ref(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('/');
    let after_domain = match trimmed.rsplit_once('/') {
        Some((prefix, tail)) if prefix.contains('.') => tail,
        _ => trimmed,
    };
    after_domain.to_ascii_lowercase()
}

fn is_true_word(value: &str) -> bool {
    matches!(value.to_ascii_lowercase().as_str(), "yes" | "true" | "1")
}

fn is_false_word(value: &str) -> bool {
    matches!(value.to_ascii_lowercase().as_str(), "no" | "false" | "0")
}

/// Post field values supplied to [`FilterEngine::evaluate`].
#[derive(Debug, Default, Clone)]
pub struct PostFields<'a> {
    pub board: &'a str,
    pub is_op: bool,
    pub post_id: Option<&'a str>,
    pub name: Option<&'a str>,
    pub unique_id: Option<&'a str>,
    pub tripcode: Option<&'a str>,
    pub capcode: Option<&'a str>,
    pub pass: Option<&'a str>,
    pub email: Option<&'a str>,
    pub subject: Option<&'a str>,
    pub comment: Option<&'a str>,
    pub flag: Option<&'a str>,
    pub filename: Option<&'a str>,
    pub dimensions: Option<&'a str>,
    pub filesize: Option<&'a str>,
    pub md5: Option<&'a str>,
}

impl<'a> PostFields<'a> {
    fn value_for(&self, field: &str) -> Option<&'a str> {
        match field {
            "postID" => self.post_id,
            "name" => self.name,
            "uniqueID" => self.unique_id,
            "tripcode" => self.tripcode,
            "capcode" => self.capcode,
            "pass" => self.pass,
            "email" => self.email,
            "subject" => self.subject,
            "comment" => self.comment,
            "flag" => self.flag,
            "filename" => self.filename,
            "dimensions" => self.dimensions,
            "filesize" => self.filesize,
            "MD5" => self.md5,
            _ => None,
        }
    }
}

/// Result of evaluating a post against a [`FilterEngine`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FilterAction {
    pub hide: bool,
    pub stub: bool,
    pub highlight: Option<String>,
    pub top: bool,
    pub matched_rules: usize,
}

#[derive(Debug)]
struct CompiledRule {
    rule: FilterRule,
    regex: Regex,
}

/// Compiled 4chan X filter evaluator.
#[derive(Debug, Default)]
pub struct FilterEngine {
    rules: Vec<CompiledRule>,
}

const GENERAL_DEFAULT_FIELDS: &[&str] = &["subject", "comment", "name", "tripcode", "filename"];

impl FilterEngine {
    /// Compiles all valid rules from a field-to-rules-text map.
    pub fn from_map(filters: &BTreeMap<String, String>) -> Self {
        let mut compiled = Vec::new();
        for (field, text) in filters {
            for rule in parse_filter_rules(field, text) {
                if let Ok(regex) = rule.compile() {
                    compiled.push(CompiledRule { rule, regex });
                }
            }
        }
        Self { rules: compiled }
    }

    /// Number of successfully compiled rules in this engine.
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    /// Returns `true` if no compiled rules are active.
    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Evaluates a post against all compiled rules.
    pub fn evaluate(&self, post: &PostFields<'_>) -> FilterAction {
        let mut action = FilterAction::default();

        for entry in &self.rules {
            let rule = &entry.rule;
            if !rule.applies_to_board(post.board) || !rule.applies_to_post_kind(post.is_op) {
                continue;
            }

            let matched = if rule.field == "general" {
                let candidates: Vec<&str> = if rule.types.is_empty() {
                    GENERAL_DEFAULT_FIELDS.to_vec()
                } else {
                    rule.types.iter().map(String::as_str).collect()
                };
                candidates
                    .into_iter()
                    .filter_map(|f| post.value_for(f))
                    .any(|text| entry.regex.is_match(text))
            } else {
                post.value_for(&rule.field)
                    .is_some_and(|text| entry.regex.is_match(text))
            };

            if !matched {
                continue;
            }

            action.matched_rules += 1;
            if rule.top {
                action.top = true;
            }
            if let Some(ref cls) = rule.highlight {
                action.highlight = Some(cls.clone());
            }
            if rule.hide {
                action.hide = true;
                action.stub = rule.show_stub();
            }
        }

        action
    }
}
