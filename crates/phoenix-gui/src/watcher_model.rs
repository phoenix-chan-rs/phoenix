//! Thread watcher list model (Step 5.2): the rows the watcher panel draws, their sort order
//! and filters, the unread / (You) totals behind the header badge, and the meta line of each
//! row. Pure, so it is tested without GPUI. Mirrors `src/watcher.ts` + `sortWatchedThreads`
//! in `src/unread_logic.ts`.
//!
//! Rows come from the shared `watched_threads` table (the Tauri app's rows) joined with the
//! (You) scan state of `app_core::watcher_poll`; a thread open in a tab whose view counts its
//! own unread posts (`TabRuntime::tracked`) overrides the stored counts, because the tab sees
//! what has been read on screen.

use std::collections::HashMap;

use app_core::comment_ast::decode_entities;
use app_core::unread::{TitlePrefixOptions, unread_title_prefix};
use storage::WatchedThread;

/// `(board, thread_no)`.
pub type ThreadKey = (String, u64);

/// XT watcher sort (`WATCHER_SORT_OPTIONS`; stored in `watcher_sort`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchSort {
    Updated,
    Unread,
    You,
    Board,
    Thread,
}

impl WatchSort {
    pub const ALL: [WatchSort; 5] = [
        WatchSort::Updated,
        WatchSort::Unread,
        WatchSort::You,
        WatchSort::Board,
        WatchSort::Thread,
    ];

    /// Reads the stored value; unknown values fall back to "Last updated", as in the TS app.
    pub fn from_setting(value: &str) -> Self {
        match value {
            "unread" => Self::Unread,
            "you" => Self::You,
            "board" => Self::Board,
            "thread" => Self::Thread,
            _ => Self::Updated,
        }
    }

    pub fn setting_value(self) -> &'static str {
        match self {
            Self::Updated => "updated",
            Self::Unread => "unread",
            Self::You => "you",
            Self::Board => "board",
            Self::Thread => "thread",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Updated => "Last updated",
            Self::Unread => "Unread",
            Self::You => "Replies to (You)",
            Self::Board => "Board",
            Self::Thread => "Thread number",
        }
    }
}

/// What the watcher poll knows about one thread beyond its stored row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct YouInfo {
    /// Unread posts quoting you.
    pub you_unread: u32,
    /// All known posts quoting you.
    pub you_total: u32,
    /// Catalog page (XT "Show Page").
    pub page: Option<u32>,
}

/// Counts of a thread open in a tab that tracks its own unread posts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrackedCounts {
    pub unread: usize,
    pub quoting_you: usize,
    pub dead: bool,
}

/// One watcher row as drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchRow {
    pub board: String,
    pub thread_no: u64,
    /// Subject, else the OP teaser, else `Thread #N` (entities decoded).
    pub title: String,
    pub thumb_tim: Option<u64>,
    pub total_replies: u32,
    pub unread: u32,
    pub you_unread: u32,
    pub you_total: u32,
    pub dead: bool,
    pub archived: bool,
    pub page: Option<u32>,
    pub updated_at: i64,
    /// Counts come from an open tab rather than the stored row.
    pub tracked: bool,
}

impl WatchRow {
    pub fn key(&self) -> ThreadKey {
        (self.board.clone(), self.thread_no)
    }
}

/// Row title (`item.subject || item.teaser || Thread #N`).
pub fn row_title(thread: &WatchedThread) -> String {
    let sub = decode_entities(&thread.subject);
    let sub = sub.trim();
    if !sub.is_empty() {
        return sub.to_owned();
    }
    let teaser = decode_entities(&thread.teaser);
    let teaser = teaser.split_whitespace().collect::<Vec<_>>().join(" ");
    if !teaser.is_empty() {
        return teaser;
    }
    format!("Thread #{}", thread.thread_no)
}

/// Joins the stored rows with the poll's (You) info and the counts of tracked tabs.
pub fn build_rows(
    watched: &[WatchedThread],
    you: &HashMap<ThreadKey, YouInfo>,
    tracked: &HashMap<ThreadKey, TrackedCounts>,
) -> Vec<WatchRow> {
    watched
        .iter()
        .map(|w| {
            let key = (w.board.clone(), w.thread_no);
            let info = you.get(&key).copied().unwrap_or_default();
            let mut row = WatchRow {
                board: w.board.clone(),
                thread_no: w.thread_no,
                title: row_title(w),
                thumb_tim: w.thumb_tim,
                total_replies: w.total_replies,
                unread: w.unread_count,
                you_unread: info.you_unread,
                you_total: info.you_total,
                dead: w.dead,
                archived: w.archived,
                page: if w.dead { None } else { info.page },
                updated_at: w.updated_at,
                tracked: false,
            };
            if let Some(t) = tracked.get(&key) {
                row.unread = u32::try_from(t.unread).unwrap_or(u32::MAX);
                row.you_unread = u32::try_from(t.quoting_you).unwrap_or(u32::MAX);
                row.you_total = row.you_total.max(row.you_unread);
                row.dead = row.dead || t.dead;
                row.tracked = true;
            }
            row
        })
        .collect()
}

