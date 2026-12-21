//! Shell glue for the Step 3.4 board views: one view entity per tab showing a board index
//! (`Route::Index`), 4chan's archive list (`Route::Archive`) or an archive search
//! (`Route::ArchiveSearch`). The views reuse the catalog's shared state (engine, thumbnails,
//! filters) and emit [`CatalogEvent`]s, which the shell already handles (spinner, open in this /
//! a new tab, toasts, watch, focus release).

use std::collections::HashMap;
use std::rc::Rc;

use app_core::tabs::Route;
use gpui::{
    AnyElement, AppContext, Context, Entity, IntoElement, ParentElement, Styled, Subscription,
    Window, div,
};

use crate::archive_search_view::ArchiveSearchView;
use crate::archive_view::{ArchiveListView, Excerpts};
use crate::catalog_view::CatalogEvent;
use crate::index_view::{IndexEnv, IndexView};
use crate::shell::PhoenixShell;

/// The view entity of one tab.
#[derive(Clone)]
pub enum BoardViewEntity {
    Index(Entity<IndexView>),
    Archive(Entity<ArchiveListView>),
    Search(Entity<ArchiveSearchView>),
}

/// Kind of route a board view shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BoardViewKind {
    Index,
    Archive,
    Search,
}

impl BoardViewKind {
    pub fn of(route: &Route) -> Option<Self> {
        match route {
            Route::Index { .. } => Some(Self::Index),
            Route::Archive { .. } => Some(Self::Archive),
            Route::ArchiveSearch { .. } => Some(Self::Search),
            _ => None,
        }
    }
}

impl BoardViewEntity {
    fn kind(&self) -> BoardViewKind {
        match self {
            Self::Index(_) => BoardViewKind::Index,
            Self::Archive(_) => BoardViewKind::Archive,
            Self::Search(_) => BoardViewKind::Search,
        }
    }
}

/// Per-tab board views plus data shared between them.
#[derive(Default)]
pub struct BoardViews {
    views: HashMap<u64, (BoardViewEntity, Subscription)>,
    /// Archive subjects loaded this session.
    pub excerpts: Excerpts,
}

impl PhoenixShell {
    fn active_board_tab(&self) -> Option<(u64, Route)> {
        let tab = self.tabs.as_ref()?.model.active()?;
        let route = tab.current_route();
        BoardViewKind::of(route).map(|_| (tab.id, route.clone()))
    }

    /// The active tab's board view entity, if it shows one.
    pub fn active_board_view(&self) -> Option<BoardViewEntity> {
        let (id, route) = self.active_board_tab()?;
        let (v, _) = self.board_views.views.get(&id)?;
        (Some(v.kind()) == BoardViewKind::of(&route)).then(|| v.clone())
    }

    /// The element of the active tab's index / archive / search view (created on first use).
    pub(crate) fn board_view_content(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (tab_id, route) = self.active_board_tab()?;
        let board = crate::boardnav::route_board(&route).to_owned();
        let env = self.catalog_env(&board);
        let pages = self
            .boards
            .iter()
            .find(|b| b.board == board)
            .map(|b| b.pages);
        let kind = BoardViewKind::of(&route)?;
        let existing = self
            .board_views
            .views
            .get(&tab_id)
            .map(|(v, _)| v.clone())
            .filter(|v| v.kind() == kind);
        let entity = match existing {
            Some(entity) => {
                match (&entity, &route) {
                    (BoardViewEntity::Index(v), Route::Index { board, page }) => {
                        v.update(cx, |v, cx| {
                            if v.board != *board || v.page != *page {
                                v.open(board, *page, false, cx);
                            }
                            v.set_env(IndexEnv { env, pages }, cx);
                        })
                    }
                    (BoardViewEntity::Archive(v), Route::Archive { board }) => {
                        v.update(cx, |v, cx| {
                            if v.board != *board {
                                v.open(board, cx);
                            }
                            v.set_env(env, cx);
                        })
                    }
                    (BoardViewEntity::Search(v), r @ Route::ArchiveSearch { .. }) => {
                        v.update(cx, |v, cx| {
                            v.open_route(r, false, cx);
                            v.set_env(env, cx);
                        })
                    }
                    _ => {}
                }
                entity
            }
            None => {
                let shared = Rc::clone(&self.catalog_shared);
                let (entity, sub, loading) = match &route {
                    Route::Index { board, page } => {
                        let v = cx.new(|cx| {
                            IndexView::new(board, *page, shared, IndexEnv { env, pages }, cx)
                        });
                        let sub = self.subscribe_board_view(&v, tab_id, cx);
                        let loading = v.read(cx).is_loading();
                        (BoardViewEntity::Index(v), sub, loading)
                    }
                    Route::Archive { board } => {
                        let excerpts = Rc::clone(&self.board_views.excerpts);
                        let v = cx.new(|cx| ArchiveListView::new(board, shared, env, excerpts, cx));
                        let sub = self.subscribe_board_view(&v, tab_id, cx);
                        let loading = v.read(cx).is_loading();
                        (BoardViewEntity::Archive(v), sub, loading)
                    }
                    r => {
                        let v = cx.new(|cx| ArchiveSearchView::new(r, shared, env, cx));
                        let sub = self.subscribe_board_view(&v, tab_id, cx);
                        let loading = v.read(cx).is_loading();
                        (BoardViewEntity::Search(v), sub, loading)
                    }
                };
                if loading && let Some(tabs) = self.tabs.as_mut() {
                    tabs.runtime_mut(tab_id).loading = true;
                }
                self.board_views.views.insert(tab_id, (entity.clone(), sub));
                entity
            }
        };
        let el = match entity {
            BoardViewEntity::Index(v) => v.into_any_element(),
            BoardViewEntity::Archive(v) => v.into_any_element(),
            BoardViewEntity::Search(v) => v.into_any_element(),
        };
        Some(div().flex_1().min_h_0().child(el).into_any_element())
    }

