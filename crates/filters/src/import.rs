//! Importer (and exporter) for 4chan X / 4chan XT settings JSON files.
//!
//! A 4chan XT export (Settings > Export in XT, `Settings.export`) is
//! `{"version": "2.24.3", "date": <ms>, "Conf": {...}}`. The original 4chan X (ccd0) uses
//! the same wrapper with versions like `1.14.23.3`. `Conf` holds every setting under its
//! display name (`"Quote Inlining"`, `"Image Hover"`, ...), hotkeys under their action name,
//! one newline-separated string per filter field (`general`, `postID`, `name`, `uniqueID`,
//! `tripcode`, `capcode`, `pass`, `email`, `subject`, `comment`, `flag`, `filename`,
//! `dimensions`, `filesize`, `MD5`), `boardnav`, `usercss`, and per-site data such as
//! `watchedThreads` and `lastReadPosts` (`{"4chan.org": {"boards": {...}}}`).
//!
//! Phoenix applies what it supports and keeps the whole `Conf` so that nothing is lost and
//! it can be written back out with [`build_4chan_xt_export`].

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::rules::parse_filter_rules;
use crate::{ALL_FILTER_FIELDS, is_filter_field};

const KNOWN_BOARDNAV_MODIFIERS: &[&str] = &[
    "replace", "title", "index", "catalog", "text", "full", "archive", "all", "expired", "nt",
    "mode", "sort",
];

/// Version written into a 4chan XT export when no original export was imported.
pub const XT_EXPORT_VERSION: &str = "2.24.3";

/// Conf keys that, without the `{version, Conf}` wrapper, identify a pasted raw `Conf` object.
const RAW_CONF_HINT_KEYS: &[&str] = &[
    "boardnav",
    "Interval",
    "Image Hover",
    "Quote Inlining",
    "Quote Inline",
    "Index Sort",
    "Theme",
    "Style",
    "Custom CSS",
    "usercss",
    "watchedThreads",
    "Watched Threads",
    "lastReadPosts",
];

/// Conf keys only 4chan XT writes (the original 4chan X has none of them).
const XT_INDICATOR_KEYS: &[&str] = &[
    "Use 4chan XT Catalog",
    "XEmbedder",
    "fxtUrl",
    "fxtMaxReplies",
    "Use Faster Image Host",
    "captchaServiceDomain",
    "4chan XT",
    "Use 4chan XT",
];

/// Errors returned when importing settings JSON. The messages are shown to the user as is.
#[derive(Debug, thiserror::Error)]
pub enum ImportError {
    #[error("The file or pasted text is empty.")]
    EmptyInput,

    #[error(
        "This is not valid JSON ({0}). Make sure you picked the .json file that 4chan X / 4chan XT exported."
    )]
    InvalidJson(#[from] serde_json::Error),

    #[error("This is not a 4chan X / 4chan XT settings export: the JSON is not an object.")]
    ExpectedObject,

    #[error(
        "This is not a 4chan X / 4chan XT settings export (it has no \"Conf\" section and no known settings)."
    )]
    UnrecognizedFormat,
}

/// A watched thread extracted from a 4chan X, 4chan XT, or Phoenix export.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ImportedWatchedThread {
    pub board: String,
    pub thread_no: u64,
    pub excerpt: String,
    pub dead: bool,
    #[serde(default)]
    pub archived: bool,
    pub last_seen_no: u64,
    #[serde(default)]
    pub total_replies: u32,
    #[serde(default)]
    pub unread: u32,
}

/// Last read post of a thread, from 4chan X / XT `lastReadPosts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportedReadPosition {
    pub board: String,
    pub thread_no: u64,
    pub last_read_no: u64,
}

/// A Conf key Phoenix understands but could not use, with the reason in plain words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedKey {
    pub key: String,
    pub reason: String,
}

/// What happened to every key of the imported `Conf`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ConfKeyReport {
    /// Total number of keys in the imported `Conf`.
    pub total: usize,
    /// Keys whose values Phoenix applied.
    pub applied: Vec<String>,
    /// Keys Phoenix has no feature for; kept verbatim so a 4chan XT export round-trips.
    pub stored_only: Vec<String>,
    /// Keys Phoenix understands but whose value was unusable (still kept verbatim).
    pub skipped: Vec<SkippedKey>,
}

