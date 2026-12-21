//! Native FoolFuuka archive search (`Route::ArchiveSearch`, runbook Section 1 "Archive
//! Search": `/_/api/chan/search/` through `AppCore::search_archive`).
//!
//! * [`SearchForm`]: board, field (Comment, Subject, Name, Tripcode, Filename, Image MD5,
//!   Poster ID, Flag, Email, Capcode — the fields the Tauri app's archive menu and FoolFuuka
//!   search offer) and value. Submitting navigates the tab to the search route, so searches
//!   live in the tab history. The board archive view embeds the same form.
//! * [`ArchiveSearchView`]: paginated results (25 per page) with thumbnails (the archive's own
//!   `thumb_link`, else 4chan's CDN), a click opens the result's thread in a Phoenix tab, and
//!   a fallback button opens the archive's web search in the browser when the API fails
//!   (e.g. a Cloudflare challenge — never worked around).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use app_core::tabs::Route;
use archive::{ArchiveSearchQuery, ArchiveSearchResult, SEARCH_PAGE_SIZE};
use chan_api::Post;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, Focusable, FontWeight,
    InteractiveElement, IntoElement, ListAlignment, ListState, ParentElement, Render,
    StatefulInteractiveElement, Styled, Subscription, Task, WeakEntity, Window, deferred, div,
    list, prelude::*, px,
};
use storage::AppSettings;

use crate::board_common::{
    self, CommentSpans, SCROLLBAR_WIDTH_PX, ThumbSource, hdr_button, input_box, state_panel,
};
use crate::boardnav::normalize_board_input;
use crate::catalog_view::{CatalogEnv, CatalogEvent, SharedState};
use crate::shell::HEADER_FONT_SIZE_PX;
use crate::theme::{ThemePalette, layout};
use crate::widgets::{TextInput, TextInputEvent, tooltip};

/// Search fields: `(FoolFuuka parameter, label)`.
pub const SEARCH_FIELDS: &[(&str, &str)] = &[
    ("text", "Comment"),
    ("subject", "Subject"),
    ("username", "Name"),
    ("tripcode", "Tripcode"),
    ("filename", "Filename"),
    ("image", "Image MD5"),
    ("uid", "Poster ID"),
    ("country", "Flag"),
    ("email", "Email"),
    ("capcode", "Capcode"),
];

const RESULT_THUMB_PX: f32 = 125.0;
const RESULT_CHARS: usize = 700;

/// The canonical field for a route / menu field name (aliases as in `search_field_param`).
pub fn canonical_field(field: &str) -> &'static str {
    match field.trim().to_ascii_lowercase().as_str() {
        "subject" | "sub" => "subject",
        "username" | "name" => "username",
        "tripcode" | "trip" => "tripcode",
        "filename" => "filename",
        "image" | "md5" => "image",
        "uid" | "id" | "poster_hash" => "uid",
        "country" | "flag" => "country",
        "email" => "email",
        "capcode" => "capcode",
        _ => "text",
    }
}

pub fn field_label(field: &str) -> &'static str {
    let f = canonical_field(field);
    SEARCH_FIELDS
        .iter()
        .find(|(k, _)| *k == f)
        .map_or("Comment", |(_, l)| l)
}

/// Search form → tab route (page 1). Errors are shown under the form.
pub fn search_route(board: &str, field: &str, value: &str) -> Result<Route, String> {
    let board = normalize_board_input(board).ok_or_else(|| "Enter a board, e.g. g".to_owned())?;
    let value = value.trim();
    if value.is_empty() {
        return Err(format!(
            "Enter a {} to search for",
            field_label(field).to_lowercase()
        ));
    }
    Ok(Route::ArchiveSearch {
        board,
        field: canonical_field(field).to_owned(),
        value: value.to_owned(),
        page: 1,
    })
}

/// Pages of a search: from `total_found` when known, else "one more" while pages are full.
pub fn result_page_count(total: Option<u64>, posts_on_page: usize, page: u32) -> u32 {
    let page = page.max(1);
    match total {
        Some(t) => (t.div_ceil(SEARCH_PAGE_SIZE) as u32).max(page).max(1),
        None if posts_on_page as u64 >= SEARCH_PAGE_SIZE => page + 1,
        None => page,
    }
}

/// The thread a search result belongs to.
pub fn result_thread(post: &Post) -> u64 {
    if post.resto == 0 { post.no } else { post.resto }
}

