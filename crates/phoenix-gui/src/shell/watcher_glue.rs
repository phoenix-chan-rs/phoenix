//! Thread Watcher, Desktop Notifications, Window Title Prefix, and Windows Taskbar Badge
//! integration for [`PhoenixShell`] (Step 5.2).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use app_core::tabs::Route;
use app_core::unread::TitlePrefixOptions;
use app_core::watcher_poll::YouReply;
use gpui::{AnyElement, AppContext, Context, Entity, IntoElement, Subscription, Task, Window};

use super::PhoenixShell;
use crate::tab_state::TabLabelSettings;
use crate::watcher_model::{
    ThreadKey, TrackedCounts, WatchRow, WatchSort, YouInfo, badge, build_rows,
    format_you_notification, should_notify_you, taskbar_badge_state, totals, window_title_text,
};
use crate::watcher_view::{WatcherEvent, WatcherPanel, WatcherSync};
use crate::win_os;

/// Shell-owned state for the Thread Watcher panel, background polling, and OS indicators.
#[derive(Default)]
pub struct WatcherHost {
    view: Option<(Entity<WatcherPanel>, Subscription)>,
    pub you_info: HashMap<ThreadKey, YouInfo>,
    polling: bool,
    poll_task: Option<Task<()>>,
    last_title: Option<String>,
    window_focused: bool,
    last_open_you: HashMap<ThreadKey, usize>,
}

impl PhoenixShell {
    fn watcher_panel(&mut self, cx: &mut Context<Self>) -> Entity<WatcherPanel> {
        if let Some((v, _)) = self.watcher.view.as_ref() {
            return v.clone();
        }
        let sort = WatchSort::from_setting(&self.settings.watcher_sort);
        let shared = Rc::clone(&self.catalog_shared);
        let palette = self.theme.palette();
        let current_board_only = self.settings.watcher_current_board;
        let show_page = self.settings.watcher_show_page;
        let view = cx
            .new(|cx| WatcherPanel::new(palette, shared, sort, current_board_only, show_page, cx));
        let sub = cx.subscribe(&view, |shell, _, e: &WatcherEvent, cx| {
            shell.on_watcher_event(e, cx);
        });
        self.watcher.view = Some((view.clone(), sub));
        view
    }

    /// Initializes the watcher on `core_ready`: opens if `persistent_watcher` is set,
    /// runs an offline scan to populate stored `(You)` counts, and starts the poll loop.
    pub(super) fn watcher_boot(&mut self, cx: &mut Context<Self>) {
        if self.settings.persistent_watcher {
            let panel = self.watcher_panel(cx);
            panel.update(cx, |p, cx| {
                p.open = true;
                cx.notify();
            });
            self.sync_watcher_panel(cx);
        }
        self.poll_watcher(false, false, cx);
        self.start_watcher_poll_loop(cx);
    }

