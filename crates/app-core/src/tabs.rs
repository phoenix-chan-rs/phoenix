//! Browser-style tab model: per-tab back/forward history with scroll positions,
//! opener-grouped tab insertion, closed-tab undo stack, LRU eviction, and session persistence.

use serde::{Deserialize, Serialize};

const MAX_CLOSED: usize = 25;
const MAX_HISTORY: usize = 50;

/// What a tab displays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Route {
    Catalog {
        board: String,
    },
    Thread {
        board: String,
        thread_no: u64,
    },
    Index {
        board: String,
        page: u32,
    },
    Archive {
        board: String,
    },
    ArchiveSearch {
        board: String,
        field: String,
        value: String,
        page: u32,
    },
}

/// Converts a [`Route`] into its canonical hash string (e.g. `#/g/thread/123`).
pub fn route_to_hash(route: &Route) -> String {
    match route {
        Route::Catalog { board } => format!("#/{board}/"),
        Route::Thread { board, thread_no } => format!("#/{board}/thread/{thread_no}"),
        Route::Index { board, page } => format!("#/{board}/index/{page}"),
        Route::Archive { board } => format!("#/{board}/archive"),
        Route::ArchiveSearch {
            board,
            field,
            value,
            page,
        } => {
            let encoded =
                url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>();
            let p = (*page).max(1);
            format!("#/{board}/archive/search/{field}/{p}/{encoded}")
        }
    }
}

fn is_valid_board_slug(board: &str) -> bool {
    !board.is_empty()
        && board
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

fn is_valid_field_slug(field: &str) -> bool {
    !field.is_empty()
        && field
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Parses a hash string into a [`Route`], returning `None` if malformed.
pub fn parse_route_hash(hash: &str) -> Option<Route> {
    let rest = hash.strip_prefix("#/")?;
    let trimmed = rest.strip_suffix('/').unwrap_or(rest);
    let parts: Vec<&str> = trimmed.split('/').collect();
    let board = *parts.first()?;
    if !is_valid_board_slug(board) {
        return None;
    }

    match parts.as_slice() {
        [_board] => Some(Route::Catalog {
            board: board.to_owned(),
        }),
        [_board, "archive"] if !rest.ends_with('/') => Some(Route::Archive {
            board: board.to_owned(),
        }),
        [_board, "thread", num] if !rest.ends_with('/') => {
            if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let thread_no = num.parse::<u64>().ok()?;
            Some(Route::Thread {
                board: board.to_owned(),
                thread_no,
            })
        }
        [_board, "index", num] if !rest.ends_with('/') => {
            if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let page = num.parse::<u32>().ok()?.max(1);
            Some(Route::Index {
                board: board.to_owned(),
                page,
            })
        }
        [_board, "archive", "search", field, page_str, ..] if parts.len() >= 6 => {
            if !is_valid_field_slug(field)
                || page_str.is_empty()
                || !page_str.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            let page = page_str.parse::<u32>().ok()?.max(1);
            let raw_val = rest.splitn(6, '/').nth(5).unwrap_or_default();
            let value: String = url::form_urlencoded::parse(format!("v={raw_val}").as_bytes())
                .next()
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default();
            Some(Route::ArchiveSearch {
                board: board.to_owned(),
                field: (*field).to_owned(),
                value,
                page,
            })
        }
        _ => None,
    }
}

/// Returns `true` if both routes resolve to the same canonical hash.
pub fn same_route(a: Option<&Route>, b: Option<&Route>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => route_to_hash(a) == route_to_hash(b),
        _ => false,
    }
}

/// Short label of a tab (e.g. `"/g/ - Desktop thread"` or `"/g/ - Catalog"`).
pub fn route_label(route: &Route, subject: Option<&str>) -> String {
    match route {
        Route::Thread { board, thread_no } => match subject.filter(|s| !s.is_empty()) {
            Some(sub) => format!("/{board}/ - {sub}"),
            None => format!("/{board}/ #{thread_no}"),
        },
        Route::Index { board, page } => {
            if *page > 1 {
                format!("/{board}/ - Page {page}")
            } else {
                format!("/{board}/")
            }
        }
        Route::Archive { board } => format!("/{board}/ - Archive"),
        Route::ArchiveSearch {
            board,
            field,
            value,
            ..
        } => {
            if value.is_empty() {
                format!("/{board}/ - Search")
            } else {
                format!("/{board}/ - {field}: {value}")
            }
        }
        Route::Catalog { board } => format!("/{board}/ - Catalog"),
    }
}

/// XT's title prefix for a tab: `"(3) "` or, when posts quote you, `"(!) (3) "`.
pub fn unread_prefix(unread: usize, quoting_you: usize) -> String {
    if unread == 0 && quoting_you == 0 {
        return String::new();
    }
    let n = format!("({unread}) ");
    if quoting_you > 0 {
        format!("(!) {n}")
    } else {
        n
    }
}

/// A single entry in a tab's back/forward history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub route: Route,
    pub scroll_y: f64,
}