/// `42 results on desuarchive · page 2 of 2`.
pub fn summary_text(r: &ArchiveSearchResult) -> String {
    let pages = result_page_count(r.total_found, r.posts.len(), r.page);
    match r.total_found {
        Some(0) => format!("No results on {}", r.archive_name),
        Some(n) => format!(
            "{n} result{} on {} · page {} of {pages}",
            if n == 1 { "" } else { "s" },
            r.archive_name,
            r.page
        ),
        None => format!("Results on {} · page {}", r.archive_name, r.page),
    }
}

/// The archive's web search page (the external fallback when the API cannot be used).
pub fn web_search_url(board: &str, field: &str, value: &str) -> Option<String> {
    archive::archives_for_board(board)
        .first()
        .map(|a| a.search_url(board, field, value))
}

// ------------------------------------------------------------------ the form --

/// What the form asks its owner to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchFormEvent {
    Submit(Route),
    Escape,
}

/// Board / field / value search bar.
pub struct SearchForm {
    pub board: Entity<TextInput>,
    pub value: Entity<TextInput>,
    pub field: &'static str,
    menu_open: bool,
    error: Option<String>,
    palette: &'static ThemePalette,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SearchFormEvent> for SearchForm {}

impl SearchForm {
    pub fn new(
        board: &str,
        field: &str,
        value: &str,
        palette: &'static ThemePalette,
        cx: &mut Context<Self>,
    ) -> Self {
        let board_input = cx.new(|cx| {
            let mut t = TextInput::new("board", palette, cx);
            t.set_text(board, cx);
            t
        });
        let value_input = cx.new(|cx| {
            let mut t = TextInput::new("Search archives…", palette, cx);
            t.set_text(value, cx);
            t
        });
        let subs = vec![
            cx.subscribe(&board_input, |this, _, e: &TextInputEvent, cx| {
                this.on_input(e, cx)
            }),
            cx.subscribe(&value_input, |this, _, e: &TextInputEvent, cx| {
                this.on_input(e, cx)
            }),
        ];
        Self {
            board: board_input,
            value: value_input,
            field: canonical_field(field),
            menu_open: false,
            error: None,
            palette,
            _subs: subs,
        }
    }

    pub fn set_palette(&mut self, palette: &'static ThemePalette, cx: &mut Context<Self>) {
        if !std::ptr::eq(self.palette, palette) {
            self.palette = palette;
            self.board.update(cx, |t, _| t.set_palette(palette));
            self.value.update(cx, |t, _| t.set_palette(palette));
            cx.notify();
        }
    }

    /// Shows a route's query in the fields.
    pub fn set_query(&mut self, board: &str, field: &str, value: &str, cx: &mut Context<Self>) {
        self.board.update(cx, |t, cx| {
            if t.text() != board {
                t.set_text(board, cx)
            }
        });
        self.value.update(cx, |t, cx| {
            if t.text() != value {
                t.set_text(value, cx)
            }
        });
        self.field = canonical_field(field);
        self.error = None;
        cx.notify();
    }

