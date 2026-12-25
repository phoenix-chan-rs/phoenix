//! The paged board index of a tab (`src/index_view.ts`, XT "Index Mode: paged").
//!
//! * Data: `AppCore::get_index_page` (`/{board}/{page}.json` through the chan-api rate limiter),
//!   the board's hidden threads and each thread's hidden reply / poster-ID lists. Pages are
//!   reused for 20 s per tab (`PAGE_CACHE_MS`); the header Refresh refetches.
//! * Layout: a GPUI `list` of [`IndexRow`]s (toolbar + pager, one row per OP / omitted line /
//!   reply / stub, bottom pager), so expanded threads stay virtualized.
//! * Filters and manual hiding follow the catalog: stubs (reason in the tooltip unless XT
//!   "Filter Reason"), Show hidden, Pin Watched / Anchor Hidden ordering.
//! * Posts are plain-text previews ([`board_common::comment_spans`]); Step 4.1's rich renderer
//!   replaces them later. No `[–]` hide button: hiding is in the `▼` menu.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use app_core::tabs::Route;
use chan_api::{IndexThread, Post};
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, EventEmitter, FontWeight, InteractiveElement,
    IntoElement, ListAlignment, ListOffset, ListState, ParentElement, Render, Stateful,
    StatefulInteractiveElement, Styled, Task, WeakEntity, Window, div, list, px,
};
use storage::{AppSettings, HiddenThread};

use crate::board_common::{
    self, CommentSpans, SCROLLBAR_WIDTH_PX, ThumbSource, hdr_button, link_text, state_panel,
};
use crate::catalog_view::{CatalogEnv, CatalogEvent, SharedState};
use crate::index_model::{
    self, HiddenLists, IndexRow, ReplyVis, RowInputs, ThreadHiddenLists, ThreadState,
};
use crate::theme::{ThemePalette, layout};
use crate::widgets::tooltip;

mod menu_hooks;

const OVERDRAW_PX: f32 = 800.0;
const OP_THUMB_PX: f32 = 250.0;
const REPLY_THUMB_PX: f32 = 125.0;
/// Characters of a comment shown in a preview (4chan cuts long index posts too).
const PREVIEW_CHARS: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
enum LoadState {
    Idle,
    Loading,
    Loaded,
    Failed(String),
}

/// Settings / board data an index depends on.
#[derive(Clone, Default)]
pub struct IndexEnv {
    pub env: CatalogEnv,
    /// `pages` from `/boards.json`.
    pub pages: Option<u32>,
}

/// Everything the page draws, rebuilt when data, filters or settings change.
#[derive(Default)]
struct Prepared {
    rows: Vec<IndexRow>,
    states: Vec<ThreadState>,
    posts: Vec<Vec<Post>>,
    vis: Vec<Vec<ReplyVis>>,
    shown: usize,
    hidden: usize,
}

/// A fetched page and when it was fetched.
type CachedPage = (Instant, Arc<Vec<IndexThread>>);

/// One board index tab.
pub struct IndexView {
    pub board: String,
    pub page: u32,
    shared: SharedState,
    env: IndexEnv,
    state: LoadState,
    threads: Arc<Vec<IndexThread>>,
    hidden_threads: HashMap<u64, HiddenThread>,
    hidden_lists: Rc<HiddenLists>,
    revealed: HashSet<u64>,
    revealed_posts: HashSet<u64>,
    show_hidden: bool,
    expanded: HashMap<u64, Arc<Vec<Post>>>,
    expanding: HashSet<u64>,
    cache: HashMap<(String, u32), CachedPage>,
    prepared: Rc<Prepared>,
    prepared_key: Option<(u64, u64)>,
    dirty: bool,
    comments: Rc<RefCell<HashMap<u64, Rc<CommentSpans>>>>,
    list: ListState,
    /// Back / Forward position waiting for the rows (`scroll_restore`).
    restore: crate::scroll_restore::ScrollRestore,
    scroll_drag: Rc<Cell<bool>>,
    fetch_task: Option<Task<()>>,
    token: u64,
}

impl EventEmitter<CatalogEvent> for IndexView {}

