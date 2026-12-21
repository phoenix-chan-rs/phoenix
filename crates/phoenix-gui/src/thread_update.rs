//! UI-free logic of the thread updater (Step 4.4, `ThreadView.update` in `src/thread.ts` and
//! `thread_monitor.ts`):
//!
//! * [`diff_thread`] / [`ThreadData::apply_delta`]: compare a fresh thread response with the
//!   loaded thread and fold the difference in place — new posts appended (comments parsed
//!   only for them), backlinks and poster-ID counts extended, posts gone from 4chan marked
//!   deleted, `filedeleted` flips applied, the OP's live status merged (`mergeOpMeta`).
//! * [`splice_plan`] / [`anchor_after_splice`]: the smallest `ListState::splice` turning the
//!   old rows into the new ones, and where GPUI's scroll anchor ends up, so an update keeps
//!   the viewport exactly where it was.
//! * [`Updater`]: the per-thread countdown with XT "Optional Increase" backoff (also applied
//!   to errors), pause, and the header pill text.
//! * Reply Pruning ([`pruned_posts`], [`prune_summary`]).

use std::collections::HashSet;
use std::ops::Range;

use app_core::comment_ast::parse_comment;
use app_core::xt_config::updater_delay;
use chan_api::Post;

use crate::thread_model::{ThreadData, ThreadPost};

/// 4chan's API rules: threads are polled no more than every 10 seconds.
pub const MIN_INTERVAL_SECS: u32 = 10;
/// Longest wait between two updates (XT's cap).
pub const MAX_DELAY_SECS: u32 = 300;

// ------------------------------------------------------------------- delta --

/// What changed between the loaded thread and a fresh response.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThreadDelta {
    /// Posts not loaded yet, in thread order.
    pub new_posts: Vec<Post>,
    /// Loaded posts missing from the response (deleted on 4chan), not marked before.
    pub deleted: Vec<u64>,
    /// Loaded posts whose file was deleted since.
    pub file_deleted: Vec<u64>,
    /// The OP of the response (live status, counts).
    pub op: Option<Post>,
}

impl ThreadDelta {
    pub fn is_empty(&self) -> bool {
        self.new_posts.is_empty()
            && self.deleted.is_empty()
            && self.file_deleted.is_empty()
            && self.op.is_none()
    }
}

/// Compares the loaded thread with the full post list of a fresh response.
pub fn diff_thread(old: &ThreadData, fresh: &[Post]) -> ThreadDelta {
    if fresh.is_empty() {
        return ThreadDelta::default();
    }
    let present: HashSet<u64> = fresh.iter().map(|p| p.no).collect();
    let deleted = old
        .posts
        .iter()
        .map(ThreadPost::no)
        // The OP never counts as deleted (a 404 is how a thread goes away).
        .filter(|no| *no != old.thread_no)
        .filter(|no| !present.contains(no) && !old.deleted.contains(no))
        .collect();
    let mut file_deleted = Vec::new();
    let mut new_posts = Vec::new();
    for p in fresh {
        match old.get(p.no) {
            Some(tp) => {
                if p.filedeleted == Some(1) && tp.post.filedeleted != Some(1) {
                    file_deleted.push(p.no);
                }
            }
            None => new_posts.push(p.clone()),
        }
    }
    new_posts.sort_by_key(|p| p.no);
    let op = fresh
        .iter()
        .find(|p| p.no == old.thread_no || p.resto == 0)
        .cloned();
    ThreadDelta {
        new_posts,
        deleted,
        file_deleted,
        op,
    }
}

/// What [`ThreadData::apply_delta`] changed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppliedDelta {
    /// Post numbers appended.
    pub new_nos: Vec<u64>,
    pub newly_deleted: Vec<u64>,
    pub file_deleted: Vec<u64>,
    /// Earlier posts drawn differently now (new backlinks, deleted, file deleted).
    pub touched: Vec<u64>,
    /// Sticky / closed / archived / bump or image limit changed.
    pub status_changed: bool,
    /// The thread got archived by 4chan with this update.
    pub archived_now: bool,
}

