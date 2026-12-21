//! Thread tabs in the shell (Step 4.1): one [`ThreadView`] per tab showing a thread, its
//! events (tab spinner/label/dead state, opening threads and URLs, watch, toasts) and the
//! thread keybinds. Kept apart from `shell.rs` so the board views (Step 3.4) and thread
//! views grow without touching the same code.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use app_core::tabs::Route;
use gpui::{AnyElement, AppContext, Context, Entity, IntoElement, Subscription};

use super::PhoenixShell;
use crate::thread_source::ArchivePolicy;
use crate::thread_view::{SharedFlags, ThreadEvent, ThreadView};

/// Thread views by tab, the shared flag images and jumps waiting for their view.
#[derive(Default)]
pub struct ThreadViews {
    views: HashMap<u64, (Entity<ThreadView>, Subscription)>,
    flags: SharedFlags,
    /// `(board, thread)` → post to scroll to once the thread's view exists.
    jumps: HashMap<(String, u64), u64>,
    /// `(board, thread)` → how its next new view loads (archive links, "Archive ▸ Post").
    archive_policies: HashMap<(String, u64), ArchivePolicy>,
}

impl ThreadViews {
    fn all(&self) -> Vec<Entity<ThreadView>> {
        self.views.values().map(|(v, _)| v.clone()).collect()
    }
}

impl PhoenixShell {
    /// The thread view of the active tab, if it shows one.
    pub fn active_thread(&self) -> Option<Entity<ThreadView>> {
        let tabs = self.tabs.as_ref()?;
        if !matches!(tabs.active_route(), Some(Route::Thread { .. })) {
            return None;
        }
        self.thread_views
            .views
            .get(&tabs.model.active_id())
            .map(|(v, _)| v.clone())
    }

    /// Tells every thread view whether its tab is the active one (players pause in hidden
    /// tabs; XT Image Prefetching follows the active thread tab).
    pub(super) fn threads_set_active(&mut self, active: Option<u64>, cx: &mut Context<Self>) {
        let views: Vec<(u64, Entity<ThreadView>)> = self
            .thread_views
            .views
            .iter()
            .map(|(id, (v, _))| (*id, v.clone()))
            .collect();
        for (id, v) in &views {
            if Some(*id) != active {
                v.update(cx, |v, cx| v.set_active(false, cx));
            }
        }
        for (id, v) in &views {
            if Some(*id) == active {
                v.update(cx, |v, cx| v.set_active(true, cx));
            }
        }
        if active.is_none()
            && let Some(p) = self.catalog_shared.borrow().prefetcher.as_ref()
        {
            p.set_tab_active(false);
        }
    }

    /// The engine finished loading: open thread tabs fetch.
    pub(super) fn threads_engine_ready(&mut self, cx: &mut Context<Self>) {
        for v in self.thread_views.all() {
            v.update(cx, |v, cx| v.engine_ready(cx));
        }
    }

    /// Filters were reloaded.
    pub(super) fn threads_filters_changed(&mut self, cx: &mut Context<Self>) {
        for v in self.thread_views.all() {
            v.update(cx, |v, cx| v.filters_changed(cx));
        }
    }

    /// The thread element for tab `tab_id` (created on first use, kept per tab).
    pub(super) fn thread_content(
        &mut self,
        tab_id: u64,
        board: &str,
        thread_no: u64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let env = self.catalog_env(board);
        let jump = self
            .thread_views
            .jumps
            .remove(&(board.to_owned(), thread_no));
        let existing = self
            .thread_views
            .views
            .get(&tab_id)
            .filter(|(v, _)| v.read(cx).is_for(board, thread_no))
            .map(|(v, _)| v.clone());
        let view = match existing {
            Some(v) => {
                v.update(cx, |view, cx| {
                    view.set_env(env, cx);
                    if let Some(no) = jump {
                        view.jump_to_post(no, cx);
                    }
                });
                v
            }
            None => {
                let shared = Rc::clone(&self.catalog_shared);
                let flags = Rc::clone(&self.thread_views.flags);
                let b = board.to_owned();
                let policy = self
                    .thread_views
                    .archive_policies
                    .remove(&(board.to_owned(), thread_no));
                let view = cx
                    .new(|cx| ThreadView::new(&b, thread_no, shared, flags, env, jump, policy, cx));
                let sub = cx.subscribe(&view, move |shell, _view, event: &ThreadEvent, cx| {
                    shell.on_thread_event(tab_id, event, cx)
                });
                if view.read(cx).is_loading()
                    && let Some(tabs) = self.tabs.as_mut()
                {
                    tabs.runtime_mut(tab_id).loading = true;
                }
                self.thread_views.views.insert(tab_id, (view.clone(), sub));
                view
            }
        };
        view.into_any_element()
    }

