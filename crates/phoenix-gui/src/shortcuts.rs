//! Global keyboard shortcuts: the browser-style tab keys of `src/tabs.ts` (`installTabInput`)
//! and the 4chan XT keybinds of `src/app_hotkeys.ts`, resolved through `app_core::hotkeys`.
//!
//! Order, as in the Tauri app:
//! 1. While a dialog (Boards modal) has the keyboard, nothing global fires; the dialog
//!    handles its own keys (Esc closes it).
//! 2. A key bound to an XT keybind belongs to XT: tab shortcuts skip it.
//! 3. Otherwise tab shortcuts (`Ctrl+T`, `Ctrl+W`, `Ctrl+Shift+T`, `Ctrl+Tab`, `Ctrl+1..9`,
//!    `Ctrl+PageUp/PageDown`, `Alt+Left/Right`, browser back/forward keys) run.
//! 4. Then XT keybinds via `app_core::hotkeys::resolve_action`.
//!
//! Typing guard: while a text input has focus no tab shortcut fires at all, and XT keybinds
//! follow XT's own rule (`fires_while_typing`: only `Esc` and modifier chords such as
//! `Ctrl+Enter`; never bare letters, `Alt+digit` or `Alt+arrow`).

use std::collections::{BTreeMap, HashMap};

use app_core::hotkeys::{
    DispatchState, HotkeyContext, ParsedKey, effective_bindings, format_key, resolve_action,
};
use app_core::tabs::Route;

/// Modifier state of a key press (GPUI `Modifiers` without the platform types).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Windows key / Cmd.
    pub meta: bool,
}

/// What a key press asks the shell to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    NewTab,
    CloseTab,
    ReopenClosedTab,
    /// `Ctrl+Tab` (+1) / `Ctrl+Shift+Tab` (-1).
    CycleTab(isize),
    /// `Ctrl+Shift+PageDown` (+1) / `Ctrl+Shift+PageUp` (-1).
    MoveTab(isize),
    /// `Ctrl+1..8`, `Ctrl+9` = last tab.
    ActivateNth(usize),
    /// Back (-1) / forward (+1) in the active tab's history.
    History(isize),
    /// `Home` (top) / `End` (bottom) of the page, like the `▲` / `▼` buttons.
    Edge(bool),
    /// A 4chan XT keybind action id (`"Toggle board list"`, …).
    Xt(&'static str),
}

/// UI state that decides which shortcuts may fire.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyContext {
    /// A dialog (Boards modal) has the keyboard.
    pub modal_open: bool,
    /// A text input has focus.
    pub typing: bool,
    pub gallery_open: bool,
    pub qr_open: bool,
    /// XT view context of the active tab.
    pub view: Option<HotkeyContext>,
}

/// XT view context of a route (`index` has none in XT, so only global keybinds run there).
pub fn view_context(route: Option<&Route>) -> Option<HotkeyContext> {
    match route? {
        Route::Thread { .. } => Some(HotkeyContext::Thread),
        Route::Catalog { .. } => Some(HotkeyContext::Catalog),
        _ => None,
    }
}

/// Converts a GPUI key name plus modifiers into an XT key string (`"Shift+q"`, `"Ctrl+Enter"`).
///
/// GPUI on Windows reports shifted digits and punctuation as the shifted character with Shift
/// cleared (`Shift+1` arrives as `"!"`); these map back to XT's `Shift+1` spelling (US layout).
pub fn xt_key_string(key: &str, mods: Mods) -> Option<String> {
    let mut shift = mods.shift;
    let base: String = match key {
        "enter" => "Enter".into(),
        "escape" => "Esc".into(),
        "space" => "Space".into(),
        "up" => "Up".into(),
        "down" => "Down".into(),
        "left" => "Left".into(),
        "right" => "Right".into(),
        "," => "Comma".into(),
        "." => "Period".into(),
        "/" => "Slash".into(),
        ";" => "Semicolon".into(),
        "<" | ">" | "?" | ":" => {
            shift = true;
            match key {
                "<" => "Comma",
                ">" => "Period",
                "?" => "Slash",
                _ => "Semicolon",
            }
            .into()
        }
        k if k.len() == 1 => {
            let c = k.chars().next()?;
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase().to_string()
            } else {
                let idx = ")!@#$%^&*(".find(c)?;
                shift = true;
                idx.to_string()
            }
        }
        _ => return None,
    };
    Some(format_key(&ParsedKey {
        shift,
        meta: mods.meta,
        ctrl: mods.ctrl,
        alt: mods.alt,
        key: base,
    }))
}

