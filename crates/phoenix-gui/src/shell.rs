//! Root view: tab strip + 4chan XT header bar over the active tab's view.
//!
//! The first frame is painted from defaults (Tomorrow, no tabs) before the database has been
//! touched; boot results arrive through the runtime bridge, restore the saved tabs and repaint.
//!
//! Settings writes (only on user actions, the same fields the Tauri app writes): `saved_tabs` /
//! `saved_tab_active` (debounced 700 ms like `scheduleSaveTabs`, flushed on quit),
//! `favorite_boards` (Boards modal), `theme` (theme switcher) and `index_mode` (Index | Catalog
//! switch). Each write re-reads the stored settings and changes only its own fields.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_core::tabs::{Route, route_label, route_to_hash};
use chan_api::BoardInfo;
use gpui::{
    AnyElement, Context, Entity, FocusHandle, IntoElement, KeyDownEvent, MouseButton,
    NavigationDirection, ParentElement, Render, Styled, Subscription, Task, Window, deferred, div,
    prelude::*, px,
};
use storage::{AppSettings, WatchedThread};

mod gallery_glue;
mod history_glue;
mod post_menu_host;
mod qr_glue;
mod settings_glue;
mod thread_tabs;
mod watcher_glue;

pub use qr_glue::QrRequest;

use crate::boardnav::{BoardView, board_home_route, route_board};
use crate::boards_modal::BoardsModal;
use crate::boot::DbSource;
use crate::catalog_view::{
    CatalogEnv, CatalogEvent, CatalogShared, CatalogView, SelectedAction, SharedState,
};
use crate::shortcuts::{Command, KeyContext, Mods, ShortcutDispatcher, view_context};
use crate::tab_state::{TabLabelSettings, TabSession, apply_saved_tabs};
use crate::theme::{PAGE_FONT_FAMILY, PAGE_FONT_SIZE_PX, ThemeName, layout};

/// Header / tab strip font size: XT's 9pt.
pub const HEADER_FONT_SIZE_PX: f32 = 9.0 * 96.0 / 72.0;

/// Delay before the tab list is written after a change (`scheduleSaveTabs`).
const TAB_SAVE_DELAY: Duration = Duration::from_millis(700);
const TOAST_DURATION: Duration = Duration::from_millis(2600);

/// Serializes settings read-modify-write cycles so concurrent writes never lose a field.
static SETTINGS_WRITE: Mutex<()> = Mutex::new(());

/// Progress of the background boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BootStatus {
    Loading,
    Ready {
        db: DbSource,
        board_count: Option<usize>,
        boot_ms: u128,
    },
    Failed(String),
}

/// Events delivered from background tasks to the shell via `runtime::UiChannel`.
pub enum ShellEvent {
    Booted {
        db: DbSource,
        settings: Box<AppSettings>,
        boards: Option<Arc<Vec<BoardInfo>>>,
        watched: Vec<WatchedThread>,
        elapsed: Duration,
    },
    BoardsLoaded(Arc<Vec<BoardInfo>>),
    BoardsFailed(String),
    BootFailed(String),
    /// The loaded engine, handed to the UI once boot work is done.
    CoreReady(Box<app_core::AppCore>),
}

/// A transient message in the bottom-right corner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Toast {
    pub id: u64,
    pub text: String,
    pub error: bool,
}