    /// Focuses the value field of `form` (XT "Search form").
    pub fn focus_value(form: &Entity<SearchForm>, window: &mut Window, cx: &mut App) {
        let input = form.read(cx).value.clone();
        let handle = input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    fn on_input(&mut self, e: &TextInputEvent, cx: &mut Context<Self>) {
        match e {
            TextInputEvent::Submit(_) => self.submit(cx),
            TextInputEvent::Escape => cx.emit(SearchFormEvent::Escape),
            TextInputEvent::Changed(_) => {
                if self.error.take().is_some() {
                    cx.notify();
                }
            }
        }
    }

    pub fn submit(&mut self, cx: &mut Context<Self>) {
        let board = self.board.read(cx).text().to_owned();
        let value = self.value.read(cx).text().to_owned();
        match search_route(&board, self.field, &value) {
            Ok(route) => {
                self.error = None;
                cx.emit(SearchFormEvent::Submit(route));
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }
}

impl Render for SearchForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let field_btn = div()
            .id("search-field")
            .cursor_pointer()
            .tooltip(tooltip("Field to search", p))
            .on_click(cx.listener(|this, _, _, cx| {
                this.menu_open = !this.menu_open;
                cx.notify();
            }))
            .child(input_box(
                p,
                96.0,
                div()
                    .flex()
                    .justify_between()
                    .child(field_label(self.field))
                    .child("▾"),
            ));
        let mut row = div()
            .relative()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .text_size(px(HEADER_FONT_SIZE_PX))
            .child(
                div()
                    .text_color(p.text_muted.to_gpui())
                    .child("Search archives:"),
            )
            .child(div().child("/"))
            .child(input_box(p, 48.0, self.board.clone()))
            .child(div().child("/"))
            .child(field_btn)
            .child(input_box(p, 240.0, self.value.clone()))
            .child(
                hdr_button("search-submit", "Search", p, false, false)
                    .on_click(cx.listener(|this, _, _, cx| this.submit(cx))),
            );
        if let Some(e) = &self.error {
            row = row.child(div().text_color(p.text_error.to_gpui()).child(e.clone()));
        }
        if self.menu_open {
            row = row.child(
                deferred(
                    div()
                        .id("search-field-menu")
                        .absolute()
                        .top(px(22.0))
                        .left(px(150.0))
                        .flex()
                        .flex_col()
                        .py(px(2.0))
                        .bg(p.bg_elevated.to_gpui())
                        .border_1()
                        .border_color(p.border_strong.to_gpui())
                        .occlude()
                        .children(SEARCH_FIELDS.iter().map(|(key, label)| {
                            let key: &'static str = key;
                            div()
                                .id(key)
                                .px(px(10.0))
                                .py(px(2.0))
                                .cursor_pointer()
                                .text_color(if key == self.field {
                                    p.text_primary.to_gpui()
                                } else {
                                    p.text_link.to_gpui()
                                })
                                .hover(|s| s.bg(p.bg_hover.to_gpui()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.field = key;
                                    this.menu_open = false;
                                    cx.notify();
                                }))
                                .child(*label)
                        })),
                )
                .with_priority(2),
            );
        }
        row
    }
}

// ------------------------------------------------------------------ the view --

#[derive(Clone)]
enum SearchState {
    /// No query yet: only the form.
    Idle,
    Loading,
    Loaded(Arc<ArchiveSearchResult>),
    Failed(String),
}

type QueryKey = (String, String, String, u32);

/// One archive search tab.
pub struct ArchiveSearchView {
    pub board: String,
    pub field: String,
    pub value: String,
    pub page: u32,
    shared: SharedState,
    env: CatalogEnv,
    pub form: Entity<SearchForm>,
    state: SearchState,
    cache: HashMap<QueryKey, Arc<ArchiveSearchResult>>,
    comments: Rc<RefCell<HashMap<u64, Rc<CommentSpans>>>>,
    list: ListState,
    /// Back / Forward position waiting for the rows (`scroll_restore`).
    restore: crate::scroll_restore::ScrollRestore,
    scroll_drag: Rc<Cell<bool>>,
    task: Option<Task<()>>,
    token: u64,
    _subs: Vec<Subscription>,
}

impl EventEmitter<CatalogEvent> for ArchiveSearchView {}

impl ArchiveSearchView {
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
        route: &Route,
        shared: SharedState,
        env: CatalogEnv,
        cx: &mut Context<Self>,
    ) -> Self {
        let (board, field, value, page) = route_query(route);
        let palette = env.theme.palette();
        let form = cx.new(|cx| SearchForm::new(&board, &field, &value, palette, cx));
        let sub = cx.subscribe(&form, |_this, _, e: &SearchFormEvent, cx| match e {
            SearchFormEvent::Submit(route) => cx.emit(CatalogEvent::Open {
                route: route.clone(),
                new_tab: None,
                hint: None,
            }),
            SearchFormEvent::Escape => cx.emit(CatalogEvent::ReleaseFocus),
        });
        let mut view = Self {
            board: String::new(),
            field: String::new(),
            value: String::new(),
            page: 0,
            shared,
            env,
            form,
            state: SearchState::Idle,
            cache: HashMap::new(),
            comments: Rc::new(RefCell::new(HashMap::new())),
            list: ListState::new(1, ListAlignment::Top, px(800.0)),
            restore: Default::default(),
            scroll_drag: Rc::new(Cell::new(false)),
            task: None,
            token: 0,
            _subs: vec![sub],
        };
        view.open(&board, &field, &value, page, false, cx);
        view
    }