impl AppliedDelta {
    pub fn changed(&self) -> bool {
        !self.new_nos.is_empty()
            || !self.newly_deleted.is_empty()
            || !self.file_deleted.is_empty()
            || self.status_changed
    }
}

/// OP status fields as one comparable value.
fn op_status(p: &Post) -> [Option<u8>; 5] {
    [p.sticky, p.closed, p.archived, p.bumplimit, p.imagelimit]
}

impl ThreadData {
    /// Folds `delta` into the thread: appends new posts (parsing only their comments),
    /// extends backlinks and poster-ID counts, marks deletions and merges the OP's live
    /// fields (`mergeOpMeta`). Existing post indices never change.
    pub fn apply_delta(&mut self, delta: ThreadDelta, fetched_at: u64) -> AppliedDelta {
        let mut out = AppliedDelta::default();
        let mut touched: Vec<u64> = Vec::new();
        let touch = |no: u64, touched: &mut Vec<u64>| {
            if !touched.contains(&no) {
                touched.push(no);
            }
        };

        if let (Some(op), Some(cur)) = (delta.op.as_ref(), self.posts.first_mut()) {
            let before = op_status(&cur.post);
            let was_archived = cur.post.archived == Some(1);
            let c = &mut cur.post;
            // `mergeOpMeta`: only the fields 4chan sent.
            macro_rules! merge {
                ($($f:ident),*) => { $( if op.$f.is_some() { c.$f = op.$f; } )* };
            }
            merge!(
                archived,
                archived_on,
                closed,
                sticky,
                bumplimit,
                imagelimit,
                replies,
                images,
                unique_ips,
                last_modified
            );
            out.status_changed = op_status(c) != before;
            out.archived_now = !was_archived && c.archived == Some(1);
        }

        for no in delta.deleted {
            if self.has(no) && self.deleted.insert(no) {
                out.newly_deleted.push(no);
                touch(no, &mut touched);
            }
        }
        for no in delta.file_deleted {
            if let Some(&i) = self.index.get(&no)
                && self.posts[i].post.filedeleted != Some(1)
            {
                self.posts[i].post.filedeleted = Some(1);
                out.file_deleted.push(no);
                touch(no, &mut touched);
            }
        }

        for post in delta.new_posts {
            if self.has(post.no) {
                continue;
            }
            let parsed = parse_comment(post.com.as_deref().unwrap_or(""), self.thread_no);
            let no = post.no;
            if let Some(id) = post.id.as_deref().filter(|s| !s.is_empty()) {
                *self.id_counts.entry(id.to_owned()).or_default() += 1;
            }
            let quoted = parsed.quoted_nos.clone();
            self.index.insert(no, self.posts.len());
            self.posts.push(ThreadPost { post, parsed });
            for target in quoted {
                if target == no || !self.has(target) {
                    continue;
                }
                let list = self.backlinks.entry(target).or_default();
                if !list.contains(&no) {
                    list.push(no);
                    if !out.new_nos.contains(&target) {
                        touch(target, &mut touched);
                    }
                }
            }
            out.new_nos.push(no);
        }
        // A backlink added to a post that is itself new is not a change to an earlier post.
        touched.retain(|n| !out.new_nos.contains(n));
        out.touched = touched;
        self.fetched_at = fetched_at;
        out
    }

    /// Highest post number loaded.
    pub fn max_post_no(&self) -> u64 {
        self.posts.iter().map(ThreadPost::no).max().unwrap_or(0)
    }
}

// ------------------------------------------------------------------ splice --

/// The middle range of the rows an update replaced: rows `start..start + removed` of the
/// old list became `inserted` new rows; everything before and after is unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplicePlan {
    pub start: usize,
    pub removed: usize,
    pub inserted: usize,
}

impl SplicePlan {
    pub fn old_range(&self) -> Range<usize> {
        self.start..self.start + self.removed
    }