impl IndexView {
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
    pub fn new(
        board: &str,
        page: u32,
        shared: SharedState,
        env: IndexEnv,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            board: board.to_owned(),
            page: page.max(1),
            shared,
            env,
            state: LoadState::Idle,
            threads: Arc::new(Vec::new()),
            hidden_threads: HashMap::new(),
            hidden_lists: Rc::new(HashMap::new()),
            revealed: HashSet::new(),
            revealed_posts: HashSet::new(),
            show_hidden: false,
            expanded: HashMap::new(),
            expanding: HashSet::new(),
            cache: HashMap::new(),
            prepared: Rc::new(Prepared::default()),
            prepared_key: None,
            dirty: true,
            comments: Rc::new(RefCell::new(HashMap::new())),
            list: ListState::new(1, ListAlignment::Top, px(OVERDRAW_PX)),
            restore: Default::default(),
            scroll_drag: Rc::new(Cell::new(false)),
            fetch_task: None,
            token: 0,
        };
        view.open(board, page, false, cx);
        view
    }

    pub fn is_loading(&self) -> bool {
        self.state == LoadState::Loading
    }

    pub fn set_env(&mut self, env: IndexEnv, cx: &mut Context<Self>) {
        if env.env.version == self.env.env.version
            && env.pages == self.env.pages
            && env.env.board_title == self.env.env.board_title
        {
            return;
        }
        self.env = env;
        self.dirty = true;
        cx.notify();
    }

    /// Shows `board` page `page` (from the 20 s cache unless `force`).
    pub fn open(&mut self, board: &str, page: u32, force: bool, cx: &mut Context<Self>) {
        let page = page.max(1);
        if board != self.board {
            self.revealed.clear();
            self.revealed_posts.clear();
            self.show_hidden = false;
        }
        let moved = board != self.board || page != self.page;
        self.board = board.to_owned();
        self.page = page;
        self.expanded.clear();
        self.expanding.clear();
        if moved || force {
            self.comments.borrow_mut().clear();
        }
        if moved {
            self.threads = Arc::new(Vec::new());
            self.list.reset(1);
        }
        let cached = self
            .cache
            .get(&(board.to_owned(), page))
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(index_model::PAGE_CACHE_SECS))
            .map(|(_, t)| Arc::clone(t));
        let cached = if force { None } else { cached };
        if let Some(threads) = &cached {
            self.threads = Arc::clone(threads);
            self.state = LoadState::Loaded;
        } else if moved || self.state != LoadState::Loaded {
            self.state = LoadState::Loading;
        }
        if force {
            self.shared.borrow_mut().thumbs.clear_failed();
        }
        self.dirty = true;
        self.fetch(cached, force, cx);
        cx.notify();
    }

    /// Header "Refresh" / XT "Update".
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let board = self.board.clone();
        self.open(&board, self.page, true, cx);
    }

    /// The engine finished loading after this view was created.
    pub fn engine_ready(&mut self, cx: &mut Context<Self>) {
        if self.threads.is_empty() {
            let board = self.board.clone();
            self.open(&board, self.page, false, cx);
        }
    }

    /// Filters changed: drop reveals (`reapplyFilters`) and redraw.
    pub fn filters_changed(&mut self, cx: &mut Context<Self>) {
        self.revealed.clear();
        self.dirty = true;
        cx.notify();
    }

    fn fetch(
        &mut self,
        cached: Option<Arc<Vec<IndexThread>>>,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let (core, handle) = {
            let s = self.shared.borrow();
            (s.core.clone(), s.runtime.clone())
        };
        let (Some(core), Some(handle)) = (core, handle) else {
            return;
        };
        self.token += 1;
        let token = self.token;
        let board = self.board.clone();
        let page = self.page;
        let network = cached.is_none();
        if network {
            cx.emit(CatalogEvent::Loading(true));
        }
        let task = crate::runtime::spawn_on(&handle, async move {
            let threads = match cached {
                Some(t) => Ok(t),
                None => core
                    .get_index_page(board.clone(), page)
                    .await
                    .map(|p| Arc::new(p.threads)),
            };
            let hidden = core
                .list_hidden_threads(board.clone())
                .await
                .unwrap_or_default();
            let mut lists: HiddenLists = HashMap::new();
            if let Ok(threads) = &threads {
                for t in threads.iter() {
                    let no = t.op.no;
                    let posts = core
                        .list_hidden_posts(board.clone(), no)
                        .await
                        .unwrap_or_default();
                    let poster_ids = core
                        .list_hidden_poster_ids(board.clone(), no)
                        .await
                        .unwrap_or_default();
                    if !posts.is_empty() || !poster_ids.is_empty() {
                        lists.insert(no, ThreadHiddenLists { posts, poster_ids });
                    }
                }
            }
            (threads, hidden, lists)
        });
        self.fetch_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.token != token {
                    return;
                }
                if network {
                    cx.emit(CatalogEvent::Loading(false));
                }
                let Ok((threads, hidden, lists)) = result else {
                    return;
                };
                view.hidden_threads = hidden.into_iter().map(|h| (h.thread_no, h)).collect();
                view.hidden_lists = Rc::new(lists);
                match threads {
                    Ok(threads) => {
                        if network {
                            view.cache.insert(
                                (view.board.clone(), page),
                                (Instant::now(), Arc::clone(&threads)),
                            );
                        }
                        view.threads = threads;
                        view.state = LoadState::Loaded;
                        if force && view.env.env.settings.index_refresh_notifications {
                            cx.emit(CatalogEvent::Toast(
                                format!("/{}/ page {page} refreshed", view.board),
                                false,
                            ));
                        }
                    }
                    Err(e) => {
                        view.state =
                            LoadState::Failed(index_model::load_error_text(&view.board, page, &e));
                    }
                }
                view.dirty = true;
                cx.notify();
            });
        }));
    }

    fn open_page(&mut self, page: u32, cx: &mut Context<Self>) {
        cx.emit(CatalogEvent::Open {
            route: Route::Index {
                board: self.board.clone(),
                page,
            },
            new_tab: None,
            hint: None,
        });
    }

    fn open_thread(&mut self, no: u64, e: &ClickEvent, cx: &mut Context<Self>) {
        let Some(new_tab) = board_common::click_open_mode(e, &self.env.env.settings) else {
            return;
        };
        self.open_thread_in(no, new_tab, cx);
    }

    fn open_thread_in(&mut self, no: u64, new_tab: Option<bool>, cx: &mut Context<Self>) {
        let hint = self
            .threads
            .iter()
            .find(|t| t.op.no == no)
            .map(|t| {
                app_core::comment_ast::decode_entities(t.op.sub.as_deref().unwrap_or(""))
                    .trim()
                    .to_owned()
            })
            .filter(|s| !s.is_empty());
        cx.emit(CatalogEvent::Open {
            route: Route::Thread {
                board: self.board.clone(),
                thread_no: no,
            },
            new_tab,
            hint,
        });
    }

    fn toggle_show_hidden(&mut self, cx: &mut Context<Self>) {
        self.show_hidden = !self.show_hidden;
        self.dirty = true;
        cx.notify();
    }

    /// `[+]`/`[−]` thread expansion (`toggleExpand`).
    fn toggle_expand(&mut self, no: u64, cx: &mut Context<Self>) {
        if self.expanded.remove(&no).is_some() {
            self.dirty = true;
            cx.notify();
            return;
        }
        if !self.expanding.insert(no) {
            return;
        }
        let (core, handle) = {
            let s = self.shared.borrow();
            (s.core.clone(), s.runtime.clone())
        };
        let (Some(core), Some(handle)) = (core, handle) else {
            return;
        };
        let board = self.board.clone();
        let token = self.token;
        let task = crate::runtime::spawn_on(&handle, async move {
            core.get_thread(board, no, false, None).await
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                view.expanding.remove(&no);
                if view.token != token {
                    return;
                }
                match result {
                    Ok(payload) if !payload.posts.is_empty() => {
                        view.expanded.insert(no, Arc::clone(&payload.posts));
                        view.dirty = true;
                    }
                    Ok(_) => cx.emit(CatalogEvent::Toast(
                        "Expand failed: thread is empty".into(),
                        true,
                    )),
                    Err(e) => cx.emit(CatalogEvent::Toast(
                        if e.contains("404") {
                            format!("Thread No.{no} 404'd.")
                        } else {
                            format!("Expand failed: {e}")
                        },
                        true,
                    )),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn unhide_thread(&mut self, no: u64, cx: &mut Context<Self>) {
        self.hidden_threads.remove(&no);
        self.revealed.insert(no);
        self.dirty = true;
        self.persist_hidden(None, no, cx);
        cx.notify();
    }

    fn stub_clicked(&mut self, no: u64, cx: &mut Context<Self>) {
        if self.hidden_threads.contains_key(&no) {
            self.unhide_thread(no, cx);
        } else {
            self.revealed.insert(no);
            self.dirty = true;
            cx.notify();
        }
    }

    fn reveal_reply(&mut self, no: u64, cx: &mut Context<Self>) {
        self.revealed_posts.insert(no);
        self.dirty = true;
        cx.notify();
    }

    fn persist_hidden(&mut self, entry: Option<HiddenThread>, no: u64, cx: &mut Context<Self>) {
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
                Some(e) => core.hide_thread(e).await,
                None => core.unhide_thread(board, no).await,
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            if let Err(e) = result {
                let what = if hide { "hide" } else { "unhide" };
                let _ = this.update(cx, |_, cx| {
                    cx.emit(CatalogEvent::Toast(
                        format!("Failed to {what} thread: {e}"),
                        true,
                    ))
                });
            }
        })
        .detach();
    }

    /// `PageUp` / `PageDown`.
    pub fn page_scroll(&mut self, dir: f32, cx: &mut Context<Self>) {
        board_common::page_list(&self.list, dir);
        cx.notify();
    }

    /// Recomputes states, reply visibility and rows when their inputs changed.
    fn ensure_prepared(&mut self) {
        let (filters, gen_) = {
            let s = self.shared.borrow();
            (Arc::clone(&s.filters), s.filters_gen)
        };
        let key = (gen_, self.env.env.version);
        if self.prepared_key != Some(key) {
            self.prepared_key = Some(key);
            self.dirty = true;
        }
        if !self.dirty {
            return;
        }
        self.dirty = false;
        let s = &self.env.env.settings;
        let board = self.board.as_str();
        let matches = index_model::op_matches(&filters, board, &self.threads, s.filter_stubs);
        let states: Vec<ThreadState> = self
            .threads
            .iter()
            .zip(&matches)
            .map(|(t, m)| {
                index_model::thread_state(
                    self.hidden_threads.get(&t.op.no),
                    m.as_ref(),
                    self.revealed.contains(&t.op.no),
                )
            })
            .collect();
        let posts: Vec<Vec<Post>> = self
            .threads
            .iter()
            .map(|t| index_model::thread_posts(t, self.expanded.get(&t.op.no)))
            .collect();
        let vis: Vec<Vec<ReplyVis>> = self
            .threads
            .iter()
            .zip(&posts)
            .map(|(t, ps)| {
                let lists = self.hidden_lists.get(&t.op.no);
                ps.iter()
                    .enumerate()
                    .map(|(i, p)| {
                        if i == 0 {
                            return ReplyVis::Shown { highlight: false };
                        }
                        let m =
                            index_model::evaluate_post(&filters, board, p, false, s.filter_stubs);
                        index_model::reply_vis(
                            p,
                            lists,
                            m.as_ref(),
                            self.revealed_posts.contains(&p.no),
                        )
                    })
                    .collect()
            })
            .collect();
        let watched: HashSet<u64> = self
            .env
            .env
            .watched
            .iter()
            .filter(|(b, _)| b == board)
            .map(|(_, n)| *n)
            .collect();
        let expanded: HashSet<u64> = self.expanded.keys().copied().collect();
        let layout = index_model::build_rows(&RowInputs {
            threads: &self.threads,
            states: &states,
            posts: &posts,
            reply_vis: &vis,
            expanded: &expanded,
            show_hidden: self.show_hidden,
            watched: &watched,
            pin_watched: s.pin_watched_threads,
            anchor_hidden: s.anchor_hidden_threads,
        });
        let count = layout.rows.len();
        let top = self.list.logical_scroll_top();
        if self.list.item_count() != count || self.prepared.rows != layout.rows {
            self.list.reset(count);
            self.list.scroll_to(ListOffset {
                item_ix: top.item_ix.min(count.saturating_sub(1)),
                offset_in_item: top.offset_in_item,
            });
        }
        self.prepared = Rc::new(Prepared {
            rows: layout.rows,
            states,
            posts,
            vis,
            shown: layout.shown,
            hidden: layout.hidden,
        });
    }
}

/// Per-frame data for the list's item closure.
struct FrameData {
    board: String,
    page: u32,
    pages: u32,
    threads: Arc<Vec<IndexThread>>,
    prepared: Rc<Prepared>,
    settings: Rc<AppSettings>,
    watched: Rc<HashSet<(String, u64)>>,
    board_title: Option<String>,
    expanded: HashSet<u64>,
    expanding: HashSet<u64>,
    show_hidden: bool,
    comments: Rc<RefCell<HashMap<u64, Rc<CommentSpans>>>>,
    palette: &'static ThemePalette,
    scale: f32,
    shared: SharedState,
    view: WeakEntity<IndexView>,
}

impl Render for IndexView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        board_common::begin_thumb_frame(&self.shared);
        self.ensure_prepared();
        let ready = !self.threads.is_empty() && !self.prepared.rows.is_empty();
        self.restore.apply(&self.list, ready);
        let p = self.env.env.theme.palette();
        let body: AnyElement = match &self.state {
            LoadState::Failed(e) if self.threads.is_empty() => div()
                .flex()
                .flex_col()
                .child(state_panel(p, e.clone(), true))
                .child(
                    div()
                        .flex()
                        .justify_center()
                        .pt(px(8.0))
                        .child(self.frame_data(window, cx).pager("index-pager-err")),
                )
                .into_any_element(),
            LoadState::Loading | LoadState::Idle if self.threads.is_empty() => state_panel(
                p,
                format!("Loading /{}/ page {}…", self.board, self.page),
                false,
            )
            .into_any_element(),
            _ => {
                let data = Rc::new(self.frame_data(window, cx));
                let rows = list(self.list.clone(), move |ix, window, cx| {
                    data.render_row(ix, window, cx)
                })
                .size_full();
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .size_full()
                    .child(rows)
                    .child(board_common::list_scrollbar(
                        "index-scrollbar",
                        &self.list,
                        Rc::clone(&self.scroll_drag),
                        p,
                    ))
                    .into_any_element()
            }
        };
        div()
            .id("index-view")
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .line_height(gpui::relative(crate::theme::PAGE_LINE_HEIGHT))
            .child(body)
    }
}

