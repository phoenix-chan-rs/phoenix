//! The thread view of a tab (`ThreadView` in `src/thread.ts`, Step 4.1).
//!
//! * Data: `AppCore::get_thread` (chan-api cache + rate limiter) plus your posts, hidden posts
//!   and hidden poster IDs, fetched together on the Tokio runtime; comments are parsed there
//!   too ([`ThreadData::from_posts`]).
//! * Layout: a GPUI `list` (variable-height rows; GPUI measures the rows on screen plus an
//!   overdraw band and keeps their heights, so only visible posts are built each frame). Item
//!   0 is the thread toolbar, then one row per visible post or stub, then a bottom spacer.
//!   [`HeightCache`] keeps measured heights by post across list resets (filters, stubs) so the
//!   post at the top of the viewport stays put.
//! * Posts: [`crate::post_view`] draws the XT post layout; comments go through the reusable
//!   [`crate::comment_render`] (links, spoilers, selection).
//!
//! Quotes (Step 4.2): hovering a quote or backlink shows a floating preview that follows the
//! pointer (kept on screen by [`place_preview`]) and outlines the target post in the list
//! (`.qphl`, border only); a click inlines the target under the link per XT "Inline Quotes" /
//! "Inline Cross-thread Quotes Only" (recursive, see [`InlineState`]), with XT Forward Hiding
//! for inlined backlinks. Dead quotes are looked up in the board's archives (XT Resurrect
//! Quotes) and cross-thread quotes fetch their thread, both off the UI thread with loading /
//! not found states ([`FetchCache`]). `[Threading]` / Shift+T toggles XT Quote Threading.
//!
//! Media (Step 4.3): a thumbnail click expands the original inline ([`ThreadView::toggle_expand`],
//! drawn by [`crate::media_view`]: images, animated GIFs, libmpv videos, sound posts), `[Expand
//! All]` / `E` open every file per XT's Expand options, hovering a thumbnail shows the image
//! hover, and the active thread tab drives XT Image Prefetching.
//!
//! Updates (Step 4.4, [`updater`]): a per-tab auto-updater (XT interval, Optional Increase
//! backoff, paused in background tabs) fetches the thread, diffs it off the UI thread and
//! splices only the changed rows into the list, so the viewport never moves; unread line,
//! unread / (You) counts for the tab label, remembered last read post, thread stats, Reply
//! Pruning, Mark New IPs, and the FoolFuuka fallback when the thread 404s
//! ([`crate::thread_source`]).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use app_core::links::{ParsedArchiveUrl, parse_archive_or_chan_url};
use app_core::tabs::Route;
use chan_api::Post;
use filters::XtMatch;
use gpui::{
    AnyElement, App, BoxShadow, ClipboardItem, Context, EventEmitter, IntoElement, ListAlignment,
    ListOffset, ListState, Modifiers, MouseButton, MouseMoveEvent, ParentElement, Pixels, Point,
    Render, RenderImage, Styled, Task, WeakEntity, Window, anchored, canvas, deferred, div, list,
    point, prelude::*, px,
};
use storage::{AppSettings, HiddenPost, HiddenPosterId};

use crate::catalog_view::{CatalogEnv, SharedState};
use crate::comment_render::{
    CommentInteraction, CommentLayout, CommentOptions, LinkTarget, Repaint, SharedInteraction,
    selected_text,
};
use crate::flags::FlagStore;
use crate::frame_stats::{AUTOSCROLL_ENV, EXPAND_ALL_ENV, FRAME_LOG_ENV, FrameStats};
use crate::media_model::{
    self, ExpandCandidate, IMAGE_HOVER_DELAY_MS, MediaKind, anchor_after_contract,
    expand_all_targets, scroll_into_view_delta,
};
use crate::media_view::{self, MediaCtx, MediaFile, MediaHost};
use crate::quote_model::{
    ClickInputs, Fetch, FetchCache, INLINE_KEY_BIT, InlineSlot, InlineState, InlineTarget,
    MAX_CACHED_ARCHIVED, MAX_CACHED_THREADS, PREVIEW_MARGIN_PX, QuoteClick, archive_error,
    archive_search_route, next_quoting_you, place_preview, preview_max_width, quote_click,
};
use crate::theme::{PAGE_FONT_FAMILY, PAGE_FONT_SIZE_PX, ThemePalette, layout};
use crate::thread_model::{
    DEFAULT_ROW_HEIGHT_PX, HeightCache, Hiding, HidingInputs, Row, RowKind, ThreadData,
    ThreadStats, arranged_rows, compute_hiding, evaluate_post_filters, evaluate_post_filters_from,
    local_utc_offset_secs, now_ms, row_for_post,
};

mod menu_hooks;
mod updater;

pub use updater::{HeaderStatus, StatusBanner};

/// Comment layouts by post number.
pub(crate) type ThreadLayouts = Rc<RefCell<HashMap<u64, Rc<CommentLayout>>>>;

/// Rows rendered beyond the viewport.
const OVERDRAW_PX: f32 = 800.0;
pub(crate) const SCROLLBAR_WIDTH_PX: f32 = 10.0;

/// Flag images shared by all thread views.
pub type SharedFlags = Rc<RefCell<FlagStore<Arc<RenderImage>>>>;

/// What the thread view asks the shell to do.
#[derive(Debug, Clone)]
pub enum ThreadEvent {
    /// Tab spinner on/off.
    Loading(bool),
    /// Tab label hint and dead/archived state.
    Meta {
        subject: Option<String>,
        dead: bool,
    },
    /// Open a thread (or catalog) in this tab (`new_tab: None`) or a new one (`Some(bg)`),
    /// scrolled to `jump` when given.
    Open {
        route: Route,
        new_tab: Option<bool>,
        hint: Option<String>,
        jump: Option<u64>,
    },
    /// Open a URL in the system browser.
    OpenUrl(String),
    Toast(String, bool),
    ToggleWatch(Box<Post>),
    /// `[Threading]`: flip XT Quote Threading (a saved setting).
    ToggleThreading,
    /// Open the `▼` post menu or run one of its actions (hosted by the shell).
    PostMenu(Box<crate::post_menu::PostMenuRequest>),
    /// Unread posts and unread posts quoting you changed (tab label, window title).
    Unread {
        count: usize,
        quoting_you: usize,
    },
    /// The header's thread stats or updater pill changed.
    Header,
    /// The next `Open` of this thread should use `policy` (archive links, dead quotes).
    ArchiveHint {
        board: String,
        thread_no: u64,
        policy: crate::thread_source::ArchivePolicy,
    },
    /// Click on a post number: quote it in the Quick Reply (Step 5.4), with the comment text
    /// that was selected in that post when the click started.
    QuoteInQr {
        board: String,
        thread_no: u64,
        post_no: u64,
        selection: Option<String>,
    },
    /// Open the fullscreen gallery (Step 5.1), optionally starting at `post_no`.
    OpenGallery(Option<u64>),
    /// Thread posts changed (initial load or updater delta): sync open gallery if any.
    MediaUpdated,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LoadState {
    Idle,
    Loading,
    Loaded,
    Failed { message: String, not_found: bool },
}

/// `PHOENIX_AUTOSCROLL=<secs>`: scroll down, then back up, logging frame times.
struct AutoScroll {
    secs: f32,
    started: Option<Instant>,
    done: bool,
}

/// Everything a row needs to draw itself, shared by the list's item closure for one frame.
pub(crate) struct ThreadFrame {
    pub board: String,
    pub thread_no: u64,
    pub data: Arc<ThreadData>,
    pub rows: Rc<Vec<Row>>,
    pub hiding: Rc<Hiding>,
    pub revealed: Rc<HashSet<u64>>,
    pub your: Rc<HashSet<u64>>,
    pub checked: Rc<HashSet<u64>>,
    pub settings: Rc<AppSettings>,
    pub palette: &'static ThemePalette,
    pub watched: bool,
    pub highlighted: Option<u64>,
    pub selected: Option<u64>,
    pub tz_offset: i64,
    pub now_ms: i64,
    pub frame: u64,
    pub stats: ThreadStats,
    /// The unread line is drawn above this post's row.
    pub line_before: Option<u64>,
    /// XT Mark New IPs labels.
    pub ip_marks: Rc<HashMap<u64, app_core::xt_config::IpMark>>,
    /// Reply Pruning summary under the OP.
    pub prune_summary: Option<String>,
    /// Archived / 404 banner in the toolbar.
    pub banner: Option<StatusBanner>,
    /// This thread's Reply Pruning toggle.
    pub prune_on: bool,
    pub layouts: Rc<RefCell<HashMap<u64, Rc<CommentLayout>>>>,
    pub comment_options: CommentOptions,
    pub interaction: SharedInteraction,
    pub shared: SharedState,
    pub flags: SharedFlags,
    pub view: WeakEntity<ThreadView>,
    pub repaint: Repaint,
    pub inlines: Rc<InlineState>,
    /// The list post outlined by XT Quote Highlighting (`.qphl`).
    pub quote_target: Option<u64>,
    pub archived: SharedArchived,
    pub cross: SharedCross,
    /// Comment layouts of posts from outside the thread (by [`archived_layout_id`] /
    /// [`cross_layout_id`]).
    pub remote_layouts: Rc<RefCell<HashMap<u64, Rc<CommentLayout>>>>,
    /// Layouts drawn for render keys other than a plain list post (inlined copies, comments
    /// split around inline quotes); `selected_text` copies from these.
    pub shown: Rc<RefCell<HashMap<u64, Rc<CommentLayout>>>>,
    /// Expanded files, animations, players and the image hover (Step 4.3).
    pub media: Rc<RefCell<MediaHost>>,
}

/// A rendered instance of a post: its render key (the post number in the list,
/// [`InlineSlot::child_key`] when inlined), the post numbers it is inlined inside (itself
/// included; XT's ancestor chain guarding against inlining a post inside itself) and its
/// nesting depth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostHost {
    pub key: u64,
    pub chain: Rc<Vec<u64>>,
    pub depth: usize,
}

