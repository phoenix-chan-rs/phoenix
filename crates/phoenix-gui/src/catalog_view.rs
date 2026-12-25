//! The virtualized catalog of a board tab (`src/catalog.ts`, `#catalog-controls`).
//!
//! * Data: `AppCore::get_catalog` (chan-api cache + rate limiter) and the board's hidden
//!   threads, fetched and indexed on the Tokio runtime; boards already loaded this session
//!   reopen instantly from [`CatalogShared::catalogs`] (the Tauri app's in-memory cache).
//! * Layout: a GPUI `list` whose first item is the board banner and whose other items are
//!   grid rows of [`catalog_model::columns_for_width`] cards. Only the rows on screen (plus an
//!   overdraw band) are built each frame; row heights are measured by GPUI.
//! * Thumbnails: requested while a row is built, loaded through `MediaLoader`, converted to
//!   BGRA off the UI thread and kept in a [`ThumbStore`] (VRAM budget, LRU eviction that frees
//!   the GPU textures). Loads for rows that scrolled away are cancelled.
//! * Filters, hidden threads, sort, search, "Show hidden" and stubs follow
//!   [`catalog_model::sorted_filtered`] (a port of `getSortedFiltered`).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use app_core::AppCore;
use app_core::tabs::Route;
use chan_api::Post;
use filters::{XtFilterEngine, XtMatch};
use gpui::{
    AnyElement, App, BoxShadow, ClickEvent, Context, Entity, EventEmitter, FontWeight,
    HighlightStyle, InteractiveElement, IntoElement, ListAlignment, ListOffset, ListState,
    MouseButton, ParentElement, Render, RenderImage, StatefulInteractiveElement, Styled,
    StyledText, Subscription, Task, WeakEntity, Window, deferred, div, img, list, point,
    prelude::*, px,
};
use media_engine::MediaLoader;
use storage::{AppSettings, HiddenThread};

use crate::catalog_model::{
    self, BadgeTone, CARD_MAX_HEIGHT_PX, CARD_WIDTH_PX, COL_GAP_PX, CatalogLayout, CatalogSort,
    EntryKind, IndexedCatalog, ROW_GAP_PX, SharedCatalog, ViewInputs,
};
use crate::frame_stats::{AUTOSCROLL_ENV, FRAME_LOG_ENV, FrameStats};
use crate::full_media::{self, FullMediaStore, VideoFrameStore};
use crate::media_model::{CATALOG_IMAGE_HOVER_DELAY_MS, MediaKind};
use crate::media_view::{self, MediaCtx, MediaFile, MediaHost};
use crate::shell::HEADER_FONT_SIZE_PX;
use crate::theme::{PAGE_FONT_SIZE_PX, ThemeName, ThemePalette, layout};
use crate::thumbs::{self, ThumbStatus, ThumbStore};
use crate::widgets::{TextInput, TextInputEvent, tooltip};

mod menu_hooks;

/// Rows rendered beyond the viewport (thumbnails there are prefetched).
const OVERDRAW_PX: f32 = 600.0;
/// Estimated row height before GPUI has measured it (scrollbar size).
const ROW_HEIGHT_HINT_PX: f32 = 250.0;
const SCROLLBAR_WIDTH_PX: f32 = 10.0;
/// Search debounce (`searchDebounceTimer`, 60 ms).
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(60);

/// State shared by every catalog tab.
pub struct CatalogShared {
    pub core: Option<AppCore>,
    pub loader: Option<MediaLoader>,
    pub runtime: Option<tokio::runtime::Handle>,
    pub thumbs: ThumbStore<Arc<RenderImage>>,
    /// Boards fetched this session (instant reopen, like `CatalogView.cache`).
    pub catalogs: HashMap<String, SharedCatalog>,
    pub filters: Arc<XtFilterEngine>,
    /// Bumped whenever `filters` changes.
    pub filters_gen: u64,
    /// Frame counter for thumbnail bookkeeping.
    pub frame: u64,
    /// Expanded / hovered originals (Step 4.3).
    pub full: FullMediaStore<Arc<RenderImage>>,
    /// The current frame of each video.
    pub video_frames: VideoFrameStore<Arc<RenderImage>>,
    /// XT Image Prefetching (disk cache only), run for the active thread tab.
    pub prefetcher: Option<media_engine::ImagePrefetcher>,
}

impl Default for CatalogShared {
    fn default() -> Self {
        Self {
            core: None,
            loader: None,
            runtime: None,
            thumbs: ThumbStore::new(thumbs::THUMB_BUDGET_BYTES, thumbs::MAX_IN_FLIGHT),
            catalogs: HashMap::new(),
            filters: Arc::new(XtFilterEngine::default()),
            filters_gen: 0,
            frame: 0,
            full: FullMediaStore::new(
                full_media::FULL_BUDGET_BYTES,
                full_media::MAX_FULL_IN_FLIGHT,
            ),
            video_frames: VideoFrameStore::new(full_media::VIDEO_FRAME_BUDGET_BYTES),
            prefetcher: None,
        }
    }
}

pub type SharedState = Rc<RefCell<CatalogShared>>;

/// Settings and watcher data a catalog depends on, pushed by the shell when they change.
#[derive(Clone)]
pub struct CatalogEnv {
    pub settings: Rc<AppSettings>,
    /// Watched threads as `(board, no)`.
    pub watched: Rc<HashSet<(String, u64)>>,
    pub theme: ThemeName,
    /// Board title from `/boards.json`, if known.
    pub board_title: Option<String>,
    pub version: u64,
}

impl Default for CatalogEnv {
    fn default() -> Self {
        Self {
            settings: Rc::new(AppSettings::default()),
            watched: Rc::new(HashSet::new()),
            theme: ThemeName::Tomorrow,
            board_title: None,
            version: 0,
        }
    }
}

