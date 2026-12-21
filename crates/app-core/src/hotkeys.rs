//! 4chan XT key chord parser, 57 XT keybind definitions + 4 Phoenix actions,
//! override/conflict resolution, XT Conf import, and context-aware action dispatch.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Key chords (`keys.ts`)
// ---------------------------------------------------------------------------

/// Parsed canonical key chord.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedKey {
    pub shift: bool,
    pub meta: bool,
    pub ctrl: bool,
    pub alt: bool,
    /// Base key in XT spelling: `a`-`z`, `0`-`9`, or named key (`Enter`, `Esc`, `Right`, ...).
    pub key: String,
}

fn normalize_base_key(raw: &str) -> Option<&'static str> {
    let lower = raw.to_ascii_lowercase();
    if lower.len() == 1 {
        let b = lower.as_bytes()[0];
        if b.is_ascii_lowercase() || b.is_ascii_digit() {
            return Some(match b {
                b'a' => "a",
                b'b' => "b",
                b'c' => "c",
                b'd' => "d",
                b'e' => "e",
                b'f' => "f",
                b'g' => "g",
                b'h' => "h",
                b'i' => "i",
                b'j' => "j",
                b'k' => "k",
                b'l' => "l",
                b'm' => "m",
                b'n' => "n",
                b'o' => "o",
                b'p' => "p",
                b'q' => "q",
                b'r' => "r",
                b's' => "s",
                b't' => "t",
                b'u' => "u",
                b'v' => "v",
                b'w' => "w",
                b'x' => "x",
                b'y' => "y",
                b'z' => "z",
                b'0' => "0",
                b'1' => "1",
                b'2' => "2",
                b'3' => "3",
                b'4' => "4",
                b'5' => "5",
                b'6' => "6",
                b'7' => "7",
                b'8' => "8",
                b'9' => "9",
                _ => unreachable!(),
            });
        }
    }
    match lower.as_str() {
        "enter" => Some("Enter"),
        "esc" | "escape" => Some("Esc"),
        "space" => Some("Space"),
        "up" => Some("Up"),
        "down" => Some("Down"),
        "left" => Some("Left"),
        "right" => Some("Right"),
        "comma" => Some("Comma"),
        "period" => Some("Period"),
        "slash" => Some("Slash"),
        "semicolon" => Some("Semicolon"),
        _ => None,
    }
}

/// Parses an XT key string such as `"Ctrl+Enter"` or `"shift+q"`.
/// Returns `None` for empty or unusable strings.
pub fn parse_key_string(raw: &str) -> Option<ParsedKey> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let parts: Vec<&str> = text.split('+').collect();
    if parts.iter().any(|p| p.trim().is_empty()) {
        return None;
    }
    let base = normalize_base_key(parts.last()?.trim())?;
    let mut parsed = ParsedKey {
        shift: false,
        meta: false,
        ctrl: false,
        alt: false,
        key: base.to_owned(),
    };
    for &part in &parts[..parts.len() - 1] {
        match part.trim().to_ascii_lowercase().as_str() {
            "shift" => parsed.shift = true,
            "meta" | "cmd" | "win" => parsed.meta = true,
            "ctrl" | "control" => parsed.ctrl = true,
            "alt" | "option" => parsed.alt = true,
            _ => return None,
        }
    }
    Some(parsed)
}

/// Formats a [`ParsedKey`] in canonical XT modifier order (`Shift+Meta+Ctrl+Alt+key`).
pub fn format_key(k: &ParsedKey) -> String {
    let mut out = String::new();
    if k.shift {
        out.push_str("Shift+");
    }
    if k.meta {
        out.push_str("Meta+");
    }
    if k.ctrl {
        out.push_str("Ctrl+");
    }
    if k.alt {
        out.push_str("Alt+");
    }
    out.push_str(&k.key);
    out
}

/// Canonical form of a key string (`"shift+Q"` → `"Shift+q"`), or `""` when invalid.
pub fn normalize_key_string(raw: &str) -> String {
    parse_key_string(raw).map_or_else(String::new, |p| format_key(&p))
}

