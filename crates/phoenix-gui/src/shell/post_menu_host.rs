//! The shell side of the Step 5.3 post menu: one open menu for the whole window (thread,
//! catalog and index `▼` buttons all open it through a [`PostMenuRequest`]), its keyboard
//! handling, and the actions: filter lines through app-core then
//! [`PhoenixShell::reload_filters`], hiding sent back to the view it came from, copy, open in
//! a new tab, archive lookups as native tabs, download (save dialog), watch, Report (4chan's
//! page in the system browser), Delete (queued through 4chan's cooldown like XT), and the
//! Report to archives dialog.

use std::collections::HashMap;
use std::time::Duration;

use app_core::tabs::Route;
use gpui::{
    AnyElement, AppContext, ClipboardItem, Context, Entity, InteractiveElement, IntoElement,
    MouseButton, ParentElement, StatefulInteractiveElement, Styled, Subscription, Task, Window,
    deferred, div, prelude::*, px,
};

use super::PhoenixShell;
use crate::menu::{MenuInput, MenuOutcome, MenuState, Rect, render_menu};
use crate::post_menu::{self, DeleteKey, MenuTarget, PostAction, PostMenuContext, PostMenuRequest};
use crate::thread_view::ThreadEvent;
use crate::widgets::{TextInput, TextInputEvent};

/// Serializes filter read-modify-write cycles (two quick menu filters never lose a line).
static FILTER_WRITE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// XT retries a deletion 5 s after 4chan says to wait.
const DELETE_RETRY: Duration = Duration::from_secs(5);

/// Post menu state owned by the shell.
#[derive(Default)]
pub struct PostMenuHost {
    open: Option<OpenMenu>,
    /// Deletions waiting for 4chan's cooldown (dropping the task cancels it).
    delete_queue: HashMap<DeleteKey, Task<()>>,
    archive_report: Option<ArchiveReport>,
}

struct OpenMenu {
    state: MenuState<PostAction>,
    req: PostMenuRequest,
}

/// XT `Report.archive` dialog.
struct ArchiveReport {
    board: String,
    post_no: u64,
    targets: Vec<String>,
    details: Entity<TextInput>,
    sending: bool,
    results: Vec<(bool, String)>,
    _sub: Subscription,
}

fn now_secs() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

impl PhoenixShell {
    /// A view asked for the menu (or one action of it).
    pub(super) fn on_post_menu_request(&mut self, req: &PostMenuRequest, cx: &mut Context<Self>) {
        if let Some(action) = req.run.clone() {
            self.run_post_action(req.clone(), action, cx);
            return;
        }
        let ctx = &req.ctx;
        let queue = &self.post_menu.delete_queue;
        let queued =
            |file_only: bool| queue.contains_key(&(ctx.board.clone(), ctx.post.no, file_only));
        let entries = post_menu::build_menu(ctx, &self.settings, now_secs(), &queued);
        let (x, y) = req.anchor;
        self.post_menu.open = Some(OpenMenu {
            state: MenuState::new(entries, Rect::new(x - 4.0, y - 6.0, 8.0, 12.0)),
            req: req.clone(),
        });
        cx.notify();
    }

    fn close_post_menu(&mut self, cx: &mut Context<Self>) {
        if self.post_menu.open.take().is_some() {
            cx.notify();
        }
    }

    fn apply_menu_outcome(&mut self, outcome: MenuOutcome<PostAction>, cx: &mut Context<Self>) {
        match outcome {
            MenuOutcome::Ignored => {}
            MenuOutcome::Changed => cx.notify(),
            MenuOutcome::Close => self.close_post_menu(cx),
            MenuOutcome::Activate(action) => {
                if let Some(open) = self.post_menu.open.take() {
                    self.run_post_action(open.req, action, cx);
                }
                cx.notify();
            }
        }
    }

    fn post_menu_input(&mut self, input: MenuInput, cx: &mut Context<Self>) {
        let Some(open) = self.post_menu.open.as_mut() else {
            return;
        };
        let outcome = match input {
            MenuInput::Dismiss => MenuOutcome::Close,
            MenuInput::Hover { level, ix } => {
                if open.state.hover(level, ix) {
                    MenuOutcome::Changed
                } else {
                    MenuOutcome::Ignored
                }
            }
            MenuInput::Click { level, ix } => open.state.click(level, ix),
        };
        self.apply_menu_outcome(outcome, cx);
    }