/// Structured result of parsing a 4chan X, 4chan XT, or Phoenix settings JSON export.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ImportedSettings {
    /// Detected source format: `"4chan-xt"`, `"4chan-x"`, or `"phoenix"`.
    pub source_format: String,
    /// Optional version string reported by the export.
    pub source_version: Option<String>,
    /// Mapped Phoenix theme (`"tomorrow"`, `"yotsuba-b"`, or `"yotsuba"`).
    pub theme: Option<String>,
    /// Ordered, deduplicated favorite board slugs.
    pub favorite_boards: Option<Vec<String>>,
    /// Auto-update interval in seconds (clamped to `5..=300`).
    pub auto_update_secs: Option<u32>,
    /// Image hover preview toggle.
    pub image_hover: Option<bool>,
    /// Inline quote expansion toggle.
    pub inline_quotes: Option<bool>,
    /// Catalog sort order (`"bump"`, `"replies"`, `"images"`, or `"newest"`).
    pub catalog_sort: Option<String>,
    /// Whether NSFW boards are shown in the board list.
    pub show_nsfw_boards: Option<bool>,
    /// Whether local media proxy is enabled.
    pub use_media_proxy: Option<bool>,
    /// Whether custom CSS is enabled.
    pub enable_custom_css: Option<bool>,
    /// Custom CSS stylesheet contents.
    pub custom_css: Option<String>,
    /// Filter rule text blocks keyed by 4chan X filter field (fields with active rules only).
    pub filters: BTreeMap<String, String>,
    /// Active rules per filter field.
    pub filters_by_field: BTreeMap<String, usize>,
    /// Total number of active filter rules.
    pub filter_rules_count: usize,
    /// Watched threads extracted from the export.
    pub watched_threads: Vec<ImportedWatchedThread>,
    /// Last read posts extracted from `lastReadPosts`.
    pub read_positions: Vec<ImportedReadPosition>,
    /// Keys / settings recognized and applied from the source JSON.
    pub applied_keys: Vec<String>,
    /// Per-key report for 4chan X / XT `Conf` objects (empty for Phoenix bundles without one).
    pub key_report: ConfKeyReport,
    /// Original 4chan X / XT document (`{"version", "date", "Conf"}`) to keep for re-export.
    pub preserved: Option<Value>,
    /// Non-fatal warnings generated while parsing, in plain words.
    pub warnings: Vec<String>,
}

/// Parses a 4chan X, 4chan XT, or Phoenix settings JSON export into [`ImportedSettings`].
///
/// Supported top-level shapes:
/// 1. 4chan X / 4chan XT export: `{ "version": "...", "date": ..., "Conf": { ... } }`
///    (including old exports whose version is JSON-quoted and values JSON-encoded)
/// 2. Raw `Conf` object pasted directly without the wrapper
/// 3. Phoenix export bundle: `{ "phoenix_version": "...", "settings": {...}, "filters": {...},
///    "watched_threads": [...], "fourchan_x": {...} }`
pub fn parse_4chan_x_json(raw: &str) -> Result<ImportedSettings, ImportError> {
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Err(ImportError::EmptyInput);
    }

    let root_value: Value = serde_json::from_str(trimmed)?;
    let root = root_value.as_object().ok_or(ImportError::ExpectedObject)?;

    if is_phoenix_format(root) {
        return Ok(parse_phoenix_export(root));
    }

    if let Some(conf_val) = root.get("Conf") {
        let conf = conf_val
            .as_object()
            .ok_or(ImportError::UnrecognizedFormat)?;
        let raw_version = root.get("version").and_then(|v| match v {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        });
        let (version, conf) = upgrade_conf(raw_version, conf.clone());
        let source_format = detect_4chan_format(root, &conf, version.as_deref());
        let mut preserved = Map::new();
        preserved.insert(
            "version".into(),
            Value::String(version.clone().unwrap_or_default()),
        );
        if let Some(date) = root.get("date") {
            preserved.insert("date".into(), date.clone());
        }
        let mut out = parse_conf_object(&conf, Some(root), source_format, version);
        preserved.insert("Conf".into(), Value::Object(conf));
        out.preserved = Some(Value::Object(preserved));
        return Ok(out);
    }

    if looks_like_raw_conf(root) {
        let source_format = detect_4chan_format(root, root, None);
        let mut out = parse_conf_object(root, None, source_format, None);
        let mut preserved = Map::new();
        preserved.insert("version".into(), Value::String(String::new()));
        preserved.insert("Conf".into(), Value::Object(root.clone()));
        out.preserved = Some(Value::Object(preserved));
        return Ok(out);
    }

    Err(ImportError::UnrecognizedFormat)
}

/// Parses 4chan X's `boardnav` syntax into an ordered, deduplicated list of valid board slugs.
///
/// Handles `[ ... ]`, `/`, newlines, `toggle-all`, `current-title`, `external-text(...)`,
/// site prefixes like `4chan.org/g`, and modifiers (`-replace`, `-title`, `-index`, `-catalog`,
/// `-text("...")`, `-full`).
pub fn parse_boardnav(raw: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut seen = HashSet::new();

    for token in tokenize_boardnav(raw) {
        let cleaned_paren = strip_parenthesized_args(&token);
        let trimmed = cleaned_paren.trim();
        if trimmed.is_empty() || is_boardnav_reserved(trimmed) {
            continue;
        }

        // Ignore full URLs if someone pasted one outside external-text(...).
        if trimmed.contains("://") {
            continue;
        }

        // Handle slash-delimited forms like `/g/-title`, `a/b/g`, or `4chan.org/g-replace`.
        let segments: Vec<&str> = if trimmed.contains('/') {
            extract_slash_segments(trimmed)
        } else {
            vec![trimmed]
        };

        for segment in segments {
            if let Some(slug) = extract_board_slug(segment)
                && seen.insert(slug.clone())
            {
                result.push(slug);
            }
        }
    }

    result
}

