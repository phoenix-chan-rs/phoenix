//! Step 5.3 hooks of the catalog: the `▼` thread menu context (`openPostMenu` in
//! `src/catalog.ts`), its thread hiding actions and Shift+click Quick Filter MD5.

use std::rc::Rc;

use storage::HiddenThread;

use super::{CatalogEvent, CatalogView};
use crate::post_menu::{
    MenuScope, MenuTarget, PostAction, PostMenuContext, PostMenuRequest, quick_md5_action,
};

impl CatalogView {
    fn menu_context(&self, no: u64) -> Option<PostMenuContext> {
        let catalog = self.catalog.as_ref()?;
        let ix = catalog.threads.iter().position(|t| t.no() == no)?;
        let t = &catalog.threads[ix];
        let manual = self.hidden.get(&no);
        let m = self.matches.get(ix).and_then(Option::as_ref);
        let filtered = m.is_some_and(|m| m.hidden);
        Some(PostMenuContext {
            scope: MenuScope::Catalog,
            board: self.board.clone(),
            thread_no: no,
            post: t.post.clone(),
            is_op: true,
            is_hidden: (manual.is_some() || filtered) && !self.revealed.contains(&no),
            hidden_by_poster_id: false,
            is_stubbed: match manual {
                Some(h) => h.make_stub,
                None => m.is_some_and(|m| m.stub),
            },
            is_watched: self.env.watched.contains(&(self.board.clone(), no)),
            selected_text: None,
            plain_comment: Some(t.snippet.clone()),
        })
    }

    /// `▼` on a card or stub.
    pub(crate) fn open_thread_menu(
        &mut self,
        no: u64,
        anchor: (f32, f32),
        cx: &mut gpui::Context<Self>,
    ) {
        self.request_menu(no, anchor, None, cx);
    }

    fn request_menu(
        &mut self,
        no: u64,
        anchor: (f32, f32),
        run: Option<PostAction>,
        cx: &mut gpui::Context<Self>,
    ) {
        if let Some(ctx) = self.menu_context(no) {
            cx.emit(CatalogEvent::PostMenu(Box::new(PostMenuRequest {
                ctx,
                target: MenuTarget::Catalog(cx.weak_entity()),
                anchor,
                run,
            })));
        }
    }

    /// Shift+click on a card thumbnail.
    pub(crate) fn quick_filter_md5(&mut self, no: u64, cx: &mut gpui::Context<Self>) {
        let md5 = self
            .catalog
            .as_ref()
            .and_then(|c| c.threads.iter().find(|t| t.no() == no))
            .and_then(|t| t.post.md5.clone())
            .filter(|m| !m.is_empty());
        match md5 {
            Some(md5) => self.request_menu(no, (0.0, 0.0), Some(quick_md5_action(&md5)), cx),
            None => cx.emit(CatalogEvent::Toast(
                "This thread has no file MD5".into(),
                false,
            )),
        }
    }

    /// Thread hiding from the menu (`manualHideThread` / `manualUnhideThread`).
    pub fn apply_menu_action(
        &mut self,
        no: u64,
        action: &PostAction,
        cx: &mut gpui::Context<Self>,
    ) -> bool {
        match action {
            PostAction::HideThread { make_stub } => {
                let entry = HiddenThread {
                    board: self.board.clone(),
                    thread_no: no,
                    make_stub: *make_stub,
                    reason: "Hidden manually".into(),
                    created_at: storage::now_unix_secs() as i64,
                };
                Rc::make_mut(&mut self.hidden).insert(no, entry.clone());
                self.revealed.remove(&no);
                self.layout_dirty = true;
                self.persist_hidden(Some(entry), no, cx);
            }
            PostAction::ShowThread => {
                let was_manual = Rc::make_mut(&mut self.hidden).remove(&no).is_some();
                self.revealed.insert(no);
                self.layout_dirty = true;
                if was_manual {
                    self.persist_hidden(None, no, cx);
                }
            }
            _ => return false,
        }
        cx.notify();
        true
    }
}
