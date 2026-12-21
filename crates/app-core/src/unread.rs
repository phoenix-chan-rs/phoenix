//! Pure helpers for unread post tracking, window title prefixes, unread-line placement,
//! and thread watcher sorting.

use std::cmp::Ordering;
use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::watcher_poll::WatchedThreadStatus;

/// Options controlling 4chan XT's unread window title prefix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TitlePrefixOptions {
    pub unread_count: bool,
    pub quoted_title: bool,
    pub hide_at_zero: bool,
}

impl Default for TitlePrefixOptions {
    fn default() -> Self {
        Self {
            unread_count: true,
            quoted_title: true,
            hide_at_zero: false,
        }
    }
}

/// Builds 4chan XT's title prefix: `"(!) "` when quoted (`quoted_title`) and `"(N) "`
/// unless `count == 0 && hide_at_zero`.
pub fn unread_title_prefix(count: usize, quoting_you: usize, opts: TitlePrefixOptions) -> String {
    if !opts.unread_count {
        return String::new();
    }
    let quoted = if opts.quoted_title && quoting_you > 0 {
        "(!) "
    } else {
        ""
    };
    let n = if count > 0 || !opts.hide_at_zero {
        format!("({count}) ")
    } else {
        String::new()
    };
    format!("{quoted}{n}")
}

/// Posts that start out unread when a thread opens: replies after `last_read_no`,
/// excluding the OP and your own posts. With `last_read_no == 0`, every reply is unread.
pub fn initial_unread(
    post_nos: &[u64],
    op_no: u64,
    last_read_no: u64,
    your_posts: &HashSet<u64>,
) -> Vec<u64> {
    post_nos
        .iter()
        .copied()
        .filter(|&no| no != op_no && no > last_read_no && !your_posts.contains(&no))
        .collect()
}

/// Returns the index in `post_nos` where the `#unread-line` separator should be inserted
/// (immediately before the first reply strictly newer than `last_read_no`), or `None`
/// when `last_read_no == 0` or all posts have already been read.
pub fn unread_line_index(post_nos: &[u64], last_read_no: u64) -> Option<usize> {
    if last_read_no == 0 {
        return None;
    }
    post_nos.iter().position(|&no| no > last_read_no)
}

/// Thread watcher sort key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatcherSort {
    #[default]
    Updated,
    Unread,
    You,
    Board,
    Thread,
}

impl WatcherSort {
    pub fn from_str_key(s: &str) -> Self {
        match s {
            "unread" => Self::Unread,
            "you" => Self::You,
            "board" => Self::Board,
            "thread" => Self::Thread,
            _ => Self::Updated,
        }
    }

    pub fn as_str_key(self) -> &'static str {
        match self {
            Self::Updated => "updated",
            Self::Unread => "unread",
            Self::You => "you",
            Self::Board => "board",
            Self::Thread => "thread",
        }
    }
}

/// Watcher sort choices `(key, display label)`.
pub const WATCHER_SORT_OPTIONS: &[(WatcherSort, &str)] = &[
    (WatcherSort::Updated, "Last updated"),
    (WatcherSort::Unread, "Unread"),
    (WatcherSort::You, "Replies to (You)"),
    (WatcherSort::Board, "Board"),
    (WatcherSort::Thread, "Thread number"),
];