/// Root view of the native window.
pub struct PhoenixShell {
    pub theme: ThemeName,
    pub status: BootStatus,
    pub boards_note: Option<String>,
    /// Process start → first frame presented, once known.
    pub first_frame_ms: Option<u128>,
    /// The shared engine, once loaded.
    pub core: Option<app_core::AppCore>,
    /// Settings as last read or written.
    pub settings: AppSettings,
    pub boards: Arc<Vec<BoardInfo>>,
    pub watched: Vec<WatchedThread>,
    /// Tabs; `None` until the settings are loaded (then restored or opened).
    pub tabs: Option<TabSession>,
    /// `Ctrl+B` / `[ + ]`: full board list toggle (not persisted, as in the Tauri app).
    pub show_all_boards: bool,
    pub dispatcher: ShortcutDispatcher,
    pub toasts: Vec<Toast>,
    next_toast_id: u64,
    pub theme_menu_open: bool,
    pub boards_modal: Option<BoardsModal>,
    pub focus: Option<FocusHandle>,
    tab_save_task: Option<Task<()>>,
    /// State shared by all catalog tabs (engine, thumbnails, board cache, filters).
    pub catalog_shared: SharedState,
    /// One catalog view per tab showing a catalog (keeps scroll position per tab).
    catalog_views: HashMap<u64, (Entity<CatalogView>, Subscription)>,
    /// One thread view per tab showing a thread (Step 4.1, `shell/thread_tabs.rs`).
    thread_views: thread_tabs::ThreadViews,
    /// Bumped whenever settings, watcher rows or boards change (pushed to catalog views).
    env_version: u64,
    env_settings: Rc<AppSettings>,
    /// Focus requests that need the window (handled on the next render).
    pending_focus: Option<PendingFocus>,
    /// Back / Forward: `(tab, position)` for the view that shows the tab next.
    pending_scroll: Option<(u64, gpui::ListOffset)>,
    /// Phoenix's window, for the Quick Reply's 4chan webview.
    hwnd: Option<isize>,
    /// Where the media cache lives (`None` = the engine's own `media_cache` directory).
    pub media_cache_override: Option<std::path::PathBuf>,
    /// Index / archive / archive-search views per tab (Step 3.4, `board_views.rs`).
    pub(crate) board_views: crate::board_views::BoardViews,
    /// The fullscreen gallery lightbox (Step 5.1, `shell/gallery_glue.rs`).
    gallery: gallery_glue::GalleryHost,
    /// The `▼` post menu and its dialogs (Step 5.3, `shell/post_menu_host.rs`).
    post_menu: post_menu_host::PostMenuHost,
    /// The Quick Reply (Step 5.4, `shell/qr_glue.rs`).
    qr: qr_glue::QrHost,
    /// Thread Watcher, notifications, window title & taskbar badge (Step 5.2, `shell/watcher_glue.rs`).
    pub watcher: watcher_glue::WatcherHost,
    /// The Settings Modal (Step 5.5, `shell/settings_glue.rs`).
    settings_host: settings_glue::SettingsHost,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingFocus {
    Root,
    CatalogSearch,
    BoardSearch,
}

impl PhoenixShell {
    pub fn new() -> Self {
        let settings = AppSettings::default();
        Self {
            theme: ThemeName::Tomorrow,
            status: BootStatus::Loading,
            boards_note: None,
            first_frame_ms: None,
            core: None,
            dispatcher: ShortcutDispatcher::new(&settings.hotkeys),
            settings,
            boards: Arc::new(Vec::new()),
            watched: Vec::new(),
            tabs: None,
            show_all_boards: false,
            toasts: Vec::new(),
            next_toast_id: 1,
            theme_menu_open: false,
            boards_modal: None,
            focus: None,
            tab_save_task: None,
            catalog_shared: Rc::new(RefCell::new(CatalogShared::default())),
            catalog_views: HashMap::new(),
            thread_views: thread_tabs::ThreadViews::default(),
            env_version: 1,
            env_settings: Rc::new(AppSettings::default()),
            pending_focus: None,
            pending_scroll: None,
            hwnd: None,
            media_cache_override: None,
            board_views: Default::default(),
            gallery: Default::default(),
            post_menu: Default::default(),
            qr: qr_glue::QrHost::default(),
            watcher: Default::default(),
            settings_host: settings_glue::SettingsHost::default(),
        }
    }

    /// Applies one background event; returns whether the view changed.
    pub fn apply(&mut self, event: ShellEvent) -> bool {
        self.bump_env();
        match event {
            ShellEvent::Booted {
                db,
                settings,
                boards,
                watched,
                elapsed,
            } => {
                self.theme = ThemeName::from_setting(&settings.theme);
                self.dispatcher = ShortcutDispatcher::new(&settings.hotkeys);
                self.tabs = Some(TabSession::from_settings(&settings));
                self.settings = *settings;
                self.show_all_boards = self.settings.header_full_board_list;
                self.watched = watched;
                let board_count = boards.as_ref().map(|b| b.len());
                match boards {
                    Some(b) => self.boards = b,
                    None => self.boards_note = Some("fetching /boards.json…".into()),
                }
                if !db.is_persistent() {
                    // Nothing may be written next to a foreign or unreadable database.
                    self.media_cache_override =
                        Some(std::env::temp_dir().join("phoenix-media-cache"));
                }
                self.status = BootStatus::Ready {
                    db,
                    board_count,
                    boot_ms: elapsed.as_millis(),
                };
            }
            ShellEvent::BoardsLoaded(boards) => {
                if let BootStatus::Ready { board_count, .. } = &mut self.status {
                    *board_count = Some(boards.len());
                }
                self.boards = boards;
                self.boards_note = None;
            }
            ShellEvent::BoardsFailed(error) => {
                self.boards_note = Some(format!("boards unavailable: {error}"));
            }
            ShellEvent::BootFailed(error) => self.status = BootStatus::Failed(error),
            ShellEvent::CoreReady(core) => {
                let core = *core;
                {
                    let mut shared = self.catalog_shared.borrow_mut();
                    let cache_dir = self
                        .media_cache_override
                        .clone()
                        .unwrap_or_else(|| core.media_cache_dir.clone());
                    match media_engine::MediaLoader::new(core.chan.clone(), cache_dir) {
                        Ok(loader) => {
                            // XT Image Prefetching (Step 4.3): driven by the active thread tab.
                            if let Some(handle) = shared.runtime.clone() {
                                let _guard = handle.enter();
                                shared.prefetcher = Some(media_engine::ImagePrefetcher::new(
                                    std::sync::Arc::new(loader.clone()),
                                    2,
                                ));
                            }
                            shared.loader = Some(loader);
                        }
                        Err(e) => eprintln!("[phoenix-gui] thumbnails disabled: {e}"),
                    }
                    shared.core = Some(core.clone());
                }
                self.core = Some(core);
                return false;
            }
        }
        true
    }