/// One open browser-style tab.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    pub id: u64,
    pub entries: Vec<HistoryEntry>,
    pub index: usize,
    pub opener_id: Option<u64>,
}

impl Tab {
    /// Current route shown in this tab.
    pub fn current_route(&self) -> &Route {
        &self.entries[self.index].route
    }

    /// Current scroll offset stored for this tab's active history entry.
    pub fn current_scroll_y(&self) -> f64 {
        self.entries[self.index].scroll_y
    }
}

/// Serializable snapshot of open tabs for session restore.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedTabs {
    pub routes: Vec<String>,
    pub active: usize,
}

#[derive(Debug, Clone)]
struct ClosedTab {
    entries: Vec<HistoryEntry>,
    index: usize,
    position: usize,
}

/// Options controlling where and how a new tab opens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpenOptions {
    /// Leave the current tab active (Ctrl+click / middle-click).
    pub background: bool,
    /// Append at the end (`Ctrl+T`, `+` button) instead of beside the active tab.
    pub at_end: bool,
}

/// Pure, UI-agnostic browser tab strip & history model.
#[derive(Debug, Clone, Default)]
pub struct TabModel {
    tabs: Vec<Tab>,
    active_tab_id: u64,
    next_id: u64,
    closed_stack: Vec<ClosedTab>,
    lru: Vec<u64>,
}

impl TabModel {
    /// Creates an empty [`TabModel`].
    pub fn new() -> Self {
        Self {
            tabs: Vec::new(),
            active_tab_id: 0,
            next_id: 1,
            closed_stack: Vec::new(),
            lru: Vec::new(),
        }
    }

