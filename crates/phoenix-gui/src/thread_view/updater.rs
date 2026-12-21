//! Step 4.4 glue of the thread view: auto-updater, delta appends, unread tracking, read-state
//! persistence, thread stats, Reply Pruning, Mark New IPs and the 404 → archive fallback.
//! The decisions live in the UI-free [`crate::thread_update`], [`crate::thread_unread`] and
//! [`crate::thread_source`].

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use app_core::xt_config::{
    IpMark, StatsInput, ThreadPageStatus, format_thread_stats, mark_new_ips, page_refresh_ms,
    pruning_default, thread_page_info,
};
use gpui::{
    AnyElement, Context, IntoElement, ListOffset, ParentElement, Styled, Task, Window, div,
    prelude::*, px,
};
use storage::AppSettings;

use super::{LoadState, ThreadEvent, ThreadView};
use crate::theme::layout;
use crate::thread_model::{ThreadData, evaluate_post_filters_from, row_for_post};
use crate::thread_source::{ArchivePolicy, LoadOutcome, is_not_found};
use crate::thread_unread::{PostVis, UnreadTracker};
use crate::thread_update::{
    AppliedDelta, PillState, UpdateOutcome, Updater, anchor_after_splice, diff_thread,
    effective_interval, prune_summary, pruned_posts, splice_plan,
};
use crate::widgets::tooltip;

/// Read progress is saved this long after the last read post moved (`unread.ts`).
const SAVE_DELAY: Duration = Duration::from_secs(1);

/// The header's thread stats and updater pill for the active thread tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderStatus {
    /// XT Thread Stats: `Replies / Images [/ Posters] [/ Page]`.
    pub stats_text: String,
    pub stats_title: String,
    /// Last page / dead: drawn in the warning color.
    pub warning: bool,
    pub pill: PillState,
    /// The pause toggle shows (Auto Update on, thread alive).
    pub can_pause: bool,
}

/// The banner at the top of a thread whose state is not "live".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StatusBanner {
    /// 4chan archived the thread (read-only, still served by 4chan).
    Archived4chan,
    /// 404 on 4chan and no archive copy loaded (yet).
    Dead404 {
        loading: bool,
        error: Option<String>,
    },
    /// The thread shows a FoolFuuka archive's copy.
    ArchivedCopy {
        name: String,
        live_not_found: bool,
        url: Option<String>,
    },
}

/// A full load's result, built on the Tokio runtime (comments parsed there).
#[allow(clippy::large_enum_variant)] // built once per load, moved straight into the view
pub(super) enum LoadedThread {
    Ready {
        data: ThreadData,
        live_not_found: bool,
        archive_error: Option<String>,
    },
    NotFound {
        archive_error: Option<String>,
    },
    Failed(String),
}

impl LoadedThread {
    pub(super) fn build(board: &str, thread_no: u64, outcome: LoadOutcome) -> Self {
        let data = |p: &app_core::service::ThreadPayload| {
            ThreadData::from_posts(
                board,
                thread_no,
                &p.posts,
                p.fetched_at,
                p.archive_name.clone(),
            )
        };
        match outcome {
            LoadOutcome::Live {
                payload,
                archive_error,
            } => Self::Ready {
                data: data(&payload),
                live_not_found: false,
                archive_error,
            },
            LoadOutcome::Archived {
                payload,
                live_not_found,
            } => {
                let mut d = data(&payload);
                if d.archive_name.is_none() {
                    d.archive_name = Some("FoolFuuka archive".to_owned());
                }
                Self::Ready {
                    data: d,
                    live_not_found,
                    archive_error: None,
                }
            }
            LoadOutcome::NotFound { archive_error } => Self::NotFound { archive_error },
            LoadOutcome::Failed(e) => Self::Failed(e),
        }
    }
}

/// Updater, unread and archive state of one thread view.
pub(crate) struct UpdState {
    /// Set by the shell for archive links / "Archive ▸ Post"; else XT 404 Redirect decides.
    policy: Option<ArchivePolicy>,
    pub(super) updater: Updater,
    /// 4chan answered 404 (auto-update stopped).
    pub(super) dead_404: bool,
    pub(super) archive_loading: bool,
    pub(super) archive_error: Option<String>,
    /// The archived copy is shown because 4chan 404'd.
    pub(super) live_not_found: bool,
    pub(super) unread: Option<UnreadTracker>,
    /// `(unread, quoting you)` last sent to the shell.
    reported: Option<(usize, usize)>,
    save_task: Option<Task<()>>,
    save_pending: Option<(u64, f64, u32)>,
    /// XT Scroll to Last Read Post on the first layout.
    pub(super) scroll_to_last_read: bool,
    /// Earlier posts redrawn by the last delta update; the next row pass splices.
    pub(super) pending_splice: Option<Vec<u64>>,
    /// XT Auto Scroll after an update: `Some(None)` = to the bottom, `Some(Some(no))` = to
    /// the first new post.
    pending_auto_scroll: Option<Option<u64>>,
    ip_state: Option<(u32, usize)>,
    pub(super) ip_marks: Rc<HashMap<u64, IpMark>>,
    /// The thread's Reply Pruning toggle.
    prune_on: bool,
    pruned: Rc<HashSet<u64>>,
    page: ThreadPageStatus,
    next_page_lookup: Option<Instant>,
    page_in_flight: bool,
    ticker: Option<Task<()>>,
    update_task: Option<Task<()>>,
    archive_task: Option<Task<()>>,
    hidden_since: Option<Instant>,
    last_update: Option<Instant>,
    window_active: bool,
    /// The unread line drawn in the last frame (its rows change height when it moves).
    line_drawn: Option<u64>,
    /// Layout the last read pass saw (skip identical frames).
    read_probe: Option<(usize, i32, usize, i32, usize, usize)>,
    last_header: Option<HeaderStatus>,
}