/// Platform-agnostic keyboard event fields for [`key_string_from_event`].
#[derive(Debug, Clone, Default)]
pub struct KeyEventLike<'a> {
    pub key_code: Option<u32>,
    pub key: Option<&'a str>,
    pub code: Option<&'a str>,
    pub shift: bool,
    pub meta: bool,
    pub ctrl: bool,
    pub alt: bool,
}

fn base_key_from_key_code(kc: u32) -> Option<String> {
    match kc {
        13 => Some("Enter".into()),
        27 => Some("Esc".into()),
        32 => Some("Space".into()),
        37 => Some("Left".into()),
        38 => Some("Up".into()),
        39 => Some("Right".into()),
        40 => Some("Down".into()),
        59 | 186 => Some("Semicolon".into()),
        188 => Some("Comma".into()),
        190 => Some("Period".into()),
        191 => Some("Slash".into()),
        96..=105 => Some(((kc - 48) as u8 as char).to_string()),
        48..=57 | 65..=90 => Some(((kc as u8 as char).to_ascii_lowercase()).to_string()),
        _ => None,
    }
}

fn base_key_from_code(code: &str) -> Option<String> {
    if let Some(letter) = code.strip_prefix("Key")
        && letter.len() == 1
        && letter.as_bytes()[0].is_ascii_uppercase()
    {
        return Some(letter.to_ascii_lowercase());
    }
    if let Some(digit) = code
        .strip_prefix("Digit")
        .or_else(|| code.strip_prefix("Numpad"))
        && digit.len() == 1
        && digit.as_bytes()[0].is_ascii_digit()
    {
        return Some(digit.to_owned());
    }
    match code {
        "Enter" | "NumpadEnter" => Some("Enter".into()),
        "Escape" => Some("Esc".into()),
        "Space" => Some("Space".into()),
        "ArrowLeft" => Some("Left".into()),
        "ArrowUp" => Some("Up".into()),
        "ArrowRight" => Some("Right".into()),
        "ArrowDown" => Some("Down".into()),
        "Semicolon" => Some("Semicolon".into()),
        "Comma" => Some("Comma".into()),
        "Period" => Some("Period".into()),
        "Slash" => Some("Slash".into()),
        _ => None,
    }
}

/// Converts a keyboard event to an XT key string, `Some("")` for Backspace (unbind),
/// or `None` for keys XT does not bind (bare modifiers, F-keys, etc.).
pub fn key_string_from_event(e: &KeyEventLike<'_>) -> Option<String> {
    if e.key_code == Some(8) || e.key == Some("Backspace") {
        return Some(String::new());
    }
    let base = e
        .key_code
        .filter(|&kc| kc > 0)
        .and_then(base_key_from_key_code)
        .or_else(|| e.code.and_then(base_key_from_code))?;
    Some(format_key(&ParsedKey {
        shift: e.shift,
        meta: e.meta,
        ctrl: e.ctrl,
        alt: e.alt,
        key: base,
    }))
}

/// XT's rule for keys pressed while typing in a text input:
/// only `Esc`, `Alt`, `Ctrl`, `Meta`, or `Shift+<named key>` fire; `Alt+digit` and `Alt+arrow` never do.
pub fn fires_while_typing(key: &str) -> bool {
    let has_allowed = key.contains("Esc")
        || key.contains("Alt")
        || key.contains("Ctrl")
        || key.contains("Meta")
        || key
            .strip_prefix("Shift+")
            .is_some_and(|rest| rest.len() >= 2 && rest.bytes().all(|b| b.is_ascii_alphanumeric()));
    if !has_allowed {
        return false;
    }
    if let Some(rest) = key.strip_prefix("Alt+")
        && ((rest.len() == 1 && rest.as_bytes()[0].is_ascii_digit())
            || matches!(rest, "Up" | "Down" | "Left" | "Right"))
    {
        return false;
    }
    true
}

