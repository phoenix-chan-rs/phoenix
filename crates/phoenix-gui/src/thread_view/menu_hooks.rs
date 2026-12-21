//! Step 5.3 hooks of the thread view: the `▼` post menu context, the actions that change the
//! view's own hiding state (Hide / Show post, Hide / Show poster ID), Quick Filter MD5 and the
//! download icon. A child module so it can read the view's state without widening it.

use std::rc::Rc;

use storage::{HiddenPost, HiddenPosterId};

use super::{ThreadEvent, ThreadView};
use crate::comment_render::{SharedInteraction, selected_text};
use crate::post_menu::{
    MenuScope, MenuTarget, PostAction, PostMenuContext, PostMenuRequest, quick_md5_action,
};

/// The comment selection a left click is about to clear: `(post, text)`.
pub(crate) type SelectionStash = Rc<std::cell::RefCell<Option<(u64, String)>>>;

/// Called by the view's capture-phase mouse down before it clears the selection, so a click
/// on `▼` still sees the text selected in its post (Filter → Comment selection).
pub(crate) fn stash_selection(
    interaction: &SharedInteraction,
    layouts: &super::ThreadLayouts,
    stash: &SelectionStash,
) {
    let sel = interaction.borrow().active_selection();
    let text = sel.and_then(|sel| {
        let layout = layouts.borrow().get(&sel.key).cloned()?;
        let text = selected_text(&layout, &sel);
        (!text.trim().is_empty()).then_some((sel.key, text))
    });
    *stash.borrow_mut() = text;
}

impl ThreadView {
    /// What the post menu needs to know about post `no`.
    pub(crate) fn menu_context(&self, no: u64) -> Option<PostMenuContext> {
        let data = self.data.as_ref()?;
        let tp = data.get(no)?;
        let eff = self.hiding.hidden.get(&no);
        let is_hidden = eff.is_some() && !self.revealed.contains(&no);
        let pid = tp.post.id.as_deref().filter(|s| !s.is_empty());
        let selected = self.selected_text_for(no).or_else(|| {
            self.menu_selection
                .borrow()
                .as_ref()
                .filter(|(k, _)| *k == no)
                .map(|(_, t)| t.clone())
        });
        Some(PostMenuContext {
            scope: MenuScope::Thread,
            board: self.board.clone(),
            thread_no: self.thread_no,
            post: tp.post.clone(),
            is_op: no == self.thread_no,
            is_hidden,
            hidden_by_poster_id: pid.is_some_and(|p| self.poster_ids.contains_key(p)),
            is_stubbed: eff.is_some_and(|e| e.make_stub),
            is_watched: self
                .env
                .watched
                .contains(&(self.board.clone(), self.thread_no)),
            selected_text: selected,
            plain_comment: Some(tp.parsed.plain_text.clone()),
        })
    }

    /// The current (not yet cleared) selection when it lies in post `no`.
    fn selected_text_for(&self, no: u64) -> Option<String> {
        let sel = self.interaction.borrow().active_selection()?;
        if sel.key != no {
            return None;
        }
        self.selected_text()
    }

    /// `▼` on a post or stub: ask the shell to open the menu at the click.
    pub(crate) fn open_post_menu(
        &mut self,
        no: u64,
        anchor: (f32, f32),
        cx: &mut gpui::Context<Self>,
    ) {
        self.request_post_menu(no, anchor, None, cx);
    }

    /// Runs one post menu action directly (download icon, Shift+click Quick Filter MD5).
    pub(crate) fn run_post_action(
        &mut self,
        no: u64,
        action: PostAction,
        cx: &mut gpui::Context<Self>,
    ) {
        self.request_post_menu(no, (0.0, 0.0), Some(action), cx);
    }

    fn request_post_menu(
        &mut self,
        no: u64,
        anchor: (f32, f32),
        run: Option<PostAction>,
        cx: &mut gpui::Context<Self>,
    ) {
        let Some(ctx) = self.menu_context(no) else {
            return;
        };
        cx.emit(ThreadEvent::PostMenu(Box::new(PostMenuRequest {
            ctx,
            target: MenuTarget::Thread(cx.weak_entity()),
            anchor,
            run,
        })));
    }

    /// Shift+click on a thumbnail.
    pub(crate) fn quick_filter_md5(&mut self, no: u64, cx: &mut gpui::Context<Self>) {
        let md5 = self
            .data
            .as_ref()
            .and_then(|d| d.get(no))
            .and_then(|tp| tp.post.md5.clone())
            .filter(|m| !m.is_empty());
        match md5 {
            Some(md5) => self.run_post_action(no, quick_md5_action(&md5), cx),
            None => cx.emit(ThreadEvent::Toast(
                "This post has no file MD5".into(),
                false,
            )),
        }
    }