    /// One-line boot summary (logged at startup, shown in the view placeholder).
    pub fn status_line(&self) -> String {
        match &self.status {
            BootStatus::Loading => "DB: opening…".into(),
            BootStatus::Ready {
                db,
                board_count,
                boot_ms,
            } => {
                let boards = match (board_count, &self.boards_note) {
                    (Some(n), _) => format!("{n} boards"),
                    (None, Some(note)) => note.clone(),
                    (None, None) => "no boards".into(),
                };
                format!("{} · {boards} · boot {boot_ms} ms", db.summary())
            }
            BootStatus::Failed(e) => format!("Boot failed: {e}"),
        }
    }

    fn bump_env(&mut self) {
        self.env_version += 1;
    }

    /// Settings / watcher snapshot for a catalog of `board`.
    pub(crate) fn catalog_env(&mut self, board: &str) -> CatalogEnv {
        if *self.env_settings != self.settings {
            self.env_settings = Rc::new(self.settings.clone());
        }
        let watched: HashSet<(String, u64)> = self
            .watched
            .iter()
            .map(|w| (w.board.clone(), w.thread_no))
            .collect();
        CatalogEnv {
            settings: Rc::clone(&self.env_settings),
            watched: Rc::new(watched),
            theme: self.theme,
            board_title: self
                .boards
                .iter()
                .find(|b| b.board == board)
                .map(|b| b.title.clone()),
            version: self.env_version,
        }
    }

    /// Called once the engine is loaded: shared runtime + filters, then the open catalogs fetch.
    pub fn core_ready(&mut self, cx: &mut Context<Self>) {
        let handle = cx.global::<crate::Runtime>().0.clone();
        self.catalog_shared.borrow_mut().runtime = Some(handle);
        self.reload_filters(cx);
        let views: Vec<_> = self
            .catalog_views
            .values()
            .map(|(v, _)| v.clone())
            .collect();
        for v in views {
            v.update(cx, |v, cx| v.engine_ready(cx));
        }
        self.threads_engine_ready(cx);
        self.board_views_engine_ready(cx);
        self.watcher_boot(cx);
    }

    /// Loads the stored filters into the shared XT filter engine.
    pub fn reload_filters(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.core.clone() else {
            return;
        };
        let worksafe: HashMap<String, bool> = self
            .boards
            .iter()
            .map(|b| (b.board.clone(), b.ws_board == 1))
            .collect();
        let handle = cx.global::<crate::Runtime>().0.clone();
        let task = crate::runtime::spawn_on(&handle, async move {
            let map = core.get_filters().await?;
            let mut engine = filters::XtFilterEngine::new(&map);
            engine.set_worksafe(worksafe);
            Ok::<_, String>(engine)
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |shell, cx| match result {
                Ok(engine) => {
                    {
                        let mut s = shell.catalog_shared.borrow_mut();
                        s.filters = Arc::new(engine);
                        s.filters_gen += 1;
                    }
                    for (v, _) in shell.catalog_views.values() {
                        v.update(cx, |_, cx| cx.notify());
                    }
                    shell.threads_filters_changed(cx);
                    shell.board_views_filters_changed(cx);
                }
                Err(e) => shell.toast(format!("Could not load filters: {e}"), true, cx),
            });
        })
        .detach();
    }

    /// The catalog view of the active tab, if it shows one.
    pub fn active_catalog(&self) -> Option<Entity<CatalogView>> {
        let tabs = self.tabs.as_ref()?;
        if !matches!(tabs.active_route(), Some(Route::Catalog { .. })) {
            return None;
        }
        self.catalog_views
            .get(&tabs.model.active_id())
            .map(|(v, _)| v.clone())
    }

    /// Header "Refresh" / XT "Update" on board views.
    pub fn refresh_current(&mut self, cx: &mut Context<Self>) {
        match self.active_route() {
            Some(Route::Catalog { .. }) => {
                if let Some(v) = self.active_catalog() {
                    v.update(cx, |v, cx| v.refresh(cx));
                }
            }
            Some(Route::Thread { .. }) => {
                if let Some(v) = self.active_thread() {
                    v.update(cx, |v, cx| v.refresh(cx));
                }
            }
            _ => {
                self.refresh_board_view(cx);
            }
        }
    }

