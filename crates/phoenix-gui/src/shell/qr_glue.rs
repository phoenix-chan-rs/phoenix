//! The Quick Reply in the shell (Step 5.4): one [`QuickReply`] entity (the draft survives
//! closing), opened by XT keybinds and post-number clicks, persistent-QR handling, the
//! settings it writes, and what happens after a post (toast, `(You)` already recorded by the
//! pipeline, auto-watch, thread refresh or opening the new thread). Kept apart from
//! `shell.rs` so parallel steps don't edit the same code.

use app_core::tabs::{Route, route_to_hash};
use chan_api::PostSuccess;
use gpui::{AnyElement, AppContext, Context, Entity, IntoElement, Subscription, Window};
use storage::{AppSettings, WatchedThread};

use super::PhoenixShell;
use crate::quick_reply::{QrEvent, QrSetting, QuickReply};

/// Something to do with the QR on the next render (needs the window for focus).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QrRequest {
    Open {
        board: String,
        thread_no: Option<u64>,
    },
    Quote {
        board: String,
        thread_no: u64,
        post_no: u64,
        selection: Option<String>,
    },
    EditImage {
        board: String,
        thread_no: Option<u64>,
        filename: String,
        bytes: Vec<u8>,
    },
}

#[derive(Default)]
pub struct QrHost {
    view: Option<(Entity<QuickReply>, Subscription)>,
    request: Option<QrRequest>,
    /// Route hash the QR context / persistent QR last followed.
    route_seen: Option<String>,
}

fn route_target(route: &Route) -> Option<(String, Option<u64>)> {
    match route {
        Route::Thread { board, thread_no } => Some((board.clone(), Some(*thread_no))),
        Route::Catalog { board } | Route::Index { board, .. } => Some((board.clone(), None)),
        _ => None,
    }
}

impl PhoenixShell {
    pub(super) fn qr_view(&mut self, cx: &mut Context<Self>) -> Entity<QuickReply> {
        if let Some((v, _)) = self.qr.view.as_ref() {
            return v.clone();
        }
        let palette = self.theme.palette();
        let settings = self.settings.clone();
        let boards = self.boards.clone();
        let core = self.core.clone();
        let view = cx.new(|cx| QuickReply::new(palette, settings, boards, core, cx));
        let sub = cx.subscribe(&view, |shell, _, e: &QrEvent, cx| shell.on_qr_event(e, cx));
        self.qr.view = Some((view.clone(), sub));
        view
    }

    pub(super) fn qr_is_open(&self, cx: &gpui::App) -> bool {
        self.qr.view.as_ref().is_some_and(|(v, _)| v.read(cx).open)
    }

    /// Esc: closes the QR when open.
    pub(super) fn close_qr(&mut self, cx: &mut Context<Self>) -> bool {
        match self.qr.view.as_ref().map(|(v, _)| v.clone()) {
            Some(v) if v.read(cx).open => {
                v.update(cx, |q, cx| q.close(cx));
                true
            }
            _ => false,
        }
    }

    /// Opens the QR on the active board / thread (on the next render).
    pub fn request_qr(&mut self, request: QrRequest, cx: &mut Context<Self>) {
        self.qr.request = Some(request);
        cx.notify();
    }

    fn active_target(&self) -> (String, Option<u64>) {
        self.active_route()
            .as_ref()
            .and_then(route_target)
            .unwrap_or_else(|| (self.current_board(), None))
    }

    /// XT Quick Reply keybinds; returns whether `id` was handled.
    pub(crate) fn run_qr_xt(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        match id {
            "Open empty QR" => {
                let (board, thread_no) = self.active_target();
                self.request_qr(QrRequest::Open { board, thread_no }, cx);
            }
            "Open QR" => {
                let (board, thread_no) = self.active_target();
                let selected = self
                    .active_thread()
                    .and_then(|v| v.read(cx).selected_post());
                match (thread_no, selected) {
                    (Some(t), Some(no)) => self.request_qr(
                        QrRequest::Quote {
                            board,
                            thread_no: t,
                            post_no: no,
                            selection: None,
                        },
                        cx,
                    ),
                    _ => self.request_qr(QrRequest::Open { board, thread_no }, cx),
                }
            }
            "Submit QR" | "Spoiler tags" | "Code tags" | "Eqn tags" | "Math tags" | "SJIS tags"
            | "Toggle sage" => {
                let Some(v) = self.qr.view.as_ref().map(|(v, _)| v.clone()) else {
                    return false;
                };
                if !v.read(cx).open {
                    return false;
                }
                v.update(cx, |q, cx| match id {
                    "Submit QR" => q.submit(false, cx),
                    "Toggle sage" => q.toggle_sage(cx),
                    tags => {
                        let tag = match tags {
                            "Spoiler tags" => "spoiler",
                            "Code tags" => "code",
                            "Eqn tags" => "eqn",
                            "Math tags" => "math",
                            _ => "sjis",
                        };
                        q.insert_tags(tag, cx);
                    }
                });
            }
            _ => return false,
        }
        true
    }

