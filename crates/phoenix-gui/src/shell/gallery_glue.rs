//! Fullscreen gallery lightbox integration in [`PhoenixShell`] (Step 5.1).
//!
//! Kept apart from `shell.rs` so parallel steps don't edit the same code.

use std::rc::Rc;

use gpui::{AnyElement, AppContext, Context, Entity, IntoElement, Keystroke, Subscription, Window};

use super::PhoenixShell;
use crate::gallery::{GalleryEvent, GalleryView};
use crate::gallery_model::{GalleryCmd, GalleryModel, extra_key, xt_gallery_command};
use crate::shortcuts::{Command, KeyContext, Mods};

#[derive(Default)]
pub struct GalleryHost {
    view: Option<(Entity<GalleryView>, Subscription)>,
}

impl PhoenixShell {
    pub(super) fn gallery_is_open(&self, _cx: &gpui::App) -> bool {
        self.gallery.view.is_some()
    }

    /// Opens the fullscreen gallery for the active thread, starting at `start_post` (or the
    /// first file when `None`).
    pub(crate) fn open_gallery(&mut self, start_post: Option<u64>, cx: &mut Context<Self>) {
        if self.gallery.view.is_some() {
            self.close_gallery(cx);
            return;
        }
        let Some(thread) = self.active_thread() else {
            return;
        };
        let (board, items, handoff) = thread.update(cx, |t, _| {
            let items = t.gallery_items();
            let handoff = t.pause_media_for_gallery();
            (t.board.clone(), items, handoff)
        });
        let Some(model) = GalleryModel::open(items, start_post, self.settings.gallery_pdf) else {
            self.toast("No files to show in gallery", false, cx);
            return;
        };
        let shared = Rc::clone(&self.catalog_shared);
        let settings = self.settings.clone();
        let palette = self.theme.palette();
        let worksafe = self.board_worksafe(&board);
        let view = cx.new(|cx| {
            GalleryView::new(
                board, model, shared, settings, palette, worksafe, handoff, cx,
            )
        });
        let sub = cx.subscribe(&view, |shell, _, e: &GalleryEvent, cx| {
            shell.on_gallery_event(e, cx);
        });
        self.gallery.view = Some((view, sub));
        cx.notify();
    }

    pub(super) fn close_gallery(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((view, _sub)) = self.gallery.view.take() else {
            return false;
        };
        view.update(cx, |v, cx| v.release(cx));
        cx.notify();
        true
    }

    /// Updates an open gallery when the active thread receives new posts or settings change.
    pub(super) fn sync_gallery_from_thread(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.gallery.view.as_ref().map(|(v, _)| v.clone()) else {
            return;
        };
        let Some(thread) = self.active_thread() else {
            self.close_gallery(cx);
            return;
        };
        let (board, items) = {
            let t = thread.read(cx);
            (t.board.clone(), t.gallery_items())
        };
        let settings = self.settings.clone();
        let palette = self.theme.palette();
        let worksafe = self.board_worksafe(&board);
        let keep = view.update(cx, |g, cx| {
            g.update_env(settings, palette, worksafe, cx);
            g.sync_items(items, cx)
        });
        if !keep {
            self.close_gallery(cx);
        }
    }

    /// Handles XT keybind actions when the gallery is open; returns whether `id` was handled.
    pub(super) fn run_gallery_xt(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        if id == "Open Gallery" {
            if self.gallery_is_open(cx) {
                self.close_gallery(cx);
            } else {
                let selected = self
                    .active_thread()
                    .and_then(|v| v.read(cx).selected_post());
                self.open_gallery(selected, cx);
            }
            return true;
        }
        let Some(cmd) = xt_gallery_command(id) else {
            return false;
        };
        let Some(view) = self.gallery.view.as_ref().map(|(v, _)| v.clone()) else {
            return false;
        };
        if cmd == GalleryCmd::Close {
            self.close_gallery(cx);
            return true;
        }
        view.update(cx, |g, cx| g.run_command_no_window(cmd, cx));
        true
    }

    /// Intercepts keyboard input while the gallery is open.
    pub(super) fn gallery_key(
        &mut self,
        ks: &Keystroke,
        mods: Mods,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(view) = self.gallery.view.as_ref().map(|(v, _)| v.clone()) else {
            return false;
        };
        let route = self.active_route();
        let ctx = KeyContext {
            modal_open: false,
            typing: false,
            gallery_open: true,
            qr_open: self.qr_is_open(cx),
            view: super::view_context(route.as_ref()),
        };
        let cmd = match self.dispatcher.dispatch(&ks.key, mods, ctx) {
            Some(Command::Xt(id)) => xt_gallery_command(id),
            _ => extra_key(&ks.key, mods),
        };
        let Some(cmd) = cmd else {
            return false;
        };
        if cmd == GalleryCmd::Close {
            self.close_gallery(cx);
            return true;
        }
        view.update(cx, |g, cx| g.run_command(cmd, window, cx));
        true
    }

    pub(super) fn render_gallery(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.gallery
            .view
            .as_ref()
            .map(|(v, _)| v.clone().into_any_element())
    }

    fn board_worksafe(&self, board: &str) -> Option<bool> {
        self.boards
            .iter()
            .find(|b| b.board == board)
            .map(|b| b.ws_board == 1)
    }

    fn on_gallery_event(&mut self, event: &GalleryEvent, cx: &mut Context<Self>) {
        match event {
            GalleryEvent::Close => {
                self.close_gallery(cx);
            }
            GalleryEvent::JumpToPost(no) => {
                let no = *no;
                self.close_gallery(cx);
                if let Some(t) = self.active_thread() {
                    t.update(cx, |v, cx| v.jump_to_post(no, cx));
                }
            }
            GalleryEvent::ScrollToPost(no) => {
                let no = *no;
                if let Some(t) = self.active_thread() {
                    t.update(cx, |v, cx| v.jump_to_post(no, cx));
                }
            }
            GalleryEvent::OpenUrl(url) => {
                if let Err(e) = open::that_detached(url) {
                    self.toast(format!("Could not open {url}: {e}"), true, cx);
                }
            }
            GalleryEvent::Toast(text, err) => self.toast(text.clone(), *err, cx),
            GalleryEvent::SetFit(fit) => {
                let fit = *fit;
                self.persist(
                    "gallery fit",
                    move |s| {
                        s.gallery_fit_width = fit.width;
                        s.gallery_fit_height = fit.height;
                        s.gallery_stretch_to_fit = fit.stretch;
                    },
                    cx,
                );
            }
            GalleryEvent::SetHideThumbnails(hide) => {
                let hide = *hide;
                self.persist(
                    "gallery thumbnails",
                    move |s| {
                        s.gallery_hide_thumbnails = hide;
                    },
                    cx,
                );
            }
        }
    }
}