impl IndexView {
    fn frame_data(&self, window: &Window, cx: &Context<Self>) -> FrameData {
        FrameData {
            board: self.board.clone(),
            page: self.page,
            pages: index_model::page_count(self.env.pages),
            threads: Arc::clone(&self.threads),
            prepared: Rc::clone(&self.prepared),
            settings: Rc::clone(&self.env.env.settings),
            watched: Rc::clone(&self.env.env.watched),
            board_title: self.env.env.board_title.clone(),
            expanded: self.expanded.keys().copied().collect(),
            expanding: self.expanding.clone(),
            show_hidden: self.show_hidden,
            comments: Rc::clone(&self.comments),
            palette: self.env.env.theme.palette(),
            scale: window.scale_factor(),
            shared: Rc::clone(&self.shared),
            view: cx.weak_entity(),
        }
    }
}

impl FrameData {
    fn render_row(&self, ix: usize, window: &mut Window, cx: &mut App) -> AnyElement {
        let Some(row) = self.prepared.rows.get(ix).copied() else {
            return div().into_any_element();
        };
        let el: AnyElement = match row {
            IndexRow::Header => self.render_header().into_any_element(),
            IndexRow::Footer => div()
                .pt(px(8.0))
                .pb(px(layout::APP_CONTENT_PADDING_BOTTOM_PX))
                .child(self.pager("index-pager-bottom"))
                .into_any_element(),
            IndexRow::Empty => div()
                .py(px(20.0))
                .text_color(self.palette.text_muted.to_gpui())
                .child("No threads on this page.")
                .into_any_element(),
            IndexRow::Stub { t } => self.render_stub(t).into_any_element(),
            IndexRow::Op { t } => self.render_op(t, window, cx),
            IndexRow::Omitted { t } => self.render_omitted(t).into_any_element(),
            IndexRow::Reply { t, post } => self.render_reply(t, post, window, cx),
            IndexRow::ReplyStub { t, post } => self.render_reply_stub(t, post).into_any_element(),
            IndexRow::ThreadEnd { .. } => div()
                .pt(px(8.0))
                .border_b_1()
                .border_color(self.palette.hr_color.to_gpui())
                .mb(px(4.0))
                .into_any_element(),
        };
        // `.board-index { padding: 8px 12px 24px }`, leaving room for the scrollbar.
        div()
            .pl(px(12.0))
            .pr(px(12.0 + SCROLLBAR_WIDTH_PX))
            .child(el)
            .into_any_element()
    }