/// Render key of hover previews (one at a time; never interactive).
const PREVIEW_KEY: u64 = INLINE_KEY_BIT | 0x5052_4556_0000_0000;

impl PostHost {
    pub fn list(no: u64) -> Self {
        Self {
            key: no,
            chain: Rc::new(vec![no]),
            depth: 0,
        }
    }

    pub fn preview(no: u64) -> Self {
        Self {
            key: PREVIEW_KEY,
            chain: Rc::new(vec![no]),
            depth: 0,
        }
    }

    /// The host of post `no` inlined at `slot` of this one.
    pub fn child(&self, slot: InlineSlot, no: u64) -> Self {
        let mut chain = (*self.chain).clone();
        chain.push(no);
        Self {
            key: slot.child_key(),
            chain: Rc::new(chain),
            depth: self.depth + 1,
        }
    }
}

/// What the hover preview shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewTarget {
    /// A post of this thread.
    Post(u64),
    /// The archived copy of a dead quote.
    Archived(u64),
    /// A post of another thread.
    Cross {
        board: String,
        thread_no: u64,
        post_no: u64,
    },
}

/// The link the pointer is on (hover-out of another link must not hide this one's preview).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoverSource {
    Comment { key: u64, block: usize },
    Backlink { key: u64, src: u64 },
}

#[derive(Debug, Clone)]
struct HoverPreview {
    source: HoverSource,
    target: PreviewTarget,
    pointer: Point<Pixels>,
}

/// A post found in the archives (XT Resurrect Quotes), parsed as a one-post thread.
#[derive(Debug)]
pub struct ArchivedCopy {
    pub archive_name: String,
    pub url: String,
    /// The thread the post belongs to.
    pub thread_no: u64,
    pub data: Arc<ThreadData>,
}

pub type SharedArchived = Rc<RefCell<FetchCache<u64, Arc<ArchivedCopy>>>>;
pub type SharedCross = Rc<RefCell<FetchCache<(String, u64), Arc<ThreadData>>>>;

/// A dead-quote click waiting for its archive lookup.
struct PendingDead {
    no: u64,
    slot: InlineSlot,
    new_tab: Option<bool>,
}

fn remote_id(parts: impl Hash) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    parts.hash(&mut h);
    h.finish() | INLINE_KEY_BIT
}

/// Layout cache key of the archived copy of `/board/no`.
pub fn archived_layout_id(board: &str, no: u64) -> u64 {
    remote_id(("archived", board, no))
}

/// Layout cache key of a cross-thread post.
pub fn cross_layout_id(board: &str, thread_no: u64, post_no: u64) -> u64 {
    remote_id(("cross", board, thread_no, post_no))
}

/// One thread tab.
pub struct ThreadView {
    pub board: String,
    pub thread_no: u64,
    shared: SharedState,
    flags: SharedFlags,
    env: CatalogEnv,
    state: LoadState,
    data: Option<Arc<ThreadData>>,
    your: Rc<HashSet<u64>>,
    manual: Rc<HashMap<u64, HiddenPost>>,
    poster_ids: Rc<HashMap<String, HiddenPosterId>>,
    matches: Rc<Vec<Option<XtMatch>>>,
    /// `(filters_gen, data_gen, filter_stubs, your posts)` the matches are for (posts an
    /// update appended are evaluated on their own).
    matches_key: Option<(u64, u64, bool, usize)>,
    hiding: Rc<Hiding>,
    hiding_dirty: bool,
    revealed: HashSet<u64>,
    rows: Rc<Vec<Row>>,
    rows_dirty: bool,
    layouts: Rc<RefCell<HashMap<u64, Rc<CommentLayout>>>>,
    /// `(env version, your posts, data_gen)` the cached comment layouts are for.
    layouts_key: (u64, usize, u64),
    /// Bumped on every full (re)load; delta updates keep it.
    data_gen: u64,
    /// Step 4.4 updater, unread, pruning and archive state.
    upd: updater::UpdState,
    interaction: SharedInteraction,
    /// The comment selection a mouse press just cleared, as `(post, text)`: clicking a post
    /// number quotes the text selected in that post (Step 5.4).
    pressed_selection: Rc<RefCell<Option<(u64, String)>>>,
    list: ListState,
    /// Back / Forward position waiting for the rows (`scroll_restore`).
    restore: crate::scroll_restore::ScrollRestore,
    heights: HeightCache,
    highlighted: Option<u64>,
    selected: Option<u64>,
    checked: HashSet<u64>,
    pending_jump: Option<u64>,
    tz_offset: i64,
    fetch_task: Option<Task<()>>,
    frame_log: bool,
    stats: FrameStats,
    autoscroll: Option<AutoScroll>,
    scroll_drag: bool,
    inlines: Rc<InlineState>,
    hover: Option<HoverPreview>,
    /// Size of the preview measured when it was last painted.
    preview_size: Rc<Cell<Option<(f32, f32)>>>,
    /// List scroll position when the preview was last drawn (scrolling hides it).
    preview_scroll: Option<ListOffset>,
    archived: SharedArchived,
    cross: SharedCross,
    remote_layouts: Rc<RefCell<HashMap<u64, Rc<CommentLayout>>>>,
    shown: Rc<RefCell<HashMap<u64, Rc<CommentLayout>>>>,
    pending_dead: Option<PendingDead>,
    /// Selection cleared by the last left click (Step 5.3, Filter → Comment selection).
    menu_selection: menu_hooks::SelectionStash,
    media: Rc<RefCell<MediaHost>>,
    /// XT "Scroll into view": bring this expanded file's bottom on screen once it is painted.
    pending_into_view: Option<u64>,
    /// List scroll position when the image hover was last drawn (scrolling hides it).
    image_hover_scroll: Option<ListOffset>,
    /// The tab shows this view (players play, prefetching runs).
    active: bool,
    /// `PHOENIX_EXPAND_ALL`: press `[Expand All]` once loaded (perf smoke test).
    expand_all_on_load: bool,
}

impl EventEmitter<ThreadEvent> for ThreadView {}

impl ThreadView {
    /// The list position, saved into the tab's history when the tab navigates away.
    pub fn scroll_position(&self) -> gpui::ListOffset {
        self.list.logical_scroll_top()
    }

    /// Back / Forward: return to a saved position once the rows are in.
    pub fn restore_scroll(&mut self, offset: gpui::ListOffset, cx: &mut Context<Self>) {
        self.restore.set(offset);
        cx.notify();
    }