/// Sorts watched threads; dead threads always go last, matching XT's watcher.
pub fn sort_watched_threads(
    threads: &[WatchedThreadStatus],
    sort: WatcherSort,
) -> Vec<WatchedThreadStatus> {
    let mut out = threads.to_vec();
    out.sort_by(|a, b| {
        if a.thread.dead != b.thread.dead {
            return if a.thread.dead {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }
        if sort == WatcherSort::Board && a.thread.board != b.thread.board {
            return a.thread.board.cmp(&b.thread.board);
        }
        match sort {
            WatcherSort::Unread => {
                let score_a =
                    i64::from(a.you_unread) * 1_000_000 + i64::from(a.thread.unread_count);
                let score_b =
                    i64::from(b.you_unread) * 1_000_000 + i64::from(b.thread.unread_count);
                score_b
                    .cmp(&score_a)
                    .then_with(|| b.thread.updated_at.cmp(&a.thread.updated_at))
            }
            WatcherSort::You => b
                .you_unread
                .cmp(&a.you_unread)
                .then_with(|| b.you_total.cmp(&a.you_total))
                .then_with(|| b.thread.updated_at.cmp(&a.thread.updated_at)),
            WatcherSort::Thread | WatcherSort::Board => b.thread.thread_no.cmp(&a.thread.thread_no),
            WatcherSort::Updated => b
                .thread
                .updated_at
                .cmp(&a.thread.updated_at)
                .then_with(|| b.thread.thread_no.cmp(&a.thread.thread_no)),
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use storage::WatchedThread;

    use super::*;

    fn status(
        board: &str,
        thread_no: u64,
        updated_at: i64,
        unread_count: u32,
        you_unread: u32,
        dead: bool,
    ) -> WatchedThreadStatus {
        WatchedThreadStatus {
            thread: WatchedThread {
                board: board.into(),
                thread_no,
                subject: String::new(),
                teaser: String::new(),
                thumb_tim: None,
                total_replies: 0,
                unread_count,
                last_seen_no: 0,
                dead,
                archived: false,
                updated_at,
            },
            you_unread,
            you_total: you_unread,
            page: None,
        }
    }

    #[test]
    fn title_prefix_follows_xt_options() {
        let on = TitlePrefixOptions::default();
        assert_eq!(unread_title_prefix(3, 0, on), "(3) ");
        assert_eq!(unread_title_prefix(3, 1, on), "(!) (3) ");
        assert_eq!(unread_title_prefix(0, 0, on), "(0) ");
        assert_eq!(
            unread_title_prefix(
                0,
                0,
                TitlePrefixOptions {
                    hide_at_zero: true,
                    ..on
                }
            ),
            ""
        );
        assert_eq!(
            unread_title_prefix(
                2,
                2,
                TitlePrefixOptions {
                    quoted_title: false,
                    ..on
                }
            ),
            "(2) "
        );
        assert_eq!(
            unread_title_prefix(
                5,
                1,
                TitlePrefixOptions {
                    unread_count: false,
                    ..on
                }
            ),
            ""
        );
    }

    #[test]
    fn initial_unread_and_unread_line_index() {
        let nos = [10, 11, 12, 13, 14];
        let mine: HashSet<u64> = [14].into_iter().collect();
        assert_eq!(initial_unread(&nos, 10, 12, &mine), vec![13]);
        assert_eq!(
            initial_unread(&nos, 10, 0, &HashSet::new()),
            vec![11, 12, 13, 14]
        );
        assert_eq!(
            initial_unread(&nos, 10, 14, &HashSet::new()),
            Vec::<u64>::new()
        );

        assert_eq!(unread_line_index(&nos, 0), None);
        assert_eq!(unread_line_index(&nos, 12), Some(3));
        assert_eq!(unread_line_index(&nos, 14), None);
    }

    #[test]
    fn watcher_sort_puts_dead_last_and_orders_by_key() {
        let list = vec![
            status("v", 5, 30, 1, 0, false),
            status("a", 9, 10, 0, 0, true),
            status("a", 7, 20, 4, 0, false),
            status("g", 3, 5, 0, 1, false),
        ];
        let keys = |l: Vec<WatchedThreadStatus>| -> Vec<String> {
            l.into_iter()
                .map(|t| format!("{}{}", t.thread.board, t.thread.thread_no))
                .collect()
        };
        assert_eq!(
            keys(sort_watched_threads(&list, WatcherSort::Updated)),
            vec!["v5", "a7", "g3", "a9"]
        );
        assert_eq!(
            keys(sort_watched_threads(&list, WatcherSort::Board)),
            vec!["a7", "g3", "v5", "a9"]
        );
        assert_eq!(
            keys(sort_watched_threads(&list, WatcherSort::Unread)),
            vec!["g3", "a7", "v5", "a9"]
        );
        assert_eq!(
            keys(sort_watched_threads(&list, WatcherSort::You)),
            vec!["g3", "v5", "a7", "a9"]
        );
        assert_eq!(
            keys(sort_watched_threads(&list, WatcherSort::Thread)),
            vec!["a7", "v5", "g3", "a9"]
        );
    }
}
