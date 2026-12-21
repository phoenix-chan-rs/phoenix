//! Floating / persistent Thread Watcher panel (Step 5.2, `src/watcher.ts`).
//!
//! Renders the watched thread list with draggable header, bottom-right resize handle,
//! sort selector (`WatchSort::ALL`), `Refresh`, `Prune dead`, `Hide dead`, `Board` filter,
//! optional thumbnails via `ThumbStore`, unread / `(You)` pills, click-to-open
//! (Ctrl/middle-click in background tab), and `×` unwatch.

use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    AnyElement, App, AppContext, ClickEvent, Context, DragMoveEvent, Entity, EventEmitter,
    InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, Point, Render,
    RenderImage, StatefulInteractiveElement, Styled, Window, div, img, point, px,
};

use crate::catalog_view::SharedState;
use crate::theme::ThemePalette;
use crate::thumbs::{self, ThumbStatus};
use crate::watcher_model::{
    ThreadKey, WatchRow, WatchSort, meta_line, totals, unread_pill, visible_rows,
};
use crate::widgets::tooltip;

const DEFAULT_W: f32 = 370.0;
const DEFAULT_H: f32 = 420.0;
const MIN_W: f32 = 280.0;
const MAX_W: f32 = 640.0;
const MIN_H: f32 = 180.0;
const MAX_H: f32 = 760.0;
const WATCHER_THUMB_PX: u32 = 36;

#[derive(Clone, Copy)]
struct MoveDrag;

#[derive(Clone, Copy)]
struct ResizeDrag;

struct NoPreview;
impl Render for NoPreview {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

/// Snapshot pushed from [`crate::shell::PhoenixShell`] into [`WatcherPanel`].
pub struct WatcherSync {
    pub rows: Vec<WatchRow>,
    pub palette: &'static ThemePalette,
    pub sort: WatchSort,
    pub current_board_only: bool,
    pub show_page: bool,
    pub current_board: Option<String>,
    pub active_thread: Option<ThreadKey>,
}

/// Actions emitted by [`WatcherPanel`] to [`crate::shell::PhoenixShell`].
#[derive(Debug, Clone)]
pub enum WatcherEvent {
    Close,
    Refresh,
    PruneDead,
    OpenThread {
        board: String,
        thread_no: u64,
        background: bool,
    },
    Unwatch {
        board: String,
        thread_no: u64,
    },
    SetSort(WatchSort),
    ToggleCurrentBoard(bool),
}

pub struct WatcherPanel {
    pub open: bool,
    pub hide_dead: bool,
    pub polling: bool,
    pub sort: WatchSort,
    pub current_board_only: bool,
    pub show_page: bool,
    pub current_board: Option<String>,
    pub active_thread: Option<ThreadKey>,
    rows: Vec<WatchRow>,
    palette: &'static ThemePalette,
    shared: SharedState,
    view: Entity<Self>,
    sort_menu_open: bool,
    position: Option<Point<Pixels>>,
    width: f32,
    height: f32,
    drag_offset: Option<Point<Pixels>>,
    resize_origin: Option<(Point<Pixels>, f32, f32)>,
}

impl EventEmitter<WatcherEvent> for WatcherPanel {}

impl WatcherPanel {
    pub fn new(
        palette: &'static ThemePalette,
        shared: SharedState,
        sort: WatchSort,
        current_board_only: bool,
        show_page: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            open: false,
            hide_dead: false,
            polling: false,
            sort,
            current_board_only,
            show_page,
            current_board: None,
            active_thread: None,
            rows: Vec::new(),
            palette,
            shared,
            view: cx.entity(),
            sort_menu_open: false,
            position: None,
            width: DEFAULT_W,
            height: DEFAULT_H,
            drag_offset: None,
            resize_origin: None,
        }
    }

    pub fn sync(&mut self, state: WatcherSync, cx: &mut Context<Self>) {
        self.rows = state.rows;
        self.palette = state.palette;
        self.sort = state.sort;
        self.current_board_only = state.current_board_only;
        self.show_page = state.show_page;
        self.current_board = state.current_board;
        self.active_thread = state.active_thread;
        cx.notify();
    }