    pub(crate) fn on_catalog_event(
        &mut self,
        tab_id: u64,
        event: &CatalogEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            CatalogEvent::Loading(on) => {
                if let Some(tabs) = self.tabs.as_mut() {
                    tabs.runtime_mut(tab_id).loading = *on;
                }
                cx.notify();
            }
            CatalogEvent::Open {
                route,
                new_tab,
                hint,
            } => {
                let route = route.clone();
                let hint = hint.clone();
                match new_tab {
                    None => self.with_tabs(cx, |t| {
                        if t.navigate(route) {
                            let id = t.model.active_id();
                            t.runtime_mut(id).subject = hint;
                        }
                    }),
                    Some(background) => {
                        let bg = *background;
                        self.with_tabs(cx, |t| {
                            t.open_in_tab(route, bg, hint);
                        })
                    }
                }
            }
            CatalogEvent::Toast(text, error) => self.toast(text.clone(), *error, cx),
            CatalogEvent::SortChanged(sort) => {
                let value = sort.setting_value().to_owned();
                self.persist("catalog sort", move |s| s.catalog_sort = value.clone(), cx);
            }
            CatalogEvent::ToggleWatch(post) => self.toggle_watch(tab_id, post, cx),
            CatalogEvent::PostMenu(req) => self.on_post_menu_request(req, cx),
            CatalogEvent::ReleaseFocus => {
                self.pending_focus = Some(PendingFocus::Root);
                cx.notify();
            }
        }
    }

    /// Watch `★` (`WatcherPanel.toggleWatch`).
    fn toggle_watch(&mut self, tab_id: u64, op: &chan_api::Post, cx: &mut Context<Self>) {
        let board = self
            .tabs
            .as_ref()
            .and_then(|t| t.model.get(tab_id))
            .map(|t| crate::boardnav::route_board(t.current_route()).to_owned())
            .unwrap_or_else(|| self.current_board());
        let Some(core) = self.core.clone() else {
            return;
        };
        let no = op.no;
        let was_watched = self
            .watched
            .iter()
            .any(|w| w.board == board && w.thread_no == no);
        let entry = watch_entry(&board, op);
        if was_watched {
            self.watched
                .retain(|w| !(w.board == board && w.thread_no == no));
        } else {
            self.watched.insert(0, entry.clone());
        }
        self.bump_env();
        self.sync_watcher_panel(cx);
        cx.notify();
        let handle = cx.global::<crate::Runtime>().0.clone();
        let b = board.clone();
        let task = crate::runtime::spawn_on(&handle, async move {
            if was_watched {
                core.unwatch_thread(b, no).await.map(|_| None)
            } else {
                core.watch_thread(entry).await.map(Some)
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |shell, cx| match result {
                Ok(Some(saved)) => {
                    if let Some(w) = shell
                        .watched
                        .iter_mut()
                        .find(|w| w.board == saved.board && w.thread_no == saved.thread_no)
                    {
                        *w = saved;
                    }
                    shell.toast(format!("Watching /{board}/ #{no}"), false, cx);
                }
                Ok(None) => {}
                Err(e) => shell.toast(format!("Watch failed: {e}"), true, cx),
            });
        })
        .detach();
    }

    /// The catalog element for tab `tab_id` (created on first use, kept per tab).
    fn catalog_content(&mut self, tab_id: u64, board: &str, cx: &mut Context<Self>) -> AnyElement {
        let env = self.catalog_env(board);
        let view = match self.catalog_views.get(&tab_id) {
            Some((v, _)) => {
                let v = v.clone();
                v.update(cx, |view, cx| {
                    if view.board != board {
                        view.open(board, false, cx);
                    }
                    view.set_env(env, cx);
                });
                v
            }
            None => {
                let shared = Rc::clone(&self.catalog_shared);
                let b = board.to_owned();
                let view = cx.new(|cx| CatalogView::new(&b, shared, env, cx));
                let sub = cx.subscribe(&view, move |shell, _view, event: &CatalogEvent, cx| {
                    shell.on_catalog_event(tab_id, event, cx)
                });
                if view.read(cx).is_loading()
                    && let Some(tabs) = self.tabs.as_mut()
                {
                    tabs.runtime_mut(tab_id).loading = true;
                }
                self.catalog_views.insert(tab_id, (view.clone(), sub));
                view
            }
        };
        view.into_any_element()
    }

    /// Drops catalog views of closed tabs and tabs that left the catalog.
    fn prune_catalog_views(&mut self) {
        let Some(tabs) = self.tabs.as_ref() else {
            return;
        };
        let keep: HashSet<u64> = tabs
            .model
            .tabs()
            .iter()
            .filter(|t| matches!(t.current_route(), Route::Catalog { .. }))
            .map(|t| t.id)
            .collect();
        self.catalog_views.retain(|id, _| keep.contains(id));
    }

    pub fn current_board(&self) -> String {
        self.tabs
            .as_ref()
            .map(TabSession::current_board)
            .unwrap_or_else(|| "g".to_owned())
    }

    pub fn active_route(&self) -> Option<Route> {
        self.tabs.as_ref().and_then(|t| t.active_route().cloned())
    }

    pub fn label_settings(&self) -> TabLabelSettings {
        TabLabelSettings::from_settings(&self.settings)
    }

    // ------------------------------------------------------------------ toasts --

    pub fn toast(&mut self, text: impl Into<String>, error: bool, cx: &mut Context<Self>) {
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toasts.push(Toast {
            id,
            text: text.into(),
            error,
        });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOAST_DURATION).await;
            let _ = this.update(cx, |shell, cx| {
                shell.toasts.retain(|t| t.id != id);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // ------------------------------------------------------------- persistence --

    /// Writes settings fields (re-reading the stored settings first) on the background runtime.
    pub fn persist(
        &mut self,
        what: &'static str,
        patch: impl Fn(&mut AppSettings) + Send + Sync + 'static,
        cx: &mut Context<Self>,
    ) {
        patch(&mut self.settings);
        self.bump_env();
        let Some(core) = self.core.clone() else {
            return;
        };
        let handle = cx.global::<crate::Runtime>().0.clone();
        let task = crate::runtime::spawn_on(&handle, async move {
            core.with_store_result(move |store| write_settings(store, &patch))
                .await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            if let Err(error) = result {
                let _ = this.update(cx, |shell, cx| {
                    shell.toast(format!("Could not save {what}: {error}"), true, cx);
                });
            }
        })
        .detach();
    }

    /// Debounced write of the tab list after any tab change.
    pub fn schedule_tab_save(&mut self, cx: &mut Context<Self>) {
        self.tab_save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TAB_SAVE_DELAY).await;
            let _ = this.update(cx, |shell, cx| shell.save_tabs_now(cx));
        }));
    }

    fn save_tabs_now(&mut self, cx: &mut Context<Self>) {
        self.tab_save_task = None;
        let Some(saved) = self.tabs.as_ref().and_then(TabSession::pending_save) else {
            return;
        };
        if let Some(tabs) = self.tabs.as_mut() {
            tabs.mark_saved(saved.clone());
        }
        self.persist("tabs", move |s| apply_saved_tabs(s, &saved), cx);
    }

    /// On quit: write a pending tab list synchronously (the window is already gone).
    pub fn flush_tab_save_blocking(&mut self) {
        self.tab_save_task = None;
        let (Some(core), Some(tabs)) = (self.core.as_ref(), self.tabs.as_mut()) else {
            return;
        };
        let Some(saved) = tabs.pending_save() else {
            return;
        };
        tabs.mark_saved(saved.clone());
        if let Err(error) = write_settings(&core.store, &|s: &mut AppSettings| {
            apply_saved_tabs(s, &saved)
        }) {
            eprintln!("[phoenix-gui] could not save tabs on quit: {error}");
        }
    }

    // ---------------------------------------------------------------- commands --

    /// Runs a tab mutation, then repaints and schedules the tab save.
    pub fn with_tabs(&mut self, cx: &mut Context<Self>, mutate: impl FnOnce(&mut TabSession)) {
        // The page being left keeps its scroll position for Back / Forward.
        self.save_active_scroll(cx);
        let Some(tabs) = self.tabs.as_mut() else {
            return;
        };
        mutate(tabs);
        self.theme_menu_open = false;
        self.schedule_tab_save(cx);
        cx.notify();
    }

    /// A board link in the header: the active tab goes to the board's front page.
    pub fn open_board(&mut self, board: &str, view: Option<BoardView>, cx: &mut Context<Self>) {
        let route = match view {
            Some(v) => v.route(board),
            None => board_home_route(
                board,
                &self.settings.index_mode,
                self.settings.catalog_links,
                self.settings.header_catalog_links,
            ),
        };
        self.with_tabs(cx, |t| {
            t.navigate(route);
        });
    }

    /// `Index | Catalog | Archive`: the index/catalog choice is remembered (`index_mode`).
    pub fn select_board_view(&mut self, view: BoardView, cx: &mut Context<Self>) {
        let board = self.current_board();
        let mode = match view {
            BoardView::Index => Some("paged"),
            BoardView::Catalog => Some("catalog"),
            BoardView::Archive => None,
        };
        if let Some(mode) = mode
            && self.settings.index_mode != mode
        {
            self.persist("board view", move |s| s.index_mode = mode.to_owned(), cx);
        }
        self.with_tabs(cx, |t| {
            t.navigate(view.route(&board));
        });
    }

    pub fn set_theme(&mut self, theme: ThemeName, cx: &mut Context<Self>) {
        self.theme_menu_open = false;
        if theme != self.theme {
            self.theme = theme;
            self.persist(
                "theme",
                move |s| s.theme = theme.setting_value().to_owned(),
                cx,
            );
        }
        cx.notify();
    }

    pub fn toggle_all_boards(&mut self, cx: &mut Context<Self>) {
        self.show_all_boards = !self.show_all_boards;
        let full = self.show_all_boards;
        self.persist("board list", move |s| s.header_full_board_list = full, cx);
        cx.notify();
    }

    pub fn open_boards_modal(&mut self, cx: &mut Context<Self>) {
        self.theme_menu_open = false;
        self.boards_modal = Some(BoardsModal::default());
        cx.notify();
    }

    /// Writes `favorite_boards` (Boards modal edits).
    pub fn set_favorites(&mut self, favorites: Vec<String>, cx: &mut Context<Self>) {
        self.persist(
            "favorite boards",
            move |s| s.favorite_boards = favorites.clone(),
            cx,
        );
        cx.notify();
    }

    /// Esc / XT "Close": the topmost open thing.
    fn close_topmost(&mut self, cx: &mut Context<Self>) -> bool {
        if self.close_settings(cx) {
            return true;
        }
        if self.close_gallery(cx) {
            return true;
        }
        if self.boards_modal.take().is_some() || std::mem::take(&mut self.theme_menu_open) {
            cx.notify();
            return true;
        }
        if self.close_qr(cx) {
            return true;
        }
        if !self.toasts.is_empty() {
            self.toasts.clear();
            cx.notify();
            return true;
        }
        false
    }

    pub fn run(&mut self, command: Command, cx: &mut Context<Self>) {
        match command {
            Command::NewTab => self.with_tabs(cx, |t| {
                t.new_tab();
            }),
            Command::CloseTab => self.with_tabs(cx, TabSession::close_active),
            Command::ReopenClosedTab => self.with_tabs(cx, |t| {
                t.model.reopen_closed();
            }),
            Command::CycleTab(delta) => self.with_tabs(cx, |t| {
                t.model.cycle(delta);
            }),
            Command::MoveTab(delta) => self.with_tabs(cx, |t| {
                t.move_active(delta);
            }),
            Command::ActivateNth(n) => self.with_tabs(cx, |t| {
                t.model.activate_nth(n);
            }),
            Command::History(delta) => self.go_history(delta, cx),
            Command::Edge(top) => self.scroll_active_to_edge(top, cx),
            Command::Xt(id) => self.run_xt(id, cx),
        }
    }

    fn run_xt(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let board = self.current_board();
        match id {
            "Toggle board list" => self.toggle_all_boards(cx),
            "Open settings" => self.open_settings(cx),
            "Close" => {
                self.close_topmost(cx);
            }
            "Front page" | "Open catalog" => self.with_tabs(cx, |t| {
                t.navigate(Route::Catalog { board });
            }),
            "Update" => self.refresh_current(cx),
            "Search form" | "phoenix:Quick search" if self.active_catalog().is_some() => {
                self.pending_focus = Some(PendingFocus::CatalogSearch);
                cx.notify();
            }
            "Cycle sort type" | "Next thread" | "Previous thread" | "Open thread"
            | "Open thread tab" | "Watch" | "phoenix:Page down" | "phoenix:Page up"
                if self.active_catalog().is_some() =>
            {
                if let Some(v) = self.active_catalog() {
                    v.update(cx, |v, cx| match id {
                        "Cycle sort type" => v.cycle_sort(cx),
                        "Next thread" => v.move_selection(1, cx),
                        "Previous thread" => v.move_selection(-1, cx),
                        "Open thread" => v.act_on_selected(SelectedAction::Open, cx),
                        "Open thread tab" => v.act_on_selected(SelectedAction::OpenTab, cx),
                        "Watch" => v.act_on_selected(SelectedAction::Watch, cx),
                        "phoenix:Page down" => v.page(1.0, cx),
                        _ => v.page(-1.0, cx),
                    });
                }
            }
            "Search form" if self.active_board_view().is_some() => {
                self.pending_focus = Some(PendingFocus::BoardSearch);
                cx.notify();
            }
            "phoenix:Page down" | "phoenix:Page up" if self.active_board_view().is_some() => {
                let dir = if id == "phoenix:Page down" { 1.0 } else { -1.0 };
                self.page_board_view(dir, cx);
            }
            "Open front page" => {
                let route = board_home_route(
                    &board,
                    &self.settings.index_mode,
                    self.settings.catalog_links,
                    self.settings.header_catalog_links,
                );
                self.with_tabs(cx, |t| {
                    t.open_in_tab(route, false, None);
                });
            }
            other if self.run_gallery_xt(other, cx) => {}
            other if self.run_qr_xt(other, cx) => {}
            other if self.run_watcher_xt(other, cx) => {}
            other if self.run_thread_xt(other, cx) => {}
            other => {
                let label = app_core::hotkeys::action_label(other);
                self.toast(format!("{label} is not available in this view"), false, cx);
            }
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        if self.post_menu_key(&ks.key, cx) {
            cx.stop_propagation();
            return;
        }
        if let Some(modal) = self.boards_modal.as_mut() {
            let outcome = modal.handle_key(ks);
            self.apply_modal_outcome(outcome, cx);
            cx.stop_propagation();
            return;
        }
        let mods = Mods {
            ctrl: ks.modifiers.control,
            alt: ks.modifiers.alt,
            shift: ks.modifiers.shift,
            meta: ks.modifiers.platform,
        };
        if self.gallery_key(ks, mods, window, cx) {
            cx.stop_propagation();
            return;
        }
        let route = self.active_route();
        let ctx = KeyContext {
            modal_open: self.settings_is_open(),
            // Focus inside the shell but not on the root itself = a text input has it.
            typing: !self.focus.as_ref().is_some_and(|f| f.is_focused(window)),
            gallery_open: self.gallery_is_open(cx),
            qr_open: self.qr_is_open(cx),
            view: view_context(route.as_ref()),
        };
        if !ctx.typing
            && mods.ctrl
            && !mods.alt
            && !mods.shift
            && ks.key == "c"
            && self.thread_copy(cx)
        {
            cx.stop_propagation();
            return;
        }
        if let Some(command) = self.dispatcher.dispatch(&ks.key, mods, ctx) {
            self.run(command, cx);
            cx.stop_propagation();
        }
    }
}