    fn render_header(&self) -> impl IntoElement {
        let p = self.palette;
        let title = match &self.board_title {
            Some(orig) => {
                let shown = app_core::xt_config::board_title_for(&self.settings, &self.board, orig);
                format!("/{}/ - {}", self.board, shown.title)
            }
            None => format!("/{}/", self.board),
        };
        let meta = index_model::meta_text(
            self.page,
            self.pages,
            self.prepared.shown,
            self.prepared.hidden,
        );
        let mut toolbar = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .text_size(px(16.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(p.text_subject.to_gpui())
                    .child(title),
            )
            .child(div().text_color(p.text_muted.to_gpui()).child(meta));
        if self.prepared.hidden > 0 {
            let n = self.prepared.hidden;
            let label = if self.show_hidden {
                format!("Hide hidden ({n})")
            } else {
                format!("Show hidden ({n})")
            };
            let view = self.view.clone();
            toolbar = toolbar.child(
                hdr_button("index-show-hidden", label, p, self.show_hidden, false).on_click(
                    move |_, _, cx| {
                        let _ = view.update(cx, |v, cx| v.toggle_show_hidden(cx));
                    },
                ),
            );
        }
        div()
            .pt(px(8.0))
            .flex()
            .flex_col()
            .child(toolbar)
            .child(div().pt(px(8.0)).child(self.pager("index-pager-top")))
    }

    /// `.index-pager`: Previous, 1..N, Next.
    fn pager(&self, id: &'static str) -> impl IntoElement {
        let p = self.palette;
        let mut buttons = Vec::new();
        let mut add = |key: String, label: String, page: u32, current: bool, disabled: bool| {
            let mut b = hdr_button(
                gpui::ElementId::Name(key.into()),
                label,
                p,
                current,
                disabled,
            );
            if !disabled {
                let view = self.view.clone();
                b = b.on_click(move |_, _, cx| {
                    let _ = view.update(cx, |v, cx| v.open_page(page, cx));
                });
            }
            buttons.push(b);
        };
        add(
            format!("{id}-prev"),
            "Previous".into(),
            self.page.saturating_sub(1),
            false,
            self.page <= 1,
        );
        for n in 1..=self.pages {
            add(
                format!("{id}-{n}"),
                n.to_string(),
                n,
                n == self.page,
                n == self.page,
            );
        }
        add(
            format!("{id}-next"),
            "Next".into(),
            self.page + 1,
            false,
            self.page >= self.pages,
        );
        div()
            .id(id)
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(4.0))
            .children(buttons)
    }

