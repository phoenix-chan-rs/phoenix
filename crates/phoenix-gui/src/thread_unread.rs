//! UI-free unread tracking for an open thread (`src/unread.ts`, XT Monitoring: Unread Count,
//! Unread Line, Remember Last Read Post, Scroll to Last Read Post).
//!
//! Posts are read in thread order: a post counts as read once its bottom edge has been on
//! screen (or it is not drawn at all: hidden without a stub, pruned). The unread line sits
//! after the last read post and only moves when it is out of sight (everything was read) or
//! the thread is in the background, so it marks where you left off. The view feeds it
//! [`PostVis`] per post from the list layout and persists [`UnreadTracker::last_read_no`]
//! with `AppCore::save_read_state` (the Tauri app's `read_state` table).

use std::collections::HashSet;

/// Where a post is relative to the viewport.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostVis {
    /// Its bottom edge is on screen or above it.
    Read,
    /// Below the bottom of the viewport.
    Below,
    /// Not drawn (hidden without a stub, pruned, shown only inlined elsewhere).
    Gone,
}

/// What a [`UnreadTracker::read`] pass changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReadChange {
    /// Posts left the unread list.
    pub unread_changed: bool,
    /// The last read post moved (persist it).
    pub last_read_moved: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnreadTracker {
    op_no: u64,
    /// All post numbers in thread order.
    order: Vec<u64>,
    /// Unread posts in thread order.
    unread: Vec<u64>,
    your: HashSet<u64>,
    last_read_no: u64,
    /// The line is drawn after this post (0 = no line).
    line_after_no: u64,
    /// The post the line is drawn above, when it shows.
    line_before: Option<u64>,
    show_line: bool,
}

impl UnreadTracker {
    /// A thread opened (`UnreadTracker.start`): replies after `last_read_no` that are not
    /// yours start unread (all replies when the thread was never read).
    pub fn start(
        op_no: u64,
        post_nos: &[u64],
        last_read_no: u64,
        your: &HashSet<u64>,
        show_line: bool,
    ) -> Self {
        let mut t = Self {
            op_no,
            order: post_nos.to_vec(),
            unread: app_core::unread::initial_unread(post_nos, op_no, last_read_no, your),
            your: your.clone(),
            last_read_no,
            line_after_no: 0,
            line_before: None,
            show_line,
        };
        t.place_line(true, false);
        t
    }

    pub fn last_read_no(&self) -> u64 {
        self.last_read_no
    }

    pub fn unread(&self) -> &[u64] {
        &self.unread
    }

    /// The post the unread line is drawn above, if the line shows.
    pub fn line_before(&self) -> Option<u64> {
        self.line_before
    }

    /// New posts from the updater; `background`: the thread is not in front, so the line
    /// moves to the current read position.
    pub fn add_posts(&mut self, nos: &[u64], your: &HashSet<u64>, background: bool) {
        self.your.clone_from(your);
        for &no in nos {
            if self.order.contains(&no) {
                continue;
            }
            self.order.push(no);
            if no != self.op_no && no > self.last_read_no && !self.your.contains(&no) {
                self.unread.push(no);
            }
        }
        self.place_line(false, background);
    }

    /// Your posts changed (a post of yours was found): never unread.
    pub fn set_your(&mut self, your: &HashSet<u64>) {
        self.your.clone_from(your);
        let yours = &self.your;
        self.unread.retain(|n| !yours.contains(n));
    }

    /// Unread Line on/off (forces the line to the read position).
    pub fn set_show_line(&mut self, show: bool) {
        if show != self.show_line {
            self.show_line = show;
            self.place_line(true, false);
        }
    }

    /// Reads posts in order while their bottom edge is on screen (`readVisible`).
    pub fn read(&mut self, vis: impl Fn(u64) -> PostVis) -> ReadChange {
        let mut read_up_to = 0;
        let mut i = 0;
        while i < self.unread.len() {
            let no = self.unread[i];
            if vis(no) == PostVis::Below {
                break;
            }
            read_up_to = no;
            i += 1;
        }
        if i == 0 && !self.unread.is_empty() {
            return ReadChange::default();
        }
        let mut change = ReadChange {
            unread_changed: i > 0,
            last_read_moved: false,
        };
        self.unread.drain(..i);
        let candidate = if read_up_to > 0 {
            read_up_to
        } else {
            self.last_visible_ordered_no(&vis)
        };
        if candidate > self.last_read_no {
            self.last_read_no = candidate;
            change.last_read_moved = true;
        }
        change
    }