    /// `▲` / `▼`: jump to the top or bottom of the page.
    pub fn scroll_to_edge(&mut self, top: bool, cx: &mut Context<Self>) {
        crate::scroll_restore::scroll_list_to_edge(&self.list, top);
        cx.notify();
    }
    #[allow(clippy::too_many_arguments)] // the shell's per-tab inputs
    pub fn new(
        board: &str,
        thread_no: u64,
        shared: SharedState,
        flags: SharedFlags,
        env: CatalogEnv,
        jump: Option<u64>,
        archive_first: Option<crate::thread_source::ArchivePolicy>,
        cx: &mut Context<Self>,
    ) -> Self {
        let autoscroll = std::env::var(AUTOSCROLL_ENV)
            .ok()
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|s| *s > 0.0)
            .map(|secs| AutoScroll {
                secs,
                started: None,
                done: false,
            });
        let mut view = Self {
            board: board.to_owned(),
            thread_no,
            shared,
            flags,
            env,
            state: LoadState::Idle,
            data: None,
            your: Rc::new(HashSet::new()),
            manual: Rc::new(HashMap::new()),
            poster_ids: Rc::new(HashMap::new()),
            matches: Rc::new(Vec::new()),
            matches_key: None,
            hiding: Rc::new(Hiding::default()),
            hiding_dirty: true,
            revealed: HashSet::new(),
            rows: Rc::new(Vec::new()),
            rows_dirty: true,
            layouts: Rc::new(RefCell::new(HashMap::new())),
            layouts_key: (0, 0, 0),
            data_gen: 0,
            upd: updater::UpdState::new(archive_first),
            interaction: Rc::new(RefCell::new(CommentInteraction::default())),
            pressed_selection: Rc::new(RefCell::new(None)),
            list: ListState::new(1, ListAlignment::Top, px(OVERDRAW_PX)),
            restore: Default::default(),
            heights: HeightCache::default(),
            highlighted: None,
            selected: None,
            checked: HashSet::new(),
            pending_jump: jump,
            tz_offset: local_utc_offset_secs(),
            fetch_task: None,
            frame_log: std::env::var_os(FRAME_LOG_ENV).is_some() || autoscroll.is_some(),
            stats: FrameStats::default(),
            autoscroll,
            scroll_drag: false,
            inlines: Rc::new(InlineState::default()),
            hover: None,
            preview_size: Rc::new(Cell::new(None)),
            preview_scroll: None,
            archived: Rc::new(RefCell::new(FetchCache::new(MAX_CACHED_ARCHIVED))),
            cross: Rc::new(RefCell::new(FetchCache::new(MAX_CACHED_THREADS))),
            remote_layouts: Rc::new(RefCell::new(HashMap::new())),
            shown: Rc::new(RefCell::new(HashMap::new())),
            pending_dead: None,
            menu_selection: Default::default(),
            media: Rc::new(RefCell::new(MediaHost::new(cx))),
            pending_into_view: None,
            image_hover_scroll: None,
            active: true,
            expand_all_on_load: std::env::var_os(EXPAND_ALL_ENV).is_some(),
        };
        view.fetch(false, cx);
        view.start_ticker(cx);
        view
    }

    pub fn is_for(&self, board: &str, thread_no: u64) -> bool {
        self.board == board && self.thread_no == thread_no
    }

    pub fn is_loading(&self) -> bool {
        self.state == LoadState::Loading
    }

    /// New settings / watcher data from the shell.
    pub fn set_env(&mut self, env: CatalogEnv, cx: &mut Context<Self>) {
        // The board title differs per board under the same settings version.
        if env.version == self.env.version && env.board_title == self.env.board_title {
            return;
        }
        let old = Rc::clone(&self.env.settings);
        let stubs_changed = env.settings.filter_stubs != old.filter_stubs
            || env.settings.recursive_hiding != old.recursive_hiding;
        let arrangement_changed = env.settings.quote_threading != old.quote_threading
            || env.settings.forward_hiding != old.forward_hiding
            || env.settings.fappe_tyme != old.fappe_tyme;
        self.env = env;
        if stubs_changed {
            self.hiding_dirty = true;
        }
        if arrangement_changed {
            self.rows_dirty = true;
        }
        self.settings_changed(&old, cx);
        cx.notify();
    }

    /// The engine finished loading after this view was created.
    pub fn engine_ready(&mut self, cx: &mut Context<Self>) {
        if self.data.is_none() {
            self.fetch(false, cx);
        }
    }

    /// Header "Refresh" / updater pill / XT "Update": a delta update of a loaded live thread;
    /// a full load when nothing is loaded yet (or the thread 404'd: retry).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        {
            let mut s = self.shared.borrow_mut();
            s.thumbs.clear_failed();
            s.full.clear_failed();
        }
        if self.data.is_none() {
            self.fetch(true, cx);
        } else {
            self.update_now(true, cx);
        }
    }

    /// Filters changed (shell reloaded them).
    pub fn filters_changed(&mut self, cx: &mut Context<Self>) {
        self.matches_key = None;
        cx.notify();
    }

    /// Full load (first open, retry): 4chan, or the archive per the tab's [`ArchivePolicy`]
    /// (`crate::thread_source::run_load`).
    fn fetch(&mut self, force: bool, cx: &mut Context<Self>) {
        let (core, handle) = {
            let s = self.shared.borrow();
            (s.core.clone(), s.runtime.clone())
        };
        let (Some(core), Some(handle)) = (core, handle) else {
            self.state = LoadState::Loading;
            return;
        };
        if self.data.is_none() {
            self.state = LoadState::Loading;
        }
        cx.emit(ThreadEvent::Loading(true));
        let board = self.board.clone();
        let no = self.thread_no;
        let started = Instant::now();
        let policy = self.upd.load_policy(&self.env.settings);
        let task = crate::runtime::spawn_on(&handle, async move {
            let fetcher = crate::thread_source::CoreFetcher(core.clone());
            let (outcome, your, hidden, pids, read) = tokio::join!(
                crate::thread_source::run_load(&fetcher, &board, no, force, policy),
                core.list_your_posts(board.clone(), Some(no)),
                core.list_hidden_posts(board.clone(), no),
                core.list_hidden_poster_ids(board.clone(), no),
                core.get_read_state(board.clone(), no),
            );
            let loaded = updater::LoadedThread::build(&board, no, outcome);
            (
                loaded,
                your.unwrap_or_default(),
                hidden.unwrap_or_default(),
                pids.unwrap_or_default(),
                read.ok().flatten().map_or(0, |r| r.last_seen_no),
            )
        });
        self.fetch_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                cx.emit(ThreadEvent::Loading(false));
                let Ok((loaded, your, hidden, pids, last_read)) = result else {
                    return;
                };
                view.manual = Rc::new(hidden.into_iter().map(|h| (h.post_no, h)).collect());
                view.poster_ids =
                    Rc::new(pids.into_iter().map(|h| (h.poster_id.clone(), h)).collect());
                view.your = Rc::new(your.into_iter().collect());
                if view.frame_log
                    && let updater::LoadedThread::Ready { data, .. } = &loaded
                {
                    eprintln!(
                        "[phoenix-gui] /{}/ thread {}: {} posts in {} ms{}",
                        view.board,
                        view.thread_no,
                        data.posts.len(),
                        started.elapsed().as_millis(),
                        data.archive_name
                            .as_deref()
                            .map(|a| format!(" (archive: {a})"))
                            .unwrap_or_default()
                    );
                }
                view.apply_load(loaded, last_read, cx);
                cx.emit(ThreadEvent::MediaUpdated);
                cx.notify();
            });
        }));
    }

    // ----------------------------------------------------------------- model --

    /// Recomputes filter matches, hiding and rows when their inputs changed.
    fn ensure_model(&mut self) {
        let Some(data) = self.data.clone() else {
            return;
        };
        let (filters, gen_) = {
            let s = self.shared.borrow();
            (Arc::clone(&s.filters), s.filters_gen)
        };
        let stubs = self.env.settings.filter_stubs;
        let key = (gen_, self.data_gen, stubs, self.your.len());
        if self.matches_key != Some(key) {
            self.matches = Rc::new(evaluate_post_filters(&filters, &data, &self.your, stubs));
            self.matches_key = Some(key);
            self.hiding_dirty = true;
        } else if self.matches.len() < data.posts.len() {
            // Posts appended by an update: only they are evaluated.
            let tail =
                evaluate_post_filters_from(&filters, &data, &self.your, stubs, self.matches.len());
            Rc::make_mut(&mut self.matches).extend(tail);
            self.hiding_dirty = true;
        }
        if self.hiding_dirty {
            self.hiding = Rc::new(compute_hiding(
                &data,
                &HidingInputs {
                    matches: &self.matches,
                    manual: &self.manual,
                    poster_ids: &self.poster_ids,
                    your: &self.your,
                    recursive_hiding: self.env.settings.recursive_hiding,
                    filter_stubs: stubs,
                },
            ));
            self.hiding_dirty = false;
            self.rows_dirty = true;
        }
        let lkey = (self.env.version, self.your.len(), self.data_gen);
        if self.layouts_key != lkey {
            self.layouts.borrow_mut().clear();
            self.remote_layouts.borrow_mut().clear();
            self.shown.borrow_mut().clear();
            self.layouts_key = lkey;
        }
        if self.rows_dirty {
            self.rows_dirty = false;
            let s = &self.env.settings;
            let mut left_out = if s.forward_hiding {
                self.inlines.forwarded()
            } else {
                HashSet::new()
            };
            let pruned = self.upd.compute_pruned(&data, s);
            left_out.extend(pruned.iter().copied());
            if s.fappe_tyme {
                for tp in data.posts.iter().skip(1) {
                    if tp.post.tim.is_none() || tp.post.filedeleted == Some(1) {
                        left_out.insert(tp.no());
                    }
                }
            }
            let rows = arranged_rows(
                &data,
                &self.hiding,
                &self.revealed,
                s.quote_threading,
                &left_out,
            );
            let splice = self.upd.pending_splice.take();
            if rows != *self.rows || self.list.item_count() != rows.len() + 2 {
                match splice {
                    Some(touched)
                        if !self.rows.is_empty()
                            && self.list.item_count() == self.rows.len() + 2 =>
                    {
                        self.splice_rows(rows, &touched, &data)
                    }
                    _ => self.reset_rows(rows, &data),
                }
            } else if let Some(touched) = splice {
                self.remeasure_posts(&touched, &data);
            }
        }
        if let Some(touched) = self.upd.pending_splice.take() {
            self.remeasure_posts(&touched, &data);
        }
    }

    /// Replaces the rows, keeping the post at the top of the viewport (or jumping).
    fn reset_rows(&mut self, rows: Vec<Row>, data: &ThreadData) {
        let top = self.list.logical_scroll_top();
        let anchor = (top.item_ix >= 1)
            .then(|| self.rows.get(top.item_ix - 1))
            .flatten()
            .map(|r| (data.posts[r.post].no(), top.offset_in_item));
        let first_load = self.rows.is_empty();
        self.rows = Rc::new(rows);
        let hint = self.heights.average(DEFAULT_ROW_HEIGHT_PX);
        self.list
            .reset_with_uniform_height(self.rows.len() + 2, px(hint));
        if let Some(jump) = self.pending_jump.take() {
            self.scroll_to_post(jump);
            self.highlighted = Some(jump);
            self.upd.scroll_to_last_read = false;
        } else if first_load && std::mem::take(&mut self.upd.scroll_to_last_read) {
            self.scroll_to_last_read();
        } else if !first_load
            && let Some((no, offset)) = anchor
            && let Some(row) = row_for_post(&self.rows, data, no)
        {
            self.list.scroll_to(ListOffset {
                item_ix: row + 1,
                offset_in_item: offset,
            });
        } else if !first_load && top.item_ix == 0 {
            self.list.scroll_to(top);
        }
    }

    fn scroll_to_post(&mut self, no: u64) -> bool {
        let Some(data) = self.data.clone() else {
            return false;
        };
        match row_for_post(&self.rows, &data, no) {
            Some(row) => {
                self.list.scroll_to(ListOffset {
                    item_ix: row + 1,
                    offset_in_item: px(0.),
                });
                true
            }
            None => false,
        }
    }

    /// Scrolls to a post and flashes it with the `.highlight` background.
    pub fn jump_to_post(&mut self, no: u64, cx: &mut Context<Self>) {
        if self.data.is_none() || !self.rows_ready() {
            self.pending_jump = Some(no);
            return;
        }
        if !self.data.as_ref().is_some_and(|d| d.has(no)) {
            cx.emit(ThreadEvent::Toast(
                format!("No.{no} is not in this thread"),
                false,
            ));
            return;
        }
        if self.scroll_to_post(no) {
            self.highlighted = Some(no);
            cx.notify();
        }
    }

    fn rows_ready(&self) -> bool {
        !self.rows.is_empty()
    }

    /// The selected text of a comment (Ctrl+C, Quick Reply quoting, Filter-by-selection).
    pub fn selected_text(&self) -> Option<String> {
        let sel = self.interaction.borrow().active_selection()?;
        let shown = self.shown.borrow().get(&sel.key).cloned();
        let layout = shown.or_else(|| self.layouts.borrow().get(&sel.key).cloned())?;
        let text = selected_text(&layout, &sel);
        (!text.is_empty()).then_some(text)
    }

    /// A click on post number `no`: asks the shell to quote it in the Quick Reply, with the
    /// text selected in that post (XT `QR.quote`).
    pub fn quote_in_qr(&mut self, no: u64, cx: &mut Context<Self>) {
        let selection = match self.pressed_selection.borrow_mut().take() {
            Some((key, text)) if key == no => Some(text),
            _ => None,
        }
        .or_else(|| {
            let sel = self.interaction.borrow().active_selection()?;
            (sel.key == no).then(|| self.selected_text()).flatten()
        });
        cx.emit(ThreadEvent::QuoteInQr {
            board: self.board.clone(),
            thread_no: self.thread_no,
            post_no: no,
            selection,
        });
    }

    /// `Ctrl+C`: copies the selection; returns whether there was one.
    pub fn copy_selection(&mut self, cx: &mut Context<Self>) -> bool {
        match self.selected_text() {
            Some(text) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                true
            }
            None => false,
        }
    }

    // --------------------------------------------------------------- actions --

    fn has_post(&self, no: u64) -> bool {
        self.data.as_ref().is_some_and(|d| d.has(no))
    }

    /// A click on link `link` of the comment of the rendered post `host`.
    pub fn on_link(
        &mut self,
        host: &PostHost,
        target: &LinkTarget,
        link: u16,
        mods: Modifiers,
        cx: &mut Context<Self>,
    ) {
        let new_tab = (mods.control || mods.platform).then_some(!mods.shift);
        match target {
            LinkTarget::Hash(no) => self.jump_to_post(*no, cx),
            LinkTarget::Quote { no, .. } if self.has_post(*no) => {
                self.quote_clicked(host, InlineSlot::quote(host.key, link), *no, cx)
            }
            LinkTarget::Quote { no, .. }
            | LinkTarget::DeadQuote {
                post_no: Some(no), ..
            } => self.dead_quote_clicked(InlineSlot::quote(host.key, link), *no, new_tab, cx),
            LinkTarget::DeadQuote { post_no: None } => {}
            LinkTarget::CrossThread {
                board,
                thread_no,
                post_no,
            } if *board == self.board && *thread_no == self.thread_no && new_tab.is_none() => {
                if self.has_post(*post_no) {
                    self.quote_clicked(host, InlineSlot::quote(host.key, link), *post_no, cx)
                } else {
                    self.dead_quote_clicked(InlineSlot::quote(host.key, link), *post_no, None, cx)
                }
            }
            LinkTarget::CrossThread {
                board,
                thread_no,
                post_no,
            } => cx.emit(ThreadEvent::Open {
                route: Route::Thread {
                    board: board.clone(),
                    thread_no: *thread_no,
                },
                new_tab,
                hint: None,
                jump: (post_no != thread_no).then_some(*post_no),
            }),
            LinkTarget::Url(href) => self.open_url(href, new_tab, cx),
            LinkTarget::Embed { key, .. } => cx.emit(ThreadEvent::Toast(
                format!("{key} embeds need a web view; use the link to open it in the browser"),
                false,
            )),
        }
    }

    /// Archive / 4chan thread URLs open in a Phoenix tab; other URLs in the browser.
    fn open_url(&mut self, href: &str, new_tab: Option<bool>, cx: &mut Context<Self>) {
        match parse_archive_or_chan_url(href) {
            Some(ParsedArchiveUrl::Thread {
                board,
                thread_no,
                post_no,
                is_archive,
                ..
            }) => {
                if board == self.board && thread_no == self.thread_no {
                    if let Some(no) = post_no {
                        self.jump_to_post(no, cx);
                    }
                    return;
                }
                if is_archive {
                    // An archive link: its copy loads if 4chan has pruned the thread.
                    self.archive_hint(&board, thread_no, cx);
                }
                cx.emit(ThreadEvent::Open {
                    route: Route::Thread { board, thread_no },
                    new_tab,
                    hint: None,
                    jump: post_no,
                });
            }
            Some(ParsedArchiveUrl::Post {
                board,
                post_no,
                url,
                ..
            }) => self.open_archived_post(board, post_no, url, new_tab, cx),
            // FoolFuuka search pages open the native archive search tab.
            Some(ParsedArchiveUrl::Page { url, .. }) => match archive_search_route(&url) {
                Some(route) => cx.emit(ThreadEvent::Open {
                    route,
                    new_tab: Some(new_tab.unwrap_or(false)),
                    hint: None,
                    jump: None,
                }),
                None => cx.emit(ThreadEvent::OpenUrl(url)),
            },
            None => cx.emit(ThreadEvent::OpenUrl(href.to_owned())),
        }
    }

    /// The next open of `/board/thread` falls back to the archive on a 404 even with XT 404
    /// Redirect off (it was reached through an archive).
    fn archive_hint(&mut self, board: &str, thread_no: u64, cx: &mut Context<Self>) {
        cx.emit(ThreadEvent::ArchiveHint {
            board: board.to_owned(),
            thread_no,
            policy: crate::thread_source::ArchivePolicy::OnNotFound { redirect: true },
        });
    }

    /// An archive `/board/post/123` link: find its thread, then open it at the post.
    fn open_archived_post(
        &mut self,
        board: String,
        post_no: u64,
        url: String,
        new_tab: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        let (core, handle) = {
            let s = self.shared.borrow();
            (s.core.clone(), s.runtime.clone())
        };
        let (Some(core), Some(handle)) = (core, handle) else {
            return;
        };
        let b = board.clone();
        let task = crate::runtime::spawn_on(&handle, async move {
            core.fetch_archived_post(&b, post_no).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |_, cx| match result {
                Ok(found) => {
                    let thread_no = if found.post.resto == 0 {
                        found.post.no
                    } else {
                        found.post.resto
                    };
                    cx.emit(ThreadEvent::ArchiveHint {
                        board: board.clone(),
                        thread_no,
                        policy: crate::thread_source::ArchivePolicy::OnNotFound { redirect: true },
                    });
                    cx.emit(ThreadEvent::Open {
                        route: Route::Thread { board, thread_no },
                        new_tab,
                        hint: None,
                        jump: (thread_no != post_no).then_some(post_no),
                    });
                }
                Err(_) => cx.emit(ThreadEvent::OpenUrl(url)),
            });
        })
        .detach();
    }

    // ---------------------------------------------------------------- quotes --

    /// The post is drawn as a post in the list (not hidden, stubbed or forwarded).
    fn visible_in_list(&self, no: u64) -> bool {
        let Some(data) = self.data.as_ref() else {
            return false;
        };
        self.rows
            .iter()
            .any(|r| r.kind == RowKind::Post && data.posts[r.post].no() == no)
    }

    /// A click on a same-thread quote or backlink: inline toggle or jump (XT settings).
    fn quote_clicked(
        &mut self,
        host: &PostHost,
        slot: InlineSlot,
        no: u64,
        cx: &mut Context<Self>,
    ) {
        let s = &self.env.settings;
        let action = quote_click(ClickInputs {
            inline_quotes: s.inline_quotes,
            inline_cross_thread_only: s.inline_cross_thread_only,
            open: self.inlines.is_open(&slot),
            visible_in_list: self.visible_in_list(no),
            in_chain: host.chain.contains(&no),
            depth: host.depth,
        });
        match action {
            QuoteClick::Jump => self.jump_to_post(no, cx),
            QuoteClick::Toggle => {
                Rc::make_mut(&mut self.inlines).toggle(slot, InlineTarget::Post(no));
                self.inlines_changed(cx);
            }
        }
    }

    /// A click on a backlink of the rendered post `host`.
    pub(crate) fn backlink_clicked(&mut self, host: &PostHost, src: u64, cx: &mut Context<Self>) {
        if self.has_post(src) {
            self.quote_clicked(host, InlineSlot::backlink(host.key, src), src, cx);
        }
    }

    fn inlines_changed(&mut self, cx: &mut Context<Self>) {
        if self.env.settings.forward_hiding {
            self.rows_dirty = true;
        }
        // The link under the pointer may have moved.
        self.hover = None;
        cx.notify();
    }

    /// A dead quote (`>>123` not in the thread): the archived copy is inlined when the post was
    /// deleted from this thread, else its archived thread opens in a Phoenix tab at the post.
    fn dead_quote_clicked(
        &mut self,
        slot: InlineSlot,
        no: u64,
        new_tab: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        if self.inlines.is_open(&slot) {
            Rc::make_mut(&mut self.inlines).close(&slot);
            self.inlines_changed(cx);
            return;
        }
        if !self.env.settings.resurrect_quotes {
            cx.emit(ThreadEvent::Toast(
                format!(">>{no} is not in this thread"),
                false,
            ));
            return;
        }
        self.pending_dead = Some(PendingDead { no, slot, new_tab });
        self.ensure_archived(no, cx);
        self.run_pending_dead(no, cx);
    }

    /// Acts on a waiting dead-quote click once its lookup has settled.
    fn run_pending_dead(&mut self, no: u64, cx: &mut Context<Self>) {
        if self.pending_dead.as_ref().is_none_or(|p| p.no != no) {
            return;
        }
        let state = self.archived.borrow().get(&no).cloned();
        let pending = match state {
            None | Some(Fetch::Loading) => return,
            _ => self.pending_dead.take(),
        };
        let Some(PendingDead { slot, new_tab, .. }) = pending else {
            return;
        };
        match state {
            Some(Fetch::Ready(copy)) => {
                if copy.thread_no == self.thread_no {
                    Rc::make_mut(&mut self.inlines).toggle(slot, InlineTarget::Archived(no));
                    self.inlines_changed(cx);
                } else {
                    let board = self.board.clone();
                    self.archive_hint(&board, copy.thread_no, cx);
                    cx.emit(ThreadEvent::Open {
                        route: Route::Thread {
                            board: self.board.clone(),
                            thread_no: copy.thread_no,
                        },
                        new_tab,
                        hint: None,
                        jump: (copy.thread_no != no).then_some(no),
                    });
                }
            }
            Some(Fetch::Missing(_)) => cx.emit(ThreadEvent::Toast(
                format!(">>{no} is not in the archives of /{}/", self.board),
                false,
            )),
            Some(Fetch::Failed(e)) => cx.emit(ThreadEvent::Toast(
                format!("Archive lookup of >>{no} failed: {e}"),
                true,
            )),
            None | Some(Fetch::Loading) => {}
        }
    }

    /// Starts the archive lookup of dead quote `no` unless it is cached or in flight.
    fn ensure_archived(&mut self, no: u64, cx: &mut Context<Self>) {
        let (core, handle) = {
            let s = self.shared.borrow();
            (s.core.clone(), s.runtime.clone())
        };
        let (Some(core), Some(handle)) = (core, handle) else {
            return;
        };
        if !self.archived.borrow_mut().begin(no) {
            return;
        }
        let board = self.board.clone();
        let task = crate::runtime::spawn_on(&handle, async move {
            let found = core.fetch_archived_post(&board, no).await?;
            let post = found.post;
            let thread_no = if post.resto == 0 { post.no } else { post.resto };
            let data = ThreadData::from_posts(
                &board,
                thread_no,
                std::slice::from_ref(&post),
                0,
                Some(found.archive_name.clone()),
            );
            Ok::<_, String>(ArchivedCopy {
                archive_name: found.archive_name,
                url: found.url,
                thread_no,
                data: Arc::new(data),
            })
        });
        let archived = Rc::clone(&self.archived);
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let fetch = match result {
                Ok(copy) => Fetch::Ready(Arc::new(copy)),
                Err(e) => archive_error(e),
            };
            archived.borrow_mut().finish(no, fetch);
            let _ = this.update(cx, |v, cx| {
                v.run_pending_dead(no, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Starts loading `/board/thread` for cross-thread previews unless cached or in flight.
    fn ensure_cross(&mut self, board: &str, thread_no: u64, cx: &mut Context<Self>) {
        let (core, handle) = {
            let s = self.shared.borrow();
            (s.core.clone(), s.runtime.clone())
        };
        let (Some(core), Some(handle)) = (core, handle) else {
            return;
        };
        let key = (board.to_owned(), thread_no);
        if !self.cross.borrow_mut().begin(key.clone()) {
            return;
        }
        let b = board.to_owned();
        let task = crate::runtime::spawn_on(&handle, async move {
            let payload = core.get_thread(b.clone(), thread_no, false, None).await?;
            Ok::<_, String>(ThreadData::from_posts(
                &b,
                thread_no,
                &payload.posts,
                payload.fetched_at,
                payload.archive_name.clone(),
            ))
        });
        let cross = Rc::clone(&self.cross);
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let fetch = match result {
                Ok(data) => Fetch::Ready(Arc::new(data)),
                Err(e) => archive_error(e),
            };
            cross.borrow_mut().finish(key, fetch);
            let _ = this.update(cx, |_, cx| cx.notify());
        })
        .detach();
    }

    /// What hovering `target` previews, if anything.
    fn preview_target(&self, target: &LinkTarget) -> Option<PreviewTarget> {
        let resurrect = self.env.settings.resurrect_quotes;
        match target {
            LinkTarget::Quote { no, .. } if self.has_post(*no) => Some(PreviewTarget::Post(*no)),
            LinkTarget::Quote { no, .. } => resurrect.then_some(PreviewTarget::Archived(*no)),
            LinkTarget::DeadQuote { post_no: Some(no) } => {
                resurrect.then_some(PreviewTarget::Archived(*no))
            }
            LinkTarget::CrossThread {
                board,
                thread_no,
                post_no,
            } => {
                if *board == self.board && *thread_no == self.thread_no {
                    if self.has_post(*post_no) {
                        Some(PreviewTarget::Post(*post_no))
                    } else {
                        resurrect.then_some(PreviewTarget::Archived(*post_no))
                    }
                } else {
                    Some(PreviewTarget::Cross {
                        board: board.clone(),
                        thread_no: *thread_no,
                        post_no: *post_no,
                    })
                }
            }
            _ => None,
        }
    }

    /// The link under the pointer changed in block `block` of the rendered comment `key`.
    pub(crate) fn comment_link_hover(
        &mut self,
        key: u64,
        block: usize,
        target: Option<LinkTarget>,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let source = HoverSource::Comment { key, block };
        match target.and_then(|t| self.preview_target(&t)) {
            Some(t) => self.show_preview(source, t, pos, cx),
            None => self.hide_preview(source, cx),
        }
    }

    /// A backlink of the rendered post `key` was hovered (or left).
    pub(crate) fn backlink_hover(
        &mut self,
        key: u64,
        src: u64,
        hovered: bool,
        pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let source = HoverSource::Backlink { key, src };
        if hovered && self.has_post(src) {
            self.show_preview(source, PreviewTarget::Post(src), pos, cx);
        } else {
            self.hide_preview(source, cx);
        }
    }

    fn show_preview(
        &mut self,
        source: HoverSource,
        target: PreviewTarget,
        pointer: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        match &target {
            PreviewTarget::Archived(no) => self.ensure_archived(*no, cx),
            PreviewTarget::Cross {
                board, thread_no, ..
            } => {
                let board = board.clone();
                self.ensure_cross(&board, *thread_no, cx)
            }
            PreviewTarget::Post(_) => {}
        }
        if self.hover.as_ref().is_none_or(|h| h.target != target) {
            self.preview_size.set(None);
        }
        self.preview_scroll = Some(self.list.logical_scroll_top());
        self.hover = Some(HoverPreview {
            source,
            target,
            pointer,
        });
        cx.notify();
    }

    fn hide_preview(&mut self, source: HoverSource, cx: &mut Context<Self>) {
        if self.hover.as_ref().is_some_and(|h| h.source == source) {
            self.hover = None;
            cx.notify();
        }
    }

    /// `[Threading]` / XT "Toggle threading".
    pub fn toggle_threading(&mut self, cx: &mut Context<Self>) {
        cx.emit(ThreadEvent::ToggleThreading);
    }

    /// XT "Next/Previous Post Quoting You": selects and scrolls to the next reply quoting one
    /// of your posts. Returns whether there was one.
    pub fn move_to_quoting_you(&mut self, forward: bool, cx: &mut Context<Self>) -> bool {
        let Some(data) = self.data.clone() else {
            return false;
        };
        let flags: Vec<bool> = self
            .rows
            .iter()
            .map(|r| {
                r.kind == RowKind::Post
                    && data.posts[r.post]
                        .parsed
                        .quoted_nos
                        .iter()
                        .any(|q| self.your.contains(q))
            })
            .collect();
        let current = self
            .selected
            .and_then(|no| self.rows.iter().position(|r| data.posts[r.post].no() == no));
        let Some(next) = next_quoting_you(&flags, current, forward) else {
            return false;
        };
        let no = data.posts[self.rows[next].post].no();
        self.selected = Some(no);
        self.list.scroll_to(ListOffset {
            item_ix: next + 1,
            offset_in_item: px(0.),
        });
        cx.notify();
        true
    }

    // ----------------------------------------------------------------- media --

    /// The file of post `no` (of this thread).
    fn media_file(&self, no: u64) -> Option<MediaFile> {
        let data = self.data.as_ref()?;
        MediaFile::from_post(&self.board, &data.get(no)?.post)
    }

    /// Thumbnail click (or a click on the expanded file): expands or contracts the file of post
    /// `no` drawn at render key `key` (the post number in the list, else an inlined copy).
    pub fn toggle_expand(&mut self, key: u64, no: u64, cx: &mut Context<Self>) {
        let Some(file) = self.media_file(no) else {
            return;
        };
        if !file.kind.expands() {
            // PDFs and other files open in the browser (XT).
            cx.emit(ThreadEvent::OpenUrl(crate::thread_model::media_url(
                &self.board,
                file.tim,
                &file.ext,
            )));
            return;
        }
        let expanded = !self.media.borrow().expanded.is_expanded(key);
        self.set_expanded(key, expanded, cx);
        if !expanded {
            self.after_contract(key, no);
        } else if self.env.settings.expand_scroll_into_view {
            self.pending_into_view = Some(key);
        }
        cx.notify();
    }

    fn set_expanded(&mut self, key: u64, expanded: bool, cx: &mut Context<Self>) {
        let mut media = self.media.borrow_mut();
        if expanded {
            media.expanded.insert(key);
            media.opened(key, &self.env.settings);
            media.hover_leave(None, &self.shared, cx);
        } else {
            media.expanded.remove(key);
            media.contracted(key);
        }
    }

    /// After a contract: keep the post's top on screen (XT contract) and, with XT Advance on
    /// contract, go to the next post with a file.
    fn after_contract(&mut self, key: u64, no: u64) {
        let Some(data) = self.data.clone() else {
            return;
        };
        if key != no {
            return;
        }
        let Some(row) = row_for_post(&self.rows, &data, no) else {
            return;
        };
        let top = self.list.logical_scroll_top();
        if let Some((item, offset)) =
            anchor_after_contract((top.item_ix, top.offset_in_item.as_f32()), row + 1)
        {
            self.list.scroll_to(ListOffset {
                item_ix: item,
                offset_in_item: px(offset),
            });
        }
        if self.env.settings.advance_on_contract
            && let Some(next) = self.rows[row + 1..]
                .iter()
                .position(|r| {
                    r.kind == RowKind::Post
                        && crate::thread_model::has_file(&data.posts[r.post].post)
                })
                .map(|i| row + 1 + i)
        {
            self.list.scroll_to(ListOffset {
                item_ix: next + 1,
                offset_in_item: px(0.),
            });
        }
    }

    /// Whether any file is expanded (`[Expand All]` reads `[Contract All]`).
    pub fn any_expanded(&self) -> bool {
        self.media.borrow().expanded.any()
    }

    /// `[Expand All]` / XT "Expand images": contracts everything if anything is open, else
    /// expands the files XT's Expand options allow.
    pub fn toggle_expand_all(&mut self, cx: &mut Context<Self>) {
        let Some(data) = self.data.clone() else {
            return;
        };
        if self.any_expanded() {
            let keys = self.media.borrow_mut().expanded.clear();
            let mut media = self.media.borrow_mut();
            for k in keys {
                media.contracted(k);
            }
        } else {
            let candidates: Vec<ExpandCandidate> = self
                .rows
                .iter()
                .enumerate()
                .filter(|(_, r)| r.kind == RowKind::Post)
                .filter_map(|(i, r)| {
                    let tp = &data.posts[r.post];
                    let file = MediaFile::from_post(&self.board, &tp.post)?;
                    Some(ExpandCandidate {
                        key: tp.no(),
                        kind: file.kind,
                        spoiler: file.spoiler,
                        row: i,
                    })
                })
                .collect();
            let first = self.first_visible_row().unwrap_or(0);
            for key in expand_all_targets(&candidates, &self.env.settings, first) {
                self.set_expanded(key, true, cx);
            }
        }
        // Rows off screen changed height: measure them again (the top row stays put).
        self.list.remeasure_items(1..self.rows.len() + 1);
        cx.notify();
    }

    /// XT "Expand image": the selected reply's file.
    pub fn toggle_expand_selected(&mut self, cx: &mut Context<Self>) -> bool {
        match self.selected {
            Some(no) if self.media_file(no).is_some() => {
                self.toggle_expand(no, no, cx);
                true
            }
            _ => false,
        }
    }

    /// The pointer entered / left the thumbnail of post `no` drawn at `key` (XT Image Hover).
    pub(crate) fn thumb_hover(
        &mut self,
        key: u64,
        no: u64,
        hovered: bool,
        pointer: Point<Pixels>,
        thumb: Option<Arc<RenderImage>>,
        cx: &mut Context<Self>,
    ) {
        if !hovered {
            if self
                .media
                .borrow_mut()
                .hover_leave(Some(key), &self.shared, cx)
            {
                cx.notify();
            }
            return;
        }
        let s = &self.env.settings;
        let Some(file) = self.media_file(no) else {
            return;
        };
        if !s.image_hover
            || !file.kind.expands()
            || (file.kind == MediaKind::Video && !s.image_hover_videos)
            || self.media.borrow().expanded.is_expanded(key)
        {
            return;
        }
        self.image_hover_scroll = Some(self.list.logical_scroll_top());
        self.media.borrow_mut().hover_enter(
            key,
            file,
            thumb,
            pointer,
            std::time::Duration::from_millis(IMAGE_HOVER_DELAY_MS),
            cx,
        );
    }

    /// The shell shows (`true`) or hides this view's tab: players pause while hidden, and
    /// prefetching follows the active thread tab.
    pub fn set_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.active == active {
            return;
        }
        self.active = active;
        {
            let mut media = self.media.borrow_mut();
            media.set_active(active);
            if !active {
                media.hover_leave(None, &self.shared, cx);
            }
        }
        self.update_prefetch(false);
        self.activity_changed(cx);
    }

    /// XT Image Prefetching: the active thread tab queues its files (disk cache only).
    fn update_prefetch(&mut self, reload: bool) {
        if !self.active {
            return;
        }
        let s = self.shared.borrow();
        let Some(prefetcher) = s.prefetcher.as_ref() else {
            return;
        };
        let enabled = media_model::prefetch_enabled(&self.env.settings, self.active);
        prefetcher.set_enabled(enabled);
        prefetcher.set_tab_active(true);
        if !enabled {
            return;
        }
        let Some(data) = self.data.as_ref() else {
            return;
        };
        if !reload {
            prefetcher.cancel_all();
        }
        let keys: Vec<media_engine::MediaKey> = data
            .posts
            .iter()
            .filter_map(|tp| MediaFile::from_post(&self.board, &tp.post))
            .filter(|f| f.kind.expands())
            .map(|f| media_engine::MediaKey::full(&f.board, f.tim, &f.ext, None))
            .collect();
        prefetcher.enqueue(keys);
    }

    /// Media drawing context for this frame.
    fn media_ctx<'a>(&'a self, repaint: &'a Repaint) -> MediaCtx<'a> {
        MediaCtx {
            host: &self.media,
            shared: &self.shared,
            settings: &self.env.settings,
            palette: self.env.theme.palette(),
            repaint,
        }
    }

    /// XT "Scroll into view" once the expanded file has been painted.
    fn drive_scroll_into_view(&mut self) {
        let Some(key) = self.pending_into_view else {
            return;
        };
        let media = self.media.borrow();
        if !media.expanded.is_expanded(key) {
            drop(media);
            self.pending_into_view = None;
            return;
        }
        let Some(b) = media.painted_bounds(key) else {
            return;
        };
        drop(media);
        self.pending_into_view = None;
        let view = self.list.viewport_bounds();
        let delta = scroll_into_view_delta(
            b.origin.y.as_f32(),
            (b.origin.y + b.size.height).as_f32(),
            view.origin.y.as_f32(),
            (view.origin.y + view.size.height).as_f32(),
        );
        if delta > 0.0 {
            self.list.scroll_by(px(delta));
        }
    }

    pub(crate) fn toggle_checked(&mut self, no: u64, cx: &mut Context<Self>) {
        if !self.checked.remove(&no) {
            self.checked.insert(no);
        }
        cx.notify();
    }

    pub(crate) fn send(&mut self, event: ThreadEvent, cx: &mut Context<Self>) {
        cx.emit(event);
    }

    pub(crate) fn watch_op(&mut self, cx: &mut Context<Self>) {
        if let Some(op) = self.data.as_ref().and_then(|d| d.op()) {
            cx.emit(ThreadEvent::ToggleWatch(Box::new(op.post.clone())));
        }
    }

    /// `[Return]`: back to the board's catalog.
    pub(crate) fn return_to_board(&mut self, cx: &mut Context<Self>) {
        cx.emit(ThreadEvent::Open {
            route: Route::Catalog {
                board: self.board.clone(),
            },
            new_tab: None,
            hint: None,
            jump: None,
        });
    }

    pub(crate) fn scroll_to_bottom(&mut self, cx: &mut Context<Self>) {
        self.list.scroll_to_end();
        cx.notify();
    }

    /// `[+]` on a stub: reveal (filtered) or unhide (manual).
    pub(crate) fn stub_clicked(&mut self, no: u64, cx: &mut Context<Self>) {
        let manual = self.hiding.hidden.get(&no).is_some_and(|h| h.manual);
        if manual {
            Rc::make_mut(&mut self.manual).remove(&no);
            self.hiding_dirty = true;
            self.persist_hidden(None, no, cx);
        } else {
            self.revealed.insert(no);
            self.rows_dirty = true;
        }
        cx.notify();
    }

    /// XT "Hide" on a reply (keybind; the `▼` menu entries come with Step 5.3).
    pub fn hide_post(&mut self, no: u64, cx: &mut Context<Self>) -> bool {
        let Some(data) = self.data.clone() else {
            return false;
        };
        if no == self.thread_no || self.your.contains(&no) || !data.has(no) {
            return false;
        }
        let s = &self.env.settings;
        let entry = HiddenPost {
            board: self.board.clone(),
            thread_no: self.thread_no,
            post_no: no,
            make_stub: s.filter_stubs,
            hide_recursively: s.recursive_hiding,
            reason: "Hidden manually".into(),
            created_at: storage::now_unix_secs(),
        };
        Rc::make_mut(&mut self.manual).insert(no, entry.clone());
        self.revealed.remove(&no);
        self.hiding_dirty = true;
        self.persist_hidden(Some(entry), no, cx);
        cx.notify();
        true
    }

    fn persist_hidden(&mut self, entry: Option<HiddenPost>, no: u64, cx: &mut Context<Self>) {
        let (core, handle) = {
            let s = self.shared.borrow();
            (s.core.clone(), s.runtime.clone())
        };
        let (Some(core), Some(handle)) = (core, handle) else {
            return;
        };
        let board = self.board.clone();
        let hide = entry.is_some();
        let task = crate::runtime::spawn_on(&handle, async move {
            match entry {
                Some(e) => core.hide_post(e).await,
                None => core.unhide_post(board, no).await,
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            if let Err(e) = result {
                let what = if hide { "hide" } else { "unhide" };
                let _ = this.update(cx, |_, cx| {
                    cx.emit(ThreadEvent::Toast(
                        format!("Failed to {what} post: {e}"),
                        true,
                    ))
                });
            }
        })
        .detach();
    }

    /// XT "Next reply" / "Previous reply" (reply navigation selection).
    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(data) = self.data.clone() else {
            return;
        };
        let n = self.rows.len();
        if n == 0 {
            return;
        }
        let current = self
            .selected
            .and_then(|no| self.rows.iter().position(|r| data.posts[r.post].no() == no));
        let next = match current {
            None if delta >= 0 => self.first_visible_row().unwrap_or(0),
            None => self.first_visible_row().unwrap_or(n - 1),
            Some(i) => (i as isize + delta).clamp(0, n as isize - 1) as usize,
        };
        self.selected = Some(data.posts[self.rows[next].post].no());
        self.list.scroll_to_reveal_item(next + 1);
        cx.notify();
    }

    fn first_visible_row(&self) -> Option<usize> {
        let top = self.list.logical_scroll_top().item_ix;
        (top >= 1 && top <= self.rows.len()).then(|| top - 1)
    }

    pub fn deselect(&mut self, cx: &mut Context<Self>) {
        if self.selected.take().is_some() {
            cx.notify();
        }
    }

    /// The reply selected with reply navigation.
    pub fn selected_post(&self) -> Option<u64> {
        self.selected
    }

    /// All media items of the thread in post order (Step 5.1).
    pub fn gallery_items(&self) -> Vec<crate::gallery_model::GalleryItem> {
        self.data
            .as_ref()
            .map(|d| crate::gallery_model::items_from_posts(d.posts.iter().map(|tp| &tp.post)))
            .unwrap_or_default()
    }

    /// Pauses all inline thread videos before opening the gallery and returns their positions.
    pub fn pause_media_for_gallery(&mut self) -> HashMap<u64, f64> {
        self.media.borrow().pause_all_and_positions()
    }

    /// `phoenix:Page down` / `phoenix:Page up`.
    pub fn page(&mut self, dir: f32, cx: &mut Context<Self>) {
        let h = self.list.viewport_bounds().size.height;
        let step = if h > px(0.) { h * 0.9 } else { px(600.) };
        self.list.scroll_by(step * dir);
        cx.notify();
    }

    // ---------------------------------------------------------------- render --

    /// Records the heights GPUI measured for the rows drawn last frame.
    fn record_heights(&mut self) {
        let Some(data) = self.data.clone() else {
            return;
        };
        let top = self.list.logical_scroll_top().item_ix;
        let mut seen = false;
        for ix in top.max(1)..(top + 80).min(self.rows.len() + 1) {
            match self.list.bounds_for_item(ix) {
                Some(b) => {
                    seen = true;
                    let row = self.rows[ix - 1];
                    self.heights.record(
                        data.posts[row.post].no(),
                        b.size.width.as_f32(),
                        b.size.height.as_f32(),
                    );
                }
                None if seen => break,
                None => {}
            }
        }
    }

    fn drive_autoscroll(&mut self, window: &mut Window) {
        let ready = self.state == LoadState::Loaded && !self.rows.is_empty();
        let Some(auto) = self.autoscroll.as_mut() else {
            return;
        };
        if auto.done || !ready {
            return;
        }
        let started = *auto.started.get_or_insert_with(Instant::now);
        let t = started.elapsed().as_secs_f32();
        if t > auto.secs {
            auto.done = true;
            if let Some(s) = self.stats.take_summary() {
                eprintln!(
                    "{}",
                    s.line(&format!(
                        "/{}/ thread {} ({} posts) autoscroll",
                        self.board,
                        self.thread_no,
                        self.rows.len()
                    ))
                );
            }
            let s = self.shared.borrow();
            eprintln!(
                "[phoenix-gui] thumbnails: {} cached ({:.1} MiB), {} in flight; {} row heights measured",
                s.thumbs.cached(),
                s.thumbs.used_bytes() as f64 / (1024.0 * 1024.0),
                s.thumbs.in_flight(),
                self.heights.len()
            );
            let m = self.media.borrow();
            let mib = |b: usize| b as f64 / (1024.0 * 1024.0);
            eprintln!(
                "[phoenix-gui] media: {} expanded; originals {} cached ({:.1}/{:.0} MiB), {} in flight, {} reloaded after eviction; video frames {:.1} MiB; players {} live / {} started, {} frames shown; GIF frame flips {}; hwdec {}",
                m.expanded.len(),
                s.full.cached(),
                mib(s.full.used_bytes()),
                mib(s.full.capacity_bytes()),
                s.full.in_flight(),
                s.full.reloads(),
                mib(s.video_frames.used_bytes()),
                m.live_players(),
                m.stats.players_started,
                m.stats.video_frames,
                m.stats.anim_ticks,
                m.hwdec().unwrap_or("-"),
            );
            return;
        }
        let dir = if t < auto.secs / 2.0 { 1.0 } else { -1.0 };
        self.list.scroll_by(px(25.0 * dir));
        window.request_animation_frame();
    }

    fn frame(&self, cx: &Context<Self>) -> Option<ThreadFrame> {
        let data = self.data.clone()?;
        let weak = cx.weak_entity();
        let quote_target = match &self.hover {
            Some(HoverPreview {
                target: PreviewTarget::Post(no),
                ..
            }) if self.env.settings.quote_highlighting => Some(*no),
            _ => None,
        };
        let repaint: Repaint = {
            let weak = weak.clone();
            Rc::new(move |cx: &mut App| {
                let _ = weak.update(cx, |_, cx| cx.notify());
            })
        };
        Some(ThreadFrame {
            board: self.board.clone(),
            thread_no: self.thread_no,
            stats: data.stats(),
            line_before: self.upd.line_before(),
            ip_marks: Rc::clone(&self.upd.ip_marks),
            prune_summary: self.upd.prune_summary(&data, &self.env.settings),
            banner: self.upd.banner(&data),
            prune_on: self.prune_on(),
            data,
            rows: Rc::clone(&self.rows),
            hiding: Rc::clone(&self.hiding),
            revealed: Rc::new(self.revealed.clone()),
            your: Rc::clone(&self.your),
            checked: Rc::new(self.checked.clone()),
            settings: Rc::clone(&self.env.settings),
            palette: self.env.theme.palette(),
            watched: self
                .env
                .watched
                .contains(&(self.board.clone(), self.thread_no)),
            highlighted: self.highlighted,
            selected: self.selected,
            tz_offset: self.tz_offset,
            now_ms: now_ms(),
            frame: self.shared.borrow().frame,
            layouts: Rc::clone(&self.layouts),
            comment_options: CommentOptions::from_settings(&self.env.settings),
            interaction: Rc::clone(&self.interaction),
            shared: Rc::clone(&self.shared),
            flags: Rc::clone(&self.flags),
            view: weak,
            repaint,
            inlines: Rc::clone(&self.inlines),
            quote_target,
            archived: Rc::clone(&self.archived),
            cross: Rc::clone(&self.cross),
            remote_layouts: Rc::clone(&self.remote_layouts),
            shown: Rc::clone(&self.shown),
            media: Rc::clone(&self.media),
        })
    }
}