/// Returns whether `slug` is a valid 4chan board slug (`[a-z0-9]{1,16}`).
pub fn is_valid_board_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= 16
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Phoenix state used to write a 4chan XT export.
#[derive(Debug, Clone, Copy)]
pub struct XtExportInput<'a> {
    /// Original document kept from the last 4chan X / XT import (`{"version","date","Conf"}`).
    pub preserved: Option<&'a Value>,
    pub favorite_boards: &'a [String],
    pub auto_update_secs: u32,
    pub image_hover: bool,
    pub inline_quotes: bool,
    pub enable_custom_css: bool,
    pub custom_css: &'a str,
    pub filters: &'a BTreeMap<String, String>,
    pub watched_threads: &'a [ImportedWatchedThread],
    /// Export timestamp in milliseconds since the Unix epoch.
    pub date_ms: i64,
}

/// Builds a 4chan XT export (`{"version", "date", "Conf"}`) that XT's Settings > Import accepts.
///
/// Starts from the preserved original `Conf` (so hotkeys, archives, hidden posts and every
/// other key Phoenix does not use come back unchanged) and overlays Phoenix's filters,
/// interval, toggles, user CSS and watched threads.
pub fn build_4chan_xt_export(input: &XtExportInput<'_>) -> Value {
    let preserved = input.preserved.and_then(Value::as_object);
    let mut conf = preserved
        .and_then(|p| p.get("Conf"))
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let version = preserved
        .and_then(|p| p.get("version"))
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .unwrap_or(XT_EXPORT_VERSION)
        .to_string();

    for &field in ALL_FILTER_FIELDS {
        let text = input.filters.get(field).cloned().unwrap_or_default();
        conf.insert(field.to_string(), Value::String(text));
    }

    let interval = match conf.get("Interval") {
        Some(Value::String(_)) => Value::String(input.auto_update_secs.to_string()),
        _ => Value::from(input.auto_update_secs),
    };
    conf.insert("Interval".into(), interval);
    conf.insert("Image Hover".into(), Value::Bool(input.image_hover));
    conf.insert("Quote Inlining".into(), Value::Bool(input.inline_quotes));
    conf.insert("Custom CSS".into(), Value::Bool(input.enable_custom_css));
    conf.insert(
        "usercss".into(),
        Value::String(input.custom_css.to_string()),
    );

    // Keep the original boardnav unless Phoenix's favorites differ from the boards it lists.
    // A boardnav without board links (XT's default) is kept as is.
    let existing_boards = conf
        .get("boardnav")
        .and_then(Value::as_str)
        .map(parse_boardnav);
    let write_boardnav = match &existing_boards {
        None => !input.favorite_boards.is_empty(),
        Some(boards) => !boards.is_empty() && boards.as_slice() != input.favorite_boards,
    };
    if write_boardnav {
        conf.insert(
            "boardnav".into(),
            Value::String(format!(
                "[ toggle-all ]\n[ {} ]",
                input.favorite_boards.join(" / ")
            )),
        );
    }

    let old_watched = conf.remove("watchedThreads");
    conf.insert(
        "watchedThreads".into(),
        build_xt_watched_threads(old_watched.as_ref(), input.watched_threads, input.date_ms),
    );

    let mut root = Map::new();
    root.insert("version".into(), Value::String(version));
    root.insert("date".into(), Value::from(input.date_ms));
    root.insert("Conf".into(), Value::Object(conf));
    Value::Object(root)
}