/// The watcher row for a catalog OP (`toggleWatch` in `src/watcher.ts`).
pub fn watch_entry(board: &str, op: &chan_api::Post) -> WatchedThread {
    let subject = app_core::comment_ast::decode_entities(op.sub.as_deref().unwrap_or(""))
        .trim()
        .to_owned();
    let teaser: String = app_core::comment_ast::strip_html_to_text(op.com.as_deref().unwrap_or(""))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(120)
        .collect();
    WatchedThread {
        board: board.to_owned(),
        thread_no: op.no,
        subject,
        teaser,
        thumb_tim: op.tim,
        total_replies: op.replies.unwrap_or(0),
        unread_count: 0,
        last_seen_no: op.no,
        dead: false,
        archived: op.archived == Some(1),
        updated_at: storage::now_unix_secs() as i64,
    }
}

/// Re-reads the stored settings, applies `patch` and saves (serialized by [`SETTINGS_WRITE`]).
fn write_settings(store: &storage::Store, patch: &dyn Fn(&mut AppSettings)) -> Result<(), String> {
    let _guard = SETTINGS_WRITE.lock().unwrap_or_else(|p| p.into_inner());
    let mut current = store.get_settings().map_err(|e| e.to_string())?;
    patch(&mut current);
    store.save_settings(&current).map_err(|e| e.to_string())
}