impl Render for ThreadView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let build_start = Instant::now();
        if self.frame_log {
            self.stats.frame(build_start);
        }
        {
            let mut s = self.shared.borrow_mut();
            s.frame += 1;
            let oldest = s.frame.saturating_sub(1);
            s.thumbs.cancel_stale(oldest);
        }
        self.record_heights();
        self.ensure_model();
        let ready = !self.rows.is_empty();
        self.restore.apply(&self.list, ready);
        self.after_layout(window, cx);
        self.drive_autoscroll(window);
        if self.expand_all_on_load && self.state == LoadState::Loaded && self.rows_ready() {
            self.expand_all_on_load = false;
            self.toggle_expand_all(cx);
        }
        self.media.borrow_mut().begin_frame(Instant::now());
        media_view::sync_players(&self.media, &self.shared, &self.env.settings, cx);
        self.drive_scroll_into_view();
        if self.image_hover_scroll.is_some()
            && self.image_hover_scroll != Some(self.list.logical_scroll_top())
        {
            self.image_hover_scroll = None;
            self.media.borrow_mut().hover_leave(None, &self.shared, cx);
        }
        let p = self.env.theme.palette();
        // A preview whose link scrolled away under a still pointer is stale.
        if self.hover.is_some() && self.preview_scroll != Some(self.list.logical_scroll_top()) {
            self.hover = None;
        }

        let mut preview: Option<AnyElement> = None;
        let body: AnyElement = match (&self.state, self.frame(cx)) {
            (_, Some(frame)) => {
                let frame = Rc::new(frame);
                if let Some(h) = self.hover.clone() {
                    preview = Some(self.render_preview_overlay(&frame, &h, window, cx));
                }
                let rows = list(self.list.clone(), move |ix, window, cx| {
                    frame.render_item(ix, window, cx)
                })
                .size_full();
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .line_height(gpui::relative(crate::theme::PAGE_LINE_HEIGHT))
                    .child(rows)
                    .child(self.render_scrollbar(cx).into_any_element())
                    .into_any_element()
            }
            (LoadState::Failed { message, not_found }, None) => {
                if *not_found {
                    self.render_not_found(cx)
                } else {
                    state_panel(
                        p,
                        format!(
                            "Failed to load /{}/ thread {}: {message}",
                            self.board, self.thread_no
                        ),
                        true,
                    )
                }
            }
            (_, None) => state_panel(
                p,
                format!("Loading /{}/ thread {}…", self.board, self.thread_no),
                false,
            ),
        };

        let image_hover = {
            let weak = cx.weak_entity();
            let repaint: Repaint = Rc::new(move |cx: &mut App| {
                let _ = weak.update(cx, |_, cx| cx.notify());
            });
            let ctx = self.media_ctx(&repaint);
            media_view::render_hover_overlay(
                &ctx,
                std::time::Duration::from_millis(IMAGE_HOVER_DELAY_MS),
                window,
                cx,
            )
        };
        self.media.borrow_mut().schedule_wake(cx);
        let interaction = Rc::clone(&self.interaction);
        let pressed_layouts = Rc::clone(&self.layouts);
        let pressed_selection = Rc::clone(&self.pressed_selection);
        let interaction_up = Rc::clone(&self.interaction);
        let interaction_out = Rc::clone(&self.interaction);
        let (layouts_c, stash) = (Rc::clone(&self.layouts), Rc::clone(&self.menu_selection));
        let root = div()
            .id("thread-view")
            .relative()
            .flex()
            .flex_col()
            .size_full()
            // Capture phase: runs before the comment under the pointer starts a new selection.
            .capture_any_mouse_down(move |e, _window, _cx| {
                if e.button == MouseButton::Left {
                    menu_hooks::stash_selection(&interaction, &layouts_c, &stash);
                    let mut i = interaction.borrow_mut();
                    let pressed = i.active_selection().and_then(|sel| {
                        let layout = pressed_layouts.borrow().get(&sel.key).cloned()?;
                        let text = selected_text(&layout, &sel);
                        (!text.is_empty()).then_some((sel.key, text))
                    });
                    *pressed_selection.borrow_mut() = pressed;
                    i.selection = None;
                }
            })
            .on_mouse_up(MouseButton::Left, move |_, _, _| {
                interaction_up.borrow_mut().end_drag();
            })
            .on_mouse_up_out(MouseButton::Left, move |_, _, _| {
                interaction_out.borrow_mut().end_drag();
            })
            // The hover preview follows the pointer.
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if let Some(h) = this.hover.as_mut()
                    && h.pointer != e.position
                {
                    h.pointer = e.position;
                    cx.notify();
                }
                if this.media.borrow_mut().hover_move(e.position) {
                    cx.notify();
                }
            }))
            .child(body)
            .children(preview)
            .children(image_hover);

        if self.frame_log {
            self.stats.build_time(build_start.elapsed());
            if self.autoscroll.is_none()
                && self.stats.len() >= 240
                && let Some(s) = self.stats.take_summary()
            {
                eprintln!(
                    "{}",
                    s.line(&format!("/{}/ thread {}", self.board, self.thread_no))
                );
            }
        }
        root
    }
}