fn build_xt_watched_threads(
    old: Option<&Value>,
    threads: &[ImportedWatchedThread],
    date_ms: i64,
) -> Value {
    let mut root = old.and_then(Value::as_object).cloned().unwrap_or_default();
    let mut site = root
        .get("4chan.org")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let old_boards = site
        .get("boards")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();

    let mut boards = Map::new();
    for t in threads {
        let board_entry = boards
            .entry(t.board.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(board_map) = board_entry.as_object_mut() else {
            continue;
        };
        let key = t.thread_no.to_string();
        let mut entry = old_boards
            .get(&t.board)
            .and_then(|b| b.get(&key))
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if !t.excerpt.is_empty() || !entry.contains_key("excerpt") {
            entry.insert("excerpt".into(), Value::String(t.excerpt.clone()));
        }
        entry.insert("isDead".into(), Value::Bool(t.dead));
        entry.insert("isArchived".into(), Value::Bool(t.archived));
        if t.last_seen_no > 0 {
            entry.insert("last".into(), Value::from(t.last_seen_no));
        }
        entry.insert("unread".into(), Value::from(t.unread));
        entry.insert("replies".into(), Value::from(t.total_replies));
        board_map.insert(key, Value::Object(entry));
    }

    site.insert("boards".into(), Value::Object(boards));
    site.entry("lastChecked")
        .or_insert_with(|| Value::from(date_ms));
    root.insert("4chan.org".into(), Value::Object(site));
    root.entry("version").or_insert_with(|| Value::from(1));
    Value::Object(root)
}

fn is_phoenix_format(root: &Map<String, Value>) -> bool {
    if root.contains_key("phoenix_version") {
        return true;
    }
    root.get("settings").is_some_and(Value::is_object)
        && (root.contains_key("filters") || root.contains_key("watched_threads"))
}

fn looks_like_raw_conf(obj: &Map<String, Value>) -> bool {
    // Filter field names such as "name" or "email" are common in unrelated JSON, so a few of
    // them (as text) are needed when no distinctive 4chan X key is present.
    RAW_CONF_HINT_KEYS.iter().any(|k| obj.contains_key(*k))
        || ALL_FILTER_FIELDS
            .iter()
            .filter(|k| obj.get(**k).is_some_and(Value::is_string))
            .count()
            >= 3
}

/// Mirrors the parts of XT's `Settings.upgrade` that matter for reading a file: very old
/// exports (Greasemonkey bug) have a JSON-quoted version and JSON-encoded string values.
/// Also strips the `XT ` prefix some XT versions put in front of the version number.
fn upgrade_conf(
    version: Option<String>,
    mut conf: Map<String, Value>,
) -> (Option<String>, Map<String, Value>) {
    let Some(mut version) = version else {
        return (None, conf);
    };
    if version.starts_with('"') {
        if let Ok(unquoted) = serde_json::from_str::<String>(&version) {
            version = unquoted;
        }
        for val in conf.values_mut() {
            if let Value::String(s) = val
                && let Ok(decoded) = serde_json::from_str::<Value>(s)
            {
                *val = decoded;
            }
        }
    }
    (Some(version.trim().to_string()), conf)
}

fn detect_4chan_format(
    root: &Map<String, Value>,
    conf: &Map<String, Value>,
    version: Option<&str>,
) -> String {
    if let Some(v) = version {
        let lower = v.to_ascii_lowercase();
        if lower.starts_with("xt") || lower.contains(" xt") {
            return "4chan-xt".to_string();
        }
        if let Some(major_str) = v.split('.').next()
            && let Ok(major) = major_str.trim().parse::<u32>()
            && major >= 2
        {
            return "4chan-xt".to_string();
        }
    }

    for meta_key in ["name", "fork", "source"] {
        if let Some(val) = root.get(meta_key).and_then(Value::as_str)
            && val.to_ascii_lowercase().contains("xt")
        {
            return "4chan-xt".to_string();
        }
    }

    if XT_INDICATOR_KEYS.iter().any(|k| conf.contains_key(*k)) {
        return "4chan-xt".to_string();
    }

    "4chan-x".to_string()
}

fn parse_phoenix_export(root: &Map<String, Value>) -> ImportedSettings {
    let mut out = ImportedSettings {
        source_format: "phoenix".to_string(),
        source_version: root
            .get("phoenix_version")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        preserved: root.get("fourchan_x").filter(|v| v.is_object()).cloned(),
        ..ImportedSettings::default()
    };

    if let Some(settings) = root.get("settings").and_then(Value::as_object) {
        if let Some(theme_raw) = settings.get("theme").and_then(Value::as_str) {
            if let Some(mapped) = normalize_theme(theme_raw) {
                out.theme = Some(mapped);
                out.applied_keys.push("theme".to_string());
            } else if !theme_raw.trim().is_empty() {
                out.warnings.push(format!(
                    "Unknown theme \"{theme_raw}\"; kept your current theme."
                ));
            }
        }

        if let Some(boards_arr) = settings.get("favorite_boards").and_then(Value::as_array) {
            let mut boards = Vec::new();
            let mut seen = HashSet::new();
            for item in boards_arr {
                if let Some(s) = item.as_str() {
                    let slug = s.trim().trim_matches('/').to_ascii_lowercase();
                    if is_valid_board_slug(&slug) && seen.insert(slug.clone()) {
                        boards.push(slug);
                    }
                }
            }
            if !boards.is_empty() {
                out.favorite_boards = Some(boards);
                out.applied_keys.push("favorite_boards".to_string());
            }
        }

        if let Some(interval_val) = settings.get("auto_update_secs") {
            match parse_clamped_interval(interval_val) {
                Some(secs) => {
                    out.auto_update_secs = Some(secs);
                    out.applied_keys.push("auto_update_secs".to_string());
                }
                None => out.warnings.push(
                    "The auto-update interval in this Phoenix backup is not a number; kept yours."
                        .to_string(),
                ),
            }
        }

        let bools: [(&str, &mut Option<bool>); 5] = [
            ("image_hover", &mut out.image_hover),
            ("inline_quotes", &mut out.inline_quotes),
            ("show_nsfw_boards", &mut out.show_nsfw_boards),
            ("use_media_proxy", &mut out.use_media_proxy),
            ("enable_custom_css", &mut out.enable_custom_css),
        ];
        for (key, slot) in bools {
            if let Some(b) = settings.get(key).and_then(Value::as_bool) {
                *slot = Some(b);
                out.applied_keys.push(key.to_string());
            }
        }

        if let Some(sort_raw) = settings.get("catalog_sort").and_then(Value::as_str) {
            if let Some(mapped) = normalize_catalog_sort(sort_raw) {
                out.catalog_sort = Some(mapped);
                out.applied_keys.push("catalog_sort".to_string());
            } else {
                out.warnings.push(format!(
                    "Unknown catalog sort \"{sort_raw}\"; kept your current sort."
                ));
            }
        }

        if let Some(css) = settings.get("custom_css").and_then(Value::as_str) {
            out.custom_css = Some(css.to_string());
            out.applied_keys.push("custom_css".to_string());
        }
    }

    if let Some(filters_obj) = root.get("filters").and_then(Value::as_object) {
        for (field, val) in filters_obj {
            if !is_filter_field(field) {
                out.warnings
                    .push(format!("Skipped unknown filter field \"{field}\"."));
                continue;
            }
            if let Some(text) = val.as_str() {
                add_filter_field(&mut out, field, text);
            }
        }
    }

    if let Some(watched_val) = root.get("watched_threads") {
        let mut parsed = parse_phoenix_watched_threads(watched_val);
        if parsed.is_empty() {
            parsed = parse_watched_threads_value(watched_val, &mut out.warnings);
        }
        if !parsed.is_empty() {
            out.watched_threads = parsed;
            out.applied_keys.push("watched_threads".to_string());
        }
    }

    out
}

/// Adds a filter field's text if it has active rules; returns the number of active rules.
fn add_filter_field(out: &mut ImportedSettings, field: &str, text: &str) -> usize {
    let count = parse_filter_rules(field, text).len();
    if count > 0 {
        out.filters.insert(field.to_string(), text.to_string());
        out.filters_by_field.insert(field.to_string(), count);
        out.filter_rules_count += count;
        out.applied_keys.push(format!("filter:{field}"));
    }
    count
}

fn parse_conf_object(
    conf: &Map<String, Value>,
    root: Option<&Map<String, Value>>,
    source_format: String,
    source_version: Option<String>,
) -> ImportedSettings {
    let mut out = ImportedSettings {
        source_format,
        source_version,
        ..ImportedSettings::default()
    };
    let mut report = ConfKeyReport {
        total: conf.len(),
        ..ConfKeyReport::default()
    };
    let skip = |report: &mut ConfKeyReport, key: &str, reason: String| {
        report.skipped.push(SkippedKey {
            key: key.to_string(),
            reason,
        });
    };

    // Old exports kept the watcher at the top level instead of inside Conf.
    let root_watched = root.and_then(|r| {
        r.get("watchedThreads")
            .or_else(|| r.get("Watched Threads"))
            .or_else(|| r.get("WatchedThreads"))
    });
    let has_conf_watched =
        conf.contains_key("watchedThreads") || conf.contains_key("Watched Threads");
    if !has_conf_watched && let Some(val) = root_watched {
        let parsed = parse_watched_threads_value(val, &mut out.warnings);
        if !parsed.is_empty() {
            out.watched_threads = parsed;
            out.applied_keys.push("watchedThreads".to_string());
        }
    }

    let theme_key = if conf.get("Theme").is_some_and(Value::is_string) {
        Some("Theme")
    } else if conf.get("Style").is_some_and(Value::is_string) {
        Some("Style")
    } else {
        None
    };
    let quote_key = if conf.get("Quote Inlining").is_some_and(Value::is_boolean) {
        "Quote Inlining"
    } else {
        "Quote Inline"
    };

    for (key, val) in conf {
        let k = key.as_str();
        let applied = match k {
            _ if is_filter_field(k) => match val.as_str() {
                Some(text) => add_filter_field(&mut out, k, text) > 0,
                None => {
                    skip(&mut report, k, "filter list is not text".into());
                    continue;
                }
            },
            "boardnav" => match val.as_str() {
                Some(nav) => {
                    let boards = parse_boardnav(nav);
                    if boards.is_empty() {
                        out.warnings.push(
                            "Your board navigation (boardnav) has no board links, only the default \
                             toggle/index/catalog links, so your Phoenix favorite boards were kept."
                                .to_string(),
                        );
                        false
                    } else {
                        out.favorite_boards = Some(boards);
                        out.applied_keys.push(k.to_string());
                        true
                    }
                }
                None => {
                    skip(&mut report, k, "board navigation is not text".into());
                    continue;
                }
            },
            "Interval" => match parse_clamped_interval(val) {
                Some(secs) => {
                    out.auto_update_secs = Some(secs);
                    out.applied_keys.push(k.to_string());
                    true
                }
                None => {
                    out.warnings.push(
                        "The thread updater interval is not a number; kept yours.".to_string(),
                    );
                    skip(&mut report, k, "not a number".into());
                    continue;
                }
            },
            "Image Hover" | "Quote Inlining" | "Quote Inline" | "Custom CSS" => {
                if k.starts_with("Quote") && k != quote_key {
                    false
                } else if let Some(b) = val.as_bool() {
                    match k {
                        "Image Hover" => out.image_hover = Some(b),
                        "Custom CSS" => out.enable_custom_css = Some(b),
                        _ => out.inline_quotes = Some(b),
                    }
                    out.applied_keys.push(k.to_string());
                    true
                } else {
                    skip(&mut report, k, "not true/false".into());
                    continue;
                }
            }
            "usercss" => match val.as_str() {
                Some(css) if !css.trim().is_empty() => {
                    out.custom_css = Some(css.to_string());
                    out.applied_keys.push(k.to_string());
                    true
                }
                Some(_) => false,
                None => {
                    skip(&mut report, k, "custom CSS is not text".into());
                    continue;
                }
            },
            // Older exports store one global sort; XT stores a per-board object (kept as is).
            "Index Sort" => match val.as_str() {
                Some(sort_raw) => match normalize_catalog_sort(sort_raw) {
                    Some(mapped) => {
                        out.catalog_sort = Some(mapped);
                        out.applied_keys.push(k.to_string());
                        true
                    }
                    None if sort_raw.trim().is_empty() => false,
                    None => {
                        out.warnings.push(format!(
                            "Unknown index sort \"{sort_raw}\"; kept your current catalog sort."
                        ));
                        skip(&mut report, k, format!("unknown sort \"{sort_raw}\""));
                        continue;
                    }
                },
                None => false,
            },
            "Theme" | "Style" if Some(k) == theme_key => {
                let theme_raw = val.as_str().unwrap_or_default();
                match normalize_theme(theme_raw) {
                    Some(mapped) => {
                        out.theme = Some(mapped);
                        out.applied_keys.push(k.to_string());
                        true
                    }
                    None if theme_raw.trim().is_empty() => false,
                    None => {
                        out.warnings.push(format!(
                            "Phoenix has no \"{theme_raw}\" theme; kept your current theme."
                        ));
                        skip(&mut report, k, format!("unsupported theme \"{theme_raw}\""));
                        continue;
                    }
                }
            }
            "watchedThreads" | "Watched Threads" => {
                if !out.watched_threads.is_empty() {
                    false
                } else {
                    let parsed = parse_watched_threads_value(val, &mut out.warnings);
                    if parsed.is_empty() {
                        false
                    } else {
                        out.watched_threads = parsed;
                        out.applied_keys.push(k.to_string());
                        true
                    }
                }
            }
            "lastReadPosts" => {
                out.read_positions = parse_read_positions(val);
                if out.read_positions.is_empty() {
                    false
                } else {
                    out.applied_keys.push(k.to_string());
                    true
                }
            }
            _ => false,
        };
        if applied {
            report.applied.push(key.clone());
        } else {
            report.stored_only.push(key.clone());
        }
    }

    // Watched threads remember their last read post in `lastReadPosts` too.
    if !out.read_positions.is_empty() && !out.watched_threads.is_empty() {
        let last_read: BTreeMap<(&str, u64), u64> = out
            .read_positions
            .iter()
            .map(|r| ((r.board.as_str(), r.thread_no), r.last_read_no))
            .collect();
        let updates: Vec<u64> = out
            .watched_threads
            .iter()
            .map(|t| {
                last_read
                    .get(&(t.board.as_str(), t.thread_no))
                    .copied()
                    .unwrap_or(0)
                    .max(t.last_seen_no)
            })
            .collect();
        for (t, last) in out.watched_threads.iter_mut().zip(updates) {
            t.last_seen_no = last;
        }
    }

    out.key_report = report;
    out
}

fn parse_clamped_interval(val: &Value) -> Option<u32> {
    let raw_secs: f64 = match val {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };

    if !raw_secs.is_finite() || raw_secs <= 0.0 {
        return None;
    }

    let rounded = raw_secs.round().clamp(5.0, 300.0) as u32;
    Some(rounded)
}

fn normalize_catalog_sort(raw: &str) -> Option<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "bump" | "lastreply" | "last reply" | "bump order" | "lastlong" | "activity" => {
            Some("bump".to_string())
        }
        "reply" | "replies" | "reply count" | "replycount" => Some("replies".to_string()),
        "image" | "images" | "file" | "files" | "image count" | "filecount" => {
            Some("images".to_string())
        }
        "date" | "creation" | "creation date" | "newest" | "birth" => Some("newest".to_string()),
        _ => None,
    }
}