    pub fn is_loading(&self) -> bool {
        matches!(self.state, SearchState::Loading)
    }

    pub fn set_env(&mut self, env: CatalogEnv, cx: &mut Context<Self>) {
        // The board title differs per board under the same settings version.
        if env.version == self.env.version && env.board_title == self.env.board_title {
            return;
        }
        let palette = env.theme.palette();
        self.form.update(cx, |f, cx| f.set_palette(palette, cx));
        self.env = env;
        cx.notify();
    }

    /// Shows a route (no refetch when it is the query already on screen unless `force`).
    pub fn open_route(&mut self, route: &Route, force: bool, cx: &mut Context<Self>) {
        let (board, field, value, page) = route_query(route);
        self.open(&board, &field, &value, page, force, cx);
    }

    fn open(
        &mut self,
        board: &str,
        field: &str,
        value: &str,
        page: u32,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let field = canonical_field(field);
        let page = page.max(1);
        let same =
            self.board == board && self.field == field && self.value == value && self.page == page;
        if same
            && !force
            && !matches!(self.state, SearchState::Failed(_))
            && !matches!(self.state, SearchState::Idle)
        {
            return;
        }
        self.board = board.to_owned();
        self.field = field.to_owned();
        self.value = value.to_owned();
        self.page = page;
        self.form
            .update(cx, |f, cx| f.set_query(board, field, value, cx));
        if !same {
            self.comments.borrow_mut().clear();
        }
        if value.trim().is_empty() {
            self.state = SearchState::Idle;
            self.list.reset(0);
            cx.notify();
            return;
        }
        let key: QueryKey = (board.to_owned(), field.to_owned(), value.to_owned(), page);
        if !force && let Some(hit) = self.cache.get(&key).cloned() {
            self.show(hit);
            cx.notify();
            return;
        }
        self.fetch(key, cx);
    }

    /// Header "Refresh".
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let (b, f, v, p) = (
            self.board.clone(),
            self.field.clone(),
            self.value.clone(),
            self.page,
        );
        self.open(&b, &f, &v, p, true, cx);
    }

    pub fn engine_ready(&mut self, cx: &mut Context<Self>) {
        if matches!(self.state, SearchState::Loading) && self.task.is_none() {
            let key = (
                self.board.clone(),
                self.field.clone(),
                self.value.clone(),
                self.page,
            );
            self.fetch(key, cx);
        }
    }

    fn show(&mut self, result: Arc<ArchiveSearchResult>) {
        self.list.reset(result.posts.len() + 2);
        self.state = SearchState::Loaded(result);
    }

    fn fetch(&mut self, key: QueryKey, cx: &mut Context<Self>) {
        self.state = SearchState::Loading;
        let (core, handle) = {
            let s = self.shared.borrow();
            (s.core.clone(), s.runtime.clone())
        };
        let (Some(core), Some(handle)) = (core, handle) else {
            self.task = None;
            cx.notify();
            return;
        };
        self.token += 1;
        let token = self.token;
        cx.emit(CatalogEvent::Loading(true));
        let query = ArchiveSearchQuery {
            board: key.0.clone(),
            field: key.1.clone(),
            value: key.2.clone(),
            page: key.3,
        };
        let task =
            crate::runtime::spawn_on(&handle, async move { core.search_archive(&query).await });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                if view.token != token {
                    return;
                }
                cx.emit(CatalogEvent::Loading(false));
                match result {
                    Ok(r) => {
                        let r = Arc::new(r);
                        view.cache.insert(key, Arc::clone(&r));
                        view.show(r);
                    }
                    Err(e) => view.state = SearchState::Failed(e),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn go_page(&mut self, page: u32, cx: &mut Context<Self>) {
        cx.emit(CatalogEvent::Open {
            route: Route::ArchiveSearch {
                board: self.board.clone(),
                field: self.field.clone(),
                value: self.value.clone(),
                page,
            },
            new_tab: None,
            hint: None,
        });
    }

    fn open_result(&mut self, post: &Post, e: &ClickEvent, cx: &mut Context<Self>) {
        let Some(new_tab) = board_common::click_open_mode(e, &self.env.settings) else {
            return;
        };
        let sub = app_core::comment_ast::decode_entities(post.sub.as_deref().unwrap_or(""))
            .trim()
            .to_owned();
        cx.emit(CatalogEvent::Open {
            route: Route::Thread {
                board: self.board.clone(),
                thread_no: result_thread(post),
            },
            new_tab,
            hint: (!sub.is_empty() && post.resto == 0).then_some(sub),
        });
    }

    fn open_web(&mut self, url: Option<String>, cx: &mut Context<Self>) {
        let Some(url) = url else {
            return;
        };
        if let Err(e) = open::that_detached(&url) {
            cx.emit(CatalogEvent::Toast(
                format!("Could not open {url}: {e}"),
                true,
            ));
        }
    }

    pub fn page_scroll(&mut self, dir: f32, cx: &mut Context<Self>) {
        board_common::page_list(&self.list, dir);
        cx.notify();
    }

    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        SearchForm::focus_value(&self.form, window, cx);
    }
}