impl UpdState {
    pub(super) fn new(policy: Option<ArchivePolicy>) -> Self {
        Self {
            policy,
            updater: Updater::default(),
            dead_404: false,
            archive_loading: false,
            archive_error: None,
            live_not_found: false,
            unread: None,
            reported: None,
            save_task: None,
            save_pending: None,
            scroll_to_last_read: false,
            pending_splice: None,
            pending_auto_scroll: None,
            ip_state: None,
            ip_marks: Rc::new(HashMap::new()),
            prune_on: false,
            pruned: Rc::new(HashSet::new()),
            page: ThreadPageStatus::Unknown,
            next_page_lookup: None,
            page_in_flight: false,
            ticker: None,
            update_task: None,
            archive_task: None,
            hidden_since: None,
            last_update: None,
            window_active: true,
            line_drawn: None,
            read_probe: None,
            last_header: None,
        }
    }

    /// The policy of the next full load (an override is used once).
    pub(super) fn load_policy(&mut self, s: &AppSettings) -> ArchivePolicy {
        self.policy.take().unwrap_or(ArchivePolicy::OnNotFound {
            redirect: s.archive_redirect,
        })
    }

    pub(super) fn line_before(&self) -> Option<u64> {
        self.unread.as_ref().and_then(UnreadTracker::line_before)
    }

    /// Recomputes the pruned replies (Reply Pruning, the thread's toggle, Max Replies).
    pub(super) fn compute_pruned(
        &mut self,
        data: &ThreadData,
        s: &AppSettings,
    ) -> Rc<HashSet<u64>> {
        let pruned = pruned_posts(data, s.reply_pruning, self.prune_on, s.max_replies);
        if pruned != *self.pruned {
            self.pruned = Rc::new(pruned);
        }
        Rc::clone(&self.pruned)
    }

    pub(super) fn prune_summary(&self, data: &ThreadData, s: &AppSettings) -> Option<String> {
        prune_summary(data, s.reply_pruning, &self.pruned, s.max_replies)
    }

    pub(super) fn banner(&self, data: &ThreadData) -> Option<StatusBanner> {
        if let Some(name) = &data.archive_name {
            let url =
                archive::archive_links_for(&data.board, Some(data.thread_no), None, None, None)
                    .into_iter()
                    .find(|l| l.name.eq_ignore_ascii_case(name))
                    .map(|l| l.url);
            Some(StatusBanner::ArchivedCopy {
                name: name.clone(),
                live_not_found: self.live_not_found,
                url,
            })
        } else if self.dead_404 {
            Some(StatusBanner::Dead404 {
                loading: self.archive_loading,
                error: self.archive_error.clone(),
            })
        } else if data.op().is_some_and(|op| op.post.archived == Some(1)) {
            Some(StatusBanner::Archived4chan)
        } else {
            None
        }
    }
}

impl ThreadView {
    // ------------------------------------------------------------ loading --