    fn thumb_status(&self, board: &str, tim: u64, cx: &mut App) -> ThumbStatus<Arc<RenderImage>> {
        let key = thumbs::thumb_key(board, tim, WATCHER_THUMB_PX);
        let (status, start) = {
            let mut s = self.shared.borrow_mut();
            let frame = s.frame;
            let status = s.thumbs.status(&key);
            let start = match status {
                ThumbStatus::Missing | ThumbStatus::Loading => s
                    .thumbs
                    .request(&key, frame)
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
                thumbs::load_thumb(loader, key.clone(), false, token),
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
                    view.update(cx, |_, cx| cx.notify());
                });
            })
            .detach();
            return ThumbStatus::Loading;
        }
        status
    }

    fn toolbar_btn(
        &self,
        id: &'static str,
        label: &'static str,
        tip: &'static str,
        active: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        let p = self.palette;
        let mut btn = div()
            .id(id)
            .px(px(5.0))
            .py(px(1.0))
            .rounded(px(3.0))
            .border_1()
            .border_color(if active {
                p.border_select.to_gpui()
            } else {
                p.border_subtle.to_gpui()
            })
            .text_size(px(11.0))
            .text_color(if active {
                p.text_primary.to_gpui()
            } else {
                p.text_link.to_gpui()
            })
            .cursor_pointer()
            .hover(|s| s.bg(p.bg_hover.to_gpui()))
            .tooltip(tooltip(tip, p))
            .on_click(cx.listener(move |this, _, _, cx| on_click(this, cx)))
            .child(label);
        if active {
            btn = btn.bg(p.bg_surface.to_gpui());
        }
        btn
    }

    fn render_row(&self, idx: usize, row: &WatchRow, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let is_current = self.active_thread.as_ref() == Some(&row.key());
        let has_you = row.you_unread > 0 && !row.dead;

        let thumb_el: AnyElement = if let Some(tim) = row.thumb_tim {
            match self.thumb_status(&row.board, tim, cx) {
                ThumbStatus::Ready(images) => img(images.normal)
                    .w(px(WATCHER_THUMB_PX as f32))
                    .h(px(WATCHER_THUMB_PX as f32))
                    .flex_none()
                    .rounded(px(2.0))
                    .into_any_element(),
                _ => div()
                    .w(px(WATCHER_THUMB_PX as f32))
                    .h(px(WATCHER_THUMB_PX as f32))
                    .flex_none()
                    .rounded(px(2.0))
                    .bg(p.bg_surface.to_gpui())
                    .into_any_element(),
            }
        } else {
            div().into_any_element()
        };

        let board = row.board.clone();
        let thread_no = row.thread_no;
        let unwatch_board = row.board.clone();
        let meta = meta_line(row, self.show_page);
        let pill = unread_pill(row);

        let mut item = div()
            .id(("watcher-row", idx))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .px(px(6.0))
            .py(px(5.0))
            .border_b_1()
            .border_color(p.border_subtle.to_gpui())
            .cursor_pointer()
            .hover(|s| s.bg(p.bg_hover.to_gpui()))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |_, _, _, cx| {
                    cx.emit(WatcherEvent::OpenThread {
                        board: board.clone(),
                        thread_no,
                        background: true,
                    });
                }),
            )
            .on_click({
                let board = row.board.clone();
                cx.listener(move |_, e: &ClickEvent, _, cx| {
                    let bg = e.modifiers().control || e.modifiers().platform;
                    cx.emit(WatcherEvent::OpenThread {
                        board: board.clone(),
                        thread_no,
                        background: bg,
                    });
                })
            });

        if is_current {
            item = item.bg(p.bg_surface.to_gpui());
        }
        if has_you {
            item = item.border_l_2().border_color(p.text_error.to_gpui());
        }
        if row.dead {
            item = item.opacity(0.55);
        }

        if row.thumb_tim.is_some() {
            item = item.child(thumb_el);
        }

        let info = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .min_w_0()
                    .child(
                        div()
                            .flex_none()
                            .px(px(3.0))
                            .rounded(px(2.0))
                            .bg(p.bg_surface.to_gpui())
                            .text_size(px(10.0))
                            .text_color(p.text_link.to_gpui())
                            .child(format!("/{}/", row.board)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(12.0))
                            .text_color(p.text_primary.to_gpui())
                            .child(row.title.clone()),
                    ),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(p.text_muted.to_gpui())
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(meta),
            );

        item = item.child(info);

        if let Some((unread_txt, you_txt)) = pill {
            let mut badge = div()
                .flex_none()
                .flex()
                .flex_row()
                .items_center()
                .px(px(5.0))
                .py(px(1.0))
                .rounded(px(999.0))
                .bg(if has_you {
                    p.text_error.to_gpui()
                } else {
                    p.accent_unread_bg.to_gpui()
                })
                .text_color(p.accent_unread_fg.to_gpui())
                .text_size(px(10.0))
                .child(unread_txt);
            if let Some(y) = you_txt {
                badge = badge.child(y);
            }
            item = item.child(badge);
        }

        let remove = div()
            .id(("watcher-unwatch", idx))
            .flex_none()
            .px(px(4.0))
            .py(px(1.0))
            .rounded(px(3.0))
            .text_size(px(12.0))
            .text_color(p.text_muted.to_gpui())
            .cursor_pointer()
            .hover(|s| {
                s.bg(p.bg_hover.to_gpui())
                    .text_color(p.text_error.to_gpui())
            })
            .tooltip(tooltip("Unwatch thread", p))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(WatcherEvent::Unwatch {
                    board: unwatch_board.clone(),
                    thread_no,
                });
            }))
            .child("×");

        item.child(remove).into_any_element()
    }
}