fn route_query(route: &Route) -> (String, String, String, u32) {
    match route {
        Route::ArchiveSearch {
            board,
            field,
            value,
            page,
        } => (board.clone(), field.clone(), value.clone(), *page),
        other => (
            crate::boardnav::route_board(other).to_owned(),
            "text".into(),
            String::new(),
            1,
        ),
    }
}

struct FrameData {
    board: String,
    result: Arc<ArchiveSearchResult>,
    pages: u32,
    settings: Rc<AppSettings>,
    comments: Rc<RefCell<HashMap<u64, Rc<CommentSpans>>>>,
    palette: &'static ThemePalette,
    scale: f32,
    shared: SharedState,
    view: WeakEntity<ArchiveSearchView>,
}

impl Render for ArchiveSearchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        board_common::begin_thumb_frame(&self.shared);
        let p = self.env.theme.palette();
        let ready = matches!(self.state, SearchState::Loaded(_));
        self.restore.apply(&self.list, ready);
        let fallback = web_search_url(&self.board, &self.field, &self.value);
        let header = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .pt(px(8.0))
            .px(px(12.0))
            .pb(px(6.0))
            .border_b_1()
            .border_color(p.hr_color.to_gpui())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(16.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(p.text_subject.to_gpui())
                            .child(format!("/{}/ archive search", self.board)),
                    )
                    .when(!self.value.is_empty(), |d| {
                        d.child(div().text_color(p.text_muted.to_gpui()).child(format!(
                            "{}: {}",
                            field_label(&self.field),
                            self.value
                        )))
                    }),
            )
            .child(self.form.clone());

        let body: AnyElement = match self.state.clone() {
            SearchState::Idle => state_panel(
                p,
                "Search FoolFuuka archives by comment, subject, name, tripcode, filename, image MD5 and more.",
                false,
            )
            .into_any_element(),
            SearchState::Loading => state_panel(
                p,
                format!("Searching /{}/ archives for “{}”…", self.board, self.value),
                false,
            )
            .into_any_element(),
            SearchState::Failed(e) => {
                let url = fallback.clone();
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(state_panel(p, format!("Archive search failed: {e}"), true))
                    .when_some(url, |d, url| {
                        d.child(
                            div().pt(px(8.0)).child(
                                hdr_button("search-web-fallback", "Open the archive's search page in the browser", p, false, false)
                                    .tooltip(tooltip(url.clone(), p))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.open_web(Some(url.clone()), cx)
                                    })),
                            ),
                        )
                    })
                    .into_any_element()
            }
            SearchState::Loaded(result) => {
                let data = Rc::new(FrameData {
                    board: self.board.clone(),
                    pages: result_page_count(result.total_found, result.posts.len(), result.page),
                    result,
                    settings: Rc::clone(&self.env.settings),
                    comments: Rc::clone(&self.comments),
                    palette: p,
                    scale: window.scale_factor(),
                    shared: Rc::clone(&self.shared),
                    view: cx.weak_entity(),
                });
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
                        "search-scrollbar",
                        &self.list,
                        Rc::clone(&self.scroll_drag),
                        p,
                    ))
                    .into_any_element()
            }
        };
        div()
            .id("archive-search-view")
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .child(div().flex_1().min_h_0().child(body))
    }
}