    /// The same plan shifted by `offset` items (the list's toolbar item comes first).
    pub fn offset(self, offset: usize) -> Self {
        Self {
            start: self.start + offset,
            ..self
        }
    }
}

/// The smallest single splice turning `old` into `new` (common prefix and suffix kept), or
/// `None` when they are equal.
pub fn splice_plan<T: PartialEq>(old: &[T], new: &[T]) -> Option<SplicePlan> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    if prefix == old.len() && prefix == new.len() {
        return None;
    }
    let max_suffix = old.len().min(new.len()) - prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();
    Some(SplicePlan {
        start: prefix,
        removed: old.len() - prefix - suffix,
        inserted: new.len() - prefix - suffix,
    })
}

/// Where GPUI's `ListState::splice` moves a scroll anchor at item `anchor`: unchanged before
/// the range, shifted after it (an insertion right at the anchor goes above it). `None` when
/// the anchor item itself is replaced (GPUI would snap to the range start, offset 0), in
/// which case the caller re-anchors by post number instead.
pub fn anchor_after_splice(anchor: usize, plan: SplicePlan) -> Option<usize> {
    let range = plan.old_range();
    if range.contains(&anchor) {
        None
    } else if range.end <= anchor {
        Some(anchor - plan.removed + plan.inserted)
    } else {
        Some(anchor)
    }
}

// ----------------------------------------------------------------- updater --

/// What the header's updater pill shows for a thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PillState {
    /// Auto Update off: a plain "Update" button.
    Off,
    /// Seconds left before the next update.
    Counting(u32),
    Updating,
    Paused,
    /// The thread is dead or archived: no more updates.
    Stopped,
}

impl PillState {
    pub fn label(&self) -> String {
        match self {
            Self::Off => "Update".to_owned(),
            Self::Counting(s) => format!("-{s}"),
            Self::Updating => "Updating\u{2026}".to_owned(),
            Self::Paused => "Paused".to_owned(),
            Self::Stopped => "Stopped".to_owned(),
        }
    }
}

/// The interval actually used for `auto_update_secs` (0 = Auto Update off).
pub fn effective_interval(auto_update_secs: u32) -> u32 {
    if auto_update_secs == 0 {
        0
    } else {
        auto_update_secs.clamp(MIN_INTERVAL_SECS, MAX_DELAY_SECS)
    }
}

/// How an update ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateOutcome {
    /// `added` new posts (0 = nothing new).
    Posts(usize),
    /// Network or server error (not a 404).
    Error,
}

/// Countdown and backoff of one thread's auto-updater (main.ts `startAutoUpdater` +
/// `ThreadMonitor.nextUpdateDelay`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Updater {
    /// Seconds left before the next update.
    pub countdown: u32,
    /// Updates in a row that brought nothing new (XT `outdateCount`).
    pub outdate: u32,
    /// Errors in a row.
    pub errors: u32,
    pub paused: bool,
    pub in_flight: bool,
}

impl Updater {
    pub fn new(interval: u32) -> Self {
        Self {
            countdown: interval,
            ..Self::default()
        }
    }

    /// Starts counting from a full interval again (tab shown, window back in front, settings).
    pub fn restart(&mut self, interval: u32) {
        self.countdown = interval;
        self.outdate = 0;
    }

    /// One second passed. Returns whether an update is due now (`can_run`: tab shown, thread
    /// alive, Auto Update on, not paused).
    pub fn tick(&mut self, interval: u32, can_run: bool) -> bool {
        if !can_run || interval == 0 || self.paused || self.in_flight {
            return false;
        }
        self.countdown = self.countdown.saturating_sub(1);
        self.countdown == 0
    }