/// What the catalog asks the shell to do.
#[derive(Debug, Clone)]
pub enum CatalogEvent {
    /// Tab spinner on/off.
    Loading(bool),
    /// Open a thread: in the current tab (`new_tab: None`) or in a new tab.
    Open {
        route: Route,
        new_tab: Option<bool>,
        hint: Option<String>,
    },
    Toast(String, bool),
    /// The sort select changed (persisted as `catalog_sort`).
    SortChanged(CatalogSort),
    ToggleWatch(Box<Post>),
    /// Open the `▼` thread menu or run one of its actions (hosted by the shell).
    PostMenu(Box<crate::post_menu::PostMenuRequest>),
    /// The search field let go of the keyboard (Esc).
    ReleaseFocus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LoadState {
    Idle,
    Loading,
    Loaded,
    Failed(String),
}

/// Everything a row needs to draw itself, shared by the list's item closure for one frame.
struct FrameData {
    board: String,
    catalog: SharedCatalog,
    layout: Rc<CatalogLayout>,
    matches: Rc<Vec<Option<XtMatch>>>,
    hidden: Rc<HashMap<u64, HiddenThread>>,
    watched: Rc<HashSet<(String, u64)>>,
    settings: Rc<AppSettings>,
    palette: &'static ThemePalette,
    cols: usize,
    selected: Option<usize>,
    thumb_px: u32,
    frame: u64,
    banner_title: String,
    banner_meta: String,
    hidden_label: Option<String>,
    show_hidden: bool,
    empty_message: Option<String>,
    shared: SharedState,
    view: WeakEntity<CatalogView>,
}

/// One board catalog tab.
pub struct CatalogView {
    pub board: String,
    shared: SharedState,
    env: CatalogEnv,
    state: LoadState,
    catalog: Option<SharedCatalog>,
    hidden: Rc<HashMap<u64, HiddenThread>>,
    matches: Rc<Vec<Option<XtMatch>>>,
    /// `(filters_gen, catalog fetched_at, thread count, filter_stubs)` the matches were computed for.
    matches_key: Option<(u64, u64, usize, bool)>,
    layout: Rc<CatalogLayout>,
    layout_dirty: bool,
    query: String,
    /// The search the list rows were last laid out for.
    rows_query: String,
    pub sort: CatalogSort,
    show_hidden: bool,
    revealed: HashSet<u64>,
    selected: Option<usize>,
    list: ListState,
    /// Back / Forward position waiting for the rows (`scroll_restore`).
    restore: crate::scroll_restore::ScrollRestore,
    rows_for: (usize, usize),
    pub search: Entity<TextInput>,
    sort_menu_open: bool,
    fetch_task: Option<Task<()>>,
    search_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
    frame_log: bool,
    stats: FrameStats,
    autoscroll: Option<AutoScroll>,
    scroll_drag: bool,
    /// XT Image Hover in Catalog (Step 4.3).
    media: Rc<RefCell<MediaHost>>,
    /// List scroll position when the image hover started (scrolling hides it).
    image_hover_scroll: Option<ListOffset>,
}

/// `PHOENIX_AUTOSCROLL=<secs>`: scroll down, then back up, logging frame times.
struct AutoScroll {
    secs: f32,
    started: Option<Instant>,
    done: bool,
}

impl EventEmitter<CatalogEvent> for CatalogView {}

impl CatalogView {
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
    pub fn new(board: &str, shared: SharedState, env: CatalogEnv, cx: &mut Context<Self>) -> Self {
        let palette = env.theme.palette();
        let search = cx.new(|cx| TextInput::new("Search ( / )", palette, cx));
        let sub = cx.subscribe(&search, |this, _input, event: &TextInputEvent, cx| {
            this.on_search_event(event, cx)
        });
        let sort = CatalogSort::from_setting(&env.settings.catalog_sort);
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
            shared,
            env,
            state: LoadState::Idle,
            catalog: None,
            hidden: Rc::new(HashMap::new()),
            matches: Rc::new(Vec::new()),
            matches_key: None,
            layout: Rc::new(CatalogLayout::default()),
            layout_dirty: true,
            query: String::new(),
            rows_query: String::new(),
            sort,
            show_hidden: false,
            revealed: HashSet::new(),
            selected: None,
            list: ListState::new(1, ListAlignment::Top, px(OVERDRAW_PX)),
            restore: Default::default(),
            rows_for: (usize::MAX, usize::MAX),
            search,
            sort_menu_open: false,
            fetch_task: None,
            search_task: None,
            _subscriptions: vec![sub],
            frame_log: std::env::var_os(FRAME_LOG_ENV).is_some() || autoscroll.is_some(),
            stats: FrameStats::default(),
            autoscroll,
            scroll_drag: false,
            media: Rc::new(RefCell::new(MediaHost::new(cx))),
            image_hover_scroll: None,
        };
        view.open(board, false, cx);
        view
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
        let sort = CatalogSort::from_setting(&env.settings.catalog_sort);
        if sort != self.sort {
            self.sort = sort;
        }
        let palette = env.theme.palette();
        self.search
            .update(cx, |input, _| input.set_palette(palette));
        self.env = env;
        self.layout_dirty = true;
        cx.notify();
    }

    /// Shows `board` (from the cache unless `force`), refetching hidden threads.
    pub fn open(&mut self, board: &str, force: bool, cx: &mut Context<Self>) {
        let switched = board != self.board;
        self.board = board.to_owned();
        self.show_hidden = false;
        self.revealed.clear();
        if switched {
            self.selected = None;
            self.catalog = None;
            self.hidden = Rc::new(HashMap::new());
            self.list.reset(1);
            self.rows_for = (usize::MAX, usize::MAX);
            // Search is per board: a new board starts unfiltered.
            self.search_task = None;
            self.query.clear();
            self.search.update(cx, |input, cx| input.set_text("", cx));
        }
        let cached = self.shared.borrow().catalogs.get(board).cloned();
        if let Some(c) = cached.clone()
            && !force
        {
            self.catalog = Some(c);
            self.state = LoadState::Loaded;
        } else if cached.is_none() {
            self.state = LoadState::Loading;
        }
        if force {
            self.shared.borrow_mut().thumbs.clear_failed();
        }
        self.layout_dirty = true;
        self.fetch(force, cached.is_some() && !force, cx);
        cx.notify();
    }