    /// With nothing unread: the last post (thread order) whose bottom is on screen, so
    /// scrolling past your own posts still moves the read position.
    fn last_visible_ordered_no(&self, vis: &impl Fn(u64) -> PostVis) -> u64 {
        if !self.unread.is_empty() {
            return 0;
        }
        for &no in self.order.iter().rev() {
            if no <= self.last_read_no {
                return 0;
            }
            if vis(no) == PostVis::Read {
                return no;
            }
        }
        0
    }

    /// `(unread, unread quoting you)`, leaving out posts that are not drawn (XT).
    pub fn counts(
        &self,
        hidden: impl Fn(u64) -> bool,
        quotes_you: impl Fn(u64) -> bool,
    ) -> (usize, usize) {
        let mut count = 0;
        let mut you = 0;
        for &no in &self.unread {
            if hidden(no) {
                continue;
            }
            count += 1;
            if quotes_you(no) {
                you += 1;
            }
        }
        (count, you)
    }

    /// XT "Scroll to Last Read Post": the first unread post, else `Err(last read post)`.
    pub fn scroll_target(&self) -> Option<Result<u64, u64>> {
        if self.last_read_no == 0 {
            return None;
        }
        if let Some(&first) = self.order.iter().find(|&&no| no > self.last_read_no) {
            return Some(Ok(first));
        }
        let last = self.last_present_read_no();
        (last > 0).then_some(Err(last))
    }

    /// XT "Mark thread read": everything read, the line out of sight.
    pub fn mark_all_read(&mut self) -> bool {
        let max = self.order.iter().copied().max().unwrap_or(0);
        let moved = max > self.last_read_no;
        self.last_read_no = self.last_read_no.max(max);
        self.unread.clear();
        self.place_line(true, false);
        moved
    }

    fn last_present_read_no(&self) -> u64 {
        let mut last = 0;
        for &no in &self.order {
            if no <= self.last_read_no {
                last = no;
            } else {
                break;
            }
        }
        last
    }