fn normalize_theme(raw: &str) -> Option<String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "tomorrow" => Some("tomorrow".to_string()),
        "yotsuba b" | "yotsuba_b" | "yotsuba-b" | "yotsubab" => Some("yotsuba-b".to_string()),
        "yotsuba" => Some("yotsuba".to_string()),
        _ => None,
    }
}

fn parse_phoenix_watched_threads(val: &Value) -> Vec<ImportedWatchedThread> {
    let Some(items) = val.as_array() else {
        return Vec::new();
    };

    let mut out = Vec::new();
    let mut seen = HashSet::new();

    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(board_raw) = obj.get("board").and_then(Value::as_str) else {
            continue;
        };
        let board = board_raw.trim().trim_matches('/').to_ascii_lowercase();
        if !is_valid_board_slug(&board) {
            continue;
        }
        let Some(thread_no) = obj.get("thread_no").and_then(parse_u64_value) else {
            continue;
        };
        if thread_no == 0 || !seen.insert((board.clone(), thread_no)) {
            continue;
        }

        let text = |k: &str| {
            obj.get(k)
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        };
        let excerpt = text("excerpt")
            .or_else(|| text("subject"))
            .or_else(|| text("teaser"))
            .unwrap_or("")
            .to_string();

        out.push(ImportedWatchedThread {
            board,
            thread_no,
            excerpt,
            dead: obj
                .get("dead")
                .or_else(|| obj.get("isDead"))
                .and_then(Value::as_bool)
                .unwrap_or(false),
            archived: obj
                .get("archived")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            last_seen_no: obj
                .get("last_seen_no")
                .or_else(|| obj.get("last"))
                .and_then(parse_u64_value)
                .unwrap_or(0),
            total_replies: obj
                .get("total_replies")
                .and_then(parse_u64_value)
                .map_or(0, saturate_u32),
            unread: obj
                .get("unread_count")
                .and_then(parse_u64_value)
                .map_or(0, saturate_u32),
        });
    }

    out
}