/// Human-readable label for a key string (`""` → `"none"`, `"Slash"` → `"/"`, etc.).
pub fn display_key(key: &str) -> String {
    if key.is_empty() {
        return "none".to_owned();
    }
    key.split('+')
        .map(|p| match p {
            "Slash" => "/".to_owned(),
            "Comma" => ",".to_owned(),
            "Period" => ".".to_owned(),
            "Semicolon" => ";".to_owned(),
            s if s.len() == 1 => s.to_ascii_uppercase(),
            other => other.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("+")
}

// ---------------------------------------------------------------------------
// Action Registry & Dispatch (`hotkeys.ts`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyContext {
    Global,
    Thread,
    Catalog,
    Gallery,
    Qr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyAction {
    pub id: &'static str,
    pub group: &'static str,
    pub default_key: &'static str,
    pub description: &'static str,
    pub contexts: &'static [HotkeyContext],
    pub supported: bool,
    pub note: Option<&'static str>,
}

const QR: &[HotkeyContext] = &[HotkeyContext::Qr];
const T: &[HotkeyContext] = &[HotkeyContext::Thread];
const C: &[HotkeyContext] = &[HotkeyContext::Catalog];
const TC: &[HotkeyContext] = &[HotkeyContext::Thread, HotkeyContext::Catalog];
const G: &[HotkeyContext] = &[HotkeyContext::Global];
const GAL: &[HotkeyContext] = &[HotkeyContext::Gallery];
const T_GAL: &[HotkeyContext] = &[HotkeyContext::Thread, HotkeyContext::Gallery];
const NO_INDEX: &str = "Needs the board index view";

const fn xt_sup(
    id: &'static str,
    group: &'static str,
    default_key: &'static str,
    description: &'static str,
    contexts: &'static [HotkeyContext],
) -> HotkeyAction {
    HotkeyAction {
        id,
        group,
        default_key,
        description,
        contexts,
        supported: true,
        note: None,
    }
}

const fn xt_unsup(
    id: &'static str,
    group: &'static str,
    default_key: &'static str,
    description: &'static str,
    note: &'static str,
) -> HotkeyAction {
    HotkeyAction {
        id,
        group,
        default_key,
        description,
        contexts: &[],
        supported: false,
        note: Some(note),
    }
}

/// Every 4chan XT keybind (57 actions in XT's exact order) plus 4 Phoenix-only actions.
pub const HOTKEY_ACTIONS: &[HotkeyAction] = &[
    xt_sup(
        "Toggle board list",
        "QR & options",
        "Ctrl+b",
        "Show or hide the full board list",
        G,
    ),
    xt_unsup(
        "Toggle header",
        "QR & options",
        "Shift+h",
        "Toggle header auto-hide",
        "Phoenix's header does not auto-hide",
    ),
    xt_sup(
        "Open empty QR",
        "QR & options",
        "q",
        "Open Quick Reply without a quote",
        G,
    ),
    xt_sup(
        "Open QR",
        "QR & options",
        "Shift+q",
        "Open Quick Reply quoting the selected post",
        G,
    ),
    xt_sup(
        "Open settings",
        "QR & options",
        "Alt+o",
        "Open Phoenix settings",
        G,
    ),
    xt_sup(
        "Close",
        "QR & options",
        "Esc",
        "Close dialogs, menus and previews",
        G,
    ),
    xt_sup(
        "Spoiler tags",
        "QR & options",
        "Ctrl+s",
        "Insert [spoiler] tags in the QR comment",
        QR,
    ),
    xt_sup(
        "Code tags",
        "QR & options",
        "Alt+c",
        "Insert [code] tags in the QR comment",
        QR,
    ),
    xt_sup(
        "Eqn tags",
        "QR & options",
        "Alt+e",
        "Insert [eqn] tags in the QR comment",
        QR,
    ),
    xt_sup(
        "Math tags",
        "QR & options",
        "Alt+m",
        "Insert [math] tags in the QR comment",
        QR,
    ),
    xt_sup(
        "SJIS tags",
        "QR & options",
        "Alt+a",
        "Insert [sjis] tags in the QR comment",
        QR,
    ),
    xt_sup(
        "Toggle sage",
        "QR & options",
        "Alt+s",
        "Toggle sage in the QR options field",
        QR,
    ),
    xt_unsup(
        "Toggle Cooldown",
        "QR & options",
        "Alt+Comma",
        "Toggle the custom cooldown",
        "Phoenix has no custom cooldown",
    ),
    xt_unsup(
        "Post from URL",
        "QR & options",
        "Alt+l",
        "Attach a file from a URL",
        "Not available in Phoenix's QR",
    ),
    xt_unsup(
        "Add new post",
        "QR & options",
        "Alt+n",
        "Add a dump-list item",
        "Phoenix's QR has no dump list",
    ),
    xt_sup(
        "Submit QR",
        "QR & options",
        "Ctrl+Enter",
        "Submit the Quick Reply",
        QR,
    ),
    xt_sup(
        "Watch",
        "Thread",
        "w",
        "Watch or unwatch the thread (catalog: the selected thread, else the watcher)",
        TC,
    ),
    xt_sup(
        "Update",
        "Thread",
        "r",
        "Update the thread or refresh the catalog",
        TC,
    ),
    xt_sup(
        "Update thread watcher",
        "Thread",
        "Shift+r",
        "Refresh the thread watcher",
        G,
    ),
    xt_sup(
        "Toggle thread watcher",
        "Thread",
        "t",
        "Show or hide the thread watcher",
        G,
    ),
    xt_sup(
        "Toggle threading",
        "Thread",
        "Shift+t",
        "Quote threading on or off",
        T,
    ),
    xt_sup(
        "Mark thread read",
        "Thread",
        "Ctrl+0",
        "Mark the thread as read",
        T,
    ),
    xt_sup(
        "Expand image",
        "Images",
        "Shift+e",
        "Expand or contract the selected post's image",
        T,
    ),
    xt_sup(
        "Expand images",
        "Images",
        "e",
        "Expand all or contract all images",
        T,
    ),
    xt_sup(
        "Open Gallery",
        "Images",
        "g",
        "Open the gallery (closes it when open)",
        T_GAL,
    ),
    xt_sup(
        "Next Gallery Image",
        "Images",
        "Right",
        "Next image in the gallery",
        GAL,
    ),
    xt_sup(
        "Previous Gallery Image",
        "Images",
        "Left",
        "Previous image in the gallery",
        GAL,
    ),
    xt_sup(
        "Advance Gallery",
        "Images",
        "Enter",
        "Next image, or play a paused video",
        GAL,
    ),
    xt_sup(
        "Pause",
        "Images",
        "p",
        "Pause or play the gallery video",
        GAL,
    ),
    xt_sup(
        "Slideshow",
        "Images",
        "Ctrl+Right",
        "Start or stop the gallery slideshow",
        GAL,
    ),
    xt_sup(
        "Rotate image clockwise",
        "Images",
        "Shift+Right",
        "Rotate the gallery image clockwise",
        GAL,
    ),
    xt_sup(
        "Rotate image anticlockwise",
        "Images",
        "Shift+Left",
        "Rotate the gallery image anticlockwise",
        GAL,
    ),
    xt_sup(
        "Download Gallery Image",
        "Images",
        "Shift+j",
        "Download the gallery image",
        GAL,
    ),
    xt_sup(
        "fappeTyme",
        "Images",
        "f",
        "Fappe Tyme: show only posts with files",
        TC,
    ),
    xt_sup(
        "werkTyme",
        "Images",
        "Shift+w",
        "Werk Tyme: hide all images",
        TC,
    ),
    xt_sup(
        "Front page",
        "Board nav",
        "1",
        "Go to the board's front page (catalog)",
        TC,
    ),
    xt_sup(
        "Open front page",
        "Board nav",
        "Shift+1",
        "Front page in a new tab",
        TC,
    ),
    xt_unsup(
        "Next page",
        "Board nav",
        "Ctrl+Right",
        "Next index page",
        NO_INDEX,
    ),
    xt_unsup(
        "Previous page",
        "Board nav",
        "Ctrl+Left",
        "Previous index page",
        NO_INDEX,
    ),
    xt_unsup(
        "Paged mode",
        "Board nav",
        "Alt+1",
        "Index: paged mode",
        NO_INDEX,
    ),
    xt_unsup(
        "Infinite scrolling mode",
        "Board nav",
        "Alt+2",
        "Index: infinite scrolling",
        NO_INDEX,
    ),
    xt_unsup(
        "All pages mode",
        "Board nav",
        "Alt+3",
        "Index: all pages",
        NO_INDEX,
    ),
    xt_sup(
        "Open catalog",
        "Board nav",
        "Shift+c",
        "Open the board catalog",
        TC,
    ),
    xt_sup(
        "Search form",
        "Board nav",
        "Ctrl+Alt+s",
        "Focus the catalog search",
        C,
    ),
    xt_sup(
        "Cycle sort type",
        "Board nav",
        "Alt+x",
        "Cycle the catalog sort order",
        C,
    ),
    xt_sup(
        "Next thread",
        "Thread nav",
        "Ctrl+Down",
        "Select the next thread in the catalog",
        C,
    ),
    xt_sup(
        "Previous thread",
        "Thread nav",
        "Ctrl+Up",
        "Select the previous thread in the catalog",
        C,
    ),
    xt_unsup(
        "Expand thread",
        "Thread nav",
        "Ctrl+e",
        "Expand the thread in the index",
        NO_INDEX,
    ),
    xt_sup(
        "Open thread",
        "Thread nav",
        "o",
        "Open the selected catalog thread",
        C,
    ),
    xt_sup(
        "Open thread tab",
        "Thread nav",
        "Shift+o",
        "Open the selected catalog thread in a new tab",
        C,
    ),
    xt_sup("Next reply", "Reply nav", "j", "Select the next reply", T),
    xt_sup(
        "Previous reply",
        "Reply nav",
        "k",
        "Select the previous reply",
        T,
    ),
    xt_sup(
        "Deselect reply",
        "Reply nav",
        "Shift+d",
        "Clear the selection",
        TC,
    ),
    xt_sup(
        "Hide",
        "Reply nav",
        "x",
        "Hide the selected reply (catalog: the selected thread)",
        TC,
    ),
    xt_sup(
        "Quick Filter MD5",
        "Reply nav",
        "5",
        "MD5-filter the selected post's file",
        TC,
    ),
    xt_sup(
        "Previous Post Quoting You",
        "Reply nav",
        "Alt+Up",
        "Jump to the previous post quoting you",
        T,
    ),
    xt_sup(
        "Next Post Quoting You",
        "Reply nav",
        "Alt+Down",
        "Jump to the next post quoting you",
        T,
    ),
    // Phoenix-only actions
    xt_sup(
        "phoenix:Quick search",
        "Phoenix",
        "Slash",
        "Focus the catalog search (Phoenix's old \"/\" key)",
        C,
    ),
    xt_sup(
        "phoenix:Scroll to new posts",
        "Phoenix",
        "",
        "Scroll to the new-posts line",
        T,
    ),
    xt_sup(
        "phoenix:Page down",
        "Phoenix",
        "",
        "Scroll down one screen",
        TC,
    ),
    xt_sup("phoenix:Page up", "Phoenix", "", "Scroll up one screen", TC),
];

pub fn get_hotkey_action(id: &str) -> Option<&'static HotkeyAction> {
    HOTKEY_ACTIONS.iter().find(|a| a.id == id)
}

pub fn is_xt_action(id: &str) -> bool {
    !id.starts_with("phoenix:") && get_hotkey_action(id).is_some()
}

pub fn action_label(id: &str) -> &str {
    id.strip_prefix("phoenix:").unwrap_or(id)
}

/// Computes effective key strings for every registered action given stored overrides.
pub fn effective_bindings(overrides: &BTreeMap<String, String>) -> HashMap<&'static str, String> {
    let mut out = HashMap::with_capacity(HOTKEY_ACTIONS.len());
    for a in HOTKEY_ACTIONS {
        let mut key = a.default_key.to_owned();
        if let Some(o) = overrides.get(a.id) {
            if o.is_empty() {
                key.clear();
            } else {
                let norm = normalize_key_string(o);
                if !norm.is_empty() {
                    key = norm;
                }
            }
        }
        out.insert(a.id, key);
    }
    out
}

