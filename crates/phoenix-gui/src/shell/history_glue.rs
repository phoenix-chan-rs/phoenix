//! Browser-style Back / Forward per tab with scroll restore, and the floating `▲` / `▼`
//! "go to top / bottom" buttons.
//!
//! Every tab mutation goes through [`PhoenixShell::with_tabs`], which first saves the active
//! view's list position into the tab's current history entry. Back / Forward then move in the
//! tab's history and hand the saved position of the entry they land on to the view that shows
//! it ([`crate::scroll_restore::ScrollRestore`] waits until its rows are loaded).

use app_core::tabs::Route;
use gpui::{
    Context, Entity, FontWeight, InteractiveElement, IntoElement, ListOffset, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};

use super::PhoenixShell;
use crate::board_views::BoardViewEntity;
use crate::catalog_view::CatalogView;
use crate::scroll_restore::{decode_offset, encode_offset};
use crate::thread_view::ThreadView;
use crate::widgets::tooltip;

/// The view on screen in the active tab, for scrolling.
#[derive(Clone)]
pub(super) enum ActiveList {
    Catalog(Entity<CatalogView>),
    Thread(Entity<ThreadView>),
    Board(BoardViewEntity),
}

impl PhoenixShell {
    pub(super) fn active_list(&self) -> Option<ActiveList> {
        let tabs = self.tabs.as_ref()?;
        let tab = tabs.model.active()?;
        match tab.current_route() {
            Route::Catalog { .. } => self.active_catalog().map(ActiveList::Catalog),
            Route::Thread { .. } => self.thread_view_for(tab.id).map(ActiveList::Thread),
            _ => self.active_board_view().map(ActiveList::Board),
        }
    }

    /// The active view's list position (`None` while no view shows).
    pub(super) fn active_scroll(&self, cx: &Context<Self>) -> Option<ListOffset> {
        Some(match self.active_list()? {
            ActiveList::Catalog(v) => v.read(cx).scroll_position(),
            ActiveList::Thread(v) => v.read(cx).scroll_position(),
            ActiveList::Board(BoardViewEntity::Index(v)) => v.read(cx).scroll_position(),
            ActiveList::Board(BoardViewEntity::Archive(v)) => v.read(cx).scroll_position(),
            ActiveList::Board(BoardViewEntity::Search(v)) => v.read(cx).scroll_position(),
        })
    }

    /// Saves the active view's position into the active tab's current history entry.
    pub(super) fn save_active_scroll(&mut self, cx: &Context<Self>) {
        let Some(offset) = self.active_scroll(cx) else {
            return;
        };
        if let Some(tabs) = self.tabs.as_mut() {
            let id = tabs.model.active_id();
            tabs.model.set_scroll(id, encode_offset(offset));
        }
    }

    /// Back (`-1`) / Forward (`+1`) in the active tab: the page and its scroll position.
    pub fn go_history(&mut self, delta: isize, cx: &mut Context<Self>) {
        if !self.can_go_history(delta) {
            return;
        }
        let mut landed = None;
        self.with_tabs(cx, |t| {
            let saved = t.model.active().map_or(0.0, |tab| tab.current_scroll_y());
            if let Some(entry) = t.model.go(delta, saved) {
                landed = Some((t.model.active_id(), entry.scroll_y));
            }
        });
        if let Some((id, scroll_y)) = landed {
            self.pending_scroll = Some((id, decode_offset(scroll_y)));
        }
    }

    pub fn can_go_history(&self, delta: isize) -> bool {
        self.tabs
            .as_ref()
            .is_some_and(|t| t.model.can_go(delta, None))
    }