impl Default for PhoenixShell {
    fn default() -> Self {
        Self::new()
    }
}

impl Render for PhoenixShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.hwnd.is_none() {
            self.hwnd = crate::win_os::hwnd_from_window(window);
        }
        let p = self.theme.palette();
        self.update_os_indicators(window, cx);
        let focus = self.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        match self.pending_focus.take() {
            Some(PendingFocus::CatalogSearch) => {
                if let Some(v) = self.active_catalog() {
                    v.update(cx, |v, cx| v.focus_search(window, cx));
                }
            }
            Some(PendingFocus::BoardSearch) => {
                self.focus_board_search(window, cx);
            }
            Some(PendingFocus::Root) => window.focus(&focus, cx),
            None => {
                if !focus.contains_focused(window, cx)
                    && self.boards_modal.is_none()
                    && !self.settings_is_open()
                {
                    window.focus(&focus, cx);
                }
            }
        }

        let header = div()
            .flex()
            .flex_col()
            .flex_none()
            .px(px(4.0))
            .pb(px(4.0))
            .bg(p.xt_header_bg.to_gpui())
            .border_b_1()
            .border_color(p.xt_header_border.to_gpui())
            .text_size(px(HEADER_FONT_SIZE_PX))
            .line_height(px(16.0))
            .child(self.render_tab_strip(cx))
            .child(self.render_header_row(cx));

        self.prune_catalog_views();
        self.prune_thread_views();
        self.prune_board_views();
        let active_thread = self.tabs.as_ref().and_then(|t| {
            let tab = t.model.active()?;
            match tab.current_route() {
                Route::Thread { board, thread_no } => Some((tab.id, board.clone(), *thread_no)),
                _ => None,
            }
        });
        self.threads_set_active(active_thread.as_ref().map(|(id, _, _)| *id), cx);
        let active_catalog = self.tabs.as_ref().and_then(|t| {
            let tab = t.model.active()?;
            match tab.current_route() {
                Route::Catalog { board } => Some((tab.id, board.clone())),
                _ => None,
            }
        });
        let content: AnyElement = match active_catalog {
            Some((id, board)) => div()
                .flex_1()
                .min_h_0()
                .child(self.catalog_content(id, &board, cx))
                .into_any_element(),
            None => match active_thread {
                Some((id, board, no)) => div()
                    .flex_1()
                    .min_h_0()
                    .child(self.thread_content(id, &board, no, cx))
                    .into_any_element(),
                None => match self.board_view_content(cx) {
                    Some(el) => el,
                    None => self.render_view_placeholder().into_any_element(),
                },
            },
        };

        self.deliver_pending_scroll(cx);
        let edge_buttons = if self.active_list().is_some() {
            Some(self.render_edge_buttons(cx).into_any_element())
        } else {
            None
        };

        let mut root = div()
            .id("phoenix-root")
            .track_focus(&focus)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _, _, cx| this.run(Command::History(-1), cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _, _, cx| this.run(Command::History(1), cx)),
            )
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(p.bg_page.to_gpui())
            .font_family(PAGE_FONT_FAMILY)
            .text_size(px(PAGE_FONT_SIZE_PX))
            .text_color(p.text_primary.to_gpui())
            .child(header)
            .child(content)
            .children(edge_buttons);

        if let Some(qr) = self.render_qr(window, cx) {
            root = root.child(deferred(qr).with_priority(1));
        }
        if let Some(watcher) = self.render_watcher_panel(window, cx) {
            root = root.child(deferred(watcher).with_priority(1));
        }
        if self.theme_menu_open {
            root = root.child(deferred(self.render_theme_menu(cx)).with_priority(1));
        }
        if self.boards_modal.is_some() {
            root = root.child(deferred(self.render_boards_modal(cx)).with_priority(2));
        }
        if let Some(gal) = self.render_gallery(window, cx) {
            root = root.child(deferred(gal).with_priority(2));
        }
        if let Some(settings) = self.render_settings_modal(window, cx) {
            root = root.child(deferred(settings).with_priority(2));
        }
        if !self.toasts.is_empty() {
            root = root.child(deferred(self.render_toasts()).with_priority(3));
        }
        root = root.children(self.post_menu_overlays(window, cx));
        root
    }
}