    /// An update ended: the delay until the next one. New posts reset the backoff; nothing
    /// new grows it with XT Optional Increase; errors always back off (same curve), so a
    /// failing server is not hit every interval.
    pub fn finished(
        &mut self,
        outcome: UpdateOutcome,
        interval: u32,
        hidden: bool,
        optional_increase: bool,
    ) -> u32 {
        self.in_flight = false;
        let delay = match outcome {
            UpdateOutcome::Posts(added) => {
                self.errors = 0;
                self.outdate = if added > 0 { 0 } else { self.outdate + 1 };
                updater_delay(interval, self.outdate, hidden, optional_increase)
            }
            UpdateOutcome::Error => {
                self.errors += 1;
                self.outdate += 1;
                updater_delay(interval, self.errors.max(self.outdate), hidden, true)
            }
        };
        let delay = delay.clamp(interval.min(MAX_DELAY_SECS), MAX_DELAY_SECS);
        self.countdown = delay;
        delay
    }

    pub fn pill(&self, interval: u32, dead: bool) -> PillState {
        if dead {
            PillState::Stopped
        } else if self.in_flight {
            PillState::Updating
        } else if interval == 0 {
            PillState::Off
        } else if self.paused {
            PillState::Paused
        } else {
            PillState::Counting(self.countdown)
        }
    }
}

// ----------------------------------------------------------------- pruning --

/// XT Reply Pruning: the replies hidden so only the last `max` show (the OP never counts).
/// `enabled` is the Reply Pruning option, `on` the thread's toggle (stickies and Prune All
/// Threads start on).
pub fn pruned_posts(data: &ThreadData, enabled: bool, on: bool, max: u32) -> HashSet<u64> {
    if !enabled || !on {
        return HashSet::new();
    }
    let mut replies: Vec<u64> = data
        .posts
        .iter()
        .skip(1)
        .map(ThreadPost::no)
        .filter(|no| *no != data.thread_no)
        .collect();
    replies.sort_unstable();
    app_core::xt_config::pruned_replies(&replies, max as usize)
        .into_iter()
        .collect()
}

