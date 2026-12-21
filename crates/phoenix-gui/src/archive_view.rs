//! 4chan's own board archive (`/{board}/archive.json`, `src/archive_view.ts`): archived thread
//! numbers, newest first, in a virtualized list. Subjects load lazily for the rows on screen,
//! one thread request at a time through chan-api's rate limiter. A filter box matches numbers
//! and loaded subjects. Boards without a 4chan archive (e.g. `/b/`) show the native FoolFuuka
//! search bar and the third-party archive links instead. Every board's archive view carries
//! the search bar, which opens a native [`crate::archive_search_view`] tab.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use app_core::comment_ast::{decode_entities, strip_html_to_text};
use app_core::tabs::Route;
use chan_api::Post;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FontWeight, InteractiveElement,
    IntoElement, ListAlignment, ListState, ParentElement, Render, StatefulInteractiveElement,
    Styled, Subscription, Task, WeakEntity, Window, div, list, prelude::*, px,
};

use crate::archive_search_view::{SearchForm, SearchFormEvent};
use crate::board_common::{self, SCROLLBAR_WIDTH_PX, hdr_button, input_box, state_panel};
use crate::catalog_view::{CatalogEnv, CatalogEvent, SharedState};
use crate::shell::HEADER_FONT_SIZE_PX;
use crate::theme::{ThemePalette, layout};
use crate::widgets::{TextInput, TextInputEvent, tooltip};

/// Row height of the archive list (uniform, so only visible rows are built and the visible
/// range is known for lazy subject loading).
pub const ROW_HEIGHT_PX: f32 = 21.0;
const EXCERPT_CHARS: usize = 160;

/// Subjects loaded this session, shared by every archive tab: `(board, no) → text`.
pub type Excerpts = Rc<RefCell<HashMap<(String, u64), String>>>;

/// The excerpt of an archived thread: `Subject · comment`, cut at 160 characters.
pub fn excerpt_from(op: Option<&Post>) -> String {
    let sub = op
        .map(|p| {
            decode_entities(p.sub.as_deref().unwrap_or(""))
                .trim()
                .to_owned()
        })
        .unwrap_or_default();
    let body = op
        .map(|p| {
            strip_html_to_text(p.com.as_deref().unwrap_or(""))
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    let text = match (sub.is_empty(), body.is_empty()) {
        (false, false) => format!("{sub} · {body}"),
        (false, true) => sub,
        (true, false) => body,
        (true, true) => "(no text)".to_owned(),
    };
    if text.chars().count() > EXCERPT_CHARS {
        let cut: String = text.chars().take(EXCERPT_CHARS - 3).collect();
        format!("{cut}…")
    } else {
        text
    }
}

/// The excerpt shown when the thread could not be fetched.
pub fn excerpt_error(error: &str) -> String {
    if error.contains("404") {
        "(purged from 4chan)".into()
    } else {
        "(could not load)".into()
    }
}

/// Threads matching the filter (`filtered`): number substring or loaded excerpt substring,
/// case-insensitive.
pub fn filter_archive(
    threads: &[u64],
    board: &str,
    excerpts: &HashMap<(String, u64), String>,
    query: &str,
) -> Vec<u64> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return threads.to_vec();
    }
    threads
        .iter()
        .copied()
        .filter(|no| {
            no.to_string().contains(&q)
                || excerpts
                    .get(&(board.to_owned(), *no))
                    .is_some_and(|e| e.to_lowercase().contains(&q))
        })
        .collect()
}