    fn render_stub(&self, t: usize) -> impl IntoElement {
        let p = self.palette;
        let op = &self.threads[t].op;
        let no = op.no;
        let state = &self.prepared.states[t];
        let label = index_model::stub_label(op, &state.reason, self.settings.filter_reason);
        let view = self.view.clone();
        let mut stub = div()
            .id(("index-stub", no))
            .flex()
            .flex_row()
            .gap(px(3.0))
            .px(px(8.0))
            .py(px(4.0))
            .border_b_1()
            .border_color(p.hr_color.to_gpui())
            .text_color(p.text_muted.to_gpui())
            .cursor_pointer()
            .hover(|s| s.text_color(p.text_primary.to_gpui()))
            .on_click(move |_, _, cx| {
                let _ = view.update(cx, |v, cx| v.stub_clicked(no, cx));
            })
            .child(div().text_color(p.text_link.to_gpui()).child("[+]"))
            .child(label);
        if !self.settings.filter_reason && !state.reason.is_empty() {
            stub = stub.tooltip(tooltip(state.reason.clone(), p));
        }
        stub
    }

    /// Wires a clickable element to open thread `no` (plain / Ctrl / middle click).
    fn opener(&self, el: Stateful<Div>, no: u64) -> Stateful<Div> {
        let v1 = self.view.clone();
        let v2 = self.view.clone();
        el.on_click(move |e, _, cx| {
            cx.stop_propagation();
            let e = e.clone();
            let _ = v1.update(cx, |v, cx| v.open_thread(no, &e, cx));
        })
        .on_aux_click(move |e, _, cx| {
            if e.is_middle_click() {
                cx.stop_propagation();
                let e = e.clone();
                let _ = v2.update(cx, |v, cx| v.open_thread(no, &e, cx));
            }
        })
    }