    /// Drops thread views of closed tabs and tabs that left the thread.
    /// Tab `tab_id`'s thread view (the one its current route shows once rendered).
    pub(super) fn thread_view_for(&self, tab_id: u64) -> Option<Entity<ThreadView>> {
        self.thread_views.views.get(&tab_id).map(|(v, _)| v.clone())
    }

    pub(super) fn prune_thread_views(&mut self) {
        let Some(tabs) = self.tabs.as_ref() else {
            return;
        };
        let keep: HashSet<u64> = tabs
            .model
            .tabs()
            .iter()
            .filter(|t| matches!(t.current_route(), Route::Thread { .. }))
            .map(|t| t.id)
            .collect();
        self.thread_views.views.retain(|id, _| keep.contains(id));
    }

    pub(super) fn on_thread_event(
        &mut self,
        tab_id: u64,
        event: &ThreadEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            ThreadEvent::Loading(on) => {
                if let Some(tabs) = self.tabs.as_mut() {
                    tabs.runtime_mut(tab_id).loading = *on;
                }
                cx.notify();
            }
            ThreadEvent::Meta { subject, dead } => {
                if let Some(tabs) = self.tabs.as_mut() {
                    let rt = tabs.runtime_mut(tab_id);
                    if subject.is_some() {
                        rt.subject = subject.clone();
                    }
                    rt.dead = *dead;
                }
                self.sync_watcher_panel(cx);
                cx.notify();
            }
            ThreadEvent::Open {
                route,
                new_tab,
                hint,
                jump,
            } => {
                if let (Route::Thread { board, thread_no }, Some(no)) = (route, jump) {
                    self.thread_views
                        .jumps
                        .insert((board.clone(), *thread_no), *no);
                }
                let route = route.clone();
                let hint = hint.clone();
                match new_tab {
                    None => self.with_tabs(cx, |t| {
                        if t.navigate(route) && hint.is_some() {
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
            ThreadEvent::OpenUrl(url) => {
                if let Err(e) = open::that_detached(url) {
                    self.toast(format!("Could not open {url}: {e}"), true, cx);
                }
            }
            ThreadEvent::Toast(text, error) => self.toast(text.clone(), *error, cx),
            ThreadEvent::ToggleWatch(post) => self.toggle_watch(tab_id, post, cx),
            ThreadEvent::ToggleThreading => self.toggle_quote_threading(cx),
            ThreadEvent::PostMenu(req) => self.on_post_menu_request(req, cx),
            ThreadEvent::Unread { count, quoting_you } => {
                let thread_key = self.tabs.as_mut().and_then(|tabs| {
                    let rt = tabs.runtime_mut(tab_id);
                    rt.unread = *count;
                    rt.quoting_you = *quoting_you;
                    rt.tracked = true;
                    match tabs.model.get(tab_id)?.current_route() {
                        Route::Thread { board, thread_no } => Some((board.clone(), *thread_no)),
                        _ => None,
                    }
                });
                if let Some((board, thread_no)) = thread_key {
                    self.on_open_thread_you_change(&board, thread_no, *quoting_you);
                }
                self.sync_watcher_panel(cx);
                cx.notify();
            }
            ThreadEvent::Header => {
                cx.notify();
                self.sync_gallery_from_thread(cx);
            }
            ThreadEvent::ArchiveHint {
                board,
                thread_no,
                policy,
            } => {
                self.thread_views
                    .archive_policies
                    .insert((board.clone(), *thread_no), *policy);
            }
            ThreadEvent::QuoteInQr {
                board,
                thread_no,
                post_no,
                selection,
            } => self.request_qr(
                super::QrRequest::Quote {
                    board: board.clone(),
                    thread_no: *thread_no,
                    post_no: *post_no,
                    selection: selection.clone(),
                },
                cx,
            ),
            ThreadEvent::OpenGallery(post_no) => {
                self.open_gallery(*post_no, cx);
            }
            ThreadEvent::MediaUpdated => {
                self.sync_gallery_from_thread(cx);
            }
        }
    }

    /// XT keybinds that act on the thread view; returns whether `id` was handled.
    pub(super) fn run_thread_xt(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let Some(v) = self.active_thread() else {
            return false;
        };
        match id {
            "Next reply" => v.update(cx, |v, cx| v.move_selection(1, cx)),
            "Previous reply" => v.update(cx, |v, cx| v.move_selection(-1, cx)),
            "Deselect reply" => v.update(cx, |v, cx| v.deselect(cx)),
            "phoenix:Page down" => v.update(cx, |v, cx| v.page(1.0, cx)),
            "phoenix:Page up" => v.update(cx, |v, cx| v.page(-1.0, cx)),
            "Toggle threading" => self.toggle_quote_threading(cx),
            "Expand images" => v.update(cx, |v, cx| v.toggle_expand_all(cx)),
            "Expand image" => {
                if !v.update(cx, |v, cx| v.toggle_expand_selected(cx)) {
                    self.toast(
                        "Select a reply with a file first (Next reply / Previous reply)",
                        false,
                        cx,
                    );
                }
            }
            "Next Post Quoting You" | "Previous Post Quoting You" => {
                let forward = id == "Next Post Quoting You";
                if !v.update(cx, |v, cx| v.move_to_quoting_you(forward, cx)) {
                    self.toast("No posts quoting you in this thread", false, cx);
                }
            }
            "Mark thread read" => {
                v.update(cx, |v, cx| v.mark_read(cx));
            }
            "phoenix:Scroll to new posts" => {
                if !v.update(cx, |v, cx| v.scroll_to_new_posts(cx)) {
                    self.toast("No new posts", false, cx);
                }
            }
            "Hide" => {
                let hidden = v.update(cx, |v, cx| match v.selected_post() {
                    Some(no) => v.hide_post(no, cx),
                    None => false,
                });
                if !hidden {
                    self.toast(
                        "Select a reply first (Next reply / Previous reply); the OP and your posts can't be hidden",
                        false,
                        cx,
                    );
                }
            }
            "Quick Filter MD5" => {
                if !v.update(cx, |v, cx| v.quick_filter_selected(cx)) {
                    self.toast(
                        "Select a reply first (Next reply / Previous reply)",
                        false,
                        cx,
                    );
                }
            }
            "fappeTyme" => self.toggle_fappe_tyme(cx),
            "werkTyme" => self.toggle_werk_tyme(cx),
            _ => return false,
        }
        true
    }

    /// The next new view of `/board/thread` loads per `policy` ("Archive ▸ Post": the
    /// archive's copy first).
    pub(super) fn set_archive_policy(
        &mut self,
        board: &str,
        thread_no: u64,
        policy: ArchivePolicy,
    ) {
        self.thread_views
            .archive_policies
            .insert((board.to_owned(), thread_no), policy);
    }

    /// XT "Thread Quotes" on/off (saved; every thread view re-arranges its rows).
    fn toggle_quote_threading(&mut self, cx: &mut Context<Self>) {
        let on = !self.settings.quote_threading;
        self.persist("quote threading", move |s| s.quote_threading = on, cx);
        self.toast(
            if on {
                "Quote threading on"
            } else {
                "Quote threading off"
            },
            false,
            cx,
        );
        cx.notify();
    }

    /// XT `fappeTyme` (`f`): show only posts with files.
    fn toggle_fappe_tyme(&mut self, cx: &mut Context<Self>) {
        let on = !self.settings.fappe_tyme;
        self.persist("fappe tyme", move |s| s.fappe_tyme = on, cx);
        self.toast(
            if on {
                "Fappe Tyme on (only posts with files)"
            } else {
                "Fappe Tyme off"
            },
            false,
            cx,
        );
        cx.notify();
    }

    /// XT `werkTyme` (`Shift+w`): hide all post images.
    fn toggle_werk_tyme(&mut self, cx: &mut Context<Self>) {
        let on = !self.settings.werk_tyme;
        self.persist("werk tyme", move |s| s.werk_tyme = on, cx);
        self.toast(
            if on {
                "Werk Tyme on (images hidden)"
            } else {
                "Werk Tyme off"
            },
            false,
            cx,
        );
        cx.notify();
    }

    /// `Ctrl+C` outside text inputs: copies the selected comment text of the thread view.
    pub(super) fn thread_copy(&mut self, cx: &mut Context<Self>) -> bool {
        match self.active_thread() {
            Some(v) => v.update(cx, |v, cx| v.copy_selection(cx)),
            None => false,
        }
    }
}