/// The summary under the OP (`.xt-prune-summary`), or `None` when the thread is short
/// enough (or pruning is off).
pub fn prune_summary(
    data: &ThreadData,
    enabled: bool,
    pruned: &HashSet<u64>,
    max: u32,
) -> Option<String> {
    let replies = data.posts.len().saturating_sub(1);
    if !enabled || replies <= max as usize {
        return None;
    }
    if pruned.is_empty() {
        return Some(format!(
            "[\u{2212}] Showing all {replies} replies. Click to show only the last {max}."
        ));
    }
    let n = pruned.len();
    let files = pruned
        .iter()
        .filter_map(|no| data.get(*no))
        .filter(|tp| crate::thread_model::has_file(&tp.post))
        .count();
    let mut text = format!("[+] {n} {}", if n == 1 { "reply" } else { "replies" });
    if files > 0 {
        text.push_str(&format!(
            " and {files} {}",
            if files == 1 { "image" } else { "images" }
        ));
    }
    text.push_str(" omitted. Click to show all.");
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(no: u64, resto: u64, com: &str) -> Post {
        Post {
            no,
            resto,
            com: Some(com.to_owned()),
            time: 1_700_000_000,
            ..Post::default()
        }
    }

    fn quote(n: u64) -> String {
        format!(r##"<a href="#p{n}" class="quotelink">&gt;&gt;{n}</a>"##)
    }

    fn thread(posts: &[Post]) -> ThreadData {
        ThreadData::from_posts("g", posts[0].no, posts, 1, None)
    }

    fn base() -> Vec<Post> {
        let mut op = post(100, 0, "op");
        op.replies = Some(3);
        op.images = Some(1);
        op.unique_ips = Some(2);
        let mut p2 = post(101, 100, &quote(100));
        p2.id = Some("aa".into());
        p2.tim = Some(1);
        p2.ext = Some(".png".into());
        vec![op, p2, post(102, 100, &quote(101)), post(103, 100, "plain")]
    }

    #[test]
    fn diff_finds_new_deleted_and_file_deleted_posts() {
        let old = thread(&base());
        let mut fresh = base();
        fresh.remove(2); // 102 deleted
        fresh[1].filedeleted = Some(1); // 101's file deleted
        let mut new = post(104, 100, &format!("{} {}", quote(101), quote(103)));
        new.id = Some("aa".into());
        fresh.push(new);
        fresh.push(post(105, 100, &quote(104)));
        let d = diff_thread(&old, &fresh);
        assert_eq!(
            d.new_posts.iter().map(|p| p.no).collect::<Vec<_>>(),
            vec![104, 105]
        );
        assert_eq!(d.deleted, vec![102]);
        assert_eq!(d.file_deleted, vec![101]);
        assert_eq!(d.op.as_ref().map(|p| p.no), Some(100));

        // nothing new: only the OP comes back (meta merge), no deletions
        let same = diff_thread(&old, &base());
        assert!(same.new_posts.is_empty() && same.deleted.is_empty());
        // an empty response (304 without data) changes nothing
        assert!(diff_thread(&old, &[]).is_empty());
    }

    #[test]
    fn apply_appends_and_updates_backlinks_counts_and_markers_incrementally() {
        let mut data = thread(&base());
        let first_parsed = data.posts[1].parsed.plain_text.clone();
        let mut fresh = base();
        fresh.remove(2);
        fresh[1].filedeleted = Some(1);
        fresh[0].replies = Some(5);
        fresh[0].unique_ips = Some(3);
        fresh[0].closed = Some(1);
        let mut new = post(104, 100, &format!("{} {}", quote(101), quote(103)));
        new.id = Some("aa".into());
        fresh.push(new);
        fresh.push(post(105, 100, &quote(104)));
        let d = diff_thread(&data, &fresh);
        let applied = data.apply_delta(d, 42);

        assert_eq!(applied.new_nos, vec![104, 105]);
        assert_eq!(applied.newly_deleted, vec![102]);
        assert_eq!(applied.file_deleted, vec![101]);
        assert!(applied.status_changed && !applied.archived_now);
        // 101 and 103 got backlinks from 104, 101 also lost its file, 102 was deleted;
        // 104's backlink from 105 is not a change to an earlier post.
        let mut touched = applied.touched.clone();
        touched.sort_unstable();
        assert_eq!(touched, vec![101, 102, 103]);

        assert_eq!(data.posts.len(), 6, "deleted posts stay, marked");
        assert!(data.deleted.contains(&102));
        assert_eq!(data.index[&104], 4);
        assert_eq!(data.index[&105], 5);
        assert_eq!(data.posts[1].parsed.plain_text, first_parsed);
        assert_eq!(data.backlinks[&101], vec![102, 104]);
        assert_eq!(data.backlinks[&103], vec![104]);
        assert_eq!(data.backlinks[&104], vec![105]);
        assert_eq!(data.id_counts["aa"], 2);
        assert_eq!(data.posts[1].post.filedeleted, Some(1));
        assert_eq!(data.fetched_at, 42);
        let s = data.stats();
        assert_eq!(
            (s.replies, s.posters, s.closed, s.deleted),
            (5, Some(3), true, 1)
        );
        assert_eq!(data.max_post_no(), 105);

        // same result as building the whole thread from scratch (the deleted 102 is kept,
        // so its backlink on 101 stays)
        let full = thread(&fresh);
        for no in [100, 103, 104] {
            assert_eq!(
                data.backlinks.get(&no),
                full.backlinks.get(&no),
                "backlinks of {no}"
            );
        }

        // a second identical update changes nothing; deletions are reported once
        let again = data.apply_delta(diff_thread(&data, &fresh), 43);
        assert!(!again.changed(), "{again:?}");

        // 4chan archives the thread
        let mut archived = fresh.clone();
        archived[0].archived = Some(1);
        let a = data.apply_delta(diff_thread(&data, &archived), 44);
        assert!(a.archived_now && a.status_changed);
        assert!(data.is_dead());
    }

    #[test]
    fn splice_plan_keeps_common_prefix_and_suffix() {
        assert_eq!(splice_plan(&[1, 2, 3], &[1, 2, 3]), None);
        // append
        assert_eq!(
            splice_plan(&[1, 2, 3], &[1, 2, 3, 4, 5]),
            Some(SplicePlan {
                start: 3,
                removed: 0,
                inserted: 2
            })
        );
        // insert in the middle (quote threading nests a new reply)
        assert_eq!(
            splice_plan(&[1, 2, 3, 4], &[1, 2, 9, 3, 4]),
            Some(SplicePlan {
                start: 2,
                removed: 0,
                inserted: 1
            })
        );
        // pruning drops old rows at the top while new ones come at the end
        assert_eq!(
            splice_plan(&[0, 1, 2, 3], &[0, 2, 3, 4]),
            Some(SplicePlan {
                start: 1,
                removed: 3,
                inserted: 3
            })
        );
        // a row changed kind (post became a stub)
        assert_eq!(
            splice_plan(&[1, 2, 3], &[1, 7, 3]),
            Some(SplicePlan {
                start: 1,
                removed: 1,
                inserted: 1
            })
        );
        assert_eq!(
            splice_plan::<u8>(&[], &[1]),
            Some(SplicePlan {
                start: 0,
                removed: 0,
                inserted: 1
            })
        );
        // repeated values don't double count
        assert_eq!(
            splice_plan(&[1, 1], &[1, 1, 1]),
            Some(SplicePlan {
                start: 2,
                removed: 0,
                inserted: 1
            })
        );
    }

    #[test]
    fn scroll_anchor_follows_gpui_splice_rules() {
        let append = SplicePlan {
            start: 10,
            removed: 0,
            inserted: 3,
        };
        assert_eq!(
            anchor_after_splice(4, append),
            Some(4),
            "rows below the viewport"
        );
        // an insertion above the viewport shifts the anchor by the inserted rows
        let above = SplicePlan {
            start: 2,
            removed: 0,
            inserted: 3,
        };
        assert_eq!(anchor_after_splice(4, above), Some(7));
        // inserting right at the anchor goes above it
        let at = SplicePlan {
            start: 4,
            removed: 0,
            inserted: 1,
        };
        assert_eq!(anchor_after_splice(4, at), Some(5));
        // rows pruned above
        let pruned = SplicePlan {
            start: 1,
            removed: 2,
            inserted: 0,
        };
        assert_eq!(anchor_after_splice(5, pruned), Some(3));
        // the anchor row itself replaced: caller re-anchors by post number
        let replaced = SplicePlan {
            start: 3,
            removed: 2,
            inserted: 2,
        };
        assert_eq!(anchor_after_splice(4, replaced), None);
        assert_eq!(anchor_after_splice(5, replaced), Some(5));
        // list item offset for the toolbar
        assert_eq!(append.offset(1).old_range(), 11..11);
    }

    #[test]
    fn backoff_schedule_matches_xt_optional_increase() {
        let interval = effective_interval(30);
        assert_eq!(interval, 30);
        assert_eq!(effective_interval(0), 0);
        assert_eq!(
            effective_interval(5),
            MIN_INTERVAL_SECS,
            "4chan API minimum"
        );
        assert_eq!(effective_interval(10_000), MAX_DELAY_SECS);

        let mut u = Updater::new(interval);
        // Optional Increase off: always the interval
        assert_eq!(
            u.finished(UpdateOutcome::Posts(0), interval, false, false),
            30
        );
        assert_eq!(
            u.finished(UpdateOutcome::Posts(0), interval, false, false),
            30
        );

        // on: (interval/10)·j², j capped at 5 visible / 10 hidden, clamped to [interval, 300]
        let mut u = Updater::new(interval);
        let visible: Vec<u32> = (0..7)
            .map(|_| u.finished(UpdateOutcome::Posts(0), interval, false, true))
            .collect();
        assert_eq!(visible, vec![30, 30, 30, 48, 75, 75, 75]);
        let mut u = Updater::new(interval);
        let hidden: Vec<u32> = (0..11)
            .map(|_| u.finished(UpdateOutcome::Posts(0), interval, true, true))
            .collect();
        assert_eq!(
            hidden,
            vec![30, 30, 30, 48, 75, 108, 147, 192, 243, 300, 300]
        );
        // new posts reset it
        assert_eq!(
            u.finished(UpdateOutcome::Posts(2), interval, true, true),
            30
        );
        assert_eq!(u.outdate, 0);

        // errors back off even with Optional Increase off
        let mut u = Updater::new(10);
        let errs: Vec<u32> = (0..6)
            .map(|_| u.finished(UpdateOutcome::Error, 10, false, false))
            .collect();
        assert_eq!(errs, vec![10, 10, 10, 16, 25, 25]);
        assert_eq!(u.errors, 6);
        assert_eq!(u.finished(UpdateOutcome::Posts(1), 10, false, false), 10);
        assert_eq!(u.errors, 0);
    }

    #[test]
    fn countdown_ticks_pause_and_pill() {
        let mut u = Updater::new(10);
        assert_eq!(u.pill(10, false), PillState::Counting(10));
        assert_eq!(u.pill(10, false).label(), "-10");
        for _ in 0..9 {
            assert!(!u.tick(10, true));
        }
        assert!(!u.tick(10, false), "background tab: no countdown");
        assert_eq!(u.countdown, 1);
        assert!(u.tick(10, true), "due");
        u.in_flight = true;
        assert_eq!(u.pill(10, false), PillState::Updating);
        assert!(!u.tick(10, true), "never two at once");
        u.finished(UpdateOutcome::Posts(1), 10, false, true);
        u.paused = true;
        assert!(!u.tick(10, true));
        assert_eq!(u.pill(10, false).label(), "Paused");
        assert_eq!(u.pill(0, false), PillState::Off);
        assert_eq!(u.pill(10, true).label(), "Stopped");
        u.paused = false;
        u.outdate = 4;
        u.restart(10);
        assert_eq!((u.countdown, u.outdate), (10, 0));
    }

    #[test]
    fn prune_rules_follow_xt_reply_pruning() {
        let mut posts = vec![post(1, 0, "op")];
        for no in 2..=8 {
            let mut p = post(no, 1, "r");
            if no % 2 == 0 {
                p.tim = Some(no);
                p.ext = Some(".jpg".into());
            }
            posts.push(p);
        }
        let data = thread(&posts); // 7 replies
        let pruned = pruned_posts(&data, true, true, 3);
        let mut v: Vec<u64> = pruned.iter().copied().collect();
        v.sort_unstable();
        assert_eq!(v, vec![2, 3, 4, 5], "only the last 3 replies stay");
        assert!(!pruned.contains(&1), "the OP is never pruned");
        assert_eq!(
            prune_summary(&data, true, &pruned, 3).as_deref(),
            Some("[+] 4 replies and 2 images omitted. Click to show all.")
        );
        // toggled off for this thread: everything shows, the summary offers to prune again
        let none = pruned_posts(&data, true, false, 3);
        assert!(none.is_empty());
        assert_eq!(
            prune_summary(&data, true, &none, 3).as_deref(),
            Some("[\u{2212}] Showing all 7 replies. Click to show only the last 3.")
        );
        // short threads and the option off: nothing
        assert!(pruned_posts(&data, true, true, 7).is_empty());
        assert_eq!(prune_summary(&data, true, &HashSet::new(), 7), None);
        assert!(pruned_posts(&data, false, true, 3).is_empty());
        assert_eq!(prune_summary(&data, false, &HashSet::new(), 3), None);
        let one = pruned_posts(&data, true, true, 6); // reply 2 has a file
        assert_eq!(
            prune_summary(&data, true, &one, 6).as_deref(),
            Some("[+] 1 reply and 1 image omitted. Click to show all.")
        );
        // XT: stickies always start pruned, others only with Prune All Threads
        assert!(app_core::xt_config::pruning_default(true, false));
        assert!(!app_core::xt_config::pruning_default(false, false));
    }
}