fn saturate_u32(v: u64) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

/// Decodes a per-site object (`{"4chan.org": {"boards": {...}}}`, `{"boards": {...}}`, or
/// `{"g": {...}}`), possibly JSON-encoded as a string, into its `boards` maps.
fn site_board_maps(val: &Value) -> Vec<Map<String, Value>> {
    let decoded;
    let obj = match val {
        Value::Object(map) => map,
        Value::String(s) => match serde_json::from_str::<Value>(s) {
            Ok(Value::Object(map)) => {
                decoded = map;
                &decoded
            }
            _ => return Vec::new(),
        },
        _ => return Vec::new(),
    };

    if let Some(boards) = obj.get("boards").and_then(Value::as_object) {
        return vec![boards.clone()];
    }

    let nested: Vec<Map<String, Value>> = obj
        .values()
        .filter_map(|site| site.get("boards").and_then(Value::as_object).cloned())
        .collect();
    if !nested.is_empty() {
        return nested;
    }

    vec![obj.clone()]
}

fn parse_watched_threads_value(
    val: &Value,
    warnings: &mut Vec<String>,
) -> Vec<ImportedWatchedThread> {
    if let Value::String(s) = val
        && serde_json::from_str::<Value>(s).is_err()
    {
        warnings.push("The watched thread list is damaged (not valid JSON); skipped it.".into());
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for boards_obj in site_board_maps(val) {
        collect_watched_boards(&boards_obj, &mut out, &mut seen);
    }
    out
}

fn collect_watched_boards(
    boards_obj: &Map<String, Value>,
    out: &mut Vec<ImportedWatchedThread>,
    seen: &mut HashSet<(String, u64)>,
) {
    for (board_raw, threads_val) in boards_obj {
        let board = board_raw.trim().trim_matches('/').to_ascii_lowercase();
        if !is_valid_board_slug(&board) {
            continue;
        }
        let Some(threads_obj) = threads_val.as_object() else {
            continue;
        };

        for (thread_key, entry_val) in threads_obj {
            let Ok(thread_no) = thread_key.trim().parse::<u64>() else {
                continue;
            };
            if thread_no == 0 {
                continue;
            }
            let Some(entry) = entry_val.as_object() else {
                continue;
            };
            if !seen.insert((board.clone(), thread_no)) {
                continue;
            }

            let excerpt = entry
                .get("excerpt")
                .and_then(Value::as_str)
                .or_else(|| entry.get("subject").and_then(Value::as_str))
                .unwrap_or("")
                .to_string();

            out.push(ImportedWatchedThread {
                board: board.clone(),
                thread_no,
                excerpt,
                dead: entry
                    .get("isDead")
                    .or_else(|| entry.get("dead"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                archived: entry
                    .get("isArchived")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                last_seen_no: entry
                    .get("last")
                    .or_else(|| entry.get("last_seen_no"))
                    .or_else(|| entry.get("lastPost"))
                    .and_then(parse_u64_value)
                    .unwrap_or(0),
                total_replies: entry
                    .get("replies")
                    .and_then(parse_u64_value)
                    .map_or(0, saturate_u32),
                unread: entry
                    .get("unread")
                    .and_then(parse_u64_value)
                    .map_or(0, saturate_u32),
            });
        }
    }
}

fn parse_read_positions(val: &Value) -> Vec<ImportedReadPosition> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for boards in site_board_maps(val) {
        for (board_raw, threads_val) in &boards {
            let board = board_raw.trim().trim_matches('/').to_ascii_lowercase();
            if !is_valid_board_slug(&board) {
                continue;
            }
            let Some(threads) = threads_val.as_object() else {
                continue;
            };
            for (thread_key, post_val) in threads {
                let (Ok(thread_no), Some(last_read_no)) =
                    (thread_key.trim().parse::<u64>(), parse_u64_value(post_val))
                else {
                    continue;
                };
                if thread_no == 0 || !seen.insert((board.clone(), thread_no)) {
                    continue;
                }
                out.push(ImportedReadPosition {
                    board: board.clone(),
                    thread_no,
                    last_read_no,
                });
            }
        }
    }
    out
}

fn parse_u64_value(val: &Value) -> Option<u64> {
    match val {
        Value::Number(n) => n.as_u64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && *f >= 0.0)
                .map(|f| f as u64)
        }),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn tokenize_boardnav(raw: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut paren_depth: usize = 0;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for ch in raw.chars() {
        if let Some(q) = quote {
            current.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }

        match ch {
            // 4chan XT writes arguments as `-text:"Some text"`; older 4chan X as `-text("...")`.
            '"' => {
                quote = Some(ch);
                current.push(ch);
            }
            '\'' if paren_depth > 0 => {
                quote = Some(ch);
                current.push(ch);
            }
            '(' => {
                paren_depth += 1;
                current.push(ch);
            }
            ')' => {
                paren_depth = paren_depth.saturating_sub(1);
                current.push(ch);
            }
            '[' | ']' | '|' | ',' if paren_depth == 0 => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            c if c.is_whitespace() && paren_depth == 0 => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            _ => current.push(ch),
        }
    }

    if !current.is_empty() {
        tokens.push(current);
    }

    tokens
}

fn strip_parenthesized_args(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    let mut depth: usize = 0;
    let mut quote: Option<char> = None;
    let mut escaped = false;

    for ch in token.chars() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }

        match ch {
            '"' => quote = Some(ch),
            '\'' if depth > 0 => quote = Some(ch),
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }

    out
}