    fn comment(&self, post: &Post, thread_no: u64) -> Rc<CommentSpans> {
        let mut cache = self.comments.borrow_mut();
        Rc::clone(cache.entry(post.no).or_insert_with(|| {
            Rc::new(board_common::comment_spans(
                post.com.as_deref().unwrap_or(""),
                thread_no,
                PREVIEW_CHARS,
            ))
        }))
    }

    /// File line + `[thumb | comment]` of a post.
    fn post_body(
        &self,
        post: &Post,
        thread_no: u64,
        max_thumb: f32,
        group: &'static str,
        cx: &mut App,
    ) -> Div {
        let p = self.palette;
        let mut body = div().flex().flex_col();
        if let Some(info) = board_common::file_info_text(post) {
            body = body.child(
                div()
                    .ml(px(20.0))
                    .flex()
                    .flex_row()
                    .gap(px(4.0))
                    .child("File:")
                    .child(
                        div()
                            .text_color(p.xt_file_link.to_gpui())
                            .underline()
                            .child(info),
                    ),
            );
        }
        let mut row = div().flex().flex_row().items_start();
        if let Some(tim) = post.tim {
            let (w, h) = board_common::thumb_size(post, max_thumb);
            let max_px = (max_thumb * self.scale).ceil() as u32;
            let blur = crate::catalog_model::spoiler_blur(post, &self.settings);
            let status = board_common::thumb_status(
                &self.shared,
                &ThumbSource::Chan {
                    board: self.board.clone(),
                    tim,
                },
                max_px,
                blur,
                self.view.clone(),
                cx,
            );
            let thumb = div()
                .id(("index-thumb", post.no))
                .flex_none()
                .mt(px(3.0))
                .mb(px(5.0))
                .mx(px(20.0))
                .cursor_pointer()
                .tooltip(tooltip("Open thread", p))
                .child(board_common::thumb_element(status, w, h, group, p));
            row = row.child(self.opener(thumb, thread_no));
        }
        let c = self.comment(post, thread_no);
        if !c.text.is_empty() {
            row = row.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .my(px(layout::COMMENT_PADDING_Y_PX))
                    .mx(px(layout::COMMENT_PADDING_X_PX))
                    .child(board_common::styled_comment(
                        &c,
                        p,
                        self.settings.reveal_text_spoilers,
                    )),
            );
        }
        body.child(row)
    }

    fn render_op(&self, t: usize, _window: &mut Window, cx: &mut App) -> AnyElement {
        let p = self.palette;
        let op = &self.threads[t].op;
        let no = op.no;
        let state = &self.prepared.states[t];
        let mut post = if op.tim.is_some() {
            op_with_file(self, op, no, cx)
        } else {
            div()
                .id(("index-op", no))
                .group("index-post")
                .relative()
                .mt(px(2.0))
                .mb(px(4.0))
                .flex()
                .flex_col()
                .child(op_info_line(op, p, self, no))
                .child(self.post_body(op, no, OP_THUMB_PX, "index-post", cx))
        };
        if state.hidden {
            post = post.opacity(0.75);
        }
        if state.highlight {
            post = post.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(-6.0))
                    .w(px(3.0))
                    .bg(p.filter_highlight.to_gpui()),
            );
        }
        post.into_any_element()
    }

    fn render_omitted(&self, t: usize) -> impl IntoElement {
        let p = self.palette;
        let thread = &self.threads[t];
        let no = thread.op.no;
        let expanded = self.expanded.contains(&no);
        let busy = self.expanding.contains(&no);
        let shown = self.prepared.posts[t].len().saturating_sub(1);
        let text = index_model::omitted_text(
            thread.omitted_posts,
            thread.omitted_images,
            expanded.then_some(shown),
        );
        let view = self.view.clone();
        let btn = div()
            .id(("index-expand", no))
            .min_w(px(22.0))
            .px(px(4.0))
            .flex()
            .justify_center()
            .border_1()
            .border_color(p.border_select.to_gpui())
            .rounded(px(3.0))
            .bg(p.bg_button.to_gpui())
            .text_color(p.text_primary.to_gpui())
            .cursor_pointer()
            .tooltip(tooltip(
                if expanded {
                    "Collapse thread"
                } else {
                    "Expand thread"
                },
                p,
            ))
            .on_click(move |_, _, cx| {
                let _ = view.update(cx, |v, cx| v.toggle_expand(no, cx));
            })
            .child(if busy {
                "…"
            } else if expanded {
                "−"
            } else {
                "+"
            });
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .my(px(4.0))
            .ml(px(8.0))
            .text_color(p.text_omitted.to_gpui())
            .child(btn)
            .child(text)
            .child(self.opener(
                link_text(("index-view-thread", no), "Click here to view.", None, p),
                no,
            ))
    }

    fn render_reply(&self, t: usize, ix: usize, _window: &mut Window, cx: &mut App) -> AnyElement {
        let p = self.palette;
        let thread_no = self.threads[t].op.no;
        let post = &self.prepared.posts[t][ix];
        let highlight = matches!(
            self.prepared.vis[t].get(ix),
            Some(ReplyVis::Shown { highlight: true })
        );
        let info = self
            .opener(
                div()
                    .id(("index-reply-no", post.no))
                    .cursor_pointer()
                    .hover(|s| s.underline()),
                thread_no,
            )
            .child(board_common::post_info(post, p));
        let mut bx = div()
            .id(("index-reply-box", post.no))
            .group("index-reply")
            .min_w_0()
            .p(px(2.0))
            .bg(if highlight {
                p.bg_highlight.to_gpui()
            } else {
                p.bg_surface.to_gpui()
            })
            .border_r_1()
            .border_b_1()
            .border_color(if highlight {
                p.border_post_highlight.to_gpui()
            } else {
                p.xt_reply_border.to_gpui()
            })
            .flex()
            .flex_col()
            .child(info)
            .child(self.post_body(post, thread_no, REPLY_THUMB_PX, "index-reply", cx));
        if self.prepared.states[t].hidden {
            bx = bx.opacity(0.75);
        }
        div()
            .flex()
            .flex_row()
            .items_start()
            .mb(px(layout::REPLY_GAP_PX))
            .child(
                div()
                    .flex_none()
                    .ml(px(2.0))
                    .mr(px(4.0))
                    .text_color(p.xt_side_arrows.to_gpui())
                    .child(">>"),
            )
            .child(bx)
            .into_any_element()
    }

    fn render_reply_stub(&self, t: usize, ix: usize) -> impl IntoElement {
        let p = self.palette;
        let post = &self.prepared.posts[t][ix];
        let no = post.no;
        let reason = match self.prepared.vis[t].get(ix) {
            Some(ReplyVis::Stub { reason }) => reason.clone(),
            _ => String::new(),
        };
        let label = index_model::reply_stub_label(post, &reason, self.settings.filter_reason);
        let view = self.view.clone();
        let mut stub = div()
            .id(("index-reply-stub", no))
            .flex()
            .flex_row()
            .gap(px(3.0))
            .mb(px(layout::REPLY_GAP_PX))
            .ml(px(20.0))
            .text_color(p.text_muted.to_gpui())
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                let _ = view.update(cx, |v, cx| v.reveal_reply(no, cx));
            })
            .child(div().text_color(p.text_link.to_gpui()).child("[+]"))
            .child(label);
        if !self.settings.filter_reason && !reason.is_empty() {
            stub = stub.tooltip(tooltip(reason, p));
        }
        stub
    }
}