/// Returns updated overrides after binding `id` to `key` (`""` = unbind); removes entry when equal to default.
pub fn with_binding(
    overrides: &BTreeMap<String, String>,
    id: &str,
    key: &str,
) -> BTreeMap<String, String> {
    let mut next = overrides.clone();
    let Some(action) = get_hotkey_action(id) else {
        return next;
    };
    let norm = if key.is_empty() {
        String::new()
    } else {
        let n = normalize_key_string(key);
        if n.is_empty() {
            return next;
        }
        n
    };
    if norm == action.default_key {
        next.remove(id);
    } else {
        next.insert(id.to_owned(), norm);
    }
    next
}

fn contexts_overlap(a: &[HotkeyContext], b: &[HotkeyContext]) -> bool {
    let has_page = |c: &[HotkeyContext]| c.iter().any(|&x| x != HotkeyContext::Gallery);
    if a.contains(&HotkeyContext::Gallery) && b.contains(&HotkeyContext::Gallery) {
        return true;
    }
    if !has_page(a) || !has_page(b) {
        return false;
    }
    if a.contains(&HotkeyContext::Global) || b.contains(&HotkeyContext::Global) {
        return true;
    }
    if a.contains(&HotkeyContext::Qr) || b.contains(&HotkeyContext::Qr) {
        return true;
    }
    a.iter().any(|x| b.contains(x))
}