    /// Puts the line after the last read post; it moves only when it is out of sight, the
    /// thread is in the background, or `force`.
    pub fn place_line(&mut self, force: bool, background: bool) {
        if !self.show_line {
            self.line_before = None;
            return;
        }
        if force || self.line_before.is_none() || background {
            self.line_after_no = self.last_present_read_no();
        }
        if self.line_after_no == 0 {
            self.line_before = None;
            return;
        }
        self.line_before = self
            .order
            .iter()
            .position(|&n| n == self.line_after_no)
            .and_then(|i| self.order.get(i + 1))
            .copied();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(v: &[u64]) -> HashSet<u64> {
        v.iter().copied().collect()
    }

    /// Visibility from "posts up to `bottom` are on screen or above".
    fn upto(bottom: u64) -> impl Fn(u64) -> PostVis {
        move |no| {
            if no <= bottom {
                PostVis::Read
            } else {
                PostVis::Below
            }
        }
    }

    #[test]
    fn first_open_counts_every_reply_but_yours() {
        let t = UnreadTracker::start(1, &[1, 2, 3, 4], 0, &set(&[3]), true);
        assert_eq!(t.unread(), &[2, 4]);
        assert_eq!(t.line_before(), None, "never read: no line");
        assert_eq!(t.scroll_target(), None);
        assert_eq!(t.counts(|_| false, |_| false), (2, 0));
    }

    #[test]
    fn reading_in_order_moves_the_last_read_post() {
        let mut t = UnreadTracker::start(1, &[1, 2, 3, 4, 5], 2, &HashSet::new(), true);
        assert_eq!(t.unread(), &[3, 4, 5]);
        assert_eq!(t.line_before(), Some(3), "line after the last read post");
        assert_eq!(t.scroll_target(), Some(Ok(3)));

        // nothing new on screen: no change
        assert_eq!(t.read(upto(2)), ReadChange::default());
        let c = t.read(upto(4));
        assert!(c.unread_changed && c.last_read_moved);
        assert_eq!((t.unread(), t.last_read_no()), (&[5][..], 4));
        // the line stays where you left off while it is visible
        assert_eq!(t.line_before(), Some(3));

        // a hidden post (no stub) is read as it is passed, like XT
        let mut t2 = t.clone();
        let c = t2.read(|no| {
            if no == 5 {
                PostVis::Gone
            } else {
                PostVis::Below
            }
        });
        assert!(c.last_read_moved);
        assert!(t2.unread().is_empty());
    }

    #[test]
    fn unread_and_you_counts_skip_hidden_posts() {
        let t = UnreadTracker::start(1, &[1, 2, 3, 4, 5], 1, &set(&[2]), true);
        assert_eq!(t.unread(), &[3, 4, 5]);
        let (n, you) = t.counts(|no| no == 4, |no| no == 3 || no == 4);
        assert_eq!((n, you), (2, 1));
    }

    #[test]
    fn new_posts_extend_the_line_only_when_it_was_out_of_sight() {
        let mut t = UnreadTracker::start(1, &[1, 2, 3], 3, &HashSet::new(), true);
        assert_eq!(t.line_before(), None, "everything read: line out of sight");
        t.add_posts(&[4, 5], &HashSet::new(), false);
        assert_eq!(t.unread(), &[4, 5]);
        assert_eq!(t.line_before(), Some(4), "line above the first new post");
        t.read(upto(4));
        t.add_posts(&[6], &HashSet::new(), false);
        assert_eq!(t.line_before(), Some(4), "visible line stays put");
        t.add_posts(&[7], &HashSet::new(), true);
        assert_eq!(
            t.line_before(),
            Some(5),
            "background: line moves to the read position"
        );
        // your own new post is never unread
        t.add_posts(&[8], &set(&[8]), false);
        assert_eq!(t.unread(), &[5, 6, 7]);
        // Unread Line off
        t.set_show_line(false);
        assert_eq!(t.line_before(), None);
    }

    #[test]
    fn own_posts_move_the_read_position_when_nothing_is_unread() {
        let mut t = UnreadTracker::start(1, &[1, 2, 3], 2, &set(&[3]), true);
        assert!(t.unread().is_empty());
        let c = t.read(upto(3));
        assert!(c.last_read_moved && !c.unread_changed);
        assert_eq!(t.last_read_no(), 3);
        assert_eq!(
            t.scroll_target(),
            Some(Err(3)),
            "all read: to the last read post"
        );
    }

    #[test]
    fn mark_all_read_and_set_your() {
        let mut t = UnreadTracker::start(1, &[1, 2, 3, 4], 1, &HashSet::new(), true);
        t.set_your(&set(&[3]));
        assert_eq!(t.unread(), &[2, 4]);
        assert!(t.mark_all_read());
        assert!(t.unread().is_empty());
        assert_eq!(t.last_read_no(), 4);
        assert_eq!(t.line_before(), None);
        assert!(!t.mark_all_read(), "nothing moved the second time");
    }

    #[test]
    fn last_read_post_round_trips_through_the_tauri_read_state_table() {
        let dir = tempfile::tempdir().unwrap();
        let store = storage::Store::open(dir.path().join(storage::DB_FILE_NAME)).unwrap();
        // first visit: read up to 3, saved like `ThreadView.persistReadState`
        let mut t = UnreadTracker::start(1, &[1, 2, 3, 4, 5], 0, &HashSet::new(), true);
        assert!(t.read(upto(3)).last_read_moved);
        store
            .save_read_state(&storage::ReadState {
                board: "g".into(),
                thread_no: 1,
                last_seen_no: t.last_read_no(),
                scroll_y: 120.0,
                updated_at: 1,
            })
            .unwrap();
        // restart: the stored post comes back, the line sits after it
        let stored = store.get_read_state("g", 1).unwrap().unwrap();
        assert_eq!(stored.last_seen_no, 3);
        let t = UnreadTracker::start(
            1,
            &[1, 2, 3, 4, 5, 6],
            stored.last_seen_no,
            &HashSet::new(),
            true,
        );
        assert_eq!(t.unread(), &[4, 5, 6]);
        assert_eq!(t.line_before(), Some(4));
        assert_eq!(t.scroll_target(), Some(Ok(4)));
        assert!(store.get_read_state("g", 2).unwrap().is_none());
    }
}