/// OP with a file: file line, then `[thumb | info + comment]` like 4chan's float layout.
fn op_with_file(d: &FrameData, op: &Post, no: u64, cx: &mut App) -> Stateful<Div> {
    let p = d.palette;
    let mut col = div().flex().flex_col();
    if let Some(info) = board_common::file_info_text(op) {
        col = col.child(
            div()
                .ml(px(20.0))
                .flex()
                .flex_row()
                .gap(px(4.0))
                .child("File:")
                .child(
                    div()
                        .text_color(p.xt_file_link.to_gpui())
                        .underline()
                        .child(info),
                ),
        );
    }
    let (w, h) = board_common::thumb_size(op, OP_THUMB_PX);
    let max_px = (OP_THUMB_PX * d.scale).ceil() as u32;
    let blur = crate::catalog_model::spoiler_blur(op, &d.settings);
    let status = board_common::thumb_status(
        &d.shared,
        &ThumbSource::Chan {
            board: d.board.clone(),
            tim: op.tim.unwrap_or_default(),
        },
        max_px,
        blur,
        d.view.clone(),
        cx,
    );
    let thumb = d.opener(
        div()
            .id(("index-op-thumb", no))
            .flex_none()
            .mt(px(3.0))
            .mb(px(5.0))
            .mx(px(20.0))
            .cursor_pointer()
            .tooltip(tooltip("Open thread", p))
            .child(board_common::thumb_element(status, w, h, "index-post", p)),
        no,
    );
    let c = d.comment(op, no);
    let mut right = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(op_info_line(op, p, d, no));
    if !c.text.is_empty() {
        right = right.child(
            div()
                .my(px(layout::COMMENT_PADDING_Y_PX))
                .mx(px(layout::COMMENT_PADDING_X_PX))
                .child(board_common::styled_comment(
                    &c,
                    p,
                    d.settings.reveal_text_spoilers,
                )),
        );
    }
    div()
        .id(("index-op", no))
        .group("index-post")
        .relative()
        .mt(px(2.0))
        .mb(px(4.0))
        .flex()
        .flex_col()
        .child(col)
        .child(
            div()
                .flex()
                .flex_row()
                .items_start()
                .child(thumb)
                .child(right),
        )
}