    /// Hands a Back / Forward position to the view that now shows the active tab.
    pub(super) fn deliver_pending_scroll(&mut self, cx: &mut Context<Self>) {
        let Some((id, offset)) = self.pending_scroll else {
            return;
        };
        let active = self.tabs.as_ref().map(|t| t.model.active_id());
        if active != Some(id) {
            self.pending_scroll = None;
            return;
        }
        let Some(view) = self.active_list() else {
            return;
        };
        self.pending_scroll = None;
        match view {
            ActiveList::Catalog(v) => v.update(cx, |v, cx| v.restore_scroll(offset, cx)),
            ActiveList::Thread(v) => v.update(cx, |v, cx| v.restore_scroll(offset, cx)),
            ActiveList::Board(BoardViewEntity::Index(v)) => {
                v.update(cx, |v, cx| v.restore_scroll(offset, cx))
            }
            ActiveList::Board(BoardViewEntity::Archive(v)) => {
                v.update(cx, |v, cx| v.restore_scroll(offset, cx))
            }
            ActiveList::Board(BoardViewEntity::Search(v)) => {
                v.update(cx, |v, cx| v.restore_scroll(offset, cx))
            }
        }
    }

    /// `▲` / `▼`: the active page's top or bottom.
    pub fn scroll_active_to_edge(&mut self, top: bool, cx: &mut Context<Self>) {
        match self.active_list() {
            Some(ActiveList::Catalog(v)) => v.update(cx, |v, cx| v.scroll_to_edge(top, cx)),
            Some(ActiveList::Thread(v)) => v.update(cx, |v, cx| v.scroll_to_edge(top, cx)),
            Some(ActiveList::Board(BoardViewEntity::Index(v))) => {
                v.update(cx, |v, cx| v.scroll_to_edge(top, cx))
            }
            Some(ActiveList::Board(BoardViewEntity::Archive(v))) => {
                v.update(cx, |v, cx| v.scroll_to_edge(top, cx))
            }
            Some(ActiveList::Board(BoardViewEntity::Search(v))) => {
                v.update(cx, |v, cx| v.scroll_to_edge(top, cx))
            }
            None => {}
        }
    }

    /// `←` `→` at the left of the tab strip (greyed out without history).
    pub(crate) fn render_history_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.theme.palette();
        let button = |id: &'static str, glyph: &'static str, tip: &'static str, delta: isize| {
            let enabled = self.can_go_history(delta);
            let el = div()
                .id(id)
                .flex_none()
                .px(px(4.0))
                .line_height(px(14.0))
                .font_weight(FontWeight::BOLD)
                .text_size(px(14.0))
                .tooltip(tooltip(tip, p));
            if enabled {
                el.opacity(0.8)
                    .cursor_pointer()
                    .hover(|s| s.opacity(1.0).text_color(p.text_link.to_gpui()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.go_history(delta, cx);
                    }))
                    .child(glyph)
            } else {
                el.opacity(0.3).child(glyph)
            }
        };
        div()
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .mr(px(4.0))
            .child(button("history-back", "←", "Back (Alt+Left)", -1))
            .child(button("history-forward", "→", "Forward (Alt+Right)", 1))
    }

    /// The floating `▲` / `▼` at the bottom right of the page (XT's navigation arrows).
    pub(super) fn render_edge_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.theme.palette();
        let button = |id: &'static str, glyph: &'static str, tip: &'static str, top: bool| {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .w(px(26.0))
                .h(px(22.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(p.xt_header_border.to_gpui())
                .bg(p.xt_header_bg.to_gpui())
                .text_color(p.text_muted.to_gpui())
                .text_size(px(12.0))
                .opacity(0.75)
                .cursor_pointer()
                .hover(|s| s.opacity(1.0).text_color(p.text_link.to_gpui()))
                .tooltip(tooltip(tip, p))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.scroll_active_to_edge(top, cx);
                }))
                .child(glyph)
        };
        div()
            .absolute()
            .right(px(22.0))
            .bottom(px(14.0))
            .flex()
            .flex_col()
            .gap(px(3.0))
            .child(button("edge-top", "▲", "Go to top (Home)", true))
            .child(button("edge-bottom", "▼", "Go to bottom (End)", false))
    }
}