    /// Applies a full load (first open, retry, archive copy).
    pub(super) fn apply_load(
        &mut self,
        loaded: LoadedThread,
        last_read: u64,
        cx: &mut Context<Self>,
    ) {
        let s = Rc::clone(&self.env.settings);
        match loaded {
            LoadedThread::Ready {
                data,
                live_not_found,
                archive_error,
            } => {
                if let Some(e) = archive_error {
                    cx.emit(ThreadEvent::Toast(
                        format!("Not found in the archives ({e}); showing the thread from 4chan"),
                        false,
                    ));
                }
                let first_load = self.data.is_none();
                let data = Arc::new(data);
                self.data_gen += 1;
                let nos: Vec<u64> = data.posts.iter().map(|p| p.no()).collect();
                // A reload keeps what was read in this session.
                let known = self
                    .upd
                    .unread
                    .as_ref()
                    .map_or(0, UnreadTracker::last_read_no);
                let stored = if s.remember_last_read { last_read } else { 0 };
                let last = known.max(stored);
                self.upd.unread = Some(UnreadTracker::start(
                    self.thread_no,
                    &nos,
                    last,
                    &self.your,
                    s.unread_line,
                ));
                self.upd.reported = None;
                self.upd.read_probe = None;
                self.upd.scroll_to_last_read =
                    first_load && last > 0 && s.remember_last_read && s.scroll_to_last_read;
                let op = data.op().map(|p| &p.post);
                self.upd.ip_state = op
                    .and_then(|o| o.unique_ips)
                    .map(|ips| (ips, data.posts.len()));
                if first_load {
                    self.upd.prune_on = pruning_default(
                        op.is_some_and(|o| o.sticky == Some(1)),
                        s.prune_all_threads,
                    );
                }
                self.upd.live_not_found = live_not_found;
                self.upd.dead_404 = live_not_found && data.archive_name.is_none();
                self.upd.archive_loading = false;
                self.upd.archive_error = None;
                self.upd.page = if data.is_dead() {
                    ThreadPageStatus::Dead
                } else {
                    ThreadPageStatus::Unknown
                };
                self.upd.next_page_lookup = Some(Instant::now());
                self.upd
                    .updater
                    .restart(effective_interval(s.auto_update_secs));
                self.upd.last_update = Some(Instant::now());
                if !first_load && data.archive_name.is_some() {
                    cx.emit(ThreadEvent::Toast(
                        format!(
                            "Loaded {} posts from {}",
                            data.posts.len(),
                            data.archive_name.as_deref().unwrap_or("the archive")
                        ),
                        false,
                    ));
                }
                cx.emit(ThreadEvent::Meta {
                    subject: data.subject_hint(),
                    dead: data.is_dead() || self.upd.dead_404,
                });
                self.data = Some(data);
                self.state = LoadState::Loaded;
                self.update_prefetch(true);
                self.matches_key = None;
                self.hiding_dirty = true;
                self.list.remeasure_items(0..1);
            }
            LoadedThread::NotFound { archive_error } => {
                cx.emit(ThreadEvent::Meta {
                    subject: None,
                    dead: true,
                });
                self.upd.dead_404 = true;
                self.upd.archive_loading = false;
                if let Some(e) = &archive_error {
                    cx.emit(ThreadEvent::Toast(
                        format!("Archive load failed: {e}"),
                        true,
                    ));
                }
                self.upd.archive_error = archive_error;
                if self.data.is_none() {
                    self.state = LoadState::Failed {
                        message: "404".to_owned(),
                        not_found: true,
                    };
                }
                self.list.remeasure_items(0..1);
            }
            LoadedThread::Failed(e) => {
                if self.data.is_some() {
                    cx.emit(ThreadEvent::Toast(
                        format!("Failed to refresh the thread: {e}"),
                        true,
                    ));
                } else {
                    self.state = LoadState::Failed {
                        message: e,
                        not_found: false,
                    };
                }
            }
        }
        cx.emit(ThreadEvent::Header);
    }

    /// `[Load from Archive]` (and XT 404 Redirect after a 404 during updates): the
    /// FoolFuuka copy replaces the posts in place, marked archived.
    pub fn load_archive(&mut self, cx: &mut Context<Self>) {
        if self.upd.archive_loading {
            return;
        }
        let Some(handle) = self.shared.borrow().runtime.clone() else {
            return;
        };
        self.upd.archive_loading = true;
        self.upd.archive_error = None;
        self.list.remeasure_items(0..1);
        cx.emit(ThreadEvent::Loading(true));
        cx.notify();
        let (board, no) = (self.board.clone(), self.thread_no);
        let task = crate::runtime::spawn_on(&handle, async move {
            let outcome = match app_core::service::fetch_archived_thread(board.clone(), no).await {
                Ok(p) if !p.posts.is_empty() => LoadOutcome::Archived {
                    payload: p,
                    live_not_found: true,
                },
                Ok(_) => LoadOutcome::NotFound {
                    archive_error: Some("the archive returned no posts for this thread".into()),
                },
                Err(e) => LoadOutcome::NotFound {
                    archive_error: Some(e),
                },
            };
            LoadedThread::build(&board, no, outcome)
        });
        self.upd.archive_task = Some(cx.spawn(async move |this, cx| {
            let loaded = task.await;
            let _ = this.update(cx, |v, cx| {
                cx.emit(ThreadEvent::Loading(false));
                v.upd.archive_loading = false;
                if let Ok(loaded) = loaded {
                    let last = v.upd.unread.as_ref().map_or(0, UnreadTracker::last_read_no);
                    v.apply_load(loaded, last, cx);
                }
                cx.notify();
            });
        }));
    }

    /// `[Retry]` on a 404'd thread: a full load from 4chan.
    pub fn retry_live(&mut self, cx: &mut Context<Self>) {
        self.upd.policy = Some(ArchivePolicy::OnNotFound { redirect: false });
        self.fetch(true, cx);
    }

    // ------------------------------------------------------------ updates --

    fn interval(&self) -> u32 {
        effective_interval(self.env.settings.auto_update_secs)
    }

    /// A live, loaded thread that 4chan still serves.
    fn can_update(&self) -> bool {
        self.state == LoadState::Loaded
            && !self.upd.dead_404
            && self.data.as_ref().is_some_and(|d| !d.is_dead())
    }

    /// The thread is not in front (background tab or window).
    fn background(&self) -> bool {
        !self.active || !self.upd.window_active
    }