    /// Keys while the menu is open: it takes them all. Returns whether it was open.
    pub(super) fn post_menu_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(open) = self.post_menu.open.as_mut() else {
            return false;
        };
        let outcome = open.state.key(key);
        self.apply_menu_outcome(outcome, cx);
        true
    }

    /// The open menu and the archive report dialog, as deferred overlays.
    pub(super) fn post_menu_overlays(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let p = self.theme.palette();
        if self.post_menu.archive_report.is_some() {
            out.push(
                deferred(self.render_archive_report(cx))
                    .with_priority(4)
                    .into_any_element(),
            );
        }
        if let Some(open) = self.post_menu.open.as_ref() {
            let weak = cx.weak_entity();
            let el = render_menu(
                "post-menu",
                &open.state,
                window,
                p,
                std::rc::Rc::new(move |input, _window, cx| {
                    let _ = weak.update(cx, |shell, cx| shell.post_menu_input(input, cx));
                }),
            );
            out.push(deferred(el).with_priority(5).into_any_element());
        }
        out
    }

    // ---------------------------------------------------------------- actions --

    fn run_post_action(
        &mut self,
        req: PostMenuRequest,
        action: PostAction,
        cx: &mut Context<Self>,
    ) {
        let ctx = req.ctx.clone();
        let no = ctx.post_no();
        match action {
            PostAction::HidePost { .. }
            | PostAction::ShowPost
            | PostAction::HidePosterId
            | PostAction::ShowPosterId
            | PostAction::HideThread { .. }
            | PostAction::ShowThread => {
                let ok = match &req.target {
                    MenuTarget::Thread(v) => {
                        v.update(cx, |v, cx| v.apply_menu_action(no, &action, cx))
                    }
                    MenuTarget::Catalog(v) => {
                        v.update(cx, |v, cx| v.apply_menu_action(no, &action, cx))
                    }
                    MenuTarget::Index(v) => {
                        v.update(cx, |v, cx| v.apply_menu_action(no, &action, cx))
                    }
                };
                if ok.is_err() {
                    self.toast("That view is gone", true, cx);
                }
            }
            PostAction::Filter { field, line, label } => {
                self.add_filter_rule(field, line, label, cx)
            }
            PostAction::OpenInNewTab => {
                let (jump, hint) = post_menu::open_tab_target(&ctx);
                self.open_thread_tab(&ctx.board, ctx.thread_no, jump, hint, true, cx);
            }
            PostAction::ToggleWatch => {
                let tab_id = self.tabs.as_ref().map_or(0, |t| t.model.active_id());
                self.toggle_watch(tab_id, &ctx.post, cx);
            }
            PostAction::CopyText => {
                cx.write_to_clipboard(ClipboardItem::new_string(post_menu::copy_text(&ctx)));
                self.toast(format!("Copied text of No.{no}"), false, cx);
            }
            PostAction::CopyLink => {
                let url = post_menu::post_link(&ctx.board, ctx.thread_no, no);
                cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                self.toast(format!("Copied link: {url}"), false, cx);
            }
            PostAction::Archive { field, value } => self.open_archive(&ctx, field, value, cx),
            PostAction::DownloadFile => self.download_file(&ctx, cx),
            PostAction::Report => match post_menu::report_page_url(&ctx.board, no) {
                // 4chan's own report page in the system browser: the user picks the reason
                // and solves the captcha there. Phoenix never submits a report.
                Ok(url) => {
                    if let Err(e) = open::that_detached(&url) {
                        self.toast(format!("Could not open the report page: {e}"), true, cx);
                    }
                }
                Err(e) => self.toast(format!("Could not open the report page: {e}"), true, cx),
            },
            PostAction::Delete { file_only } => self.toggle_delete(&ctx, file_only, cx),
            PostAction::EditImage => self.edit_image(&ctx, cx),
            PostAction::ReportToArchives => self.open_archive_report(&ctx.board, no, cx),
        }
    }

    /// Opens `/board/thread/no` in a new tab (scrolled to `jump`).
    fn open_thread_tab(
        &mut self,
        board: &str,
        thread_no: u64,
        jump: Option<u64>,
        hint: Option<String>,
        background: bool,
        cx: &mut Context<Self>,
    ) {
        let tab_id = self.tabs.as_ref().map_or(0, |t| t.model.active_id());
        self.on_thread_event(
            tab_id,
            &ThreadEvent::Open {
                route: Route::Thread {
                    board: board.to_owned(),
                    thread_no,
                },
                new_tab: Some(background),
                hint,
                jump,
            },
            cx,
        );
    }

    /// `addFilterRule`: appends the line to the field's list, saves, reloads the filters.
    fn add_filter_rule(
        &mut self,
        field: String,
        line: String,
        label: String,
        cx: &mut Context<Self>,
    ) {
        let Some(core) = self.core.clone() else {
            self.toast("The engine is still loading", true, cx);
            return;
        };
        let handle = cx.global::<crate::Runtime>().0.clone();
        let task = crate::runtime::spawn_on(&handle, async move {
            let _guard = FILTER_WRITE.lock().await;
            let mut map = core.get_filters().await?;
            post_menu::append_filter_rule(&mut map, &field, &line);
            core.save_filters(map).await.map(|_| ())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |shell, cx| match result {
                Ok(()) => {
                    shell.reload_filters(cx);
                    shell.toast(format!("Filtered: {label}"), false, cx);
                }
                Err(e) => shell.toast(format!("Failed to save filter: {e}"), true, cx),
            });
        })
        .detach();
    }

    /// Archive ▸: the post opens as a thread tab at the post; field searches open the native
    /// archive search tab (`openArchiveUrl` opens archives inside the app).
    fn open_archive(
        &mut self,
        ctx: &PostMenuContext,
        field: Option<String>,
        value: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if archive::archives_for_board(&ctx.board).is_empty() {
            self.toast(
                format!("No archive configured for /{}/", ctx.board),
                true,
                cx,
            );
            return;
        }
        match (field, value) {
            (Some(field), Some(value)) => {
                match crate::archive_search_view::search_route(&ctx.board, &field, &value) {
                    Ok(route) => self.with_tabs(cx, |t| {
                        t.open_in_tab(route, false, None);
                    }),
                    Err(e) => self.toast(format!("Archive lookup failed: {e}"), true, cx),
                }
            }
            _ => {
                // The archive's copy of the thread, at the post (4chan's if it's not archived).
                let jump = (ctx.post_no() != ctx.thread_no).then_some(ctx.post_no());
                self.set_archive_policy(
                    &ctx.board,
                    ctx.thread_no,
                    crate::thread_source::ArchivePolicy::ArchiveFirst,
                );
                self.open_thread_tab(&ctx.board, ctx.thread_no, jump, None, false, cx);
            }
        }
    }

    /// Download file: a native save dialog, then the file from 4chan's media host.
    fn download_file(&mut self, ctx: &PostMenuContext, cx: &mut Context<Self>) {
        let post = &ctx.post;
        let (Some(tim), Some(ext)) = (post.tim, post.ext.clone()) else {
            return;
        };
        if !post_menu::has_download(post) {
            self.toast("This file was deleted", false, cx);
            return;
        }
        let Some(core) = self.core.clone() else {
            return;
        };
        let name = post_menu::download_file_name(post);
        let board = ctx.board.clone();
        let handle = cx.global::<crate::Runtime>().0.clone();
        let task = crate::runtime::spawn_on(&handle, async move {
            let Some(target) = rfd::AsyncFileDialog::new()
                .set_title("Save file")
                .set_file_name(&name)
                .save_file()
                .await
            else {
                return Ok(None);
            };
            let path = target.path().to_path_buf();
            let bytes = core
                .fetch_media_bytes(&board, &format!("{tim}{ext}"))
                .await?;
            let p2 = path.clone();
            tokio::task::spawn_blocking(move || std::fs::write(&p2, &bytes))
                .await
                .map_err(|e| e.to_string())?
                .map_err(|e| format!("could not write {}: {e}", path.display()))?;
            Ok::<_, String>(Some(path))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |shell, cx| match result {
                Ok(Some(path)) => shell.toast(format!("Saved {}", path.display()), false, cx),
                Ok(None) => {}
                Err(e) => shell.toast(format!("Download failed: {e}"), true, cx),
            });
        })
        .detach();
    }

    /// Fetches the post's image and opens it in Quick Reply's Oekaki editor.
    fn edit_image(&mut self, ctx: &PostMenuContext, cx: &mut Context<Self>) {
        let Some(core) = self.core.clone() else {
            self.toast("The engine is still loading", true, cx);
            return;
        };
        let post = &ctx.post;
        let (Some(tim), Some(ext)) = (post.tim, post.ext.as_deref()) else {
            self.toast("This post has no file", true, cx);
            return;
        };
        let kind = crate::media_model::MediaKind::from_ext(ext);
        if !matches!(
            kind,
            crate::media_model::MediaKind::Image | crate::media_model::MediaKind::Gif
        ) {
            self.toast("Edit image only supports image files", true, cx);
            return;
        }
        let name = post_menu::download_file_name(post);
        let board = ctx.board.clone();
        let thread_no = Some(ctx.thread_no);
        let server_name = format!("{tim}{ext}");
        let handle = cx.global::<crate::Runtime>().0.clone();
        let task = crate::runtime::spawn_on(&handle, async move {
            core.fetch_media_bytes(&board, &server_name).await
        });
        let board = ctx.board.clone();
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |shell, cx| match result {
                Ok(bytes) => shell.request_qr(
                    super::QrRequest::EditImage {
                        board,
                        thread_no,
                        filename: name,
                        bytes,
                    },
                    cx,
                ),
                Err(e) => shell.toast(format!("Could not load image: {e}"), true, cx),
            });
        })
        .detach();
    }

    // ----------------------------------------------------------------- delete --

    /// XT `DeleteLink.toggle`: delete now, or queue / unqueue until the cooldown ends.
    fn toggle_delete(&mut self, ctx: &PostMenuContext, file_only: bool, cx: &mut Context<Self>) {
        let no = ctx.post_no();
        let key = (ctx.board.clone(), no, file_only);
        if self.post_menu.delete_queue.remove(&key).is_some() {
            self.toast(format!("Deletion of No.{no} cancelled"), false, cx);
            return;
        }
        let secs = app_core::xt_config::delete_cooldown_secs(Some(ctx.post.time), now_secs());
        if secs > 0 {
            self.queue_delete(
                ctx.board.clone(),
                ctx.thread_no,
                no,
                file_only,
                Duration::from_secs(secs),
                cx,
            );
            self.toast(
                format!("No.{no} will be deleted in {secs} s (4chan's deletion cooldown)"),
                false,
                cx,
            );
            return;
        }
        self.run_delete(ctx.board.clone(), ctx.thread_no, no, file_only, cx);
    }

    fn queue_delete(
        &mut self,
        board: String,
        thread_no: u64,
        no: u64,
        file_only: bool,
        delay: Duration,
        cx: &mut Context<Self>,
    ) {
        let key = (board.clone(), no, file_only);
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |shell, cx| {
                shell
                    .post_menu
                    .delete_queue
                    .remove(&(board.clone(), no, file_only));
                shell.run_delete(board, thread_no, no, file_only, cx);
            });
        });
        self.post_menu.delete_queue.insert(key, task);
    }

    fn run_delete(
        &mut self,
        board: String,
        thread_no: u64,
        no: u64,
        file_only: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(core) = self.core.clone() else {
            return;
        };
        if !self.settings.posting_enabled {
            self.toast(
                "Posting is switched off (Settings → Posting and Captchas); nothing was deleted.",
                true,
                cx,
            );
            return;
        }
        let pwd = app_core::xt_config::deletion_password(&self.settings, &board);
        // 4chan's Cloudflare refuses this app's own requests, so the deletion goes out from
        // the Quick Reply's 4chan webview, as a browser would (`crate::captcha_web`).
        let hwnd = self.hwnd;
        let qr = self.qr_view(cx);
        let reply = qr.update(cx, |q, cx| {
            q.set_hwnd(hwnd);
            q.delete_via_web(&board, no, file_only, &pwd, cx)
        });
        let task: std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>>>> =
            match reply {
                Some(rx) => Box::pin(async move {
                    let result = rx.await.unwrap_or_else(|_| {
                        Err(chan_api::PostError::Network(
                            "the 4chan page went away".into(),
                        ))
                    });
                    post_menu::delete_message(no, file_only, result)
                }),
                None => {
                    let handle = cx.global::<crate::Runtime>().0.clone();
                    let b = board.clone();
                    let native = crate::runtime::spawn_on(&handle, async move {
                        post_menu::delete_post(&core.chan, &b, no, file_only, &pwd).await
                    });
                    Box::pin(async move { native.await.map_err(|e| e.to_string()).and_then(|r| r) })
                }
            };
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |shell, cx| match result {
                Ok(msg) => {
                    shell.toast(msg, false, cx);
                    if let Some(v) = shell.active_thread()
                        && v.read(cx).is_for(&board, thread_no)
                    {
                        v.update(cx, |v, cx| v.refresh(cx));
                    }
                }
                Err(msg) if post_menu::delete_should_retry(&msg) => {
                    shell.queue_delete(board, thread_no, no, file_only, DELETE_RETRY, cx);
                    shell.toast(format!("{msg} Retrying in 5 s."), true, cx);
                }
                Err(msg) => shell.toast(msg, true, cx),
            });
        })
        .detach();
    }

    // ------------------------------------------------------- archive reports --

    fn open_archive_report(&mut self, board: &str, post_no: u64, cx: &mut Context<Self>) {
        let p = self.theme.palette();
        let details = cx.new(|cx| {
            let mut input = TextInput::new("Details", p, cx);
            input.set_text("Illegal content", cx);
            input
        });
        let sub = cx.subscribe(&details, |shell, _, e: &TextInputEvent, cx| {
            if matches!(e, TextInputEvent::Escape) {
                shell.post_menu.archive_report = None;
                cx.notify();
            }
        });
        self.post_menu.archive_report = Some(ArchiveReport {
            board: board.to_owned(),
            post_no,
            targets: app_core::service::archive_report_targets(board),
            details,
            sending: false,
            results: Vec::new(),
            _sub: sub,
        });
        cx.notify();
    }

    /// Submit: reports the post to every archive that takes reports for the board.
    fn submit_archive_report(&mut self, cx: &mut Context<Self>) {
        let Some(r) = self.post_menu.archive_report.as_mut() else {
            return;
        };
        if r.sending || r.targets.is_empty() {
            return;
        }
        r.sending = true;
        r.results.clear();
        let board = r.board.clone();
        let no = r.post_no;
        let reason = r.details.read(cx).text().to_owned();
        let handle = cx.global::<crate::Runtime>().0.clone();
        let task = crate::runtime::spawn_on(&handle, async move {
            app_core::service::report_to_archives(&board, no, &reason).await
        });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |shell, cx| {
                let Some(r) = shell.post_menu.archive_report.as_mut() else {
                    return;
                };
                match result {
                    Ok(lines) => {
                        r.results = lines
                            .into_iter()
                            .map(|l| (l.ok, format!("{}: {}", l.name, l.message)))
                            .collect();
                    }
                    Err(e) => {
                        r.sending = false;
                        shell.toast(format!("Archive report failed: {e}"), true, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn render_archive_report(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.theme.palette();
        let Some(r) = self.post_menu.archive_report.as_ref() else {
            return div().into_any_element();
        };
        let targets = if r.targets.is_empty() {
            format!("No archive takes reports for /{}/.", r.board)
        } else {
            format!("Sent to: {}", r.targets.join(", "))
        };
        let can_submit = !r.sending && !r.targets.is_empty();
        let button = |id: &'static str, label: &'static str, enabled: bool| {
            div()
                .id(id)
                .px(px(10.0))
                .py(px(3.0))
                .rounded(px(3.0))
                .border_1()
                .border_color(p.border_strong.to_gpui())
                .text_color(if enabled {
                    p.text_primary.to_gpui()
                } else {
                    p.text_muted.to_gpui()
                })
                .when(enabled, |d| {
                    d.cursor_pointer().hover(|s| s.bg(p.bg_hover.to_gpui()))
                })
                .child(label)
        };
        let mut modal = div()
            .id("archive-report")
            .w(px(420.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p(px(12.0))
            .bg(p.bg_elevated.to_gpui())
            .border_1()
            .border_color(p.border_strong.to_gpui())
            .rounded(px(5.0))
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(div().text_color(p.text_subject.to_gpui()).child(format!(
                "Report illegal content to archives: /{}/ No.{}",
                r.board, r.post_no
            )))
            .child(div().text_color(p.text_muted.to_gpui()).child(targets))
            .child(div().child("Details"))
            .child(r.details.clone());
        for (ok, line) in &r.results {
            modal = modal.child(
                div()
                    .text_color(if *ok {
                        p.text_primary.to_gpui()
                    } else {
                        p.text_error.to_gpui()
                    })
                    .child(line.clone()),
            );
        }
        if r.sending && r.results.is_empty() {
            modal = modal.child(div().text_color(p.text_muted.to_gpui()).child("Sending…"));
        }
        modal = modal.child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap(px(8.0))
                .child(
                    button("archive-report-close", "Close", true).on_click(cx.listener(
                        |shell, _, _, cx| {
                            shell.post_menu.archive_report = None;
                            cx.notify();
                        },
                    )),
                )
                .child(
                    button("archive-report-submit", "Submit", can_submit)
                        .on_click(cx.listener(|shell, _, _, cx| shell.submit_archive_report(cx))),
                ),
        );
        div()
            .id("archive-report-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::rgba(0x0000_0080))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|shell, _, _, cx| {
                    shell.post_menu.archive_report = None;
                    cx.notify();
                }),
            )
            .child(modal)
            .into_any_element()
    }
}