/// The browser-style tab shortcut for a key press, if any.
pub fn tab_shortcut(key: &str, mods: Mods) -> Option<Command> {
    let ctrl = mods.ctrl || mods.meta;
    if ctrl && !mods.alt {
        return match key {
            "t" if mods.shift => Some(Command::ReopenClosedTab),
            "t" => Some(Command::NewTab),
            "w" | "f4" if !mods.shift => Some(Command::CloseTab),
            "tab" => Some(Command::CycleTab(if mods.shift { -1 } else { 1 })),
            "pagedown" | "pageup" => {
                let delta = if key == "pagedown" { 1 } else { -1 };
                Some(if mods.shift {
                    Command::MoveTab(delta)
                } else {
                    Command::CycleTab(delta)
                })
            }
            d if !mods.shift && d.len() == 1 && matches!(d.as_bytes()[0], b'1'..=b'9') => {
                Some(Command::ActivateNth(usize::from(d.as_bytes()[0] - b'0')))
            }
            _ => None,
        };
    }
    if mods.alt && !ctrl && !mods.shift {
        return match key {
            "left" => Some(Command::History(-1)),
            "right" => Some(Command::History(1)),
            _ => None,
        };
    }
    if !ctrl && !mods.alt {
        return match key {
            "back" => Some(Command::History(-1)),
            "forward" => Some(Command::History(1)),
            "home" if !mods.shift => Some(Command::Edge(true)),
            "end" if !mods.shift => Some(Command::Edge(false)),
            _ => None,
        };
    }
    None
}

/// Resolves key presses to [`Command`]s with the user's keybind overrides.
#[derive(Debug, Clone)]
pub struct ShortcutDispatcher {
    bindings: HashMap<&'static str, String>,
}

impl ShortcutDispatcher {
    /// `overrides` is `AppSettings::hotkeys`.
    pub fn new(overrides: &BTreeMap<String, String>) -> Self {
        Self {
            bindings: effective_bindings(overrides),
        }
    }

    /// Whether `key` is bound to any XT keybind (those win over tab shortcuts).
    pub fn is_xt_key(&self, key: &str) -> bool {
        !key.is_empty() && self.bindings.values().any(|k| k == key)
    }

