//! Tab strip state: [`TabSession`] wraps `app_core::tabs::TabModel` with the per-tab runtime
//! flags the strip shows, the Tauri app's open/close rules (`main.ts`) and session persistence
//! through the shared `saved_tabs` / `saved_tab_active` / `restore_tabs` settings.

use std::collections::HashMap;

use app_core::comment_ast::decode_entities;
use app_core::tabs::{
    OpenOptions, Route, SavedTabs, TabModel, route_label, same_route, unread_prefix,
};
use storage::{AppSettings, WatchedThread};

use crate::boardnav::route_board;
use crate::watcher_model::{ThreadKey, YouInfo};

/// Per-tab state owned by the tab's view (filled in by the board/thread views of later steps).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TabRuntime {
    /// Thread subject or teaser for the label until the thread loads.
    pub subject: Option<String>,
    pub loading: bool,
    pub unread: usize,
    pub quoting_you: usize,
    pub dead: bool,
    /// A thread view counts this tab's unread posts (Step 4.4), so its numbers win over the
    /// watcher's.
    pub tracked: bool,
}

/// What the strip draws for one tab (`TabInfo` in `src/tabs.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TabInfo {
    pub id: u64,
    /// Shown text, e.g. `/g/ - Thread subject`.
    pub label: String,
    /// `(3) ` / `(!) (3) ` unread prefix.
    pub prefix: String,
    pub tooltip: String,
    pub active: bool,
    pub loading: bool,
    pub quoting_you: bool,
    pub dead: bool,
}

/// The settings the strip's labels depend on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TabLabelSettings {
    pub unread_count: bool,
    pub hide_unread_count_at_zero: bool,
    pub quoted_title: bool,
}

impl TabLabelSettings {
    pub fn from_settings(s: &AppSettings) -> Self {
        Self {
            unread_count: s.unread_count,
            hide_unread_count_at_zero: s.hide_unread_count_at_zero,
            quoted_title: s.quoted_title,
        }
    }
}

impl Default for TabLabelSettings {
    fn default() -> Self {
        Self::from_settings(&AppSettings::default())
    }
}