    fn on_qr_event(&mut self, event: &QrEvent, cx: &mut Context<Self>) {
        match event {
            QrEvent::Close => {
                self.pending_focus = Some(super::PendingFocus::Root);
                cx.notify();
            }
            QrEvent::Toast(t, e) => self.toast(t.clone(), *e, cx),
            QrEvent::OpenUrl(url) => {
                if let Err(e) = open::that_detached(url) {
                    self.toast(format!("Could not open {url}: {e}"), true, cx);
                }
            }
            QrEvent::Persist(setting) => match setting.clone() {
                QrSetting::Name(n) => self.persist("QR name", move |s| s.qr_name = n.clone(), cx),
                QrSetting::CaptchaTicket(t) => {
                    self.persist("captcha ticket", move |s| s.captcha_ticket = t.clone(), cx)
                }
                QrSetting::Size(v) => self.persist("QR size", move |s| s.qr_size = v.clone(), cx),
                QrSetting::CustomCooldownEnabled(on) => self.persist(
                    "custom cooldown",
                    move |s| s.qr_custom_cooldown_enabled = on,
                    cx,
                ),
            },
            QrEvent::Posted {
                result,
                subject,
                comment,
            } => self.after_post(result, subject, comment, cx),
        }
    }

    /// `handlePostSuccess` in `src/main.ts`.
    fn after_post(
        &mut self,
        result: &PostSuccess,
        subject: &str,
        comment: &str,
        cx: &mut Context<Self>,
    ) {
        let route = Route::Thread {
            board: result.board.clone(),
            thread_no: result.thread_no,
        };
        let viewing_same = self.active_route().as_ref() == Some(&route);
        if !result.is_reply || !viewing_same {
            self.toast(
                if result.is_reply {
                    format!(
                        "Reply No.{} posted in /{}/ thread {}",
                        result.post_no, result.board, result.thread_no
                    )
                } else {
                    format!("Created thread No.{} on /{}/", result.post_no, result.board)
                },
                false,
                cx,
            );
            let watch = if result.is_reply {
                self.settings.auto_watch_reply
            } else {
                self.settings.auto_watch_thread
            };
            if watch {
                self.watch_posted(result, subject, comment, cx);
            }
            let new_tab = self.settings.open_post_in_new_tab;
            self.with_tabs(cx, |t| {
                if new_tab {
                    t.open_in_tab(route, false, None);
                } else {
                    t.navigate(route);
                }
            });
            return;
        }
        self.toast(format!("Posted reply No.{}", result.post_no), false, cx);
        if self.settings.auto_watch_reply {
            self.watch_posted(result, subject, comment, cx);
        }
        if let Some(v) = self.active_thread() {
            v.update(cx, |v, cx| v.refresh(cx));
        }
    }

    /// XT Auto Watch Reply / Auto Watch Thread: adds the thread to the watcher (if new).
    fn watch_posted(
        &mut self,
        result: &PostSuccess,
        subject: &str,
        comment: &str,
        cx: &mut Context<Self>,
    ) {
        let (board, no) = (result.board.clone(), result.thread_no);
        if self
            .watched
            .iter()
            .any(|w| w.board == board && w.thread_no == no)
        {
            return;
        }
        let Some(core) = self.core.clone() else {
            return;
        };
        let teaser: String = if result.is_reply {
            String::new()
        } else {
            comment
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(120)
                .collect()
        };
        let entry = WatchedThread {
            board: board.clone(),
            thread_no: no,
            subject: if result.is_reply {
                String::new()
            } else {
                subject.to_owned()
            },
            teaser,
            thumb_tim: None,
            total_replies: 0,
            unread_count: 0,
            last_seen_no: result.post_no,
            dead: false,
            archived: false,
            updated_at: storage::now_unix_secs() as i64,
        };
        self.watched.insert(0, entry.clone());
        let handle = cx.global::<crate::Runtime>().0.clone();
        let task = crate::runtime::spawn_on(&handle, async move { core.watch_thread(entry).await });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |shell, cx| match result {
                Ok(saved) => {
                    if let Some(w) = shell
                        .watched
                        .iter_mut()
                        .find(|w| w.board == saved.board && w.thread_no == saved.thread_no)
                    {
                        *w = saved;
                    }
                    cx.notify();
                }
                Err(e) => shell.toast(format!("Watch failed: {e}"), true, cx),
            });
        })
        .detach();
    }

    /// The QR overlay, after applying a pending open/quote and following the active tab.
    pub(super) fn render_qr(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let route = self.active_route();
        let hash = route.as_ref().map(route_to_hash);
        let route_changed = hash != self.qr.route_seen;
        self.qr.route_seen = hash;
        let request = self.qr.request.take();
        let persistent = self.settings.qr_persistent;
        if self.qr.view.is_none() && request.is_none() && !(persistent && route_changed) {
            return None;
        }
        let view = self.qr_view(cx);
        let palette = self.theme.palette();
        let settings: &AppSettings = &self.settings;
        let boards = self.boards.clone();
        let core = self.core.clone();
        view.update(cx, |q, cx| {
            q.set_env(palette, settings, &boards, core.as_ref(), cx);
            match request {
                Some(QrRequest::Open { board, thread_no }) => {
                    q.open_for(&board, thread_no, window, cx)
                }
                Some(QrRequest::Quote {
                    board,
                    thread_no,
                    post_no,
                    selection,
                }) => q.quote(&board, thread_no, post_no, selection, window, cx),
                Some(QrRequest::EditImage {
                    board,
                    thread_no,
                    filename,
                    bytes,
                }) => q.edit_image(&board, thread_no, &filename, bytes, window, cx),
                None if route_changed => {
                    if let Some((board, thread)) = route.as_ref().and_then(route_target) {
                        if q.open {
                            q.set_context(&board, thread, cx);
                        } else if persistent {
                            q.open_persistent(&board, thread, window, cx);
                        }
                    }
                }
                None => {}
            }
        });
        view.read(cx).open.then(|| view.clone().into_any_element())
    }
}