impl Render for WatcherPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        let p = self.palette;
        let t = totals(&self.rows);
        let summary = if t.you > 0 {
            format!("{} unread · {} (You)", t.unread, t.you)
        } else if t.unread > 0 {
            format!("{} unread", t.unread)
        } else {
            format!("{} watched", self.rows.len())
        };

        let board_filter = self
            .current_board_only
            .then_some(self.current_board.as_deref())
            .flatten();
        let shown = visible_rows(&self.rows, self.sort, board_filter, self.hide_dead);

        let header = div()
            .id("watcher-header")
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .px(px(8.0))
            .py(px(5.0))
            .bg(p.bg_surface.to_gpui())
            .border_b_1()
            .border_color(p.border_strong.to_gpui())
            .cursor_grab()
            .on_drag(MoveDrag, |_, pos, _, cx| {
                let offset = pos;
                let _ = offset;
                cx.new(|_| NoPreview)
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &gpui::MouseDownEvent, _, _| {
                    let origin = this.position.unwrap_or_else(|| point(px(20.0), px(48.0)));
                    this.drag_offset =
                        Some(point(e.position.x - origin.x, e.position.y - origin.y));
                }),
            )
            .on_drag_move::<MoveDrag>(cx.listener(
                |this, e: &DragMoveEvent<MoveDrag>, window, cx| {
                    let offset = this
                        .drag_offset
                        .unwrap_or_else(|| point(px(40.0), px(12.0)));
                    let vp = window.viewport_size();
                    let x = (e.event.position.x - offset.x)
                        .max(px(0.0))
                        .min((vp.width - px(this.width)).max(px(0.0)));
                    let y = (e.event.position.y - offset.y)
                        .max(px(0.0))
                        .min((vp.height - px(40.0)).max(px(0.0)));
                    this.position = Some(point(x, y));
                    cx.notify();
                },
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(p.text_primary.to_gpui())
                            .child("Thread Watcher"),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(if t.you > 0 {
                                p.text_error.to_gpui()
                            } else {
                                p.text_muted.to_gpui()
                            })
                            .child(summary),
                    ),
            )
            .child(
                div()
                    .id("watcher-close")
                    .px(px(4.0))
                    .text_size(px(13.0))
                    .text_color(p.text_muted.to_gpui())
                    .cursor_pointer()
                    .hover(|s| s.text_color(p.text_primary.to_gpui()))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(WatcherEvent::Close)))
                    .child("×"),
            );

        let toolbar = div()
            .relative()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap(px(4.0))
            .px(px(6.0))
            .py(px(4.0))
            .border_b_1()
            .border_color(p.border_subtle.to_gpui())
            .child(
                div()
                    .id("watcher-sort-btn")
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(3.0))
                    .border_1()
                    .border_color(p.border_subtle.to_gpui())
                    .text_size(px(11.0))
                    .text_color(p.text_primary.to_gpui())
                    .cursor_pointer()
                    .hover(|s| s.bg(p.bg_hover.to_gpui()))
                    .tooltip(tooltip("Sort watched threads", p))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sort_menu_open = !this.sort_menu_open;
                        cx.notify();
                    }))
                    .child(format!("{} ▾", self.sort.label())),
            )
            .child(self.toolbar_btn(
                "watcher-refresh",
                if self.polling { "…" } else { "↻" },
                "Refresh all watched threads",
                false,
                cx,
                |_, cx| cx.emit(WatcherEvent::Refresh),
            ))
            .child(self.toolbar_btn(
                "watcher-prune",
                "Prune dead",
                "Remove all dead/404 threads from watcher",
                false,
                cx,
                |_, cx| cx.emit(WatcherEvent::PruneDead),
            ))
            .child(self.toolbar_btn(
                "watcher-hide-dead",
                "Hide dead",
                "Toggle hiding dead threads",
                self.hide_dead,
                cx,
                |this, cx| {
                    this.hide_dead = !this.hide_dead;
                    cx.notify();
                },
            ))
            .child(self.toolbar_btn(
                "watcher-board-filter",
                "Board",
                "Show only watched threads on the current board",
                self.current_board_only,
                cx,
                |this, cx| {
                    cx.emit(WatcherEvent::ToggleCurrentBoard(!this.current_board_only));
                },
            ));

        let mut list = div()
            .id("watcher-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();

        if self.rows.is_empty() {
            list = list.child(
                div()
                    .p(px(12.0))
                    .text_size(px(11.5))
                    .text_color(p.text_muted.to_gpui())
                    .child("No watched threads. Click ★ on any thread to watch."),
            );
        } else if shown.is_empty() {
            list = list.child(
                div()
                    .p(px(12.0))
                    .text_size(px(11.5))
                    .text_color(p.text_muted.to_gpui())
                    .child("No watched threads match the current filter."),
            );
        } else {
            for (idx, row) in shown.iter().enumerate() {
                list = list.child(self.render_row(idx, row, cx));
            }
        }

        let resize_handle = div()
            .id("watcher-resize")
            .absolute()
            .right(px(0.0))
            .bottom(px(0.0))
            .w(px(12.0))
            .h(px(12.0))
            .cursor_nwse_resize()
            .on_drag(ResizeDrag, |_, _, _, cx| cx.new(|_| NoPreview))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, e: &gpui::MouseDownEvent, _, _| {
                    this.resize_origin = Some((e.position, this.width, this.height));
                }),
            )
            .on_drag_move::<ResizeDrag>(cx.listener(
                |this, e: &DragMoveEvent<ResizeDrag>, _, cx| {
                    if let Some((start, w0, h0)) = this.resize_origin {
                        let dx: f32 = (e.event.position.x - start.x).into();
                        let dy: f32 = (e.event.position.y - start.y).into();
                        this.width = (w0 + dx).clamp(MIN_W, MAX_W);
                        this.height = (h0 + dy).clamp(MIN_H, MAX_H);
                        cx.notify();
                    }
                },
            ))
            .child(
                div()
                    .absolute()
                    .right(px(3.0))
                    .bottom(px(3.0))
                    .w(px(6.0))
                    .h(px(6.0))
                    .border_r_2()
                    .border_b_2()
                    .border_color(p.border_strong.to_gpui()),
            );

        let mut panel = div()
            .id("watcher-panel")
            .absolute()
            .w(px(self.width))
            .h(px(self.height))
            .flex()
            .flex_col()
            .bg(p.bg_elevated.to_gpui())
            .border_1()
            .border_color(p.border_strong.to_gpui())
            .rounded(px(4.0))
            .occlude()
            .child(header)
            .child(toolbar)
            .child(list)
            .child(resize_handle);

        if self.sort_menu_open {
            let menu = div()
                .id("watcher-sort-menu")
                .absolute()
                .top(px(54.0))
                .left(px(6.0))
                .flex()
                .flex_col()
                .py(px(2.0))
                .bg(p.bg_elevated.to_gpui())
                .border_1()
                .border_color(p.border_strong.to_gpui())
                .occlude()
                .children(WatchSort::ALL.into_iter().map(|sort| {
                    let on = sort == self.sort;
                    div()
                        .id(("watcher-sort-opt", sort as usize))
                        .px(px(8.0))
                        .py(px(2.0))
                        .text_size(px(11.0))
                        .cursor_pointer()
                        .text_color(if on {
                            p.text_primary.to_gpui()
                        } else {
                            p.text_link.to_gpui()
                        })
                        .hover(|s| s.bg(p.bg_hover.to_gpui()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.sort_menu_open = false;
                            cx.emit(WatcherEvent::SetSort(sort));
                        }))
                        .child(format!("{} {}", if on { "●" } else { "○" }, sort.label()))
                }));
            panel = panel.child(menu);
        }

        if let Some(pos) = self.position {
            panel = panel.left(pos.x).top(pos.y);
        } else {
            let vp = window.viewport_size();
            let default_x = (vp.width - px(self.width + 8.0)).max(px(8.0));
            panel = panel.left(default_x).top(px(48.0));
        }

        panel.into_any_element()
    }
}