/// What the panel lists: sorted (dead threads last), optionally only the current board
/// (XT "Current Board") and without dead threads (the panel's "Hide dead" toggle).
pub fn visible_rows(
    rows: &[WatchRow],
    sort: WatchSort,
    current_board: Option<&str>,
    hide_dead: bool,
) -> Vec<WatchRow> {
    let mut out: Vec<WatchRow> = rows
        .iter()
        .filter(|r| current_board.is_none_or(|b| r.board == b))
        .filter(|r| !(hide_dead && r.dead))
        .cloned()
        .collect();
    sort_rows(&mut out, sort);
    out
}

/// `sortWatchedThreads`: dead threads always last; then the sort's keys.
pub fn sort_rows(rows: &mut [WatchRow], sort: WatchSort) {
    rows.sort_by(|a, b| {
        a.dead.cmp(&b.dead).then_with(|| match sort {
            WatchSort::Unread => b
                .you_unread
                .cmp(&a.you_unread)
                .then(b.unread.cmp(&a.unread))
                .then(b.updated_at.cmp(&a.updated_at)),
            WatchSort::You => b
                .you_unread
                .cmp(&a.you_unread)
                .then(b.you_total.cmp(&a.you_total))
                .then(b.updated_at.cmp(&a.updated_at)),
            WatchSort::Thread => b.thread_no.cmp(&a.thread_no),
            WatchSort::Board => a.board.cmp(&b.board).then(b.thread_no.cmp(&a.thread_no)),
            WatchSort::Updated => b
                .updated_at
                .cmp(&a.updated_at)
                .then(b.thread_no.cmp(&a.thread_no)),
        })
    });
}

/// Unread and (You) totals over live threads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WatchTotals {
    pub unread: u64,
    pub you: u64,
}

pub fn totals(rows: &[WatchRow]) -> WatchTotals {
    rows.iter()
        .filter(|r| !r.dead)
        .fold(WatchTotals::default(), |t, r| WatchTotals {
            unread: t.unread + u64::from(r.unread),
            you: t.you + u64::from(r.you_unread),
        })
}

/// The header badge: text (`99+`, `!` suffix when posts quote you), tooltip, and whether it
/// takes the "quotes you" colour. `None` when nothing is unread.
pub fn badge(t: WatchTotals) -> Option<(String, String, bool)> {
    if t.unread == 0 && t.you == 0 {
        return None;
    }
    let n = if t.unread > 99 {
        "99+".to_owned()
    } else {
        t.unread.to_string()
    };
    Some(if t.you > 0 {
        (
            format!("{n}!"),
            format!("{} unread, {} quoting you", t.unread, t.you),
            true,
        )
    } else {
        (n, format!("{} unread", t.unread), false)
    })
}

/// The row's meta line: `#N · R replies · Archived | 404 | page P`.
pub fn meta_line(row: &WatchRow, show_page: bool) -> String {
    let mut parts = vec![
        format!("#{}", row.thread_no),
        format!("{} replies", row.total_replies),
    ];
    if row.archived {
        parts.push("Archived".into());
    } else if row.dead {
        parts.push("404".into());
    } else if show_page && let Some(p) = row.page {
        parts.push(format!("page {p}"));
    }
    parts.join(" · ")
}

/// The unread pill (`+N (M You)`), shown for live threads with something unread; `None`
/// with XT "Show Unread Count" semantics when there is nothing to show.
pub fn unread_pill(row: &WatchRow) -> Option<(String, Option<String>)> {
    if row.dead || (row.unread == 0 && row.you_unread == 0) {
        return None;
    }
    let you = (row.you_unread > 0).then(|| format!(" ({} You)", row.you_unread));
    Some((format!("+{}", row.unread), you))
}

/// Windows taskbar overlay badge state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TaskbarBadgeState {
    #[default]
    None,
    Unread(u64),
    QuotingYou(u64),
}

/// Derives the taskbar badge state from live watched-thread totals.
pub fn taskbar_badge_state(t: WatchTotals) -> TaskbarBadgeState {
    if t.you > 0 {
        TaskbarBadgeState::QuotingYou(t.you)
    } else if t.unread > 0 {
        TaskbarBadgeState::Unread(t.unread)
    } else {
        TaskbarBadgeState::None
    }
}