    /// The command for a key press, or `None` when nothing should happen.
    pub fn dispatch(&self, key: &str, mods: Mods, ctx: KeyContext) -> Option<Command> {
        if ctx.modal_open {
            return None;
        }
        let xt = xt_key_string(key, mods);
        let xt_owned = xt.as_deref().is_some_and(|k| self.is_xt_key(k));
        if !xt_owned
            && !ctx.typing
            && let Some(cmd) = tab_shortcut(key, mods)
        {
            return Some(cmd);
        }
        let xt = xt?;
        let state = DispatchState {
            gallery_open: ctx.gallery_open,
            view: ctx.view,
            qr_open: ctx.qr_open,
            typing: ctx.typing,
        };
        resolve_action(&xt, &self.bindings, state).map(|a| Command::Xt(a.id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL: Mods = Mods {
        ctrl: true,
        alt: false,
        shift: false,
        meta: false,
    };
    const CTRL_SHIFT: Mods = Mods {
        ctrl: true,
        alt: false,
        shift: true,
        meta: false,
    };
    const ALT: Mods = Mods {
        ctrl: false,
        alt: true,
        shift: false,
        meta: false,
    };
    const SHIFT: Mods = Mods {
        ctrl: false,
        alt: false,
        shift: true,
        meta: false,
    };
    const NONE: Mods = Mods {
        ctrl: false,
        alt: false,
        shift: false,
        meta: false,
    };

    fn catalog() -> KeyContext {
        KeyContext {
            view: Some(HotkeyContext::Catalog),
            ..KeyContext::default()
        }
    }

    #[test]
    fn gpui_keys_to_xt_strings() {
        assert_eq!(xt_key_string("q", SHIFT).as_deref(), Some("Shift+q"));
        assert_eq!(xt_key_string("enter", CTRL).as_deref(), Some("Ctrl+Enter"));
        assert_eq!(xt_key_string("escape", NONE).as_deref(), Some("Esc"));
        assert_eq!(xt_key_string("!", NONE).as_deref(), Some("Shift+1"));
        assert_eq!(xt_key_string(")", NONE).as_deref(), Some("Shift+0"));
        assert_eq!(xt_key_string("?", NONE).as_deref(), Some("Shift+Slash"));
        assert_eq!(xt_key_string(",", ALT).as_deref(), Some("Alt+Comma"));
        assert_eq!(
            xt_key_string("s", Mods { alt: true, ..CTRL }).as_deref(),
            Some("Ctrl+Alt+s")
        );
        assert_eq!(xt_key_string("down", CTRL).as_deref(), Some("Ctrl+Down"));
        assert_eq!(xt_key_string("f5", NONE), None);
        assert_eq!(xt_key_string("tab", CTRL), None);
    }

    #[test]
    fn tab_shortcuts() {
        let d = ShortcutDispatcher::new(&BTreeMap::new());
        let ctx = catalog();
        assert_eq!(d.dispatch("t", CTRL, ctx), Some(Command::NewTab));
        assert_eq!(
            d.dispatch("t", CTRL_SHIFT, ctx),
            Some(Command::ReopenClosedTab)
        );
        assert_eq!(d.dispatch("w", CTRL, ctx), Some(Command::CloseTab));
        assert_eq!(d.dispatch("f4", CTRL, ctx), Some(Command::CloseTab));
        assert_eq!(d.dispatch("tab", CTRL, ctx), Some(Command::CycleTab(1)));
        assert_eq!(
            d.dispatch("tab", CTRL_SHIFT, ctx),
            Some(Command::CycleTab(-1))
        );
        assert_eq!(
            d.dispatch("pagedown", CTRL, ctx),
            Some(Command::CycleTab(1))
        );
        assert_eq!(
            d.dispatch("pageup", CTRL_SHIFT, ctx),
            Some(Command::MoveTab(-1))
        );
        assert_eq!(d.dispatch("1", CTRL, ctx), Some(Command::ActivateNth(1)));
        assert_eq!(d.dispatch("9", CTRL, ctx), Some(Command::ActivateNth(9)));
        assert_eq!(d.dispatch("left", ALT, ctx), Some(Command::History(-1)));
        assert_eq!(d.dispatch("right", ALT, ctx), Some(Command::History(1)));
        assert_eq!(d.dispatch("back", NONE, ctx), Some(Command::History(-1)));
        assert_eq!(d.dispatch("home", NONE, ctx), Some(Command::Edge(true)));
        assert_eq!(d.dispatch("end", NONE, ctx), Some(Command::Edge(false)));
        // Ctrl+0 is XT's "Mark thread read" (thread only): no tab shortcut, nothing in a catalog.
        assert_eq!(d.dispatch("0", CTRL, ctx), None);
        let thread = KeyContext {
            view: Some(HotkeyContext::Thread),
            ..ctx
        };
        assert_eq!(
            d.dispatch("0", CTRL, thread),
            Some(Command::Xt("Mark thread read"))
        );
    }

    #[test]
    fn xt_keybinds_dispatch_by_context() {
        let d = ShortcutDispatcher::new(&BTreeMap::new());
        assert_eq!(
            d.dispatch("b", CTRL, catalog()),
            Some(Command::Xt("Toggle board list"))
        );
        assert_eq!(
            d.dispatch("c", SHIFT, catalog()),
            Some(Command::Xt("Open catalog"))
        );
        assert_eq!(
            d.dispatch("!", NONE, catalog()),
            Some(Command::Xt("Open front page"))
        );
        assert_eq!(
            d.dispatch("o", NONE, catalog()),
            Some(Command::Xt("Open thread"))
        );
        // Thread-only keybinds do nothing in a catalog; global ones run everywhere.
        assert_eq!(d.dispatch("j", NONE, catalog()), None);
        let index = KeyContext::default();
        assert_eq!(d.dispatch("o", NONE, index), None);
        assert_eq!(
            d.dispatch("t", NONE, index),
            Some(Command::Xt("Toggle thread watcher"))
        );
        assert_eq!(
            d.dispatch("escape", NONE, index),
            Some(Command::Xt("Close"))
        );
    }

    #[test]
    fn xt_binding_wins_over_tab_shortcut() {
        let mut overrides = BTreeMap::new();
        overrides.insert("Open settings".to_owned(), "Ctrl+t".to_owned());
        let d = ShortcutDispatcher::new(&overrides);
        assert_eq!(
            d.dispatch("t", CTRL, catalog()),
            Some(Command::Xt("Open settings"))
        );
        // Rebinding away from Ctrl+b frees it.
        let mut overrides = BTreeMap::new();
        overrides.insert("Toggle board list".to_owned(), String::new());
        let d = ShortcutDispatcher::new(&overrides);
        assert_eq!(d.dispatch("b", CTRL, catalog()), None);
    }

    #[test]
    fn typing_and_modal_guards() {
        let d = ShortcutDispatcher::new(&BTreeMap::new());
        let typing = KeyContext {
            typing: true,
            ..catalog()
        };
        // No tab shortcut while typing.
        assert_eq!(d.dispatch("t", CTRL, typing), None);
        assert_eq!(d.dispatch("w", CTRL, typing), None);
        assert_eq!(d.dispatch("left", ALT, typing), None);
        assert_eq!(d.dispatch("1", CTRL, typing), None);
        // Bare-letter XT keys never fire while typing; Esc and modifier chords may.
        assert_eq!(d.dispatch("t", NONE, typing), None);
        assert_eq!(d.dispatch("q", SHIFT, typing), None);
        assert_eq!(
            d.dispatch("escape", NONE, typing),
            Some(Command::Xt("Close"))
        );
        assert_eq!(
            d.dispatch("b", CTRL, typing),
            Some(Command::Xt("Toggle board list"))
        );
        // A dialog with the keyboard blocks everything.
        let modal = KeyContext {
            modal_open: true,
            ..catalog()
        };
        assert_eq!(d.dispatch("t", CTRL, modal), None);
        assert_eq!(d.dispatch("escape", NONE, modal), None);
    }

    #[test]
    fn view_contexts() {
        let thread = Route::Thread {
            board: "g".into(),
            thread_no: 1,
        };
        assert_eq!(view_context(Some(&thread)), Some(HotkeyContext::Thread));
        assert_eq!(
            view_context(Some(&Route::Index {
                board: "g".into(),
                page: 1
            })),
            None
        );
    }
}