/// Returns other supported action IDs sharing a key with `id` in overlapping contexts.
pub fn find_conflicts(bindings: &HashMap<&'static str, String>, id: &str) -> Vec<&'static str> {
    let Some(key) = bindings.get(id).filter(|k| !k.is_empty()) else {
        return Vec::new();
    };
    let Some(action) = get_hotkey_action(id).filter(|a| a.supported) else {
        return Vec::new();
    };
    HOTKEY_ACTIONS
        .iter()
        .filter(|other| {
            other.id != id
                && other.supported
                && bindings.get(other.id).is_some_and(|k| k == key)
                && contexts_overlap(action.contexts, other.contexts)
        })
        .map(|other| other.id)
        .collect()
}

/// Result of importing XT keybinds from a `Conf` JSON object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XtKeybindImport {
    pub overrides: BTreeMap<String, String>,
    pub imported: Vec<String>,
    pub unsupported: Vec<String>,
    pub invalid: Vec<(String, String)>,
}

/// Imports XT keybinds from a `Conf` map over `current` overrides.
pub fn import_xt_keybinds(
    conf: &serde_json::Map<String, serde_json::Value>,
    current: &BTreeMap<String, String>,
) -> XtKeybindImport {
    let mut result = XtKeybindImport {
        overrides: current.clone(),
        imported: Vec::new(),
        unsupported: Vec::new(),
        invalid: Vec::new(),
    };
    for action in HOTKEY_ACTIONS {
        if !is_xt_action(action.id) {
            continue;
        }
        let Some(raw_val) = conf.get(action.id) else {
            continue;
        };
        let Some(raw) = raw_val.as_str() else {
            result
                .invalid
                .push((action.id.to_owned(), raw_val.to_string()));
            continue;
        };
        if !action.supported {
            result.unsupported.push(action.id.to_owned());
            continue;
        }
        let trimmed = raw.trim();
        let unbound = trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none");
        let norm = if unbound {
            String::new()
        } else {
            let n = normalize_key_string(trimmed);
            if n.is_empty() {
                result.invalid.push((action.id.to_owned(), raw.to_owned()));
                continue;
            }
            n
        };
        result.overrides = with_binding(&result.overrides, action.id, &norm);
        result.imported.push(action.id.to_owned());
    }
    result
}