fn truncate_chars(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

/// Tabs with their history, runtime flags and persistence bookkeeping.
#[derive(Debug, Clone, Default)]
pub struct TabSession {
    pub model: TabModel,
    runtimes: HashMap<u64, TabRuntime>,
    /// The tab list as last written to (or read from) the settings.
    saved: Option<SavedTabs>,
}

impl TabSession {
    /// Startup (`initTabs`): the saved tabs when "Restore tabs on startup" is on, else the
    /// first favorite board's catalog (or `/g/`).
    pub fn from_settings(s: &AppSettings) -> Self {
        let saved = SavedTabs {
            routes: s.saved_tabs.clone(),
            active: s.saved_tab_active as usize,
        };
        let mut model = TabModel::new();
        let restored = s.restore_tabs && !saved.routes.is_empty() && model.restore(&saved);
        if !restored {
            let board = s
                .favorite_boards
                .first()
                .cloned()
                .unwrap_or_else(|| "g".to_owned());
            model.open(Route::Catalog { board }, OpenOptions::default());
        }
        Self {
            model,
            runtimes: HashMap::new(),
            saved: Some(saved),
        }
    }

    pub fn active_route(&self) -> Option<&Route> {
        self.model.active().map(|t| t.current_route())
    }

    /// Board of the active tab (`/g/` before any tab exists).
    pub fn current_board(&self) -> String {
        self.active_route()
            .map(|r| route_board(r).to_owned())
            .unwrap_or_else(|| "g".to_owned())
    }

    pub fn runtime(&self, id: u64) -> Option<&TabRuntime> {
        self.runtimes.get(&id)
    }

    pub fn runtime_mut(&mut self, id: u64) -> &mut TabRuntime {
        self.runtimes.entry(id).or_default()
    }

    /// `Ctrl+T` / `+`: the catalog of the board on screen, at the end of the strip.
    pub fn new_tab(&mut self) -> u64 {
        let board = self.current_board();
        self.model.open(
            Route::Catalog { board },
            OpenOptions {
                background: false,
                at_end: true,
            },
        )
    }

    /// Opens `route` in a new tab beside the active one (Ctrl/middle click).
    pub fn open_in_tab(&mut self, route: Route, background: bool, hint: Option<String>) -> u64 {
        let id = self.model.open(
            route,
            OpenOptions {
                background,
                at_end: false,
            },
        );
        if hint.is_some() {
            self.runtime_mut(id).subject = hint;
        }
        id
    }

    /// Closes a tab; closing the last one leaves that board's catalog in a fresh tab.
    pub fn close(&mut self, id: u64) {
        let Some(tab) = self.model.get(id) else {
            return;
        };
        let board = route_board(tab.current_route()).to_owned();
        self.runtimes.remove(&id);
        if self.model.close(id).is_none() {
            self.model
                .open(Route::Catalog { board }, OpenOptions::default());
        }
    }

    pub fn close_active(&mut self) {
        self.close(self.model.active_id());
    }

    /// Navigates the active tab (board links, view switch). Returns whether it changed.
    pub fn navigate(&mut self, route: Route) -> bool {
        // Keep the scroll position the shell saved on the entry being left.
        let scroll_y = self.model.active().map_or(0.0, |t| t.current_scroll_y());
        let changed = self.model.navigate(route, scroll_y);
        if changed {
            let id = self.model.active_id();
            if let Some(rt) = self.runtimes.get_mut(&id) {
                *rt = TabRuntime::default();
            }
        }
        changed
    }

    /// Moves the active tab `delta` slots (`Ctrl+Shift+PageUp/PageDown`).
    pub fn move_active(&mut self, delta: isize) -> bool {
        let id = self.model.active_id();
        match self.model.active_index() {
            Some(idx) => self.model.move_tab(id, idx as isize + delta),
            None => false,
        }
    }

    /// The strip's tabs, with watcher data for background thread tabs (`tabInfos`).
    pub fn tab_infos(&self, watched: &[WatchedThread], s: TabLabelSettings) -> Vec<TabInfo> {
        self.tab_infos_with_you(watched, &HashMap::new(), s)
    }

    /// Like [`Self::tab_infos`], also applying watcher `(You)` counts for untracked tabs.
    pub fn tab_infos_with_you(
        &self,
        watched: &[WatchedThread],
        you_info: &HashMap<ThreadKey, YouInfo>,
        s: TabLabelSettings,
    ) -> Vec<TabInfo> {
        let active_id = self.model.active_id();
        self.model
            .tabs()
            .iter()
            .map(|t| {
                let route = t.current_route();
                let rt = self.runtimes.get(&t.id).cloned().unwrap_or_default();
                let active = t.id == active_id;
                let mut subject = rt.subject.clone().filter(|s| !s.is_empty());
                let mut unread = rt.unread;
                let mut you = rt.quoting_you;
                let mut dead = rt.dead;
                if let Route::Thread { board, thread_no } = route
                    && let Some(w) = watched
                        .iter()
                        .find(|w| &w.board == board && w.thread_no == *thread_no)
                {
                    if !active && !rt.tracked {
                        unread = w.unread_count as usize;
                        if let Some(info) = you_info.get(&(board.clone(), *thread_no)) {
                            you = info.you_unread as usize;
                        }
                        dead = dead || w.dead || w.archived;
                    }
                    if subject.is_none() {
                        let sub = decode_entities(&w.subject);
                        let sub = sub.trim();
                        let teaser = w.teaser.trim();
                        subject = [sub, teaser]
                            .into_iter()
                            .find(|s| !s.is_empty())
                            .map(str::to_owned);
                    }
                }
                let label = route_label(route, subject.map(|s| truncate_chars(&s, 80)).as_deref());
                let is_thread = matches!(route, Route::Thread { .. });
                let prefix =
                    if is_thread && s.unread_count && !(s.hide_unread_count_at_zero && unread == 0)
                    {
                        unread_prefix(unread, if s.quoted_title { you } else { 0 })
                    } else {
                        String::new()
                    };
                if !s.quoted_title {
                    you = 0;
                }
                TabInfo {
                    id: t.id,
                    tooltip: format!("{prefix}{label}"),
                    label,
                    prefix,
                    active,
                    loading: rt.loading,
                    quoting_you: you > 0,
                    dead,
                }
            })
            .collect()
    }

    /// The tab list to write to the settings, or `None` when it matches what was saved.
    pub fn pending_save(&self) -> Option<SavedTabs> {
        if self.model.tabs().is_empty() {
            return None;
        }
        let now = self.model.serialize();
        (self.saved.as_ref() != Some(&now)).then_some(now)
    }

    /// Records that `saved` was written.
    pub fn mark_saved(&mut self, saved: SavedTabs) {
        self.saved = Some(saved);
    }

    /// Whether the active tab already shows `route`.
    pub fn is_on(&self, route: &Route) -> bool {
        same_route(self.active_route(), Some(route))
    }
}

/// Applies a saved tab list to settings (the same two fields the Tauri app writes).
pub fn apply_saved_tabs(settings: &mut AppSettings, saved: &SavedTabs) {
    settings.saved_tabs = saved.routes.clone();
    settings.saved_tab_active = saved.active as u32;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cat(b: &str) -> Route {
        Route::Catalog { board: b.into() }
    }

    fn thr(b: &str, n: u64) -> Route {
        Route::Thread {
            board: b.into(),
            thread_no: n,
        }
    }

    fn settings_with_tabs(routes: &[&str], active: u32) -> AppSettings {
        AppSettings {
            saved_tabs: routes.iter().map(|s| (*s).to_owned()).collect(),
            saved_tab_active: active,
            favorite_boards: vec!["a".into(), "g".into()],
            ..AppSettings::default()
        }
    }

    fn watched(board: &str, no: u64, unread: u32, dead: bool) -> WatchedThread {
        WatchedThread {
            board: board.into(),
            thread_no: no,
            subject: "Rust &amp; GPUs".into(),
            teaser: "teaser".into(),
            thumb_tim: None,
            total_replies: 10,
            unread_count: unread,
            last_seen_no: 0,
            dead,
            archived: false,
            updated_at: 0,
        }
    }

    #[test]
    fn restores_saved_tabs_or_opens_first_favorite() {
        let s = settings_with_tabs(&["#/g/", "#/g/thread/123", "bogus", "#/v/index/2"], 1);
        let session = TabSession::from_settings(&s);
        assert_eq!(session.model.tabs().len(), 3);
        assert_eq!(session.active_route(), Some(&thr("g", 123)));
        assert_eq!(session.pending_save().map(|s| s.routes.len()), Some(3));

        let mut off = s.clone();
        off.restore_tabs = false;
        let fresh = TabSession::from_settings(&off);
        assert_eq!(fresh.model.tabs().len(), 1);
        assert_eq!(fresh.active_route(), Some(&cat("a")));

        let empty = TabSession::from_settings(&AppSettings {
            favorite_boards: vec![],
            ..AppSettings::default()
        });
        assert_eq!(empty.active_route(), Some(&cat("g")));
    }

    #[test]
    fn unchanged_restore_needs_no_save_and_changes_do() {
        let s = settings_with_tabs(&["#/g/", "#/a/"], 0);
        let mut session = TabSession::from_settings(&s);
        assert_eq!(session.pending_save(), None);
        session.new_tab();
        let pending = session.pending_save().expect("new tab must be saved");
        assert_eq!(pending.routes, vec!["#/g/", "#/a/", "#/g/"]);
        assert_eq!(pending.active, 2);
        let mut written = s.clone();
        apply_saved_tabs(&mut written, &pending);
        session.mark_saved(pending);
        assert_eq!(session.pending_save(), None);
        assert_eq!(written.saved_tabs.len(), 3);
        assert_eq!(written.saved_tab_active, 2);
    }

    #[test]
    fn closing_last_tab_reopens_its_board_and_reopen_closed_restores() {
        let mut session = TabSession::from_settings(&settings_with_tabs(&["#/v/thread/9"], 0));
        session.close_active();
        assert_eq!(session.model.tabs().len(), 1);
        assert_eq!(session.active_route(), Some(&cat("v")));
        assert!(session.model.reopen_closed().is_some());
        assert_eq!(session.active_route(), Some(&thr("v", 9)));
        assert_eq!(session.model.tabs().len(), 2);
    }

    #[test]
    fn tab_infos_prefixes_dead_and_watcher_subjects() {
        let s = settings_with_tabs(&["#/g/", "#/g/thread/1", "#/g/thread/2"], 0);
        let mut session = TabSession::from_settings(&s);
        let w = vec![watched("g", 1, 3, false), watched("g", 2, 0, true)];
        let labels = TabLabelSettings::default();
        let infos = session.tab_infos(&w, labels);
        assert_eq!(infos[0].label, "/g/ - Catalog");
        assert!(infos[0].active);
        assert_eq!(infos[0].prefix, "");
        assert_eq!(infos[1].label, "/g/ - Rust & GPUs");
        assert_eq!(infos[1].prefix, "(3) ");
        assert_eq!(infos[1].tooltip, "(3) /g/ - Rust & GPUs");
        assert!(!infos[1].dead);
        assert!(infos[2].dead);
        assert_eq!(infos[2].prefix, "");

        // The active tab uses its own runtime counts, not the watcher's.
        let id1 = session.model.tabs()[1].id;
        session.model.activate(id1);
        let rt = session.runtime_mut(id1);
        rt.unread = 5;
        rt.quoting_you = 1;
        rt.loading = true;
        let infos = session.tab_infos(&w, labels);
        assert_eq!(infos[1].prefix, "(!) (5) ");
        assert!(infos[1].quoting_you && infos[1].loading);

        let quiet = TabLabelSettings {
            quoted_title: false,
            ..labels
        };
        let infos = session.tab_infos(&w, quiet);
        assert_eq!(infos[1].prefix, "(5) ");
        assert!(!infos[1].quoting_you);

        let hide_zero = TabLabelSettings {
            hide_unread_count_at_zero: true,
            ..labels
        };
        session.runtime_mut(id1).unread = 0;
        session.runtime_mut(id1).quoting_you = 0;
        assert_eq!(session.tab_infos(&w, hide_zero)[1].prefix, "");
        let off = TabLabelSettings {
            unread_count: false,
            ..labels
        };
        assert_eq!(session.tab_infos(&w, off)[2].prefix, "");
    }

    #[test]
    fn navigate_move_and_history() {
        let mut session = TabSession::from_settings(&settings_with_tabs(&["#/g/", "#/a/"], 0));
        assert!(session.navigate(Route::Archive { board: "g".into() }));
        assert!(!session.navigate(Route::Archive { board: "g".into() }));
        assert!(session.model.can_go(-1, None));
        assert!(session.move_active(1));
        assert_eq!(session.model.active_index(), Some(1));
        assert!(!session.move_active(1));
        let hint = session.open_in_tab(thr("a", 5), true, Some("Hint".into()));
        assert_eq!(
            session.runtime(hint).unwrap().subject.as_deref(),
            Some("Hint")
        );
        assert_eq!(session.model.active_index(), Some(1), "background open");
        assert!(session.is_on(&Route::Archive { board: "g".into() }));
        assert_eq!(session.current_board(), "g");
    }
    #[test]
    fn back_and_forward_keep_each_page_scroll_position() {
        use crate::scroll_restore::{decode_offset, encode_offset};
        use gpui::{ListOffset, px};
        let at = |ix: usize, off: f32| ListOffset {
            item_ix: ix,
            offset_in_item: px(off),
        };
        let mut session = TabSession::from_settings(&settings_with_tabs(&["#/g/"], 0));
        let id = session.model.active_id();
        // Board catalog scrolled to row 12, then a thread, scrolled to post row 40.
        session.model.set_scroll(id, encode_offset(at(12, 30.0)));
        assert!(session.navigate(thr("g", 100)));
        assert_eq!(session.model.active().unwrap().current_scroll_y(), 0.0);
        session.model.set_scroll(id, encode_offset(at(40, 0.0)));
        // A quote link into another thread.
        assert!(session.navigate(thr("g", 200)));
        // Back to the first thread lands where it was left, then back to the catalog row.
        let saved = session.model.active().unwrap().current_scroll_y();
        let entry = session.model.go(-1, saved).unwrap();
        assert_eq!(entry.route, thr("g", 100));
        assert_eq!(decode_offset(entry.scroll_y).item_ix, 40);
        let entry = session.model.go(-1, entry.scroll_y).unwrap();
        assert_eq!(entry.route, Route::Catalog { board: "g".into() });
        let back = decode_offset(entry.scroll_y);
        assert_eq!((back.item_ix, back.offset_in_item), (12, px(30.0)));
        assert!(!session.model.can_go(-1, None));
        // Forward again, twice.
        assert_eq!(
            session.model.go(1, entry.scroll_y).unwrap().route,
            thr("g", 100)
        );
        assert_eq!(session.model.go(1, 0.0).unwrap().route, thr("g", 200));
        assert!(!session.model.can_go(1, None));
    }

    #[test]
    fn switching_boards_is_a_history_step() {
        let mut session = TabSession::from_settings(&settings_with_tabs(&["#/g/"], 0));
        assert!(session.navigate(Route::Catalog { board: "a".into() }));
        assert_eq!(session.current_board(), "a");
        assert_eq!(
            session.model.go(-1, 0.0).unwrap().route,
            Route::Catalog { board: "g".into() }
        );
    }
}