impl FrameData {
    fn render_row(&self, ix: usize, _window: &mut Window, cx: &mut App) -> AnyElement {
        let n = self.result.posts.len();
        let el = if ix == 0 {
            self.render_summary().into_any_element()
        } else if ix == n + 1 {
            div()
                .pt(px(8.0))
                .pb(px(layout::APP_CONTENT_PADDING_BOTTOM_PX))
                .child(self.pager("search-pager-bottom"))
                .into_any_element()
        } else {
            self.render_result(ix - 1, cx)
        };
        div()
            .pl(px(12.0))
            .pr(px(12.0 + SCROLLBAR_WIDTH_PX))
            .child(el)
            .into_any_element()
    }

    fn render_summary(&self) -> impl IntoElement {
        let p = self.palette;
        let web = self.result.web_url.clone();
        let view = self.view.clone();
        let mut d = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .pt(px(8.0))
            .pb(px(6.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_color(p.text_muted.to_gpui())
                            .child(summary_text(&self.result)),
                    )
                    .child(
                        board_common::link_text(
                            "search-web",
                            "[web]",
                            Some(format!(
                                "Open this search on {} in the browser",
                                self.result.archive_name
                            )),
                            p,
                        )
                        .on_click(move |_, _, cx| {
                            let web = web.clone();
                            let _ = view.update(cx, |v, cx| v.open_web(Some(web), cx));
                        }),
                    ),
            );
        if self.pages > 1 {
            d = d.child(self.pager("search-pager-top"));
        }
        if self.result.posts.is_empty() {
            d = d.child(
                div()
                    .py(px(20.0))
                    .text_color(p.text_muted.to_gpui())
                    .child("No posts match this search."),
            );
        }
        d
    }