    /// The selected reply's Quick Filter MD5 (XT keybind); false without a selection.
    pub fn quick_filter_selected(&mut self, cx: &mut gpui::Context<Self>) -> bool {
        match self.selected {
            Some(no) => {
                self.quick_filter_md5(no, cx);
                true
            }
            None => false,
        }
    }

    /// Runs a menu action that changes this view's hiding; returns whether it was one.
    pub fn apply_menu_action(
        &mut self,
        no: u64,
        action: &PostAction,
        cx: &mut gpui::Context<Self>,
    ) -> bool {
        match action {
            PostAction::HidePost {
                make_stub,
                recursive,
            } => self.menu_hide_post(no, *make_stub, *recursive, cx),
            PostAction::ShowPost => self.menu_show_post(no, cx),
            PostAction::HidePosterId => self.menu_poster_id(no, true, cx),
            PostAction::ShowPosterId => self.menu_poster_id(no, false, cx),
            _ => return false,
        }
        true
    }

    /// `manualHidePost`.
    fn menu_hide_post(
        &mut self,
        no: u64,
        make_stub: bool,
        recursive: bool,
        cx: &mut gpui::Context<Self>,
    ) {
        if self.your.contains(&no) {
            cx.emit(ThreadEvent::Toast(
                "Your own posts are not hidden.".into(),
                false,
            ));
            return;
        }
        if no == self.thread_no || !self.data.as_ref().is_some_and(|d| d.has(no)) {
            return;
        }
        let entry = HiddenPost {
            board: self.board.clone(),
            thread_no: self.thread_no,
            post_no: no,
            make_stub,
            hide_recursively: recursive,
            reason: "Hidden manually".into(),
            created_at: storage::now_unix_secs(),
        };
        Rc::make_mut(&mut self.manual).insert(no, entry.clone());
        self.revealed.remove(&no);
        self.hiding_dirty = true;
        self.persist_hidden(Some(entry), no, cx);
        cx.notify();
    }

    /// `manualUnhidePost`: drops the manual entry and reveals the post (filters too).
    fn menu_show_post(&mut self, no: u64, cx: &mut gpui::Context<Self>) {
        let was_manual = Rc::make_mut(&mut self.manual).remove(&no).is_some();
        self.revealed.insert(no);
        self.hiding_dirty = true;
        self.rows_dirty = true;
        if was_manual {
            self.persist_hidden(None, no, cx);
        }
        cx.notify();
    }

    /// `manualHidePosterId` / `manualUnhidePosterId`.
    fn menu_poster_id(&mut self, no: u64, hide: bool, cx: &mut gpui::Context<Self>) {
        let Some(pid) = self
            .data
            .as_ref()
            .and_then(|d| d.get(no))
            .and_then(|tp| tp.post.id.clone())
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let entry = HiddenPosterId {
            board: self.board.clone(),
            thread_no: self.thread_no,
            poster_id: pid.clone(),
            make_stub: true,
            hide_recursively: true,
            created_at: storage::now_unix_secs(),
        };
        if hide {
            Rc::make_mut(&mut self.poster_ids).insert(pid.clone(), entry.clone());
            cx.emit(ThreadEvent::Toast(
                format!("Hidden posts by ID: {pid}"),
                false,
            ));
        } else {
            Rc::make_mut(&mut self.poster_ids).remove(&pid);
            cx.emit(ThreadEvent::Toast(
                format!("Restored posts by ID: {pid}"),
                false,
            ));
        }
        self.hiding_dirty = true;
        let (core, handle) = {
            let s = self.shared.borrow();
            (s.core.clone(), s.runtime.clone())
        };
        let (Some(core), Some(handle)) = (core, handle) else {
            cx.notify();
            return;
        };
        let board = self.board.clone();
        let thread_no = self.thread_no;
        let task = crate::runtime::spawn_on(&handle, async move {
            if hide {
                core.hide_poster_id(entry).await
            } else {
                core.unhide_poster_id(board, thread_no, pid).await
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            if let Err(e) = result {
                let what = if hide { "hide" } else { "unhide" };
                let _ = this.update(cx, |_, cx| {
                    cx.emit(ThreadEvent::Toast(
                        format!("Failed to {what} poster ID: {e}"),
                        true,
                    ))
                });
            }
        })
        .detach();
        cx.notify();
    }
}