    /// The pointer entered / left the thumbnail of thread `no` (XT Image Hover in Catalog).
    fn card_thumb_hover(
        &mut self,
        no: u64,
        hovered: bool,
        pointer: gpui::Point<gpui::Pixels>,
        thumb: Option<Arc<RenderImage>>,
        cx: &mut Context<Self>,
    ) {
        if !hovered {
            if self
                .media
                .borrow_mut()
                .hover_leave(Some(no), &self.shared, cx)
            {
                cx.notify();
            }
            return;
        }
        let s = &self.env.settings;
        if !s.image_hover || !s.image_hover_catalog {
            return;
        }
        let Some(file) = self.catalog.as_ref().and_then(|c| {
            let t = c.threads.iter().find(|t| t.no() == no)?;
            MediaFile::from_post(&self.board, &t.post)
        }) else {
            return;
        };
        if !file.kind.expands() || (file.kind == MediaKind::Video && !s.image_hover_videos) {
            return;
        }
        self.image_hover_scroll = Some(self.list.logical_scroll_top());
        self.media.borrow_mut().hover_enter(
            no,
            file,
            thumb,
            pointer,
            Duration::from_millis(CATALOG_IMAGE_HOVER_DELAY_MS),
            cx,
        );
    }

    /// Header "Refresh" / XT "Update".
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let board = self.board.clone();
        self.open(&board, true, cx);
    }

    fn fetch(&mut self, force: bool, hidden_only: bool, cx: &mut Context<Self>) {
        let (core, handle) = {
            let s = self.shared.borrow();
            (s.core.clone(), s.runtime.clone())
        };
        let (Some(core), Some(handle)) = (core, handle) else {
            // The engine is not loaded yet; the shell calls `engine_ready` later.
            return;
        };
        let board = self.board.clone();
        if !hidden_only {
            cx.emit(CatalogEvent::Loading(true));
        }
        let started = Instant::now();
        let task = crate::runtime::spawn_on(&handle, async move {
            let hidden = core
                .list_hidden_threads(board.clone())
                .await
                .unwrap_or_default();
            let catalog = if hidden_only {
                None
            } else {
                Some(core.get_catalog(board.clone(), force).await.map(|payload| {
                    IndexedCatalog::from_pages(&board, &payload.pages, payload.fetched_at)
                }))
            };
            (hidden, catalog)
        });
        let board = self.board.clone();
        self.fetch_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.board != board {
                    return;
                }
                let Ok((hidden, catalog)) = result else {
                    return;
                };
                view.hidden = Rc::new(hidden.into_iter().map(|h| (h.thread_no, h)).collect());
                view.layout_dirty = true;
                if let Some(catalog) = catalog {
                    cx.emit(CatalogEvent::Loading(false));
                    match catalog {
                        Ok(c) => {
                            let c = Arc::new(c);
                            if view.frame_log {
                                eprintln!(
                                    "[phoenix-gui] /{board}/ catalog: {} threads in {} ms",
                                    c.threads.len(),
                                    started.elapsed().as_millis()
                                );
                            }
                            view.shared
                                .borrow_mut()
                                .catalogs
                                .insert(board.clone(), Arc::clone(&c));
                            view.catalog = Some(c);
                            view.state = LoadState::Loaded;
                            if force && view.env.settings.index_refresh_notifications {
                                cx.emit(CatalogEvent::Toast(
                                    format!("/{board}/ catalog refreshed"),
                                    false,
                                ));
                            }
                        }
                        Err(e) => {
                            if view.catalog.is_some() {
                                cx.emit(CatalogEvent::Toast(
                                    format!("Failed to refresh /{board}/ catalog: {e}"),
                                    true,
                                ));
                                view.state = LoadState::Loaded;
                            } else {
                                view.state = LoadState::Failed(e);
                            }
                        }
                    }
                }
                cx.notify();
            });
        }));
    }

    /// The engine finished loading after this view was created.
    pub fn engine_ready(&mut self, cx: &mut Context<Self>) {
        if self.catalog.is_none() {
            let board = self.board.clone();
            self.open(&board, false, cx);
        }
    }

    fn on_search_event(&mut self, event: &TextInputEvent, cx: &mut Context<Self>) {
        match event {
            TextInputEvent::Changed(text) => {
                let q = catalog_model::normalize_query(text);
                self.search_task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(SEARCH_DEBOUNCE).await;
                    let _ = this.update(cx, |view, cx| view.set_query(q, cx));
                }));
            }
            TextInputEvent::Submit(_) => {}
            TextInputEvent::Escape => cx.emit(CatalogEvent::ReleaseFocus),
        }
    }

    fn set_query(&mut self, q: String, cx: &mut Context<Self>) {
        if q != self.query {
            self.query = q;
            self.selected = None;
            self.layout_dirty = true;
            cx.notify();
        }
    }

    pub fn set_sort(&mut self, sort: CatalogSort, cx: &mut Context<Self>) {
        self.sort_menu_open = false;
        if sort != self.sort {
            self.sort = sort;
            self.layout_dirty = true;
            cx.emit(CatalogEvent::SortChanged(sort));
        }
        cx.notify();
    }

    /// XT "Cycle sort type".
    pub fn cycle_sort(&mut self, cx: &mut Context<Self>) {
        let next = self.sort.next();
        self.set_sort(next, cx);
        cx.emit(CatalogEvent::Toast(
            format!("Sort: {}", next.label()),
            false,
        ));
    }

    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |input, cx| {
            input.focus(window, cx);
            input.buffer.select_all();
            cx.notify();
        });
    }

    /// `phoenix:Page down` / `phoenix:Page up`.
    pub fn page(&mut self, dir: f32, cx: &mut Context<Self>) {
        let h = self.list.viewport_bounds().size.height;
        let step = if h > px(0.) { h * 0.9 } else { px(600.) };
        self.list.scroll_by(step * dir);
        cx.notify();
    }

    /// XT "Next thread" / "Previous thread" selection.
    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let n = self.layout.entries.len();
        if n == 0 {
            return;
        }
        let next = match self.selected {
            None if delta >= 0 => 0,
            None => n - 1,
            Some(i) => (i as isize + delta).clamp(0, n as isize - 1) as usize,
        };
        self.selected = Some(next);
        let cols = self.rows_for.1.max(1);
        self.list
            .scroll_to_reveal_item(1 + catalog_model::row_of_entry(next, cols));
        cx.notify();
    }

    /// XT "Open thread" / "Open thread tab" / "Watch" on the selected card.
    pub fn act_on_selected(&mut self, action: SelectedAction, cx: &mut Context<Self>) {
        let (Some(i), Some(catalog)) = (self.selected, self.catalog.clone()) else {
            return;
        };
        let Some(entry) = self.layout.entries.get(i) else {
            return;
        };
        let t = &catalog.threads[entry.thread];
        match action {
            SelectedAction::Open => self.open_thread(t.no(), &t.subject, None, cx),
            SelectedAction::OpenTab => self.open_thread(t.no(), &t.subject, Some(true), cx),
            SelectedAction::Watch => {
                cx.emit(CatalogEvent::ToggleWatch(Box::new(t.post.clone())));
            }
        }
    }

    fn open_thread(
        &mut self,
        no: u64,
        subject: &str,
        new_tab: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        let hint = (!subject.is_empty()).then(|| subject.to_owned());
        cx.emit(CatalogEvent::Open {
            route: Route::Thread {
                board: self.board.clone(),
                thread_no: no,
            },
            new_tab,
            hint,
        });
    }

    /// A click on a card (`installTabInput` + `plainClickOpensTab`).
    fn card_clicked(
        &mut self,
        thread: usize,
        e: &ClickEvent,
        on_thumb: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let Some(t) = catalog.threads.get(thread) else {
            return;
        };
        let m = e.modifiers();
        if e.is_middle_click() {
            self.open_thread(t.no(), &t.subject, Some(!m.shift), cx);
            return;
        }
        if !e.standard_click() || m.alt {
            return;
        }
        if m.control || m.platform {
            self.open_thread(t.no(), &t.subject, Some(!m.shift), cx);
        } else if m.shift && on_thumb {
            self.quick_filter_md5(t.no(), cx);
        } else if !m.shift && self.env.settings.open_threads_in_new_tab {
            self.open_thread(t.no(), &t.subject, Some(false), cx);
        } else {
            self.open_thread(t.no(), &t.subject, None, cx);
        }
    }

    fn hide_thread(&mut self, no: u64, cx: &mut Context<Self>) {
        let entry = HiddenThread {
            board: self.board.clone(),
            thread_no: no,
            make_stub: self.env.settings.filter_stubs,
            reason: "Hidden manually".into(),
            created_at: storage::now_unix_secs() as i64,
        };
        Rc::make_mut(&mut self.hidden).insert(no, entry.clone());
        self.revealed.remove(&no);
        self.layout_dirty = true;
        self.persist_hidden(Some(entry), no, cx);
        cx.notify();
    }

    fn stub_clicked(&mut self, no: u64, cx: &mut Context<Self>) {
        if self.hidden.contains_key(&no) {
            Rc::make_mut(&mut self.hidden).remove(&no);
            self.revealed.insert(no);
            self.persist_hidden(None, no, cx);
        } else {
            self.revealed.insert(no);
        }
        self.layout_dirty = true;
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

    fn toggle_show_hidden(&mut self, cx: &mut Context<Self>) {
        self.show_hidden = !self.show_hidden;
        self.layout_dirty = true;
        cx.notify();
    }

    /// Recomputes filter matches and the sorted entries when their inputs changed.
    fn ensure_layout(&mut self) {
        let Some(catalog) = self.catalog.clone() else {
            return;
        };
        let (filters, gen_) = {
            let s = self.shared.borrow();
            (Arc::clone(&s.filters), s.filters_gen)
        };
        let stubs = self.env.settings.filter_stubs;
        let key = (gen_, catalog.fetched_at, catalog.threads.len(), stubs);
        if self.matches_key != Some(key) {
            self.matches = Rc::new(catalog_model::evaluate_filters(&filters, &catalog, stubs));
            self.matches_key = Some(key);
            self.layout_dirty = true;
        }
        if !self.layout_dirty {
            return;
        }
        let watched: HashSet<u64> = self
            .env
            .watched
            .iter()
            .filter(|(b, _)| *b == self.board)
            .map(|(_, n)| *n)
            .collect();
        let s = &self.env.settings;
        let inputs = ViewInputs {
            query: &self.query,
            sort: self.sort,
            hidden: Some(&self.hidden),
            revealed: Some(&self.revealed),
            show_hidden: self.show_hidden,
            anchor_hidden: s.anchor_hidden_threads,
            pin_watched: s.pin_watched_threads,
            watched: Some(&watched),
        };
        self.layout = Rc::new(catalog_model::sorted_filtered(
            &catalog,
            &self.matches,
            &inputs,
        ));
        self.layout_dirty = false;
        self.rows_for = (usize::MAX, self.rows_for.1);
    }

    /// Resets the list when the number of rows changes, keeping the first visible card.
    fn sync_rows(&mut self, cols: usize) {
        let entries = self.layout.entries.len();
        if self.rows_for == (entries, cols) {
            return;
        }
        let old_cols = self.rows_for.1;
        let top = self.list.logical_scroll_top();
        let first_entry = if old_cols != usize::MAX && top.item_ix > 0 {
            Some((top.item_ix - 1) * old_cols)
        } else {
            None
        };
        let rows = catalog_model::row_count(entries, cols).max(1);
        self.list
            .reset_with_uniform_height(rows + 1, px(ROW_HEIGHT_HINT_PX));
        // Keep the position on a resize and on a refresh of the same search (background
        // update, hidden-thread list, Back / Forward restore); a new search starts at the top.
        let same_search = self.rows_query == self.query;
        if (self.rows_for.0 == entries || same_search)
            && let Some(first) = first_entry
        {
            self.list.scroll_to(ListOffset {
                item_ix: 1 + catalog_model::row_of_entry(first.min(entries), cols),
                offset_in_item: px(0.),
            });
        }
        self.rows_for = (entries, cols);
        self.rows_query.clone_from(&self.query);
    }

    fn drive_autoscroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ready = self.state == LoadState::Loaded && !self.layout.entries.is_empty();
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
                    s.line(&format!("/{}/ catalog autoscroll", self.board))
                );
            }
            let s = self.shared.borrow();
            eprintln!(
                "[phoenix-gui] thumbnails: {} cached ({:.1} MiB), {} in flight",
                s.thumbs.cached(),
                s.thumbs.used_bytes() as f64 / (1024.0 * 1024.0),
                s.thumbs.in_flight()
            );
            return;
        }
        // Down for the first half, up for the second, ~1500 px/s.
        let dir = if t < auto.secs / 2.0 { 1.0 } else { -1.0 };
        self.list.scroll_by(px(25.0 * dir));
        window.request_animation_frame();
        let _ = cx;
    }

    fn frame_data(&self, cols: usize, window: &Window, cx: &Context<Self>) -> Option<FrameData> {
        let catalog = self.catalog.clone()?;
        let s = &self.env.settings;
        let title =
            catalog_model::board_banner_title(&self.board, self.env.board_title.as_deref(), s);
        let hidden_count = self.layout.hidden_count;
        let frame = self.shared.borrow().frame;
        Some(FrameData {
            board: self.board.clone(),
            catalog: Arc::clone(&catalog),
            layout: Rc::clone(&self.layout),
            matches: Rc::clone(&self.matches),
            hidden: Rc::clone(&self.hidden),
            watched: Rc::clone(&self.env.watched),
            settings: Rc::clone(&self.env.settings),
            palette: self.env.theme.palette(),
            cols,
            selected: self.selected,
            thumb_px: ((catalog_model::THUMB_MAX_PX as f32) * window.scale_factor()).ceil() as u32,
            frame,
            banner_title: title,
            banner_meta: catalog_model::meta_text(catalog.threads.len(), hidden_count),
            hidden_label: catalog_model::show_hidden_label(hidden_count, self.show_hidden),
            show_hidden: self.show_hidden,
            empty_message: self
                .layout
                .entries
                .is_empty()
                .then(|| catalog_model::empty_message(&self.query, hidden_count)),
            shared: Rc::clone(&self.shared),
            view: cx.weak_entity(),
        })
    }
}

