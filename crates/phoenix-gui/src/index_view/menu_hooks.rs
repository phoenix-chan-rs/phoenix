//! Step 5.3 hooks of the board index: the `▼` thread menu (`openThreadMenu` in
//! `src/index_view.ts`) through the shared post menu, and its thread hiding actions.

use std::sync::Arc;

use super::IndexView;
use crate::catalog_view::CatalogEvent;
use crate::post_menu::{MenuScope, MenuTarget, PostAction, PostMenuContext, PostMenuRequest};

impl IndexView {
    fn menu_context(&self, no: u64) -> Option<PostMenuContext> {
        let t = self.threads.iter().find(|t| t.op.no == no)?;
        let filters = Arc::clone(&self.shared.borrow().filters);
        let m = crate::index_model::op_matches(
            &filters,
            &self.board,
            std::slice::from_ref(t),
            self.env.env.settings.filter_stubs,
        )
        .pop()
        .flatten();
        let manual = self.hidden_threads.get(&no);
        let state =
            crate::index_model::thread_state(manual, m.as_ref(), self.revealed.contains(&no));
        Some(PostMenuContext {
            scope: MenuScope::Catalog,
            board: self.board.clone(),
            thread_no: no,
            post: t.op.clone(),
            is_op: true,
            is_hidden: state.hidden || manual.is_some(),
            hidden_by_poster_id: false,
            is_stubbed: state.stub,
            is_watched: self.env.env.watched.contains(&(self.board.clone(), no)),
            selected_text: None,
            plain_comment: None,
        })
    }

    /// `▼` next to an OP.
    pub(crate) fn open_thread_menu(
        &mut self,
        no: u64,
        anchor: (f32, f32),
        cx: &mut gpui::Context<Self>,
    ) {
        if let Some(ctx) = self.menu_context(no) {
            cx.emit(CatalogEvent::PostMenu(Box::new(PostMenuRequest {
                ctx,
                target: MenuTarget::Index(cx.weak_entity()),
                anchor,
                run: None,
            })));
        }
    }

    /// Thread hiding from the menu.
    pub fn apply_menu_action(
        &mut self,
        no: u64,
        action: &PostAction,
        cx: &mut gpui::Context<Self>,
    ) -> bool {
        match action {
            PostAction::HideThread { make_stub } => {
                let entry = storage::HiddenThread {
                    board: self.board.clone(),
                    thread_no: no,
                    make_stub: *make_stub,
                    reason: "Hidden manually".into(),
                    created_at: storage::now_unix_secs() as i64,
                };
                self.hidden_threads.insert(no, entry.clone());
                self.revealed.remove(&no);
                self.dirty = true;
                self.persist_hidden(Some(entry), no, cx);
                cx.notify();
            }
            PostAction::ShowThread => self.unhide_thread(no, cx),
            _ => return false,
        }
        true
    }
}