/// Whether a desktop notification should fire for a new `(You)` reply.
/// Suppressed when desktop notifications are disabled or when the user is actively
/// viewing that exact thread in a focused window.
pub fn should_notify_you(
    desktop_notifications: bool,
    is_active_thread: bool,
    window_focused: bool,
) -> bool {
    desktop_notifications && !(is_active_thread && window_focused)
}

/// Formats `(title, body)` for a `(You)` desktop notification, matching `src/monitoring.ts`.
pub fn format_you_notification(
    board: &str,
    thread_no: u64,
    subject: &str,
    count: usize,
    excerpt: &str,
    post_no: u64,
) -> (String, String) {
    let clean_sub: String = decode_entities(subject)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let where_str = if clean_sub.is_empty() {
        format!("/{board}/ #{thread_no}")
    } else {
        let short: String = clean_sub.chars().take(60).collect();
        format!("/{board}/ - {short}")
    };
    let title = if count <= 1 {
        format!("Reply to (You) in {where_str}")
    } else {
        format!("{count} replies to (You) in {where_str}")
    };
    let body = if excerpt.trim().is_empty() {
        format!(">>{post_no}")
    } else {
        excerpt.to_owned()
    };
    (title, body)
}

/// Formats the native window title with XT's unread/quoted prefix when viewing a thread.
pub fn window_title_text(
    base_title: &str,
    unread: usize,
    quoting_you: usize,
    in_thread: bool,
    opts: TitlePrefixOptions,
) -> String {
    if !in_thread {
        return base_title.to_owned();
    }
    let prefix = unread_title_prefix(unread, quoting_you, opts);
    format!("{prefix}{base_title}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(board: &str, no: u64, unread: u32, dead: bool, updated: i64) -> WatchedThread {
        WatchedThread {
            board: board.into(),
            thread_no: no,
            subject: String::new(),
            teaser: format!("teaser {no}"),
            thumb_tim: None,
            total_replies: 10,
            unread_count: unread,
            last_seen_no: no,
            dead,
            archived: false,
            updated_at: updated,
        }
    }

    fn key(b: &str, n: u64) -> ThreadKey {
        (b.into(), n)
    }

    fn nos(rows: &[WatchRow]) -> Vec<u64> {
        rows.iter().map(|r| r.thread_no).collect()
    }

    #[test]
    fn sort_settings_round_trip_and_fall_back() {
        for s in WatchSort::ALL {
            assert_eq!(WatchSort::from_setting(s.setting_value()), s);
        }
        assert_eq!(WatchSort::from_setting("bogus"), WatchSort::Updated);
        assert_eq!(WatchSort::You.label(), "Replies to (You)");
    }

    #[test]
    fn titles_prefer_subject_then_teaser_then_number() {
        let mut t = w("g", 5, 0, false, 0);
        t.subject = " Rust &amp; GPUI ".into();
        assert_eq!(row_title(&t), "Rust & GPUI");
        t.subject.clear();
        t.teaser = "  multi   space  ".into();
        assert_eq!(row_title(&t), "multi space");
        t.teaser.clear();
        assert_eq!(row_title(&t), "Thread #5");
    }

    #[test]
    fn rows_join_you_info_and_tracked_tabs_win() {
        let watched = vec![w("g", 1, 4, false, 10), w("a", 2, 7, false, 20)];
        let you = HashMap::from([(
            key("g", 1),
            YouInfo {
                you_unread: 1,
                you_total: 3,
                page: Some(4),
            },
        )]);
        let tracked = HashMap::from([(
            key("a", 2),
            TrackedCounts {
                unread: 2,
                quoting_you: 1,
                dead: true,
            },
        )]);
        let rows = build_rows(&watched, &you, &tracked);
        assert_eq!(rows[0].unread, 4);
        assert_eq!((rows[0].you_unread, rows[0].you_total), (1, 3));
        assert_eq!(rows[0].page, Some(4));
        assert!(!rows[0].tracked);
        assert_eq!(rows[1].unread, 2);
        assert_eq!((rows[1].you_unread, rows[1].you_total), (1, 1));
        assert!(rows[1].dead && rows[1].tracked);
    }

    #[test]
    fn dead_rows_have_no_page() {
        let you = HashMap::from([(
            key("g", 1),
            YouInfo {
                page: Some(2),
                ..YouInfo::default()
            },
        )]);
        let rows = build_rows(&[w("g", 1, 0, true, 0)], &you, &HashMap::new());
        assert_eq!(rows[0].page, None);
    }

    #[test]
    fn sorting_puts_dead_last_and_follows_the_sort() {
        let watched = vec![
            w("g", 10, 1, false, 300),
            w("a", 20, 9, false, 100),
            w("g", 30, 0, true, 999),
            w("b", 40, 3, false, 200),
        ];
        let you = HashMap::from([(
            key("b", 40),
            YouInfo {
                you_unread: 1,
                you_total: 1,
                page: None,
            },
        )]);
        let rows = build_rows(&watched, &you, &HashMap::new());
        let s = |sort| nos(&visible_rows(&rows, sort, None, false));
        assert_eq!(s(WatchSort::Updated), vec![10, 40, 20, 30]);
        assert_eq!(s(WatchSort::Unread), vec![40, 20, 10, 30]);
        assert_eq!(s(WatchSort::You), vec![40, 10, 20, 30]);
        assert_eq!(s(WatchSort::Board), vec![20, 40, 10, 30]);
        assert_eq!(s(WatchSort::Thread), vec![40, 20, 10, 30]);
    }

    #[test]
    fn filters_current_board_and_dead() {
        let watched = vec![
            w("g", 1, 0, false, 3),
            w("a", 2, 0, false, 2),
            w("g", 3, 0, true, 1),
        ];
        let rows = build_rows(&watched, &HashMap::new(), &HashMap::new());
        assert_eq!(
            nos(&visible_rows(&rows, WatchSort::Updated, Some("g"), false)),
            vec![1, 3]
        );
        assert_eq!(
            nos(&visible_rows(&rows, WatchSort::Updated, Some("g"), true)),
            vec![1]
        );
        assert_eq!(
            nos(&visible_rows(&rows, WatchSort::Updated, None, true)),
            vec![1, 2]
        );
    }

    #[test]
    fn totals_skip_dead_and_badge_text() {
        let watched = vec![
            w("g", 1, 5, false, 0),
            w("g", 2, 50, true, 0),
            w("g", 3, 2, false, 0),
        ];
        let you = HashMap::from([(
            key("g", 3),
            YouInfo {
                you_unread: 2,
                you_total: 2,
                page: None,
            },
        )]);
        let rows = build_rows(&watched, &you, &HashMap::new());
        let t = totals(&rows);
        assert_eq!(t, WatchTotals { unread: 7, you: 2 });
        assert_eq!(
            badge(t),
            Some(("7!".into(), "7 unread, 2 quoting you".into(), true))
        );
        assert_eq!(
            badge(WatchTotals {
                unread: 120,
                you: 0
            }),
            Some(("99+".into(), "120 unread".into(), false))
        );
        assert_eq!(badge(WatchTotals::default()), None);
    }

    #[test]
    fn meta_and_pill() {
        let mut row =
            build_rows(&[w("g", 9, 3, false, 0)], &HashMap::new(), &HashMap::new()).remove(0);
        row.page = Some(7);
        assert_eq!(meta_line(&row, true), "#9 · 10 replies · page 7");
        assert_eq!(meta_line(&row, false), "#9 · 10 replies");
        assert_eq!(unread_pill(&row), Some(("+3".into(), None)));
        row.you_unread = 2;
        assert_eq!(
            unread_pill(&row),
            Some(("+3".into(), Some(" (2 You)".into())))
        );
        row.dead = true;
        assert_eq!(meta_line(&row, true), "#9 · 10 replies · 404");
        assert_eq!(unread_pill(&row), None);
        row.archived = true;
        assert_eq!(meta_line(&row, true), "#9 · 10 replies · Archived");
    }

    #[test]
    fn taskbar_badge_state_prioritizes_you_over_unread() {
        assert_eq!(
            taskbar_badge_state(WatchTotals { unread: 0, you: 0 }),
            TaskbarBadgeState::None
        );
        assert_eq!(
            taskbar_badge_state(WatchTotals { unread: 5, you: 0 }),
            TaskbarBadgeState::Unread(5)
        );
        assert_eq!(
            taskbar_badge_state(WatchTotals { unread: 5, you: 2 }),
            TaskbarBadgeState::QuotingYou(2)
        );
    }

    #[test]
    fn notify_eligibility_suppresses_only_focused_active_thread() {
        assert!(!should_notify_you(false, false, false));
        assert!(!should_notify_you(true, true, true));
        assert!(should_notify_you(true, true, false));
        assert!(should_notify_you(true, false, true));
        assert!(should_notify_you(true, false, false));
    }

    #[test]
    fn notification_formatting_and_window_title() {
        let (t1, b1) = format_you_notification("g", 100, "Rust &amp; GPUI", 1, "nice post", 105);
        assert_eq!(t1, "Reply to (You) in /g/ - Rust & GPUI");
        assert_eq!(b1, "nice post");

        let (t2, b2) = format_you_notification("g", 100, "", 3, "", 105);
        assert_eq!(t2, "3 replies to (You) in /g/ #100");
        assert_eq!(b2, ">>105");

        let opts = TitlePrefixOptions::default();
        assert_eq!(
            window_title_text("Phoenix", 4, 1, true, opts),
            "(!) (4) Phoenix"
        );
        assert_eq!(window_title_text("Phoenix", 4, 1, false, opts), "Phoenix");
    }
}