/// Keyboard actions on the selected card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectedAction {
    Open,
    OpenTab,
    Watch,
}

impl Render for CatalogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let build_start = Instant::now();
        if self.frame_log {
            self.stats.frame(build_start);
        }
        // Thumbnail bookkeeping: a new frame; cancel loads not on screen in the last one.
        {
            let mut s = self.shared.borrow_mut();
            s.frame += 1;
            let oldest = s.frame.saturating_sub(1);
            s.thumbs.cancel_stale(oldest);
        }
        self.ensure_layout();
        self.media.borrow_mut().begin_frame(Instant::now());
        media_view::sync_players(&self.media, &self.shared, &self.env.settings, cx);
        if self.image_hover_scroll.is_some()
            && self.image_hover_scroll != Some(self.list.logical_scroll_top())
        {
            self.image_hover_scroll = None;
            self.media.borrow_mut().hover_leave(None, &self.shared, cx);
        }
        let p = self.env.theme.palette();
        let width = window.viewport_size().width.as_f32()
            - 2.0 * layout::APP_CONTENT_PADDING_X_PX
            - SCROLLBAR_WIDTH_PX
            - 4.0;
        let cols = catalog_model::columns_for_width(width);
        self.sync_rows(cols);
        let ready = !self.layout.entries.is_empty();
        self.restore.apply(&self.list, ready);
        self.drive_autoscroll(window, cx);

        let controls = self.render_controls(cx).into_any_element();
        let body: AnyElement = match (&self.state, self.frame_data(cols, window, cx)) {
            (_, Some(data)) => {
                let data = Rc::new(data);
                let rows = list(self.list.clone(), move |ix, window, cx| {
                    data.render_item(ix, window, cx)
                })
                .size_full();
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(rows)
                    .child(self.render_scrollbar(cx).into_any_element())
                    .into_any_element()
            }
            (LoadState::Failed(e), None) => state_panel(
                p,
                format!("Failed to load /{}/ catalog: {e}", self.board),
                true,
            ),
            (_, None) => state_panel(p, format!("Loading /{}/ catalog…", self.board), false),
        };

        let image_hover = {
            let weak = cx.weak_entity();
            let repaint: crate::comment_render::Repaint = Rc::new(move |cx: &mut App| {
                let _ = weak.update(cx, |_, cx| cx.notify());
            });
            let ctx = MediaCtx {
                host: &self.media,
                shared: &self.shared,
                settings: &self.env.settings,
                palette: p,
                repaint: &repaint,
            };
            media_view::render_hover_overlay(
                &ctx,
                Duration::from_millis(CATALOG_IMAGE_HOVER_DELAY_MS),
                window,
                cx,
            )
        };
        self.media.borrow_mut().schedule_wake(cx);
        let mut root = div()
            .id("catalog-view")
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .on_mouse_move(cx.listener(|this, e: &gpui::MouseMoveEvent, _, cx| {
                if this.media.borrow_mut().hover_move(e.position) {
                    cx.notify();
                }
            }))
            .child(controls)
            .child(body)
            .children(image_hover);
        if self.sort_menu_open {
            root = root.child(deferred(self.render_sort_menu(cx)).with_priority(1));
        }
        if self.frame_log {
            self.stats.build_time(build_start.elapsed());
            if self.autoscroll.is_none()
                && self.stats.len() >= 240
                && let Some(s) = self.stats.take_summary()
            {
                eprintln!("{}", s.line(&format!("/{}/ catalog", self.board)));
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
        .text_color(if error {
            p.text_error.to_gpui()
        } else {
            p.text_muted.to_gpui()
        })
        .child(text)
        .into_any_element()
}

fn shadow(p: &ThemePalette) -> Vec<BoxShadow> {
    p.xt_catalog_shadow
        .map(|s| {
            vec![BoxShadow {
                color: s.color.to_gpui().into(),
                offset: point(px(s.offset_x), px(s.offset_y)),
                blur_radius: px(s.blur),
                spread_radius: px(0.),
                inset: false,
            }]
        })
        .unwrap_or_default()
}

impl CatalogView {
    /// `#catalog-controls`: search box with `visible/total` counter and the sort select.
    fn render_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.theme.palette();
        let count = match &self.catalog {
            Some(c) => {
                catalog_model::search_count(self.layout.entries.len(), c.threads.len(), &self.query)
            }
            None => None,
        };
        let input_box = |child: AnyElement| {
            div()
                .h(px(20.0))
                .px(px(6.0))
                .flex()
                .items_center()
                .bg(p.bg_input.to_gpui())
                .border_1()
                .border_color(p.border_input.to_gpui())
                .rounded(px(2.0))
                .child(child)
        };
        div()
            .flex()
            .flex_none()
            .flex_row()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .pt(px(6.0))
            .px(px(3.0))
            .text_size(px(HEADER_FONT_SIZE_PX))
            .line_height(px(18.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(input_box(
                        div()
                            .w(px(180.0))
                            .h(px(18.0))
                            .child(self.search.clone())
                            .into_any_element(),
                    ))
                    .children(count.map(|c| div().text_color(p.text_muted.to_gpui()).child(c))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child("Sort by:")
                    .child(
                        div()
                            .id("sort-select")
                            .cursor_pointer()
                            .tooltip(tooltip("Catalog sort order", p))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sort_menu_open = !this.sort_menu_open;
                                cx.notify();
                            }))
                            .child(input_box(
                                div()
                                    .min_w(px(96.0))
                                    .flex()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .child(self.sort.label())
                                    .child("▾")
                                    .into_any_element(),
                            )),
                    ),
            )
    }

    fn render_sort_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.theme.palette();
        div()
            .id("sort-menu")
            .absolute()
            .top(px(28.0))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("sort-menu-box")
                    .ml(px(260.0))
                    .flex()
                    .flex_col()
                    .py(px(2.0))
                    .bg(p.bg_elevated.to_gpui())
                    .border_1()
                    .border_color(p.border_strong.to_gpui())
                    .text_size(px(HEADER_FONT_SIZE_PX))
                    .occlude()
                    .children(CatalogSort::ALL.into_iter().map(|sort| {
                        let on = sort == self.sort;
                        div()
                            .id(sort.setting_value())
                            .px(px(10.0))
                            .py(px(2.0))
                            .cursor_pointer()
                            .text_color(if on {
                                p.text_primary.to_gpui()
                            } else {
                                p.text_link.to_gpui()
                            })
                            .hover(|s| s.bg(p.bg_hover.to_gpui()))
                            .on_click(cx.listener(move |this, _, _, cx| this.set_sort(sort, cx)))
                            .child(sort.label())
                    })),
            )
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
            .id("catalog-scrollbar")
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
    let frac = catalog_model::scroll_fraction(y - top, h);
    list.set_offset_from_scrollbar(point(px(0.), px(-(frac * max))));
}