    fn start_watcher_poll_loop(&mut self, cx: &mut Context<Self>) {
        let secs = u64::from(self.settings.watcher_refresh_secs).max(30);
        let task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(secs))
                    .await;
                let keep_going = this
                    .update(cx, |shell, cx| {
                        if shell.settings.watcher_auto_refresh {
                            shell.poll_watcher(true, false, cx);
                        }
                    })
                    .is_ok();
                if !keep_going {
                    break;
                }
            }
        });
        self.watcher.poll_task = Some(task);
    }

    pub fn toggle_watcher(&mut self, cx: &mut Context<Self>) {
        let panel = self.watcher_panel(cx);
        let opening = !panel.read(cx).open;
        panel.update(cx, |p, cx| {
            p.open = opening;
            cx.notify();
        });
        if opening {
            self.sync_watcher_panel(cx);
        }
        cx.notify();
    }

    fn tracked_counts(&self) -> HashMap<ThreadKey, TrackedCounts> {
        let mut out = HashMap::new();
        let Some(tabs) = self.tabs.as_ref() else {
            return out;
        };
        for tab in tabs.model.tabs() {
            if let Route::Thread { board, thread_no } = tab.current_route()
                && let Some(rt) = tabs.runtime(tab.id)
                && rt.tracked
            {
                out.insert(
                    (board.clone(), *thread_no),
                    TrackedCounts {
                        unread: rt.unread,
                        quoting_you: rt.quoting_you,
                        dead: rt.dead,
                    },
                );
            }
        }
        out
    }

    fn watcher_rows(&self) -> Vec<WatchRow> {
        let tracked = self.tracked_counts();
        build_rows(&self.watched, &self.watcher.you_info, &tracked)
    }

    pub(super) fn sync_watcher_panel(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self.watcher.view.as_ref().map(|(v, _)| v.clone()) else {
            return;
        };
        let rows = self.watcher_rows();
        let palette = self.theme.palette();
        let sort = WatchSort::from_setting(&self.settings.watcher_sort);
        let current_board_only = self.settings.watcher_current_board;
        let show_page = self.settings.watcher_show_page;
        let current_board = self.tabs.as_ref().map(|t| t.current_board());
        let active_thread = match self.active_route() {
            Some(Route::Thread { board, thread_no }) => Some((board, thread_no)),
            _ => None,
        };
        panel.update(cx, |p, cx| {
            p.sync(
                WatcherSync {
                    rows,
                    palette,
                    sort,
                    current_board_only,
                    show_page,
                    current_board,
                    active_thread,
                },
                cx,
            );
        });
    }

    /// Header badge `(text, tooltip, quotes_you)` for `watcher-btn`.
    pub fn watcher_header_badge(&self) -> Option<(String, String, bool)> {
        let rows = self.watcher_rows();
        badge(totals(&rows))
    }

    /// Polls watched threads via `AppCore::poll_watched_threads_skipping`, skipping
    /// open tracked thread tabs so they are not double-fetched.
    pub fn poll_watcher(&mut self, network: bool, manual: bool, cx: &mut Context<Self>) {
        if self.watcher.polling {
            return;
        }
        let Some(core) = self.core.clone() else {
            return;
        };
        self.watcher.polling = true;
        if let Some((panel, _)) = self.watcher.view.as_ref() {
            panel.update(cx, |p, cx| {
                p.polling = true;
                cx.notify();
            });
        }

        let skip_scan: HashSet<ThreadKey> = self.tracked_counts().into_keys().collect();
        let handle = cx.global::<crate::Runtime>().0.clone();
        let task = crate::runtime::spawn_on(&handle, async move {
            core.poll_watched_threads_skipping(network, skip_scan).await
        });

        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |shell, cx| {
                shell.watcher.polling = false;
                if let Some((panel, _)) = shell.watcher.view.as_ref() {
                    panel.update(cx, |p, cx| {
                        p.polling = false;
                        cx.notify();
                    });
                }
                match result {
                    Ok(res) => {
                        let mut watched = Vec::with_capacity(res.threads.len());
                        let mut you_map = HashMap::with_capacity(res.threads.len());
                        for st in res.threads {
                            let key = (st.thread.board.clone(), st.thread.thread_no);
                            you_map.insert(
                                key,
                                YouInfo {
                                    you_unread: st.you_unread,
                                    you_total: st.you_total,
                                    page: st.page,
                                },
                            );
                            watched.push(st.thread);
                        }
                        let any_dead = watched.iter().any(|w| w.dead);
                        shell.watched = watched;
                        shell.watcher.you_info = you_map;
                        if network && shell.settings.watcher_auto_prune && any_dead {
                            shell.prune_dead_watched(false, cx);
                        }
                        shell.notify_watcher_replies(&res.new_you_replies);
                        shell.bump_env();
                        shell.sync_watcher_panel(cx);
                        if manual {
                            shell.toast("Watched threads refreshed", false, cx);
                        }
                        cx.notify();
                    }
                    Err(e) => {
                        if manual {
                            shell.toast(format!("Refresh watcher failed: {e}"), true, cx);
                        }
                    }
                }
            });
        })
        .detach();
    }

    fn notify_watcher_replies(&self, replies: &[YouReply]) {
        if replies.is_empty() {
            return;
        }
        let active_thread = match self.active_route() {
            Some(Route::Thread { board, thread_no }) => Some((board, thread_no)),
            _ => None,
        };
        let mut by_thread: BTreeMap<ThreadKey, Vec<&YouReply>> = BTreeMap::new();
        for r in replies {
            by_thread
                .entry((r.board.clone(), r.thread_no))
                .or_default()
                .push(r);
        }
        let mut notified = false;
        for (key, list) in by_thread {
            let is_active = active_thread.as_ref() == Some(&key);
            if !should_notify_you(
                self.settings.desktop_notifications,
                is_active,
                self.watcher.window_focused,
            ) {
                continue;
            }
            let first = list[0];
            let (title, body) = format_you_notification(
                &first.board,
                first.thread_no,
                &first.subject,
                list.len(),
                &first.excerpt,
                first.post_no,
            );
            win_os::send_desktop_notification(&title, &body);
            notified = true;
        }
        if notified && (self.settings.updater_beep || self.settings.updater_beep_quoting_you) {
            win_os::play_notification_beep_with_volume(self.settings.beep_volume);
        }
    }

    /// Fires a desktop notification + optional beep when an open thread gets new `(You)`
    /// replies while the window is unfocused.
    pub(super) fn on_open_thread_you_change(
        &mut self,
        board: &str,
        thread_no: u64,
        quoting_you: usize,
    ) {
        let key = (board.to_owned(), thread_no);
        let prev = self
            .watcher
            .last_open_you
            .insert(key, quoting_you)
            .unwrap_or(0);
        if quoting_you > prev
            && should_notify_you(
                self.settings.desktop_notifications,
                true,
                self.watcher.window_focused,
            )
        {
            let diff = quoting_you - prev;
            let subject = self
                .watched
                .iter()
                .find(|w| w.board == board && w.thread_no == thread_no)
                .map(|w| w.subject.as_str())
                .unwrap_or("");
            let (title, body) =
                format_you_notification(board, thread_no, subject, diff, "", thread_no);
            win_os::send_desktop_notification(&title, &body);
            if self.settings.updater_beep || self.settings.updater_beep_quoting_you {
                win_os::play_notification_beep_with_volume(self.settings.beep_volume);
            }
        }
    }

    fn prune_dead_watched(&mut self, toast: bool, cx: &mut Context<Self>) {
        let Some(core) = self.core.clone() else {
            return;
        };
        let handle = cx.global::<crate::Runtime>().0.clone();
        let task =
            crate::runtime::spawn_on(&handle, async move { core.prune_dead_watched().await });
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |shell, cx| match result {
                Ok(removed) => {
                    shell.watched.retain(|w| !w.dead);
                    shell.bump_env();
                    shell.sync_watcher_panel(cx);
                    if toast {
                        let msg = if removed == 0 {
                            "No dead threads to prune".to_owned()
                        } else {
                            format!(
                                "Pruned {removed} dead thread{}",
                                if removed == 1 { "" } else { "s" }
                            )
                        };
                        shell.toast(msg, false, cx);
                    }
                    cx.notify();
                }
                Err(e) => {
                    if toast {
                        shell.toast(format!("Prune failed: {e}"), true, cx);
                    }
                }
            });
        })
        .detach();
    }

    fn unwatch_from_panel(&mut self, board: &str, thread_no: u64, cx: &mut Context<Self>) {
        let Some(core) = self.core.clone() else {
            return;
        };
        self.watched
            .retain(|w| !(w.board == board && w.thread_no == thread_no));
        self.watcher.you_info.remove(&(board.to_owned(), thread_no));
        self.bump_env();
        self.sync_watcher_panel(cx);
        cx.notify();

        let b = board.to_owned();
        let handle = cx.global::<crate::Runtime>().0.clone();
        let task =
            crate::runtime::spawn_on(
                &handle,
                async move { core.unwatch_thread(b, thread_no).await },
            );
        cx.spawn(async move |this, cx| {
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            if let Err(e) = result {
                let _ = this.update(cx, |shell, cx| {
                    shell.toast(format!("Unwatch failed: {e}"), true, cx);
                });
            }
        })
        .detach();
    }

    fn on_watcher_event(&mut self, event: &WatcherEvent, cx: &mut Context<Self>) {
        match event {
            WatcherEvent::Close => {
                if let Some((panel, _)) = self.watcher.view.as_ref() {
                    panel.update(cx, |p, cx| {
                        p.open = false;
                        cx.notify();
                    });
                }
                cx.notify();
            }
            WatcherEvent::Refresh => self.poll_watcher(true, true, cx),
            WatcherEvent::PruneDead => self.prune_dead_watched(true, cx),
            WatcherEvent::OpenThread {
                board,
                thread_no,
                background,
            } => {
                let route = Route::Thread {
                    board: board.clone(),
                    thread_no: *thread_no,
                };
                let hint = self
                    .watched
                    .iter()
                    .find(|w| w.board == *board && w.thread_no == *thread_no)
                    .map(|w| {
                        if !w.subject.trim().is_empty() {
                            w.subject.clone()
                        } else {
                            w.teaser.clone()
                        }
                    })
                    .filter(|s| !s.is_empty());
                let bg = *background;
                self.with_tabs(cx, |t| {
                    t.open_in_tab(route, bg, hint);
                });
            }
            WatcherEvent::Unwatch { board, thread_no } => {
                self.unwatch_from_panel(board, *thread_no, cx);
            }
            WatcherEvent::SetSort(sort) => {
                let value = sort.setting_value().to_owned();
                self.persist("watcher sort", move |s| s.watcher_sort = value.clone(), cx);
                self.sync_watcher_panel(cx);
                cx.notify();
            }
            WatcherEvent::ToggleCurrentBoard(on) => {
                let on = *on;
                self.persist(
                    "watcher current board",
                    move |s| s.watcher_current_board = on,
                    cx,
                );
                self.sync_watcher_panel(cx);
                cx.notify();
            }
        }
    }

    pub(super) fn render_watcher_panel(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (view, _) = self.watcher.view.as_ref()?;
        if !view.read(cx).open {
            return None;
        }
        Some(view.clone().into_any_element())
    }

    /// Updates window focus tracking, native window title prefix, and Windows taskbar badge.
    pub(super) fn update_os_indicators(&mut self, window: &mut Window, _cx: &mut Context<Self>) {
        self.watcher.window_focused = window.is_window_active();

        let rows = self.watcher_rows();
        let t = totals(&rows);
        if let Some(hwnd) = win_os::hwnd_from_window(window) {
            win_os::set_taskbar_badge(hwnd, taskbar_badge_state(t));
        }

        let (in_thread, unread, quoting_you, base_title) = match self.tabs.as_ref() {
            Some(tabs) => {
                let infos = tabs.tab_infos_with_you(
                    &self.watched,
                    &self.watcher.you_info,
                    TabLabelSettings::from_settings(&self.settings),
                );
                if let Some(active_tab) = tabs.model.active() {
                    let is_thread = matches!(active_tab.current_route(), Route::Thread { .. });
                    let rt = tabs.runtime(active_tab.id).cloned().unwrap_or_default();
                    let label = infos
                        .iter()
                        .find(|i| i.id == active_tab.id)
                        .map(|i| format!("{} - Phoenix", i.label))
                        .unwrap_or_else(|| "Phoenix".to_owned());
                    (is_thread, rt.unread, rt.quoting_you, label)
                } else {
                    (false, 0, 0, "Phoenix".to_owned())
                }
            }
            None => (false, 0, 0, "Phoenix".to_owned()),
        };

        let title = window_title_text(
            &base_title,
            unread,
            quoting_you,
            in_thread,
            TitlePrefixOptions {
                unread_count: self.settings.unread_count,
                quoted_title: self.settings.quoted_title,
                hide_at_zero: self.settings.hide_unread_count_at_zero,
            },
        );
        if self.watcher.last_title.as_deref() != Some(&title) {
            window.set_window_title(&title);
            self.watcher.last_title = Some(title);
        }
    }

    /// XT Thread Watcher keybinds; returns whether `id` was handled.
    pub(super) fn run_watcher_xt(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        match id {
            "Toggle thread watcher" => {
                self.toggle_watcher(cx);
                true
            }
            "Update thread watcher" => {
                self.poll_watcher(true, true, cx);
                true
            }
            _ => false,
        }
    }
}