    /// Creates a [`TabModel`] with one initial tab opened.
    pub fn with_initial(initial: Route) -> Self {
        let mut model = Self::new();
        model.open(initial, OpenOptions::default());
        model
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn active_id(&self) -> u64 {
        self.active_tab_id
    }

    pub fn active(&self) -> Option<&Tab> {
        self.get(self.active_tab_id)
    }

    pub fn active_index(&self) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == self.active_tab_id)
    }

    pub fn closed_count(&self) -> usize {
        self.closed_stack.len()
    }

    pub fn get(&self, id: u64) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    fn get_mut(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    /// Tab ids ordered from most to least recently active.
    pub fn recent(&self) -> Vec<u64> {
        self.lru.clone()
    }

    /// Rendered tabs past `cap` in order of last use (the active tab is never evicted).
    pub fn over_cap(&self, cap: usize) -> Vec<u64> {
        let keep_inactive = cap.saturating_sub(1);
        self.lru
            .iter()
            .copied()
            .filter(|&id| id != self.active_tab_id)
            .skip(keep_inactive)
            .collect()
    }

    /// Opens a new tab for `route`, returning its newly assigned tab ID.
    pub fn open(&mut self, route: Route, opts: OpenOptions) -> u64 {
        if self.next_id == 0 {
            self.next_id = 1;
        }
        let opener_pos_and_id = self.active_index().map(|idx| (idx, self.tabs[idx].id));
        let id = self.next_id;
        self.next_id += 1;

        let tab = Tab {
            id,
            entries: vec![HistoryEntry {
                route,
                scroll_y: 0.0,
            }],
            index: 0,
            opener_id: if opts.at_end {
                None
            } else {
                opener_pos_and_id.map(|(_, oid)| oid)
            },
        };

        let mut pos = self.tabs.len();
        if !opts.at_end
            && let Some((opener_idx, opener_id)) = opener_pos_and_id
        {
            pos = opener_idx + 1;
            while pos < self.tabs.len() && self.tabs[pos].opener_id == Some(opener_id) {
                pos += 1;
            }
        }

        self.tabs.insert(pos, tab);
        if !opts.background || self.tabs.len() == 1 {
            self.activate(id);
        } else {
            let insert_at = 1.min(self.lru.len());
            self.lru.insert(insert_at, id);
        }
        id
    }

    /// Activates tab `id`. Returns `false` if no such tab exists.
    pub fn activate(&mut self, id: u64) -> bool {
        if self.get(id).is_none() {
            return false;
        }
        if id != self.active_tab_id {
            let prev = self.active_tab_id;
            for t in &mut self.tabs {
                if t.opener_id == Some(prev) {
                    t.opener_id = None;
                }
            }
        }
        self.active_tab_id = id;
        self.lru.retain(|&x| x != id);
        self.lru.insert(0, id);
        true
    }

    /// Closes tab `id`. When it was active, activates the right neighbor (else left).
    /// Returns the new active tab ID, or `None` if the last tab was closed.
    pub fn close(&mut self, id: u64) -> Option<u64> {
        let Some(pos) = self.tabs.iter().position(|t| t.id == id) else {
            return (!self.tabs.is_empty()).then_some(self.active_tab_id);
        };
        let tab = self.tabs.remove(pos);
        self.closed_stack.push(ClosedTab {
            entries: tab.entries,
            index: tab.index,
            position: pos,
        });
        if self.closed_stack.len() > MAX_CLOSED {
            self.closed_stack.remove(0);
        }
        self.lru.retain(|&x| x != id);
        for t in &mut self.tabs {
            if t.opener_id == Some(id) {
                t.opener_id = None;
            }
        }
        if self.tabs.is_empty() {
            self.active_tab_id = 0;
            return None;
        }
        if id == self.active_tab_id {
            let next_id = self
                .tabs
                .get(pos)
                .or_else(|| pos.checked_sub(1).and_then(|p| self.tabs.get(p)))
                .map(|t| t.id)
                .unwrap();
            self.activate(next_id);
        }
        Some(self.active_tab_id)
    }

    /// Reopens the most recently closed tab at its former index with its full history.
    pub fn reopen_closed(&mut self) -> Option<u64> {
        let closed = self.closed_stack.pop()?;
        if self.next_id == 0 {
            self.next_id = 1;
        }
        let id = self.next_id;
        self.next_id += 1;
        let tab = Tab {
            id,
            entries: closed.entries,
            index: closed.index,
            opener_id: None,
        };
        let pos = closed.position.min(self.tabs.len());
        self.tabs.insert(pos, tab);
        self.activate(id);
        Some(id)
    }

    /// Moves tab `id` to `to_index` (clamped into bounds).
    pub fn move_tab(&mut self, id: u64, to_index: isize) -> bool {
        let Some(from) = self.tabs.iter().position(|t| t.id == id) else {
            return false;
        };
        let max_idx = (self.tabs.len() - 1) as isize;
        let to = to_index.clamp(0, max_idx) as usize;
        if from == to {
            return false;
        }
        let mut tab = self.tabs.remove(from);
        tab.opener_id = None;
        self.tabs.insert(to, tab);
        true
    }

    /// Activates the tab `delta` slots from the active tab, wrapping around (`Ctrl+Tab`).
    pub fn cycle(&mut self, delta: isize) -> u64 {
        let n = self.tabs.len() as isize;
        if n == 0 {
            return 0;
        }
        let cur = self.active_index().unwrap_or(0) as isize;
        let next_idx = ((cur + delta).rem_euclid(n)) as usize;
        let next_id = self.tabs[next_idx].id;
        self.activate(next_id);
        self.active_tab_id
    }

    /// `Ctrl+1..8` activates the 1-based nth tab; `Ctrl+9` activates the last tab.
    pub fn activate_nth(&mut self, n: usize) -> Option<u64> {
        if self.tabs.is_empty() || n == 0 {
            return None;
        }
        let id = if n >= 9 {
            self.tabs.last().map(|t| t.id)
        } else {
            self.tabs.get(n - 1).map(|t| t.id)
        }?;
        self.activate(id);
        Some(id)
    }

    /// Navigates the active tab to `route`, saving `scroll_y` on the previous entry.
    /// Returns `false` if already on `route`.
    pub fn navigate(&mut self, route: Route, scroll_y: f64) -> bool {
        let active_id = self.active_tab_id;
        let Some(tab) = self.get_mut(active_id) else {
            self.open(route, OpenOptions::default());
            return true;
        };
        if same_route(Some(tab.current_route()), Some(&route)) {
            return false;
        }
        let idx = tab.index;
        tab.entries[idx].scroll_y = scroll_y;
        tab.entries.truncate(idx + 1);
        tab.entries.push(HistoryEntry {
            route,
            scroll_y: 0.0,
        });
        if tab.entries.len() > MAX_HISTORY {
            let excess = tab.entries.len() - MAX_HISTORY;
            tab.entries.drain(..excess);
        }
        tab.index = tab.entries.len() - 1;
        true
    }

    /// Replaces the active tab's current history entry without pushing a new entry.
    pub fn replace(&mut self, route: Route) {
        let active_id = self.active_tab_id;
        let Some(tab) = self.get_mut(active_id) else {
            self.open(route, OpenOptions::default());
            return;
        };
        let idx = tab.index;
        let scroll_y = tab.entries[idx].scroll_y;
        tab.entries[idx] = HistoryEntry { route, scroll_y };
    }

    /// Whether tab `id` (defaults to active tab when `None`) can move `delta` history steps.
    pub fn can_go(&self, delta: isize, id: Option<u64>) -> bool {
        let target = id.unwrap_or(self.active_tab_id);
        let Some(tab) = self.get(target) else {
            return false;
        };
        let next = tab.index as isize + delta;
        next >= 0 && (next as usize) < tab.entries.len()
    }

    /// Moves back (`-1`) or forward (`+1`) in the active tab's history, saving `scroll_y`.
    pub fn go(&mut self, delta: isize, scroll_y: f64) -> Option<HistoryEntry> {
        if !self.can_go(delta, None) {
            return None;
        }
        let active_id = self.active_tab_id;
        let tab = self.get_mut(active_id)?;
        let idx = tab.index;
        tab.entries[idx].scroll_y = scroll_y;
        tab.index = (idx as isize + delta) as usize;
        Some(tab.entries[tab.index].clone())
    }

    pub fn set_scroll(&mut self, id: u64, scroll_y: f64) {
        if let Some(tab) = self.get_mut(id) {
            let idx = tab.index;
            tab.entries[idx].scroll_y = scroll_y;
        }
    }

    pub fn serialize(&self) -> SavedTabs {
        SavedTabs {
            routes: self
                .tabs
                .iter()
                .map(|t| route_to_hash(t.current_route()))
                .collect(),
            active: self.active_index().unwrap_or(0),
        }
    }

    /// Rebuilds tabs from [`SavedTabs`], skipping invalid routes. Returns `false` if none valid.
    pub fn restore(&mut self, saved: &SavedTabs) -> bool {
        let parsed: Vec<Option<Route>> = saved.routes.iter().map(|s| parse_route_hash(s)).collect();
        if !parsed.iter().any(Option::is_some) {
            return false;
        }
        if self.next_id == 0 {
            self.next_id = 1;
        }
        self.tabs.clear();
        self.lru.clear();
        self.active_tab_id = 0;

        let mut active_id = 0u64;
        for (i, route_opt) in parsed.into_iter().enumerate() {
            let Some(route) = route_opt else {
                continue;
            };
            let id = self.next_id;
            self.next_id += 1;
            self.tabs.push(Tab {
                id,
                entries: vec![HistoryEntry {
                    route,
                    scroll_y: 0.0,
                }],
                index: 0,
                opener_id: None,
            });
            self.lru.push(id);
            if i <= saved.active || active_id == 0 {
                active_id = id;
            }
        }
        self.activate(active_id);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cat(board: &str) -> Route {
        Route::Catalog {
            board: board.to_owned(),
        }
    }

    fn thr(board: &str, thread_no: u64) -> Route {
        Route::Thread {
            board: board.to_owned(),
            thread_no,
        }
    }

    fn hashes(m: &TabModel) -> Vec<String> {
        m.tabs()
            .iter()
            .map(|t| route_to_hash(t.current_route()))
            .collect()
    }

    #[test]
    fn routes_hash_round_trip_and_labels() {
        let routes = [
            cat("g"),
            thr("g", 123),
            Route::Index {
                board: "v".into(),
                page: 3,
            },
            Route::Archive { board: "a".into() },
            Route::ArchiveSearch {
                board: "g".into(),
                field: "text".into(),
                value: "rust gpu".into(),
                page: 2,
            },
        ];
        for r in routes {
            assert_eq!(parse_route_hash(&route_to_hash(&r)), Some(r));
        }
        assert_eq!(parse_route_hash("#/g"), Some(cat("g")));
        assert_eq!(parse_route_hash("#p123"), None);
        assert_eq!(route_label(&thr("g", 5), None), "/g/ #5");
        assert_eq!(
            route_label(&thr("g", 5), Some("Desktop thread")),
            "/g/ - Desktop thread"
        );
        assert_eq!(unread_prefix(3, 0), "(3) ");
        assert_eq!(unread_prefix(3, 1), "(!) (3) ");
        assert_eq!(unread_prefix(0, 0), "");
    }

    #[test]
    fn tabs_open_in_background_goes_after_opener_and_siblings() {
        let mut m = TabModel::with_initial(cat("g"));
        let first = m.active_id();
        m.open(
            thr("g", 1),
            OpenOptions {
                background: true,
                at_end: false,
            },
        );
        m.open(
            thr("g", 2),
            OpenOptions {
                background: true,
                at_end: false,
            },
        );
        m.open(
            cat("v"),
            OpenOptions {
                background: true,
                at_end: true,
            },
        );
        assert_eq!(m.active_id(), first);
        assert_eq!(
            hashes(&m),
            vec!["#/g/", "#/g/thread/1", "#/g/thread/2", "#/v/"]
        );
        m.open(
            thr("g", 3),
            OpenOptions {
                background: true,
                at_end: false,
            },
        );
        assert_eq!(
            hashes(&m),
            vec![
                "#/g/",
                "#/g/thread/1",
                "#/g/thread/2",
                "#/g/thread/3",
                "#/v/"
            ]
        );
        let fg = m.open(thr("g", 4), OpenOptions::default());
        assert_eq!(m.active_id(), fg);
    }

    #[test]
    fn tabs_close_activates_neighbor_and_reopen_restores() {
        let mut m = TabModel::with_initial(cat("g"));
        let at_end = OpenOptions {
            background: false,
            at_end: true,
        };
        let b = m.open(thr("g", 1), at_end);
        m.open(thr("g", 2), at_end);
        m.activate(b);
        m.close(b);
        assert_eq!(m.active().unwrap().current_route(), &thr("g", 2));
        m.close(m.active_id());
        assert_eq!(m.active().unwrap().current_route(), &cat("g"));

        let re = m.reopen_closed().unwrap();
        assert_eq!(m.get(re).unwrap().current_route(), &thr("g", 2));
        assert_eq!(m.active_id(), re);
        assert_eq!(hashes(&m), vec!["#/g/", "#/g/thread/2"]);

        m.reopen_closed();
        assert_eq!(hashes(&m), vec!["#/g/", "#/g/thread/1", "#/g/thread/2"]);
        assert_eq!(m.reopen_closed(), None);

        let mut single = TabModel::with_initial(cat("a"));
        assert_eq!(single.close(single.active_id()), None);
        assert!(single.tabs().is_empty());
    }

    #[test]
    fn tabs_reopened_tab_keeps_history() {
        let mut m = TabModel::with_initial(cat("g"));
        m.navigate(thr("g", 1), 0.0);
        m.navigate(thr("g", 2), 0.0);
        m.go(-1, 0.0);
        let id = m.active_id();
        m.open(
            cat("a"),
            OpenOptions {
                background: false,
                at_end: true,
            },
        );
        m.close(id);
        let re = m.reopen_closed().unwrap();
        assert_eq!(m.get(re).unwrap().current_route(), &thr("g", 1));
        assert!(m.can_go(-1, None));
        assert!(m.can_go(1, None));
    }

    #[test]
    fn tabs_reorder_cycle_and_ctrl_digit() {
        let mut m = TabModel::with_initial(cat("a"));
        let at_end = OpenOptions {
            background: false,
            at_end: true,
        };
        let b = m.open(cat("b"), at_end);
        m.open(cat("c"), at_end);
        m.move_tab(b, 2);
        assert_eq!(hashes(&m), vec!["#/a/", "#/c/", "#/b/"]);
        m.move_tab(b, -5);
        assert_eq!(hashes(&m), vec!["#/b/", "#/a/", "#/c/"]);
        m.activate(b);
        m.cycle(-1);
        assert_eq!(m.active().unwrap().current_route(), &cat("c"));
        m.cycle(1);
        assert_eq!(m.active().unwrap().current_route(), &cat("b"));
        m.activate_nth(2);
        assert_eq!(m.active().unwrap().current_route(), &cat("a"));
        m.activate_nth(9);
        assert_eq!(m.active().unwrap().current_route(), &cat("c"));
        assert_eq!(m.activate_nth(7), None);
    }

    #[test]
    fn tabs_per_tab_history_with_scroll_positions() {
        let mut m = TabModel::with_initial(cat("g"));
        assert!(!m.navigate(cat("g"), 0.0));
        m.navigate(thr("g", 1), 500.0);
        m.navigate(thr("g", 2), 900.0);
        assert_eq!(m.go(-1, 120.0).unwrap().route, thr("g", 1));
        assert_eq!(m.active().unwrap().current_scroll_y(), 900.0);
        assert_eq!(m.go(-1, 0.0).unwrap().scroll_y, 500.0);
        assert!(m.go(-1, 0.0).is_none());
        assert_eq!(m.go(1, 0.0).unwrap().route, thr("g", 1));
        m.navigate(cat("v"), 0.0);
        assert!(!m.can_go(1, None));
        m.replace(Route::Index {
            board: "v".into(),
            page: 1,
        });
        assert_eq!(
            m.active().unwrap().current_route(),
            &Route::Index {
                board: "v".into(),
                page: 1,
            }
        );
        assert_eq!(m.active().unwrap().entries.len(), 3);
        let other = m.open(cat("a"), OpenOptions::default());
        assert!(!m.can_go(-1, None));
        m.activate(other);
    }

    #[test]
    fn tabs_lru_eviction() {
        let mut m = TabModel::with_initial(cat("a"));
        let at_end = OpenOptions {
            background: false,
            at_end: true,
        };
        let mut ids = vec![m.active_id()];
        for b in ["b", "c", "d"] {
            ids.push(m.open(cat(b), at_end));
        }
        assert_eq!(m.recent(), vec![ids[3], ids[2], ids[1], ids[0]]);
        m.activate(ids[0]);
        assert_eq!(m.over_cap(2), vec![ids[2], ids[1]]);
        assert!(m.over_cap(8).is_empty());
    }

    #[test]
    fn tabs_serialize_and_restore() {
        let mut m = TabModel::with_initial(cat("g"));
        let at_end = OpenOptions {
            background: false,
            at_end: true,
        };
        m.open(thr("g", 1), at_end);
        m.open(Route::Archive { board: "v".into() }, at_end);
        m.cycle(-1);
        let saved = m.serialize();
        assert_eq!(
            saved,
            SavedTabs {
                routes: vec!["#/g/".into(), "#/g/thread/1".into(), "#/v/archive".into()],
                active: 1,
            }
        );

        let mut r = TabModel::new();
        assert!(r.restore(&saved));
        assert_eq!(hashes(&r), saved.routes);
        assert_eq!(r.active().unwrap().current_route(), &thr("g", 1));

        let mut r2 = TabModel::new();
        assert!(r2.restore(&SavedTabs {
            routes: vec!["#/g/".into(), "junk".into(), "#/a/".into()],
            active: 1,
        }));
        assert_eq!(hashes(&r2), vec!["#/g/", "#/a/"]);
        assert_eq!(r2.active().unwrap().current_route(), &cat("g"));

        assert!(!TabModel::new().restore(&SavedTabs {
            routes: vec!["junk".into()],
            active: 0,
        }));

        let mut r3 = TabModel::new();
        r3.restore(&SavedTabs {
            routes: vec!["#/g/".into(), "#/a/".into()],
            active: 7,
        });
        assert_eq!(r3.active().unwrap().current_route(), &cat("a"));
    }
}