fn state_panel(p: &'static ThemePalette, text: String, error: bool) -> AnyElement {
    div()
        .flex_1()
        .flex()
        .justify_center()
        .pt(px(40.0))
        .px(px(layout::APP_CONTENT_PADDING_X_PX + 12.0))
        .text_color(if error {
            p.text_error.to_gpui()
        } else {
            p.text_muted.to_gpui()
        })
        .child(text)
        .into_any_element()
}

impl ThreadView {
    /// The floating quote preview (`#hover-preview`): drawn above everything, placed by
    /// [`place_preview`] from the size measured when it was last painted.
    fn render_preview_overlay(
        &mut self,
        frame: &ThreadFrame,
        hover: &HoverPreview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.env.theme.palette();
        let vp = window.viewport_size();
        let (vw, vh) = (vp.width.as_f32(), vp.height.as_f32());
        let measured = self.preview_size.get();
        if measured.is_none() {
            // Not measured yet: draw again once it has been laid out.
            window.request_animation_frame();
        }
        let size = measured.unwrap_or((preview_max_width(vw), 0.0));
        let (x, y) = place_preview(
            (hover.pointer.x.as_f32(), hover.pointer.y.as_f32()),
            size,
            (vw, vh),
        );
        let content = frame.render_preview(&hover.target, window, cx);
        let cell = Rc::clone(&self.preview_size);
        let measure = canvas(
            move |bounds, _window, _cx| {
                let s = (bounds.size.width.as_f32(), bounds.size.height.as_f32());
                if cell.get() != Some(s) {
                    cell.set(Some(s));
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let mut boxed = div()
            .relative()
            .max_w(px(preview_max_width(vw)))
            .max_h(px((vh - 2.0 * PREVIEW_MARGIN_PX).max(60.0)))
            .overflow_hidden()
            .p(px(2.0))
            .bg(p.bg_elevated.to_gpui())
            .border_1()
            .border_color(p.border_strong.to_gpui())
            .font_family(PAGE_FONT_FAMILY)
            .text_size(px(PAGE_FONT_SIZE_PX))
            .line_height(gpui::relative(crate::theme::PAGE_LINE_HEIGHT))
            .text_color(p.text_primary.to_gpui())
            .child(content)
            .child(measure);
        if let Some(s) = p.shadow_floating {
            boxed = boxed.shadow(vec![BoxShadow {
                color: s.color.into(),
                offset: point(px(s.offset_x), px(s.offset_y)),
                blur_radius: px(s.blur),
                spread_radius: px(0.),
                inset: false,
            }]);
        }
        deferred(
            anchored()
                .position(point(px(x), px(y)))
                .snap_to_window_with_margin(px(PREVIEW_MARGIN_PX))
                .child(boxed),
        )
        .with_priority(2)
        .into_any_element()
    }

    fn render_scrollbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.theme.palette();
        let viewport = self.list.viewport_bounds().size.height.as_f32();
        let max = self.list.max_offset_for_scrollbar().y.as_f32();
        let offset = -self.list.scroll_px_offset_for_scrollbar().y.as_f32();
        let total = viewport + max;
        let (thumb_h, thumb_top) = if max > 0.0 && total > 0.0 {
            let h = (viewport * viewport / total).max(30.0);
            (h, (viewport - h) * (offset / max).clamp(0.0, 1.0))
        } else {
            (0.0, 0.0)
        };
        let list = self.list.clone();
        let list2 = self.list.clone();
        div()
            .id("thread-scrollbar")
            .absolute()
            .top_0()
            .bottom_0()
            .right_0()
            .w(px(SCROLLBAR_WIDTH_PX))
            .bg(p.scrollbar_track.to_gpui())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &gpui::MouseDownEvent, _, cx| {
                    this.scroll_drag = true;
                    list.scrollbar_drag_started();
                    scroll_to_pointer(&list, e.position.y.as_f32());
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(move |this, e: &gpui::MouseMoveEvent, _, cx| {
                if this.scroll_drag && e.dragging() {
                    scroll_to_pointer(&list2, e.position.y.as_f32());
                    cx.notify();
                }
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.end_scroll_drag(cx)),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.end_scroll_drag(cx)),
            )
            .when(thumb_h > 0.0, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(2.0))
                        .right(px(2.0))
                        .top(px(thumb_top))
                        .h(px(thumb_h))
                        .rounded(px(3.0))
                        .bg(p.scrollbar_thumb.to_gpui()),
                )
            })
    }

    fn end_scroll_drag(&mut self, cx: &mut Context<Self>) {
        if self.scroll_drag {
            self.scroll_drag = false;
            self.list.scrollbar_drag_ended();
            cx.notify();
        }
    }
}

/// Maps a pointer y (window coordinates) on the scrollbar track to a list offset.
fn scroll_to_pointer(list: &ListState, y: f32) {
    let bounds = list.viewport_bounds();
    let top = bounds.origin.y.as_f32();
    let h = bounds.size.height.as_f32();
    let max = list.max_offset_for_scrollbar().y.as_f32();
    if h <= 0.0 || max <= 0.0 {
        return;
    }
    let frac = crate::catalog_model::scroll_fraction(y - top, h);
    list.set_offset_from_scrollbar(point(px(0.), px(-(frac * max))));
}

impl Drop for ThreadView {
    fn drop(&mut self) {
        self.flush_read_state();
        self.media.borrow_mut().release(&self.shared);
        if let Some(s) = self.stats.take_summary()
            && self.frame_log
        {
            eprintln!(
                "{}",
                s.line(&format!("/{}/ thread {}", self.board, self.thread_no))
            );
        }
    }
}