impl PhoenixShell {
    /// Fallback view shown while startup data is still loading.
    fn render_view_placeholder(&self) -> impl IntoElement {
        let p = self.theme.palette();
        let mut body = div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .pt(px(layout::APP_CONTENT_PADDING_TOP_PX + 20.0))
            .px(px(layout::APP_CONTENT_PADDING_X_PX + 12.0))
            .pb(px(layout::APP_CONTENT_PADDING_BOTTOM_PX));
        match self
            .tabs
            .as_ref()
            .and_then(|t| t.model.active().map(|a| (t, a)))
        {
            Some((tabs, tab)) => {
                let route = tab.current_route();
                let subject = tabs.runtime(tab.id).and_then(|r| r.subject.clone());
                let label = route_label(route, subject.as_deref());
                let pos = tabs.model.active_index().unwrap_or(0) + 1;
                body = body
                    .child(
                        div()
                            .text_color(p.text_subject.to_gpui())
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(format!("Loading {label}…")),
                    )
                    .child(div().text_color(p.text_muted.to_gpui()).child(format!(
                        "{}  ·  tab {pos} of {}  ·  history {}/{}",
                        route_to_hash(route),
                        tabs.model.tabs().len(),
                        tab.index + 1,
                        tab.entries.len()
                    )));
            }
            None => {
                body = body.child(div().text_color(p.text_omitted.to_gpui()).child("Loading…"));
            }
        }
        let board = self.tabs.as_ref().map(|t| {
            route_board(
                t.active_route()
                    .unwrap_or(&Route::Catalog { board: "g".into() }),
            )
            .to_owned()
        });
        if let Some(info) = board.and_then(|b| self.boards.iter().find(|i| i.board == b)) {
            body = body.child(
                div()
                    .text_color(p.xt_board_title.to_gpui())
                    .child(format!("/{}/ - {}", info.board, info.title)),
            );
        }
        body.child(
            div()
                .pt(px(12.0))
                .text_color(p.text_omitted.to_gpui())
                .child(self.status_line()),
        )
    }