/// Active UI state for resolving a key press.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DispatchState {
    pub gallery_open: bool,
    pub view: Option<HotkeyContext>,
    pub qr_open: bool,
    pub typing: bool,
}

/// Resolves the highest-priority action bound to `key` in `state`.
pub fn resolve_action(
    key: &str,
    bindings: &HashMap<&'static str, String>,
    state: DispatchState,
) -> Option<&'static HotkeyAction> {
    if key.is_empty() || (state.typing && !fires_while_typing(key)) {
        return None;
    }
    let mut runnable: Vec<&'static HotkeyAction> = HOTKEY_ACTIONS
        .iter()
        .filter(|a| a.supported && bindings.get(a.id).is_some_and(|k| k == key))
        .filter(|a| {
            if state.gallery_open {
                a.contexts.contains(&HotkeyContext::Gallery) || a.id == "Close"
            } else if a.contexts.contains(&HotkeyContext::Qr) {
                state.qr_open
            } else {
                a.contexts.contains(&HotkeyContext::Global)
                    || state.view.is_some_and(|v| a.contexts.contains(&v))
            }
        })
        .collect();

    runnable.sort_by_key(|a| {
        if state.gallery_open && a.contexts.contains(&HotkeyContext::Gallery) {
            0
        } else if a.contexts.contains(&HotkeyContext::Qr) {
            1
        } else if a.contexts.contains(&HotkeyContext::Global) {
            3
        } else {
            2
        }
    });
    runnable.into_iter().next()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_strings_modifier_order_and_canonical_spelling() {
        assert_eq!(normalize_key_string("Ctrl+Enter"), "Ctrl+Enter");
        assert_eq!(normalize_key_string("shift+Q"), "Shift+q");
        assert_eq!(normalize_key_string("alt+ctrl+S"), "Ctrl+Alt+s");
        assert_eq!(
            normalize_key_string("Alt+Ctrl+Meta+Shift+x"),
            "Shift+Meta+Ctrl+Alt+x"
        );
        assert_eq!(normalize_key_string("esc"), "Esc");
        assert_eq!(normalize_key_string("Escape"), "Esc");
        assert_eq!(normalize_key_string("Ctrl+down"), "Ctrl+Down");
        assert_eq!(normalize_key_string("Alt+Comma"), "Alt+Comma");
        assert_eq!(normalize_key_string("5"), "5");
        assert_eq!(normalize_key_string("Shift+1"), "Shift+1");
        assert_eq!(normalize_key_string(""), "");
        assert_eq!(normalize_key_string("Ctrl+"), "");
        assert_eq!(normalize_key_string("Hyper+a"), "");
        assert_eq!(normalize_key_string("F5"), "");
        assert_eq!(normalize_key_string("ab"), "");
        assert_eq!(
            parse_key_string("Shift+Ctrl+Right"),
            Some(ParsedKey {
                shift: true,
                meta: false,
                ctrl: true,
                alt: false,
                key: "Right".into(),
            })
        );
        assert_eq!(display_key("Shift+Slash"), "Shift+/");
        assert_eq!(display_key(""), "none");
    }

    #[test]
    fn key_strings_from_events_and_typing_rule() {
        assert_eq!(
            key_string_from_event(&KeyEventLike {
                key_code: Some(81),
                ..Default::default()
            }),
            Some("q".into())
        );
        assert_eq!(
            key_string_from_event(&KeyEventLike {
                key_code: Some(81),
                shift: true,
                ..Default::default()
            }),
            Some("Shift+q".into())
        );
        assert_eq!(
            key_string_from_event(&KeyEventLike {
                key_code: Some(13),
                ctrl: true,
                ..Default::default()
            }),
            Some("Ctrl+Enter".into())
        );
        assert_eq!(
            key_string_from_event(&KeyEventLike {
                key_code: Some(101),
                ..Default::default()
            }),
            Some("5".into())
        );
        assert_eq!(
            key_string_from_event(&KeyEventLike {
                key_code: Some(16),
                shift: true,
                ..Default::default()
            }),
            None
        );
        assert_eq!(
            key_string_from_event(&KeyEventLike {
                key_code: Some(8),
                ..Default::default()
            }),
            Some(String::new())
        );
        assert_eq!(
            key_string_from_event(&KeyEventLike {
                code: Some("ArrowRight"),
                ctrl: true,
                ..Default::default()
            }),
            Some("Ctrl+Right".into())
        );

        assert!(!fires_while_typing("q"));
        assert!(!fires_while_typing("Shift+q"));
        assert!(fires_while_typing("Esc"));
        assert!(fires_while_typing("Ctrl+Enter"));
        assert!(fires_while_typing("Alt+s"));
        assert!(fires_while_typing("Shift+Right"));
        assert!(!fires_while_typing("Alt+1"));
        assert!(!fires_while_typing("Alt+Up"));
        assert!(fires_while_typing("Ctrl+Alt+s"));
    }

    #[test]
    fn registry_overrides_conflicts_resolve_and_xt_import() {
        let xt_count = HOTKEY_ACTIONS.iter().filter(|a| is_xt_action(a.id)).count();
        assert_eq!(xt_count, 57);
        for a in HOTKEY_ACTIONS {
            if !a.default_key.is_empty() {
                assert_eq!(
                    normalize_key_string(a.default_key),
                    a.default_key,
                    "{}",
                    a.id
                );
            }
        }

        let mut o = BTreeMap::new();
        o = with_binding(&o, "Open QR", "shift+R");
        assert_eq!(o.get("Open QR").map(String::as_str), Some("Shift+r"));
        o = with_binding(&o, "Hide", "");
        assert_eq!(o.get("Hide").map(String::as_str), Some(""));
        o = with_binding(&o, "Open QR", "Shift+q");
        assert!(!o.contains_key("Open QR"));
        assert_eq!(with_binding(&o, "Hide", "bogus+"), o);

        let b = effective_bindings(&BTreeMap::from([("Next reply".into(), "k".into())]));
        assert_eq!(find_conflicts(&b, "Next reply"), vec!["Previous reply"]);
        assert!(find_conflicts(&effective_bindings(&BTreeMap::new()), "Slideshow").is_empty());

        let def_b = effective_bindings(&BTreeMap::new());
        let base = DispatchState {
            gallery_open: false,
            view: Some(HotkeyContext::Thread),
            qr_open: false,
            typing: false,
        };
        assert_eq!(
            resolve_action("j", &def_b, base).map(|a| a.id),
            Some("Next reply")
        );
        assert_eq!(
            resolve_action(
                "j",
                &def_b,
                DispatchState {
                    view: Some(HotkeyContext::Catalog),
                    ..base
                }
            ),
            None
        );
        assert_eq!(
            resolve_action(
                "Right",
                &def_b,
                DispatchState {
                    gallery_open: true,
                    ..base
                }
            )
            .map(|a| a.id),
            Some("Next Gallery Image")
        );
        assert_eq!(
            resolve_action(
                "Ctrl+Enter",
                &def_b,
                DispatchState {
                    qr_open: true,
                    typing: true,
                    ..base
                }
            )
            .map(|a| a.id),
            Some("Submit QR")
        );

        let conf: serde_json::Map<String, serde_json::Value> =
            serde_json::from_value(serde_json::json!({
                "Open QR": "Shift+q",
                "Next reply": "Down",
                "Previous reply": "Up",
                "Hide": "",
                "Toggle header": "Shift+h",
                "Next page": "Ctrl+Right",
                "Quick Filter MD5": "not+a+key",
                "Watch": 5,
                "Image Hover": true,
            }))
            .unwrap();
        let imp = import_xt_keybinds(
            &conf,
            &BTreeMap::from([("Open QR".into(), "Shift+x".into())]),
        );
        assert_eq!(
            imp.overrides,
            BTreeMap::from([
                ("Hide".into(), "".into()),
                ("Next reply".into(), "Down".into()),
                ("Previous reply".into(), "Up".into()),
            ])
        );
        assert_eq!(imp.unsupported, vec!["Toggle header", "Next page"]);
        assert_eq!(
            imp.invalid,
            vec![
                ("Watch".into(), "5".into()),
                ("Quick Filter MD5".into(), "not+a+key".into()),
            ]
        );
    }
}