/// Rows `top..top + n` of a uniform list with a `viewport_h`-tall viewport.
pub fn visible_rows(
    top: usize,
    viewport_h: f32,
    row_h: f32,
    total: usize,
) -> std::ops::Range<usize> {
    if total == 0 || row_h <= 0.0 {
        return 0..0;
    }
    let n = (viewport_h.max(0.0) / row_h).ceil() as usize + 1;
    let start = top.min(total);
    start..(start + n).min(total)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LoadState {
    Idle,
    Loading,
    Loaded,
    NoArchive,
    Failed(String),
}

/// One board archive tab.
pub struct ArchiveListView {
    pub board: String,
    shared: SharedState,
    env: CatalogEnv,
    excerpts: Excerpts,
    state: LoadState,
    threads: Arc<Vec<u64>>,
    filtered: Rc<Vec<u64>>,
    query: String,
    filter_input: Entity<TextInput>,
    pub form: Entity<SearchForm>,
    list: ListState,
    /// Back / Forward position waiting for the rows (`scroll_restore`).
    restore: crate::scroll_restore::ScrollRestore,
    scroll_drag: Rc<Cell<bool>>,
    draining: bool,
    fetch_task: Option<Task<()>>,
    token: u64,
    _subs: Vec<Subscription>,
}

impl EventEmitter<CatalogEvent> for ArchiveListView {}

impl ArchiveListView {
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
        shared: SharedState,
        env: CatalogEnv,
        excerpts: Excerpts,
        cx: &mut Context<Self>,
    ) -> Self {
        let palette = env.theme.palette();
        let filter_input =
            cx.new(|cx| TextInput::new("Filter by number or loaded subject", palette, cx));
        let form = cx.new(|cx| SearchForm::new(board, "text", "", palette, cx));
        let subs = vec![
            cx.subscribe(&filter_input, |this, _, e: &TextInputEvent, cx| match e {
                TextInputEvent::Changed(text) => this.set_query(text.clone(), cx),
                TextInputEvent::Submit(_) => {}
                TextInputEvent::Escape => cx.emit(CatalogEvent::ReleaseFocus),
            }),
            cx.subscribe(&form, |_this, _, e: &SearchFormEvent, cx| match e {
                SearchFormEvent::Submit(route) => cx.emit(CatalogEvent::Open {
                    route: route.clone(),
                    new_tab: None,
                    hint: None,
                }),
                SearchFormEvent::Escape => cx.emit(CatalogEvent::ReleaseFocus),
            }),
        ];
        let mut view = Self {
            board: board.to_owned(),
            shared,
            env,
            excerpts,
            state: LoadState::Idle,
            threads: Arc::new(Vec::new()),
            filtered: Rc::new(Vec::new()),
            query: String::new(),
            filter_input,
            form,
            list: ListState::new(0, ListAlignment::Top, px(0.0)),
            restore: Default::default(),
            scroll_drag: Rc::new(Cell::new(false)),
            draining: false,
            fetch_task: None,
            token: 0,
            _subs: subs,
        };
        view.open(board, cx);
        view
    }

    pub fn is_loading(&self) -> bool {
        self.state == LoadState::Loading
    }

    pub fn set_env(&mut self, env: CatalogEnv, cx: &mut Context<Self>) {
        // The board title differs per board under the same settings version.
        if env.version == self.env.version && env.board_title == self.env.board_title {
            return;
        }
        let palette = env.theme.palette();
        self.filter_input.update(cx, |t, _| t.set_palette(palette));
        self.form.update(cx, |f, cx| f.set_palette(palette, cx));
        self.env = env;
        cx.notify();
    }

    /// Loads `board`'s archive list (`open`).
    pub fn open(&mut self, board: &str, cx: &mut Context<Self>) {
        if board != self.board {
            self.form
                .update(cx, |f, cx| f.set_query(board, "text", "", cx));
            self.filter_input.update(cx, |t, cx| t.set_text("", cx));
            self.query.clear();
        }
        self.board = board.to_owned();
        self.state = LoadState::Loading;
        self.threads = Arc::new(Vec::new());
        self.filtered = Rc::new(Vec::new());
        self.list.reset(0);
        self.token += 1;
        self.draining = false;
        let (core, handle) = {
            let s = self.shared.borrow();
            (s.core.clone(), s.runtime.clone())
        };
        let (Some(core), Some(handle)) = (core, handle) else {
            cx.notify();
            return;
        };
        let token = self.token;
        let b = board.to_owned();
        cx.emit(CatalogEvent::Loading(true));
        let task =
            crate::runtime::spawn_on(&handle, async move { core.get_board_archive(b).await });
        self.fetch_task = Some(cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |view, cx| {
                if view.token != token {
                    return;
                }
                cx.emit(CatalogEvent::Loading(false));
                match result {
                    Ok(p) if !p.has_archive => view.state = LoadState::NoArchive,
                    Ok(p) => {
                        view.threads = Arc::new(p.threads);
                        view.state = LoadState::Loaded;
                        view.refilter();
                    }
                    Err(e) => view.state = LoadState::Failed(e),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        let board = self.board.clone();
        self.open(&board, cx);
    }

    pub fn engine_ready(&mut self, cx: &mut Context<Self>) {
        if self.threads.is_empty() && self.state != LoadState::NoArchive {
            self.refresh(cx);
        }
    }

    fn set_query(&mut self, q: String, cx: &mut Context<Self>) {
        if q != self.query {
            self.query = q;
            self.refilter();
            cx.notify();
        }
    }

    fn refilter(&mut self) {
        let filtered = filter_archive(
            &self.threads,
            &self.board,
            &self.excerpts.borrow(),
            &self.query,
        );
        self.list
            .reset_with_uniform_height(filtered.len(), px(ROW_HEIGHT_PX));
        self.filtered = Rc::new(filtered);
    }

    fn open_thread(&mut self, no: u64, e: &ClickEvent, cx: &mut Context<Self>) {
        let Some(new_tab) = board_common::click_open_mode(e, &self.env.settings) else {
            return;
        };
        let hint = self
            .excerpts
            .borrow()
            .get(&(self.board.clone(), no))
            .and_then(|e| e.split(" · ").next().map(str::to_owned))
            .filter(|s| !s.starts_with('('));
        cx.emit(CatalogEvent::Open {
            route: Route::Thread {
                board: self.board.clone(),
                thread_no: no,
            },
            new_tab,
            hint,
        });
    }

    fn visible(&self) -> std::ops::Range<usize> {
        visible_rows(
            self.list.logical_scroll_top().item_ix,
            self.list.viewport_bounds().size.height.as_f32(),
            ROW_HEIGHT_PX,
            self.filtered.len(),
        )
    }

    /// Next on-screen thread without a subject.
    fn next_wanted(&self) -> Option<u64> {
        let ex = self.excerpts.borrow();
        let range = self.visible();
        self.filtered
            .get(range)?
            .iter()
            .copied()
            .find(|no| !ex.contains_key(&(self.board.clone(), *no)))
    }

    /// Loads subjects one at a time for rows still on screen (`drain`).
    fn kick_drain(&mut self, cx: &mut Context<Self>) {
        if self.draining || self.state != LoadState::Loaded || self.next_wanted().is_none() {
            return;
        }
        let (core, handle) = {
            let s = self.shared.borrow();
            (s.core.clone(), s.runtime.clone())
        };
        let (Some(core), Some(handle)) = (core, handle) else {
            return;
        };
        self.draining = true;
        let token = self.token;
        cx.spawn(async move |this, cx| {
            loop {
                let next = this
                    .update(cx, |v, _| {
                        (v.token == token)
                            .then(|| v.next_wanted().map(|no| (v.board.clone(), no)))
                            .flatten()
                    })
                    .ok()
                    .flatten();
                let Some((board, no)) = next else {
                    let _ = this.update(cx, |v, _| {
                        if v.token == token {
                            v.draining = false;
                        }
                    });
                    return;
                };
                let core = core.clone();
                let b = board.clone();
                let task = crate::runtime::spawn_on(&handle, async move {
                    core.get_thread(b, no, false, None).await
                });
                let text = match task.await.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(payload) => excerpt_from(payload.posts.first()),
                    Err(e) => excerpt_error(&e),
                };
                let alive = this.update(cx, |v, cx| {
                    v.excerpts.borrow_mut().insert((board, no), text);
                    if !v.query.trim().is_empty() {
                        v.refilter();
                    }
                    cx.notify();
                    v.token == token
                });
                if !matches!(alive, Ok(true)) {
                    return;
                }
            }
        })
        .detach();
    }

    pub fn page_scroll(&mut self, dir: f32, cx: &mut Context<Self>) {
        board_common::page_list(&self.list, dir);
        cx.notify();
    }

    fn open_external(&mut self, url: &str, cx: &mut Context<Self>) {
        if let Err(e) = open::that_detached(url) {
            cx.emit(CatalogEvent::Toast(
                format!("Could not open {url}: {e}"),
                true,
            ));
        }
    }
}

struct FrameData {
    board: String,
    filtered: Rc<Vec<u64>>,
    excerpts: Excerpts,
    palette: &'static ThemePalette,
    view: WeakEntity<ArchiveListView>,
}

impl Render for ArchiveListView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.kick_drain(cx);
        let ready = !self.filtered.is_empty();
        self.restore.apply(&self.list, ready);
        let p = self.env.theme.palette();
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
                    .child(format!("/{}/ archive", self.board)),
            );
        if self.state == LoadState::Loaded {
            toolbar = toolbar
                .child(div().text_color(p.text_muted.to_gpui()).child(format!(
                    " · {} archived threads, newest first",
                    self.threads.len()
                )))
                .child(div().flex_1())
                .child(input_box(p, 260.0, self.filter_input.clone()))
                .when(!self.query.trim().is_empty(), |d| {
                    d.child(div().text_color(p.text_muted.to_gpui()).child(format!(
                        "{}/{}",
                        self.filtered.len(),
                        self.threads.len()
                    )))
                });
        }
        let header = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .pt(px(8.0))
            .px(px(12.0))
            .pb(px(6.0))
            .child(toolbar)
            .child(self.form.clone());

        let body: AnyElement = match &self.state {
            LoadState::Idle | LoadState::Loading => {
                state_panel(p, format!("Loading /{}/ archive…", self.board), false)
                    .into_any_element()
            }
            LoadState::Failed(e) => state_panel(
                p,
                format!("Failed to load the /{}/ archive: {e}", self.board),
                true,
            )
            .into_any_element(),
            LoadState::NoArchive => self.render_no_archive(cx).into_any_element(),
            LoadState::Loaded if self.filtered.is_empty() => div()
                .px(px(18.0))
                .py(px(6.0))
                .text_color(p.text_muted.to_gpui())
                .child("No archived threads match.")
                .into_any_element(),
            LoadState::Loaded => {
                let data = Rc::new(FrameData {
                    board: self.board.clone(),
                    filtered: Rc::clone(&self.filtered),
                    excerpts: Rc::clone(&self.excerpts),
                    palette: p,
                    view: cx.weak_entity(),
                });
                let rows = list(self.list.clone(), move |ix, window, cx| {
                    data.render_row(ix, window, cx)
                })
                .size_full();
                div()
                    .relative()
                    .size_full()
                    .child(rows)
                    .child(board_common::list_scrollbar(
                        "archive-scrollbar",
                        &self.list,
                        Rc::clone(&self.scroll_drag),
                        p,
                    ))
                    .into_any_element()
            }
        };
        div()
            .id("archive-list-view")
            .flex()
            .flex_col()
            .size_full()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .pb(px(layout::APP_CONTENT_PADDING_BOTTOM_PX / 2.0))
                    .child(body),
            )
    }
}