fn is_boardnav_reserved(token: &str) -> bool {
    let lower = token.trim().trim_matches('/').to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    lower == "toggle-all"
        || lower == "toggle"
        || lower == "current"
        || lower.starts_with("current-")
        || lower == "external"
        || lower.starts_with("external-")
}

fn extract_slash_segments(token: &str) -> Vec<&str> {
    // Handle site-prefixed tokens like `4chan.org/g-replace` or `boards.4chan.org/diy`.
    if let Some((prefix, rest)) = token.split_once('/')
        && prefix.contains('.')
    {
        return rest.split('/').filter(|s| !s.is_empty()).collect();
    }

    token.split('/').filter(|s| !s.is_empty()).collect()
}

fn extract_board_slug(segment: &str) -> Option<String> {
    let trimmed = segment.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') || is_boardnav_reserved(trimmed) {
        return None;
    }

    let lower = trimmed.to_ascii_lowercase();
    let mut parts = lower.split('-');
    let base = parts.next()?;

    if is_boardnav_reserved(base) {
        return None;
    }

    // Every `-modifier` suffix must be a recognized 4chan X boardnav modifier.
    // `text:"..."` style arguments were stripped already, leaving a trailing `:`.
    if !parts.all(|modifier| KNOWN_BOARDNAV_MODIFIERS.contains(&modifier.trim_end_matches(':'))) {
        return None;
    }

    if is_valid_board_slug(base) {
        Some(base.to_string())
    } else {
        None
    }
}