    fn render_toasts(&self) -> impl IntoElement {
        let p = self.theme.palette();
        div()
            .absolute()
            .bottom(px(12.0))
            .right(px(12.0))
            .flex()
            .flex_col()
            .items_end()
            .gap(px(4.0))
            .children(self.toasts.iter().map(|t| {
                div()
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(3.0))
                    .bg(p.bg_elevated.to_gpui())
                    .border_1()
                    .border_color(if t.error {
                        p.text_error.to_gpui()
                    } else {
                        p.border_strong.to_gpui()
                    })
                    .text_color(if t.error {
                        p.text_error.to_gpui()
                    } else {
                        p.text_primary.to_gpui()
                    })
                    .child(t.text.clone())
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn loading_state_defaults_to_tomorrow_without_tabs() {
        let shell = PhoenixShell::new();
        assert_eq!(shell.theme, ThemeName::Tomorrow);
        assert!(shell.tabs.is_none());
        assert_eq!(shell.status_line(), "DB: opening…");
        assert_eq!(shell.current_board(), "g");
    }

    fn booted(settings: AppSettings, boards: Option<usize>) -> ShellEvent {
        ShellEvent::Booted {
            db: DbSource::Existing {
                path: PathBuf::from("C:/d/phoenix.sqlite3"),
                schema: 3,
            },
            settings: Box::new(settings),
            boards: boards.map(|n| Arc::new(vec![BoardInfo::default(); n])),
            watched: vec![],
            elapsed: Duration::from_millis(12),
        }
    }

    #[test]
    fn boot_event_restores_tabs_theme_and_boards() {
        let mut shell = PhoenixShell::new();
        let settings = AppSettings {
            theme: "yotsuba-b".into(),
            saved_tabs: vec!["#/a/".into(), "#/g/thread/7".into()],
            saved_tab_active: 1,
            ..AppSettings::default()
        };
        assert!(shell.apply(booted(settings, Some(77))));
        assert_eq!(shell.theme, ThemeName::YotsubaB);
        let tabs = shell.tabs.as_ref().unwrap();
        assert_eq!(tabs.model.tabs().len(), 2);
        assert_eq!(
            shell.active_route(),
            Some(Route::Thread {
                board: "g".into(),
                thread_no: 7
            })
        );
        assert_eq!(shell.current_board(), "g");
        let line = shell.status_line();
        assert!(line.starts_with("DB v3: "), "{line}");
        assert!(line.ends_with("77 boards · boot 12 ms"), "{line}");
    }

    #[test]
    fn missing_board_cache_then_network_result() {
        let mut shell = PhoenixShell::new();
        shell.apply(booted(AppSettings::default(), None));
        assert!(shell.status_line().contains("fetching /boards.json…"));
        shell.apply(ShellEvent::BoardsLoaded(Arc::new(vec![
            BoardInfo::default(),
        ])));
        assert!(shell.status_line().contains("1 boards"));
        assert_eq!(shell.boards.len(), 1);
    }

    #[test]
    fn settings_writes_patch_only_their_fields() {
        let tmp = tempfile::tempdir().unwrap();
        let store = storage::Store::open(tmp.path().join("phoenix.sqlite3")).unwrap();
        let mut s = store.get_settings().unwrap();
        s.theme = "yotsuba".into();
        s.favorite_boards = vec!["x".into()];
        store.save_settings(&s).unwrap();
        write_settings(&store, &|s: &mut AppSettings| {
            s.saved_tabs = vec!["#/g/".into()];
            s.saved_tab_active = 0;
        })
        .unwrap();
        let after = store.get_settings().unwrap();
        assert_eq!(after.saved_tabs, vec!["#/g/"]);
        assert_eq!(after.theme, "yotsuba");
        assert_eq!(after.favorite_boards, vec!["x"]);
    }
}