fn op_info_line(op: &Post, p: &'static ThemePalette, d: &FrameData, no: u64) -> Div {
    let watched = d.watched.contains(&(d.board.clone(), no));
    let v_watch = d.view.clone();
    let op_post = op.clone();
    let heart = div()
        .id(("index-watch", no))
        .flex_none()
        .text_size(px(11.0 * 96.0 / 72.0))
        .line_height(px(14.0))
        .text_color(if watched {
            p.text_error.to_gpui()
        } else {
            p.text_muted.to_gpui()
        })
        .cursor_pointer()
        .hover(|s| s.text_color(p.text_error.to_gpui()))
        .tooltip(tooltip(
            if watched {
                "Unwatch thread"
            } else {
                "Watch thread"
            },
            p,
        ))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            let op = op_post.clone();
            let _ = v_watch.update(cx, |_, cx| cx.emit(CatalogEvent::ToggleWatch(Box::new(op))));
        })
        .child(if watched { "♥" } else { "♡" });
    let num = d
        .opener(
            div()
                .id(("index-no", no))
                .cursor_pointer()
                .hover(|s| s.underline()),
            no,
        )
        .child(board_common::post_info(op, p));
    let reply = d.opener(link_text(("index-reply", no), "[Reply]", None, p), no);
    let v_menu = d.view.clone();
    let menu = div()
        .id(("index-menu-btn", no))
        .flex_none()
        .px(px(2.0))
        .text_size(px(8.0))
        .opacity(0.75)
        .cursor_pointer()
        .hover(|s| s.opacity(1.0))
        .tooltip(tooltip("Thread menu", p))
        .on_click(move |e, _, cx| {
            cx.stop_propagation();
            let at = (e.position().x.as_f32(), e.position().y.as_f32());
            let _ = v_menu.update(cx, |v, cx| v.open_thread_menu(no, at, cx));
        })
        .child("▼");
    div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(4.0))
        .child(heart)
        .child(num)
        .child(reply)
        .child(menu)
}