    fn pager(&self, id: &'static str) -> impl IntoElement {
        let p = self.palette;
        let page = self.result.page;
        let mut nav = div().id(id).flex().flex_row().flex_wrap().gap(px(4.0));
        let button = |key: String, label: String, target: u32, current: bool, disabled: bool| {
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
                    let _ = view.update(cx, |v, cx| v.go_page(target, cx));
                });
            }
            b
        };
        nav = nav.child(button(
            format!("{id}-prev"),
            "Previous".into(),
            page.saturating_sub(1),
            false,
            page <= 1,
        ));
        for (i, n) in board_common::pager_pages(page, self.pages)
            .into_iter()
            .enumerate()
        {
            if n == 0 {
                nav = nav.child(div().id((id, i)).px(px(2.0)).child("…"));
            } else {
                nav = nav.child(button(
                    format!("{id}-{n}"),
                    n.to_string(),
                    n,
                    n == page,
                    n == page,
                ));
            }
        }
        nav.child(button(
            format!("{id}-next"),
            "Next".into(),
            page + 1,
            false,
            page >= self.pages,
        ))
    }

    fn render_result(&self, i: usize, cx: &mut App) -> AnyElement {
        let p = self.palette;
        let post = &self.result.posts[i];
        let no = post.no;
        let thread = result_thread(post);
        let mut row = div().flex().flex_row().items_start();
        if post.tim.is_some() || self.result.thumb_links.contains_key(&no) {
            let source = match self.result.thumb_links.get(&no) {
                Some(url) => ThumbSource::Url(url.clone()),
                None => ThumbSource::Chan {
                    board: self.board.clone(),
                    tim: post.tim.unwrap_or_default(),
                },
            };
            let (w, h) = board_common::thumb_size(post, RESULT_THUMB_PX);
            let max_px = (RESULT_THUMB_PX * self.scale).ceil() as u32;
            let blur = crate::catalog_model::spoiler_blur(post, &self.settings);
            let status = board_common::thumb_status(
                &self.shared,
                &source,
                max_px,
                blur,
                self.view.clone(),
                cx,
            );
            row = row.child(
                div()
                    .flex_none()
                    .mt(px(3.0))
                    .mb(px(5.0))
                    .mx(px(12.0))
                    .child(board_common::thumb_element(
                        status,
                        w,
                        h,
                        "search-result",
                        p,
                    )),
            );
        }
        let comment = {
            let mut cache = self.comments.borrow_mut();
            Rc::clone(cache.entry(no).or_insert_with(|| {
                Rc::new(board_common::comment_spans(
                    post.com.as_deref().unwrap_or(""),
                    thread,
                    RESULT_CHARS,
                ))
            }))
        };
        let place = if post.resto == 0 {
            format!("/{}/ OP", self.board)
        } else {
            format!("/{}/ thread No.{thread}", self.board)
        };
        let mut col = div().flex_1().min_w_0().flex().flex_col().child(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(board_common::post_info(post, p))
                .child(div().text_color(p.text_muted.to_gpui()).child(place)),
        );
        if let Some(info) = board_common::file_info_text(post) {
            col = col.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(4.0))
                    .child("File:")
                    .child(div().text_color(p.xt_file_link.to_gpui()).child(info)),
            );
        }
        if !comment.text.is_empty() {
            col = col.child(
                div()
                    .my(px(4.0))
                    .mr(px(layout::COMMENT_PADDING_X_PX))
                    .child(board_common::styled_comment(
                        &comment,
                        p,
                        self.settings.reveal_text_spoilers,
                    )),
            );
        }
        let v1 = self.view.clone();
        let v2 = self.view.clone();
        let p1 = post.clone();
        let p2 = post.clone();
        div()
            .id(("search-result", no))
            .group("search-result")
            .mb(px(layout::REPLY_GAP_PX))
            .p(px(2.0))
            .bg(p.bg_surface.to_gpui())
            .border_r_1()
            .border_b_1()
            .border_color(p.xt_reply_border.to_gpui())
            .cursor_pointer()
            .hover(|s| s.border_color(p.border_highlight.to_gpui()))
            .tooltip(tooltip(
                format!("Open thread No.{thread} · Ctrl/middle-click: new tab"),
                p,
            ))
            .on_click(move |e, _, cx| {
                let e = e.clone();
                let post = p1.clone();
                let _ = v1.update(cx, |v, cx| v.open_result(&post, &e, cx));
            })
            .on_aux_click(move |e, _, cx| {
                if e.is_middle_click() {
                    let e = e.clone();
                    let post = p2.clone();
                    let _ = v2.update(cx, |v, cx| v.open_result(&post, &e, cx));
                }
            })
            .child(row.child(col))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_maps_to_routes() {
        assert_eq!(
            search_route("/G/", "name", "  moot "),
            Ok(Route::ArchiveSearch {
                board: "g".into(),
                field: "username".into(),
                value: "moot".into(),
                page: 1,
            })
        );
        assert_eq!(
            search_route("v", "md5", "abc+/==").unwrap(),
            Route::ArchiveSearch {
                board: "v".into(),
                field: "image".into(),
                value: "abc+/==".into(),
                page: 1,
            }
        );
        assert!(search_route("", "text", "x").is_err());
        assert!(search_route("g", "text", "   ").is_err());
        assert_eq!(canonical_field("bogus"), "text");
        assert_eq!(canonical_field("Trip"), "tripcode");
        assert_eq!(field_label("uid"), "Poster ID");
        // every field round-trips through the route slug rules
        for (field, _) in SEARCH_FIELDS {
            let r = search_route("g", field, "x").unwrap();
            let hash = app_core::tabs::route_to_hash(&r);
            assert_eq!(app_core::tabs::parse_route_hash(&hash), Some(r));
        }
    }

    #[test]
    fn paging_and_threads() {
        assert_eq!(result_page_count(Some(42), 25, 1), 2);
        assert_eq!(result_page_count(Some(0), 0, 1), 1);
        assert_eq!(result_page_count(Some(25), 25, 1), 1);
        assert_eq!(result_page_count(None, 25, 3), 4);
        assert_eq!(result_page_count(None, 10, 3), 3);
        let op = Post {
            no: 5,
            resto: 0,
            ..Post::default()
        };
        let reply = Post {
            no: 9,
            resto: 5,
            ..Post::default()
        };
        assert_eq!(result_thread(&op), 5);
        assert_eq!(result_thread(&reply), 5);
    }

    #[test]
    fn summaries_and_fallback_url() {
        let mut r = ArchiveSearchResult {
            archive_name: "desuarchive".into(),
            posts: vec![Post::default(); 25],
            total_found: Some(42),
            page: 2,
            web_url: String::new(),
            thumb_links: Default::default(),
        };
        assert_eq!(summary_text(&r), "42 results on desuarchive · page 2 of 2");
        r.total_found = Some(0);
        assert_eq!(summary_text(&r), "No results on desuarchive");
        assert_eq!(
            web_search_url("g", "text", "rust gpu").unwrap(),
            "https://desuarchive.org/g/search/text/rust%20gpu/"
        );
        assert_eq!(
            route_query(&Route::Archive { board: "b".into() }),
            ("b".into(), "text".into(), String::new(), 1)
        );
    }
}