    pub(super) fn start_ticker(&mut self, cx: &mut Context<Self>) {
        self.upd.ticker = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                if this.update(cx, |v, cx| v.tick(cx)).is_err() {
                    break;
                }
            }
        }));
    }

    /// Once a second: the countdown, the page lookup and the header pill.
    fn tick(&mut self, cx: &mut Context<Self>) {
        let interval = self.interval();
        let can_run = self.active && self.can_update();
        if self.upd.updater.tick(interval, can_run) {
            self.update_now(false, cx);
        }
        if self.active
            && self.env.settings.stats_page_count
            && self.can_update()
            && !self.upd.page_in_flight
            && self
                .upd
                .next_page_lookup
                .is_some_and(|t| Instant::now() >= t)
        {
            self.lookup_page(cx);
        }
        self.emit_header_if_changed(cx);
    }

    fn emit_header_if_changed(&mut self, cx: &mut Context<Self>) {
        if !self.active {
            return;
        }
        let status = self.header_status();
        if status != self.upd.last_header {
            self.upd.last_header = status;
            cx.emit(ThreadEvent::Header);
        }
    }

    /// The header's stats and pill.
    pub fn header_status(&self) -> Option<HeaderStatus> {
        let data = self.data.as_ref()?;
        let s = &self.env.settings;
        let op = data.op().map(|p| &p.post);
        let stats = data.stats();
        let dead = data.is_dead() || self.upd.dead_404;
        let page = if dead {
            ThreadPageStatus::Dead
        } else {
            self.upd.page
        };
        let out = format_thread_stats(StatsInput {
            replies: op.and_then(|o| o.replies).or(Some(stats.replies as u32)),
            images: stats.images as u32,
            ips: op.and_then(|o| o.unique_ips),
            page,
            show_ips: s.stats_ip_count,
            show_page: s.stats_page_count,
            purge_position: s.purge_position,
        });
        let mut title = out.title;
        if stats.deleted > 0 {
            title.push_str(&format!(" ({} deleted)", stats.deleted));
        }
        let interval = self.interval();
        Some(HeaderStatus {
            stats_text: out.text,
            stats_title: title,
            warning: out.warning,
            pill: self.upd.updater.pill(interval, dead),
            can_pause: interval > 0 && !dead,
        })
    }

    /// Pause / resume auto-update (the pill's `❚❚` / `▶`).
    pub fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        let interval = self.interval();
        let u = &mut self.upd.updater;
        u.paused = !u.paused;
        if !u.paused {
            u.restart(interval);
        }
        self.emit_header_if_changed(cx);
        cx.notify();
    }

    /// Fetches the thread now and folds the difference in (`ThreadView.update`). `manual`:
    /// header click / keybind (bypasses the client cache, reports the result).
    pub fn update_now(&mut self, manual: bool, cx: &mut Context<Self>) {
        let Some(data) = self.data.clone() else {
            return;
        };
        if self.state != LoadState::Loaded {
            return;
        }
        if data.archive_name.is_some() {
            if manual {
                cx.emit(ThreadEvent::Toast(
                    "This is a read-only copy from the archive".to_owned(),
                    false,
                ));
            }
            return;
        }
        if self.upd.dead_404 {
            if manual {
                self.retry_live(cx);
            }
            return;
        }
        if data.is_dead() {
            if manual {
                cx.emit(ThreadEvent::Toast(
                    "The thread is archived; it gets no new posts".to_owned(),
                    false,
                ));
            }
            return;
        }
        if self.upd.updater.in_flight {
            return;
        }
        let (core, handle) = {
            let s = self.shared.borrow();
            (s.core.clone(), s.runtime.clone())
        };
        let (Some(core), Some(handle)) = (core, handle) else {
            return;
        };
        self.upd.updater.in_flight = true;
        self.emit_header_if_changed(cx);
        cx.emit(ThreadEvent::Loading(true));
        let (board, no, gen_) = (self.board.clone(), self.thread_no, self.data_gen);
        let started = Instant::now();
        let task = crate::runtime::spawn_on(&handle, async move {
            let (payload, your) = tokio::join!(
                core.get_thread(board.clone(), no, manual, None),
                core.list_your_posts(board.clone(), Some(no)),
            );
            let result = payload.map(|p| {
                let mut d = (*data).clone();
                let delta = diff_thread(&d, &p.posts);
                let applied = d.apply_delta(delta, p.fetched_at);
                (d, applied)
            });
            (result, your.ok())
        });
        self.upd.update_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |v, cx| {
                cx.emit(ThreadEvent::Loading(false));
                let Ok((result, your)) = result else {
                    v.upd.updater.in_flight = false;
                    return;
                };
                if v.data_gen != gen_ {
                    // A full reload replaced the thread meanwhile.
                    v.upd.updater.in_flight = false;
                    return;
                }
                match result {
                    Ok((d, applied)) => {
                        if v.frame_log {
                            eprintln!(
                                "[phoenix-gui] /{}/ thread {} update: +{} new, {} deleted, {} redrawn in {} ms",
                                v.board,
                                v.thread_no,
                                applied.new_nos.len(),
                                applied.newly_deleted.len(),
                                applied.touched.len(),
                                started.elapsed().as_millis()
                            );
                        }
                        v.apply_update(d, applied, your, manual, cx)
                    }
                    Err(e) if is_not_found(&e) => v.thread_404(cx),
                    Err(e) => {
                        let (interval, bg) = (v.interval(), v.background());
                        let inc = v.env.settings.updater_optional_increase;
                        v.upd.updater.finished(UpdateOutcome::Error, interval, bg, inc);
                        if manual {
                            cx.emit(ThreadEvent::Toast(format!("Update failed: {e}"), true));
                        }
                    }
                }
                v.emit_header_if_changed(cx);
                cx.notify();
            });
        }));
    }

    fn apply_update(
        &mut self,
        d: ThreadData,
        applied: AppliedDelta,
        your: Option<Vec<u64>>,
        manual: bool,
        cx: &mut Context<Self>,
    ) {
        let s = Rc::clone(&self.env.settings);
        let added = applied.new_nos.len();
        if let Some(your) = your {
            let your: HashSet<u64> = your.into_iter().collect();
            if your != *self.your {
                if let Some(t) = self.upd.unread.as_mut() {
                    t.set_your(&your);
                }
                self.your = Rc::new(your);
                self.upd.reported = None;
                self.upd.read_probe = None;
            }
        }
        if applied.changed() {
            let old_len = self.data.as_ref().map_or(0, |d| d.posts.len());
            let at_bottom = self.list.is_scrolled_to_end().unwrap_or(false);
            // Filters for the new posts only; their `notify` matches get a toast (XT).
            let (filters, stubs) = (Arc::clone(&self.shared.borrow().filters), s.filter_stubs);
            let tail = evaluate_post_filters_from(&filters, &d, &self.your, stubs, old_len);
            for (i, m) in tail.iter().enumerate() {
                let no = d.posts[old_len + i].no();
                if m.as_ref().is_some_and(|m| m.notify) && !self.your.contains(&no) {
                    cx.emit(ThreadEvent::Toast(
                        format!("Filter notify: new post >>{no}"),
                        false,
                    ));
                }
            }
            if self.matches.len() == old_len {
                Rc::make_mut(&mut self.matches).extend(tail);
            }
            // XT Mark New IPs.
            if let Some(ips) = d.op().and_then(|op| op.post.unique_ips) {
                let cur = (ips, d.posts.len());
                if s.mark_new_ips {
                    let marks = mark_new_ips(
                        self.upd.ip_state,
                        cur,
                        &applied.new_nos,
                        applied.newly_deleted.len(),
                    );
                    if !marks.is_empty() {
                        Rc::make_mut(&mut self.upd.ip_marks).extend(marks);
                    }
                }
                self.upd.ip_state = Some(cur);
            }
            let background = self.background();
            if let Some(t) = self.upd.unread.as_mut() {
                t.add_posts(&applied.new_nos, &self.your, background);
            }
            self.upd.read_probe = None;
            if applied.archived_now {
                self.upd.page = ThreadPageStatus::Dead;
                cx.emit(ThreadEvent::Toast(
                    "The thread was archived; auto-update stopped".to_owned(),
                    false,
                ));
            }
            if s.updater_auto_scroll && at_bottom && !background && added > 0 {
                self.upd.pending_auto_scroll = Some(if s.updater_bottom_scroll {
                    None
                } else {
                    applied.new_nos.first().copied()
                });
            }
            let dead = d.is_dead();
            self.data = Some(Arc::new(d));
            self.hiding_dirty = true;
            self.upd.pending_splice = Some(applied.touched.clone());
            if added > 0 {
                self.update_prefetch(true);
            }
            if applied.status_changed {
                cx.emit(ThreadEvent::Meta {
                    subject: None,
                    dead,
                });
            }
        }
        let (interval, bg) = (self.interval(), self.background());
        self.upd.updater.finished(
            UpdateOutcome::Posts(added),
            interval,
            bg,
            s.updater_optional_increase,
        );
        self.upd.last_update = Some(Instant::now());
        // XT reads the page again after every update, except on page 1.
        if !matches!(self.upd.page, ThreadPageStatus::Live(i) if i.page == 1) {
            self.upd.next_page_lookup = Some(Instant::now());
        }
        if manual {
            cx.emit(ThreadEvent::Toast(
                if added > 0 {
                    format!(
                        "{added} new post{} loaded",
                        if added == 1 { "" } else { "s" }
                    )
                } else {
                    "No new posts".to_owned()
                },
                false,
            ));
        }
    }

    /// 4chan answered 404 to an update: auto-update stops; with XT 404 Redirect the archive's
    /// copy loads in place.
    fn thread_404(&mut self, cx: &mut Context<Self>) {
        self.upd.updater.in_flight = false;
        self.upd.dead_404 = true;
        self.upd.page = ThreadPageStatus::Dead;
        self.list.remeasure_items(0..1);
        cx.emit(ThreadEvent::Meta {
            subject: None,
            dead: true,
        });
        if self.env.settings.archive_redirect {
            self.load_archive(cx);
        } else {
            cx.emit(ThreadEvent::Toast(
                "Thread 404'd (pruned or deleted); auto-update stopped".to_owned(),
                false,
            ));
        }
    }

    fn lookup_page(&mut self, cx: &mut Context<Self>) {
        let (core, handle) = {
            let s = self.shared.borrow();
            (s.core.clone(), s.runtime.clone())
        };
        let (Some(core), Some(handle)) = (core, handle) else {
            return;
        };
        self.upd.page_in_flight = true;
        let (board, no) = (self.board.clone(), self.thread_no);
        let task = crate::runtime::spawn_on(&handle, async move {
            core.get_catalog(board, false)
                .await
                .map(|c| thread_page_info(&c.pages, no))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |v, cx| {
                v.upd.page_in_flight = false;
                let info = match result {
                    Ok(info) => {
                        if !matches!(v.upd.page, ThreadPageStatus::Dead) {
                            v.upd.page =
                                info.map_or(ThreadPageStatus::Unknown, ThreadPageStatus::Live);
                        }
                        info
                    }
                    Err(_) => None,
                };
                let ms = page_refresh_ms(info, v.env.settings.purge_position);
                v.upd.next_page_lookup = Some(Instant::now() + Duration::from_millis(ms));
                v.emit_header_if_changed(cx);
            });
        })
        .detach();
    }

    /// The tab was shown or hidden (`set_active`): background tabs don't poll; coming back
    /// after more than an interval updates right away (main.ts `switchTabs`).
    pub(super) fn activity_changed(&mut self, cx: &mut Context<Self>) {
        if !self.active {
            self.upd.hidden_since = Some(Instant::now());
            self.flush_read_state();
            return;
        }
        let interval = self.interval();
        let away = self
            .upd
            .hidden_since
            .take()
            .map_or(Duration::ZERO, |t| t.elapsed());
        self.upd.reported = None;
        self.upd.read_probe = None;
        self.upd.last_header = None;
        if self.can_update() && interval > 0 && !self.upd.updater.paused {
            if away > Duration::from_secs(u64::from(interval)) {
                self.update_now(false, cx);
            } else {
                self.upd.updater.countdown = interval;
            }
        }
        self.emit_header_if_changed(cx);
    }

    /// Settings that the updater, unread line or pruning read changed.
    pub(super) fn settings_changed(&mut self, old: &AppSettings, cx: &mut Context<Self>) {
        let s = Rc::clone(&self.env.settings);
        if s.unread_line != old.unread_line
            && let Some(t) = self.upd.unread.as_mut()
        {
            t.set_show_line(s.unread_line);
        }
        if s.auto_update_secs != old.auto_update_secs {
            self.upd.updater.restart(self.interval());
        }
        if s.prune_all_threads != old.prune_all_threads {
            let sticky = self
                .data
                .as_ref()
                .and_then(|d| d.op())
                .is_some_and(|op| op.post.sticky == Some(1));
            self.upd.prune_on = pruning_default(sticky, s.prune_all_threads);
        }
        if s.reply_pruning != old.reply_pruning
            || s.max_replies != old.max_replies
            || s.prune_all_threads != old.prune_all_threads
        {
            self.rows_dirty = true;
            self.list.remeasure_items(0..1);
        }
        if s.stats_page_count && !old.stats_page_count {
            self.upd.next_page_lookup = Some(Instant::now());
        }
        self.upd.reported = None;
        self.upd.read_probe = None;
        self.emit_header_if_changed(cx);
    }

    // ------------------------------------------------------------- pruning --

    /// The prune summary / `[Show last N]`: flips this thread's Reply Pruning.
    pub fn toggle_prune(&mut self, cx: &mut Context<Self>) {
        self.upd.prune_on = !self.upd.prune_on;
        self.rows_dirty = true;
        self.list.remeasure_items(0..1);
        cx.notify();
    }

    pub(crate) fn prune_on(&self) -> bool {
        self.upd.prune_on
    }

    // -------------------------------------------------------- rows / scroll --

    /// Replaces the rows after a delta update with one `ListState::splice` of the changed
    /// middle, so measured heights and the scroll anchor stay; earlier posts whose content
    /// changed are remeasured in place.
    pub(super) fn splice_rows(
        &mut self,
        rows: Vec<super::Row>,
        touched: &[u64],
        data: &ThreadData,
    ) {
        let Some(plan) = splice_plan(&self.rows, &rows) else {
            self.remeasure_posts(touched, data);
            return;
        };
        let items = plan.offset(1);
        let top = self.list.logical_scroll_top();
        if anchor_after_splice(top.item_ix, items).is_none() {
            // The row at the top of the viewport itself changed: re-anchor by post number.
            self.reset_rows(rows, data);
            return;
        }
        self.rows = Rc::new(rows);
        self.list.splice(items.old_range(), items.inserted);
        self.remeasure_posts(touched, data);
    }

    /// Marks the rows of `posts` (and the toolbar) for remeasuring.
    pub(super) fn remeasure_posts(&mut self, posts: &[u64], data: &ThreadData) {
        self.list.remeasure_items(0..1);
        for &no in posts {
            if let Some(ix) = self.rows.iter().position(|r| data.posts[r.post].no() == no) {
                self.list.remeasure_items(ix + 1..ix + 2);
            }
        }
    }

    /// XT "Scroll to Last Read Post": the unread line (first unread post), else the last
    /// read post at the bottom of the viewport.
    pub(super) fn scroll_to_last_read(&mut self) {
        let Some(data) = self.data.clone() else {
            return;
        };
        let Some(target) = self
            .upd
            .unread
            .as_ref()
            .and_then(UnreadTracker::scroll_target)
        else {
            return;
        };
        match target {
            Ok(first_unread) => {
                if let Some(row) = row_for_post(&self.rows, &data, first_unread) {
                    self.list.scroll_to(ListOffset {
                        item_ix: row + 1,
                        offset_in_item: px(0.),
                    });
                }
            }
            Err(last_read) => {
                if let Some(row) = row_for_post(&self.rows, &data, last_read) {
                    self.list.scroll_to_reveal_item(row + 1);
                }
            }
        }
    }

    /// XT "Mark thread read" (`Ctrl+0`).
    pub fn mark_read(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(t) = self.upd.unread.as_mut() else {
            return false;
        };
        t.mark_all_read();
        self.upd.reported = None;
        self.upd.read_probe = None;
        self.queue_save(cx);
        cx.notify();
        true
    }

    /// "Scroll to new posts": the unread line, if there is one.
    pub fn scroll_to_new_posts(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(no) = self.upd.line_before() else {
            return false;
        };
        let Some(data) = self.data.clone() else {
            return false;
        };
        match row_for_post(&self.rows, &data, no) {
            Some(row) => {
                self.list.scroll_to(ListOffset {
                    item_ix: row + 1,
                    offset_in_item: px(0.),
                });
                cx.notify();
                true
            }
            None => false,
        }
    }

    // -------------------------------------------------------------- unread --

    /// After the rows are up to date: window focus changes, auto scroll, the unread line's
    /// rows and the read pass.
    pub(super) fn after_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let window_active = window.is_window_active();
        if window_active != self.upd.window_active {
            self.upd.window_active = window_active;
            let interval = self.interval();
            // XT: back in front resets the backoff and updates when an interval has passed.
            if window_active
                && self.active
                && self.can_update()
                && interval > 0
                && !self.upd.updater.paused
            {
                self.upd.updater.outdate = 0;
                let stale = self
                    .upd
                    .last_update
                    .is_none_or(|t| t.elapsed() > Duration::from_secs(u64::from(interval)));
                if stale {
                    self.update_now(false, cx);
                } else {
                    self.upd.updater.countdown = self.upd.updater.countdown.min(interval);
                }
            }
        }
        let Some(data) = self.data.clone() else {
            return;
        };
        if self.rows.is_empty() {
            return;
        }
        if let Some(target) = self.upd.pending_auto_scroll.take() {
            match target {
                None => self.list.scroll_to_end(),
                Some(no) => {
                    if let Some(row) = row_for_post(&self.rows, &data, no) {
                        self.list.scroll_to(ListOffset {
                            item_ix: row + 1,
                            offset_in_item: px(0.),
                        });
                    }
                }
            }
        }
        let line = self.upd.line_before();
        if line != self.upd.line_drawn {
            let mut posts: Vec<u64> = Vec::new();
            posts.extend(self.upd.line_drawn);
            posts.extend(line);
            self.upd.line_drawn = line;
            self.remeasure_posts(&posts, &data);
        }
        if self.active {
            self.read_pass(&data, window, cx);
        }
    }

    /// Reads the posts whose bottom edge is on screen; reports counts, queues the save.
    fn read_pass(&mut self, data: &ThreadData, window: &mut Window, cx: &mut Context<Self>) {
        if self.upd.unread.is_none() {
            return;
        }
        let vb = self.list.viewport_bounds();
        if vb.size.height <= px(0.) {
            return;
        }
        let top = self.list.logical_scroll_top();
        let probe = (
            top.item_ix,
            top.offset_in_item.as_f32() as i32,
            self.rows.len(),
            vb.size.height.as_f32() as i32,
            Rc::as_ptr(&self.rows) as usize,
            data.posts.len(),
        );
        let same = self.upd.read_probe == Some(probe);
        if same && self.upd.reported.is_some() {
            return;
        }
        let bottom = vb.origin.y + vb.size.height + px(1.);
        let mut through = top.item_ix as isize - 1;
        // A row on screen not measured yet (the list lays out after `render`): read again
        // next frame.
        let mut unmeasured = false;
        if !same {
            for ix in top.item_ix..=self.rows.len() {
                match self.list.bounds_for_item(ix) {
                    Some(b) if b.origin.y + b.size.height <= bottom => through = ix as isize,
                    Some(_) => break,
                    None => {
                        unmeasured = true;
                        break;
                    }
                }
            }
        }
        let row_of: HashMap<u64, usize> = self
            .rows
            .iter()
            .enumerate()
            .map(|(i, r)| (data.posts[r.post].no(), i))
            .collect();
        let your = Rc::clone(&self.your);
        let quotes_you = |no: u64| {
            data.get(no)
                .is_some_and(|tp| tp.parsed.quoted_nos.iter().any(|q| your.contains(q)))
        };
        let Some(tracker) = self.upd.unread.as_mut() else {
            return;
        };
        let mut moved = false;
        if !same {
            let change = tracker.read(|no| match row_of.get(&no) {
                None => PostVis::Gone,
                Some(&r) if (r as isize) < through => PostVis::Read,
                Some(_) => PostVis::Below,
            });
            moved = change.last_read_moved;
            if unmeasured {
                window.request_animation_frame();
            } else {
                self.upd.read_probe = Some(probe);
            }
        }
        let counts = tracker.counts(|no| !row_of.contains_key(&no), quotes_you);
        if self.upd.reported != Some(counts) {
            self.upd.reported = Some(counts);
            cx.emit(ThreadEvent::Unread {
                count: counts.0,
                quoting_you: counts.1,
            });
            moved = true;
        }
        if moved {
            self.queue_save(cx);
        }
    }

    /// Saves the read position (and the watcher's progress) a second after it last moved.
    fn queue_save(&mut self, cx: &mut Context<Self>) {
        let Some(t) = self.upd.unread.as_ref() else {
            return;
        };
        let last = t.last_read_no();
        if last == 0 {
            return;
        }
        let unread = self.upd.reported.map_or(0, |c| c.0) as u32;
        let scroll_y = f64::from(-self.list.scroll_px_offset_for_scrollbar().y.as_f32()).max(0.0);
        self.upd.save_pending = Some((last, scroll_y, unread));
        self.upd.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SAVE_DELAY).await;
            let _ = this.update(cx, |v, _| v.flush_read_state());
        }));
    }

    /// Writes a pending read position now (`read_state`, like the Tauri app; XT Remember
    /// Last Read Post off stores nothing) and the watched thread's progress.
    pub(super) fn flush_read_state(&mut self) {
        let Some((last, scroll_y, unread)) = self.upd.save_pending.take() else {
            return;
        };
        self.upd.save_task = None;
        let (core, handle) = {
            let s = self.shared.borrow();
            (s.core.clone(), s.runtime.clone())
        };
        let (Some(core), Some(handle)) = (core, handle) else {
            return;
        };
        let remember = self.env.settings.remember_last_read;
        let (board, no) = (self.board.clone(), self.thread_no);
        handle.spawn(async move {
            if remember {
                let _ = core
                    .save_read_state(board.clone(), no, last, scroll_y)
                    .await;
            }
            let _ = core.set_watched_progress(board, no, last, unread).await;
        });
    }

    // -------------------------------------------------------------- render --

    /// The 404 panel (nothing loaded): archive, retry, back, and the archives' sites.
    pub(super) fn render_not_found(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.env.theme.palette();
        let button = |id: &'static str, label: String| {
            div()
                .id(id)
                .px(px(8.0))
                .py(px(2.0))
                .border_1()
                .border_color(p.border_strong.to_gpui())
                .rounded(px(3.0))
                .text_color(p.text_link.to_gpui())
                .cursor_pointer()
                .hover(|s| s.bg(p.bg_hover.to_gpui()))
                .child(label)
        };
        let loading = self.upd.archive_loading;
        let mut actions = div().flex().flex_row().flex_wrap().gap(px(6.0)).child(
            button(
                "nf-archive",
                if loading {
                    "Loading from Archive\u{2026}".to_owned()
                } else {
                    "Load from Archive (FoolFuuka)".to_owned()
                },
            )
            .on_click(cx.listener(|v, _, _, cx| v.load_archive(cx))),
        );
        actions = actions
            .child(
                button("nf-retry", "Retry".to_owned())
                    .on_click(cx.listener(|v, _, _, cx| v.retry_live(cx))),
            )
            .child(
                button(
                    "nf-back",
                    format!("\u{2190} Back to /{}/ Catalog", self.board),
                )
                .on_click(cx.listener(|v, _, _, cx| v.return_to_board(cx))),
            );
        let links = archive::archive_links_for(&self.board, Some(self.thread_no), None, None, None);
        let mut ext = div().flex().flex_row().flex_wrap().gap(px(8.0));
        for (i, link) in links.into_iter().enumerate() {
            let url = link.url.clone();
            ext =
                ext.child(
                    div()
                        .id(("nf-ext", i))
                        .text_color(p.text_link.to_gpui())
                        .cursor_pointer()
                        .hover(|s| s.underline())
                        .tooltip(tooltip(format!("Open {} in the browser", link.url), p))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.send(ThreadEvent::OpenUrl(url.clone()), cx)
                        }))
                        .child(link.name),
                );
        }
        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(div().text_color(p.text_error.to_gpui()).child(format!(
                "Thread /{}/ #{} returned 404 (pruned or deleted).",
                self.board, self.thread_no
            )))
            .child(actions);
        if let Some(e) = &self.upd.archive_error {
            col = col.child(
                div()
                    .text_color(p.text_muted.to_gpui())
                    .child(format!("Archive: {e}")),
            );
        }
        col = col.child(ext);
        div()
            .flex_1()
            .flex()
            .justify_center()
            .pt(px(40.0))
            .px(px(layout::APP_CONTENT_PADDING_X_PX + 12.0))
            .child(col)
            .into_any_element()
    }
}