impl FrameData {
    fn render_item(&self, ix: usize, window: &mut Window, cx: &mut App) -> AnyElement {
        if ix == 0 {
            return self.render_banner(cx);
        }
        let row = ix - 1;
        let p = self.palette;
        if let Some(msg) = &self.empty_message {
            return div()
                .flex()
                .justify_center()
                .pt(px(20.0))
                .text_color(p.text_muted.to_gpui())
                .child(msg.clone())
                .into_any_element();
        }
        let range = catalog_model::row_entries(row, self.cols, self.layout.entries.len());
        let mut cards = Vec::with_capacity(range.len());
        for entry_ix in range {
            cards.push(self.render_entry(entry_ix, window, cx));
        }
        div()
            .w_full()
            .flex()
            .flex_row()
            .justify_center()
            .items_start()
            .gap(px(COL_GAP_PX))
            .pb(px(ROW_GAP_PX))
            .px(px(layout::APP_CONTENT_PADDING_X_PX))
            .pr(px(SCROLLBAR_WIDTH_PX + 2.0))
            .children(cards)
            .into_any_element()
    }

    fn render_banner(&self, _cx: &mut App) -> AnyElement {
        let p = self.palette;
        let view = self.view.clone();
        let right = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .text_size(px(HEADER_FONT_SIZE_PX))
            .text_color(p.text_muted.to_gpui())
            .children(self.hidden_label.clone().map(|label| {
                div()
                    .id("show-hidden")
                    .px(px(6.0))
                    .h(px(18.0))
                    .flex()
                    .items_center()
                    .bg(p.bg_input.to_gpui())
                    .border_1()
                    .border_color(if self.show_hidden {
                        p.border_highlight.to_gpui()
                    } else {
                        p.border_input.to_gpui()
                    })
                    .rounded(px(2.0))
                    .text_color(if self.show_hidden {
                        p.text_link_hover.to_gpui()
                    } else {
                        p.text_primary.to_gpui()
                    })
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        let _ = view.update(cx, |v, cx| v.toggle_show_hidden(cx));
                    })
                    .child(label)
            }))
            .child(self.banner_meta.clone());
        div()
            .flex()
            .flex_col()
            .items_center()
            .mt(px(6.0))
            .mb(px(8.0))
            .mx(px(layout::APP_CONTENT_PADDING_X_PX))
            .mr(px(SCROLLBAR_WIDTH_PX + 2.0))
            .pb(px(4.0))
            .border_b_1()
            .border_color(p.hr_color.to_gpui())
            .child(
                div()
                    .font_family("Tahoma")
                    .text_size(px(28.0))
                    .line_height(px(34.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(p.xt_board_title.to_gpui())
                    .child(self.banner_title.clone()),
            )
            .child(right)
            .into_any_element()
    }

    fn render_entry(&self, entry_ix: usize, window: &mut Window, cx: &mut App) -> AnyElement {
        let entry = self.layout.entries[entry_ix];
        let t = &self.catalog.threads[entry.thread];
        match entry.kind {
            EntryKind::Stub => self.render_stub(entry.thread),
            EntryKind::Card { hidden_preview } => {
                self.render_card(entry_ix, entry.thread, hidden_preview, t, window, cx)
            }
        }
    }

    fn render_stub(&self, thread: usize) -> AnyElement {
        let p = self.palette;
        let t = &self.catalog.threads[thread];
        let no = t.no();
        let manual = self.hidden.get(&no);
        let m = self.matches.get(thread).and_then(Option::as_ref);
        let reason = catalog_model::hide_reason(manual, m);
        let label = catalog_model::stub_label(&t.subject, no, &reason, self.settings.filter_reason);
        let view = self.view.clone();
        let view_menu = self.view.clone();
        div()
            .id(("catalog-stub", no))
            .w(px(CARD_WIDTH_PX))
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(6.0))
            .py(px(4.0))
            .min_h(px(28.0))
            .bg(p.bg_elevated.to_gpui())
            .border_1()
            .border_dashed()
            .border_color(p.border_strong.to_gpui())
            .rounded(px(4.0))
            .text_color(p.text_muted.to_gpui())
            .font_family("Consolas")
            .text_size(px(11.0))
            .cursor_pointer()
            .hover(|s| {
                s.text_color(p.text_primary.to_gpui())
                    .border_color(p.border_highlight.to_gpui())
                    .bg(p.bg_hover.to_gpui())
            })
            .tooltip(tooltip(reason, p))
            .on_click(move |_, _, cx| {
                let _ = view.update(cx, |v, cx| v.stub_clicked(no, cx));
            })
            .child(div().text_color(p.text_link.to_gpui()).child("[+]"))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(label),
            )
            .child(
                div()
                    .id(("stub-menu", no))
                    .px(px(3.0))
                    .on_click(move |e, _, cx| {
                        cx.stop_propagation();
                        let at = (e.position().x.as_f32(), e.position().y.as_f32());
                        let _ = view_menu.update(cx, |v, cx| v.open_thread_menu(no, at, cx));
                    })
                    .child("▼"),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_card(
        &self,
        entry_ix: usize,
        thread: usize,
        hidden_preview: bool,
        t: &catalog_model::IndexedThread,
        _window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let p = self.palette;
        let post = &t.post;
        let no = t.no();
        let m = self.matches.get(thread).and_then(Option::as_ref);
        let top = m.is_some_and(|m| m.top);
        let highlight = m.is_some_and(|m| m.highlight);
        let watched = self.watched.contains(&(self.board.clone(), no));

        // ---- thumbnail
        let mut thumb = div()
            .id(("catalog-thumb", no))
            .relative()
            // Never shrunk by the card's max height: a long teaser used to squeeze this box,
            // so the image spilled down under the stats and subject. The text is clipped
            // at the card's bottom instead, as in 4chan's catalog.
            .flex_none()
            .flex()
            .justify_center()
            .min_h(px(catalog_model::THUMB_BOX_MIN_PX))
            .w_full();
        let mut ready: Option<Arc<RenderImage>> = None;
        if let Some(tim) = post.tim {
            let (w, h) = catalog_model::thumb_display_size(post);
            let blur = catalog_model::spoiler_blur(post, &self.settings);
            let status = self.thumb_status(tim, blur, cx);
            let image: AnyElement = match status {
                ThumbStatus::Ready(images) => {
                    ready = Some(images.normal.clone());
                    let mut wrap = div()
                        .relative()
                        .w(px(w))
                        .h(px(h))
                        .shadow(shadow(p))
                        .child(img(images.normal.clone()).w(px(w)).h(px(h)));
                    if let Some(blurred) = images.blurred.clone() {
                        wrap = wrap.child(
                            div()
                                .absolute()
                                .top_0()
                                .left_0()
                                .group_hover("catalog-card", |s| s.opacity(0.))
                                .child(img(blurred).w(px(w)).h(px(h))),
                        );
                    }
                    wrap.into_any_element()
                }
                ThumbStatus::Failed => div()
                    .w(px(w))
                    .h(px(h))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(p.bg_surface.to_gpui())
                    .text_color(p.text_muted.to_gpui())
                    .text_size(px(10.0))
                    .child("×")
                    .into_any_element(),
                ThumbStatus::Missing | ThumbStatus::Loading => div()
                    .w(px(w))
                    .h(px(h))
                    .bg(p.bg_surface.to_gpui())
                    .into_any_element(),
            };
            thumb = thumb.child(image);
        } else {
            thumb = thumb.child(
                div()
                    .pt(px(12.0))
                    .text_size(px(11.0))
                    .text_color(p.text_muted.to_gpui())
                    .child("No Image"),
            );
        }
        let view = self.view.clone();
        if post.tim.is_some() && self.settings.image_hover && self.settings.image_hover_catalog {
            let view_hover = self.view.clone();
            thumb = thumb.on_hover(move |hovered, window, cx| {
                let pos = window.mouse_position();
                let (hovered, img) = (*hovered, ready.clone());
                let _ =
                    view_hover.update(cx, |v, cx| v.card_thumb_hover(no, hovered, pos, img, cx));
            });
        }
        thumb = thumb
            .tooltip(tooltip(
                "Click to open thread · Shift+Click to quick-filter MD5",
                p,
            ))
            .on_click(move |e, _, cx| {
                cx.stop_propagation();
                let e = e.clone();
                let _ = view.update(cx, |v, cx| v.card_clicked(thread, &e, true, cx));
            });

        let badges = catalog_model::badges(post, hidden_preview, top);
        if !badges.is_empty() {
            thumb = thumb.child(
                div()
                    .absolute()
                    .top(px(0.))
                    .left(px(3.0))
                    .flex()
                    .gap(px(3.0))
                    .children(badges.into_iter().map(|(text, tone)| {
                        div()
                            .px(px(4.0))
                            .rounded(px(3.0))
                            .bg(p.overlay_chip_bg.to_gpui())
                            .border_1()
                            .border_color(p.border_subtle.to_gpui())
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(match tone {
                                BadgeTone::Error => p.text_error.to_gpui(),
                                BadgeTone::Quote => p.text_quote.to_gpui(),
                                BadgeTone::Pinned => p.accent_watch_active.to_gpui(),
                            })
                            .child(text)
                    })),
            );
        }
        thumb = thumb.child(self.card_actions(no, thread, watched));

        // ---- body
        let (replies, images) = catalog_model::reply_image_counts(post);
        let stats_text = format!("R: {replies} / I: {images}");
        let r_start = 3;
        let r_end = r_start + replies.to_string().len();
        let i_start = r_end + 6;
        let bold = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            ..HighlightStyle::default()
        };
        let stats_tip = catalog_model::stats_tooltip(post, t.page);
        let mut stats = div()
            .id(("catalog-stats", no))
            .mt(px(2.0))
            .text_size(px(10.0))
            .line_height(px(12.0))
            .text_color(p.text_primary.to_gpui())
            .child(
                StyledText::new(stats_text.clone())
                    .with_highlights([(r_start..r_end, bold), (i_start..stats_text.len(), bold)]),
            );
        if !stats_tip.is_empty() {
            stats = stats.tooltip(tooltip(stats_tip, p));
        }

        let (teaser, bold_len) = catalog_model::teaser(&t.subject, &t.snippet, false);
        let teaser_el = (!teaser.is_empty()).then(|| {
            let mut text = StyledText::new(teaser);
            if bold_len > 0 {
                text = text.with_highlights([(0..bold_len, bold)]);
            }
            div()
                .w_full()
                .text_size(px(PAGE_FONT_SIZE_PX))
                .line_height(px(15.0))
                .child(text)
        });

        let view = self.view.clone();
        let view_aux = self.view.clone();
        let mut card = div()
            .id(("catalog-card", no))
            .group("catalog-card")
            .relative()
            .w(px(CARD_WIDTH_PX))
            .max_h(px(CARD_MAX_HEIGHT_PX))
            .overflow_hidden()
            .pt(px(catalog_model::CARD_PAD_TOP_PX))
            .pb(px(catalog_model::CARD_PAD_BOTTOM_PX))
            .flex()
            .flex_col()
            .items_center()
            .text_center()
            .cursor_pointer()
            .on_click(move |e, _, cx| {
                let e = e.clone();
                let _ = view.update(cx, |v, cx| v.card_clicked(thread, &e, false, cx));
            })
            .on_aux_click(move |e, _, cx| {
                if e.is_middle_click() {
                    let e = e.clone();
                    let _ = view_aux.update(cx, |v, cx| v.card_clicked(thread, &e, false, cx));
                }
            })
            .child(thumb)
            .child(
                div()
                    .w_full()
                    .min_h_0()
                    .max_h(px(catalog_model::card_text_room(post)))
                    .overflow_hidden()
                    .px(px(2.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(stats)
                    .children(teaser_el),
            );
        if hidden_preview {
            card = card.opacity(0.72);
        }
        if highlight {
            card = card.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .w(px(5.0))
                    .bg(p.filter_highlight.to_gpui()),
            );
        }
        if self.selected == Some(entry_ix) {
            card = card.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .border_2()
                    .border_color(p.border_highlight.to_gpui()),
            );
        }
        card.into_any_element()
    }

    /// Watch `★`, Hide `−` and Menu `▼` over the thumbnail (visible on hover; a watched star
    /// always shows).
    fn card_actions(&self, no: u64, thread: usize, watched: bool) -> impl IntoElement {
        let p = self.palette;
        let button = |id: &'static str, glyph: &'static str| {
            div()
                .id((id, no))
                .w(px(20.0))
                .h(px(20.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.0))
                .bg(p.overlay_chip_bg.to_gpui())
                .border_1()
                .border_color(p.border_subtle.to_gpui())
                .text_size(px(11.0))
                .cursor_pointer()
                .opacity(0.)
                .group_hover("catalog-card", |s| s.opacity(1.))
                .hover(|s| s.border_color(p.border_strong.to_gpui()))
                .child(glyph)
        };
        let v_hide = self.view.clone();
        let v_menu = self.view.clone();
        let v_watch = self.view.clone();
        let post = self.catalog.threads[thread].post.clone();
        let mut watch = button("catalog-watch", if watched { "★" } else { "☆" })
            .text_color(if watched {
                p.accent_watch_active.to_gpui()
            } else {
                p.text_muted.to_gpui()
            })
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
                let post = post.clone();
                let _ = v_watch.update(cx, |_, cx| {
                    cx.emit(CatalogEvent::ToggleWatch(Box::new(post)))
                });
            });
        if watched {
            watch = watch
                .opacity(1.)
                .border_color(p.accent_watch_active.to_gpui());
        }
        div()
            .absolute()
            .top(px(0.))
            .right(px(5.0))
            .flex()
            .gap(px(3.0))
            .child(
                button("catalog-hide", "−")
                    .text_color(p.text_error.to_gpui())
                    .tooltip(tooltip("Hide thread", p))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let _ = v_hide.update(cx, |v, cx| v.hide_thread(no, cx));
                    }),
            )
            .child(
                button("catalog-menu", "▼")
                    .text_color(p.text_primary.to_gpui())
                    .tooltip(tooltip("Thread menu", p))
                    .on_click(move |e, _, cx| {
                        cx.stop_propagation();
                        let at = (e.position().x.as_f32(), e.position().y.as_f32());
                        let _ = v_menu.update(cx, |v, cx| v.open_thread_menu(no, at, cx));
                    }),
            )
            .child(watch)
    }

    /// Current thumbnail state; starts a background load when it is missing.
    fn thumb_status(&self, tim: u64, blur: bool, cx: &mut App) -> ThumbStatus<Arc<RenderImage>> {
        let key = thumbs::thumb_key(&self.board, tim, self.thumb_px);
        let (status, start) = {
            let mut s = self.shared.borrow_mut();
            let status = s.thumbs.status(&key);
            let start = match status {
                ThumbStatus::Missing | ThumbStatus::Loading => s
                    .thumbs
                    .request(&key, self.frame)
                    .and_then(|token| Some((token, s.loader.clone()?, s.runtime.clone()?))),
                _ => None,
            };
            (status, start)
        };
        if let Some((token, loader, handle)) = start {
            let shared = Rc::clone(&self.shared);
            let view = self.view.clone();
            let task = crate::runtime::spawn_on(
                &handle,
                thumbs::load_thumb(loader, key.clone(), blur, token),
            );
            cx.spawn(async move |cx| {
                let result = task.await;
                cx.update(|cx| {
                    let freed = {
                        let mut s = shared.borrow_mut();
                        match result {
                            Ok(Ok(images)) => s.thumbs.finish_ok(key, images),
                            Ok(Err(media_engine::MediaError::Cancelled)) | Err(_) => {
                                s.thumbs.finish_err(&key, true);
                                Vec::new()
                            }
                            Ok(Err(_)) => {
                                s.thumbs.finish_err(&key, false);
                                Vec::new()
                            }
                        }
                    };
                    for image in freed {
                        cx.drop_image(image, None);
                    }
                    let _ = view.update(cx, |_, cx| cx.notify());
                });
            })
            .detach();
            return ThumbStatus::Loading;
        }
        status
    }
}

impl Drop for CatalogView {
    fn drop(&mut self) {
        if let Some(s) = self.stats.take_summary()
            && self.frame_log
        {
            eprintln!("{}", s.line(&format!("/{}/ catalog", self.board)));
        }
    }
}