impl ArchiveListView {
    fn render_no_archive(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.env.theme.palette();
        let links = archive::archive_links_for(&self.board, None, None, None, None);
        div()
            .flex()
            .flex_col()
            .items_center()
            .child(state_panel(
                p,
                format!(
                    "/{}/ has no 4chan archive. Search its third-party archives with the search bar above, or open one in the browser:",
                    self.board
                ),
                false,
            ))
            .child(
                div()
                    .pt(px(8.0))
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .justify_center()
                    .gap(px(5.0))
                    .children(links.into_iter().enumerate().map(|(i, l)| {
                        let url = l.url.clone();
                        hdr_button(("archive-ext", i), l.name, p, false, false)
                            .tooltip(tooltip(format!("Open {} in the browser", l.url), p))
                            .on_click(cx.listener(move |this, _, _, cx| this.open_external(&url, cx)))
                    })),
            )
    }
}

impl FrameData {
    fn render_row(&self, ix: usize, _window: &mut Window, _cx: &mut App) -> AnyElement {
        let p = self.palette;
        let Some(no) = self.filtered.get(ix).copied() else {
            return div().h(px(ROW_HEIGHT_PX)).into_any_element();
        };
        let excerpt = self
            .excerpts
            .borrow()
            .get(&(self.board.clone(), no))
            .cloned()
            .unwrap_or_else(|| "…".into());
        let v1 = self.view.clone();
        let v2 = self.view.clone();
        div()
            .id(("archive-row", no))
            .h(px(ROW_HEIGHT_PX))
            .ml(px(12.0))
            .mr(px(12.0 + SCROLLBAR_WIDTH_PX))
            .px(px(6.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.0))
            .border_b_1()
            .border_color(p.hr_color.to_gpui())
            .cursor_pointer()
            .hover(|s| s.bg(p.bg_surface.to_gpui()))
            .on_click(move |e, _, cx| {
                let e = e.clone();
                let _ = v1.update(cx, |v, cx| v.open_thread(no, &e, cx));
            })
            .on_aux_click(move |e, _, cx| {
                if e.is_middle_click() {
                    let e = e.clone();
                    let _ = v2.update(cx, |v, cx| v.open_thread(no, &e, cx));
                }
            })
            .child(
                div()
                    .flex_none()
                    .font_family("Consolas")
                    .text_size(px(HEADER_FONT_SIZE_PX))
                    .text_color(p.text_link.to_gpui())
                    .child(format!("No.{no}")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(p.text_primary.to_gpui())
                    .child(excerpt),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpts() {
        let op = Post {
            no: 1,
            sub: Some("Rust &amp; GPUs".into()),
            com: Some("hello<br>world".into()),
            ..Post::default()
        };
        assert_eq!(excerpt_from(Some(&op)), "Rust & GPUs · hello world");
        let long = Post {
            com: Some("x".repeat(400)),
            ..Post::default()
        };
        let e = excerpt_from(Some(&long));
        assert_eq!(e.chars().count(), 158);
        assert!(e.ends_with('…'));
        assert_eq!(excerpt_from(Some(&Post::default())), "(no text)");
        assert_eq!(excerpt_from(None), "(no text)");
        assert_eq!(excerpt_error("HTTP 404 Not Found"), "(purged from 4chan)");
        assert_eq!(excerpt_error("timeout"), "(could not load)");
    }

    #[test]
    fn filter_matches_numbers_and_loaded_subjects() {
        let threads = vec![300, 213, 100];
        let mut ex = HashMap::new();
        ex.insert(("g".to_owned(), 100), "Desktop Thread".to_owned());
        ex.insert(("a".to_owned(), 300), "desktop on another board".to_owned());
        assert_eq!(filter_archive(&threads, "g", &ex, ""), vec![300, 213, 100]);
        assert_eq!(filter_archive(&threads, "g", &ex, " 13 "), vec![213]);
        assert_eq!(filter_archive(&threads, "g", &ex, "DESKTOP"), vec![100]);
        assert!(filter_archive(&threads, "g", &ex, "nope").is_empty());
    }

    #[test]
    fn visible_row_range() {
        assert_eq!(visible_rows(0, 210.0, 21.0, 1000), 0..11);
        assert_eq!(visible_rows(995, 210.0, 21.0, 1000), 995..1000);
        assert_eq!(visible_rows(0, 0.0, 21.0, 1000), 0..1);
        assert_eq!(visible_rows(5, 100.0, 21.0, 0), 0..0);
    }
}