    fn subscribe_board_view<V: gpui::EventEmitter<CatalogEvent>>(
        &mut self,
        view: &Entity<V>,
        tab_id: u64,
        cx: &mut Context<Self>,
    ) -> Subscription {
        cx.subscribe(view, move |shell, _view, event: &CatalogEvent, cx| {
            shell.on_catalog_event(tab_id, event, cx)
        })
    }

    /// Header Refresh / XT Update on an index, archive or search tab.
    pub(crate) fn refresh_board_view(&mut self, cx: &mut Context<Self>) -> bool {
        match self.active_board_view() {
            Some(BoardViewEntity::Index(v)) => v.update(cx, |v, cx| v.refresh(cx)),
            Some(BoardViewEntity::Archive(v)) => v.update(cx, |v, cx| v.refresh(cx)),
            Some(BoardViewEntity::Search(v)) => v.update(cx, |v, cx| v.refresh(cx)),
            None => return false,
        }
        true
    }

    /// `PageUp` / `PageDown` on a board view.
    pub(crate) fn page_board_view(&mut self, dir: f32, cx: &mut Context<Self>) -> bool {
        match self.active_board_view() {
            Some(BoardViewEntity::Index(v)) => v.update(cx, |v, cx| v.page_scroll(dir, cx)),
            Some(BoardViewEntity::Archive(v)) => v.update(cx, |v, cx| v.page_scroll(dir, cx)),
            Some(BoardViewEntity::Search(v)) => v.update(cx, |v, cx| v.page_scroll(dir, cx)),
            None => return false,
        }
        true
    }

    /// XT "Search form" on an archive / search tab: focus the archive search value field.
    pub(crate) fn focus_board_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match self.active_board_view() {
            Some(BoardViewEntity::Search(v)) => {
                v.update(cx, |v, cx| v.focus_search(window, cx));
                true
            }
            Some(BoardViewEntity::Archive(v)) => {
                let form = v.read(cx).form.clone();
                crate::archive_search_view::SearchForm::focus_value(&form, window, cx);
                true
            }
            _ => false,
        }
    }

    /// Drops views of closed tabs and tabs that left these routes.
    pub(crate) fn prune_board_views(&mut self) {
        let Some(tabs) = self.tabs.as_ref() else {
            return;
        };
        let keep: HashMap<u64, BoardViewKind> = tabs
            .model
            .tabs()
            .iter()
            .filter_map(|t| BoardViewKind::of(t.current_route()).map(|k| (t.id, k)))
            .collect();
        self.board_views
            .views
            .retain(|id, (v, _)| keep.get(id) == Some(&v.kind()));
    }

    /// The engine is loaded: views created before it start fetching.
    pub(crate) fn board_views_engine_ready(&mut self, cx: &mut Context<Self>) {
        let views: Vec<BoardViewEntity> = self
            .board_views
            .views
            .values()
            .map(|(v, _)| v.clone())
            .collect();
        for v in views {
            match v {
                BoardViewEntity::Index(v) => v.update(cx, |v, cx| v.engine_ready(cx)),
                BoardViewEntity::Archive(v) => v.update(cx, |v, cx| v.engine_ready(cx)),
                BoardViewEntity::Search(v) => v.update(cx, |v, cx| v.engine_ready(cx)),
            }
        }
    }

    /// Filters were reloaded.
    pub(crate) fn board_views_filters_changed(&mut self, cx: &mut Context<Self>) {
        let views: Vec<BoardViewEntity> = self
            .board_views
            .views
            .values()
            .map(|(v, _)| v.clone())
            .collect();
        for v in views {
            if let BoardViewEntity::Index(v) = v {
                v.update(cx, |v, cx| v.filters_changed(cx));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_kinds() {
        assert_eq!(
            BoardViewKind::of(&Route::Index {
                board: "g".into(),
                page: 2
            }),
            Some(BoardViewKind::Index)
        );
        assert_eq!(
            BoardViewKind::of(&Route::Archive { board: "g".into() }),
            Some(BoardViewKind::Archive)
        );
        assert_eq!(
            BoardViewKind::of(&Route::ArchiveSearch {
                board: "g".into(),
                field: "text".into(),
                value: "x".into(),
                page: 1
            }),
            Some(BoardViewKind::Search)
        );
        assert_eq!(
            BoardViewKind::of(&Route::Catalog { board: "g".into() }),
            None
        );
        assert_eq!(
            BoardViewKind::of(&Route::Thread {
                board: "g".into(),
                thread_no: 1
            }),
            None
        );
    }
}
