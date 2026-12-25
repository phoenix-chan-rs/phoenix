//! GPU-accelerated native desktop GUI for Phoenix, built on GPUI.
//!
//! All browsing, thread rendering, media decoding, and UI run natively in Rust on GPUI
//! (DirectX 11 + DirectWrite on Windows). On Windows, [`captcha_web`] optionally hosts an
//! Edge WebView2 child solely for 4chan's interactive captcha/sign-in and posting origin.
//!
//! Startup order:
//! 1. Start the Tokio [`runtime::BackgroundRuntime`] and immediately queue the boot job
//!    (DB probe/open, `AppCore` initialization, settings, cached boards) on its blocking pool.
//! 2. Start GPUI and open the window. GPUI draws the first frame inside `open_window`
//!    from defaults (Tomorrow `#1d1f21`), so nothing waits on SQLite or the network.
//! 3. Boot results stream back through a [`runtime::UiChannel`] drained by a GPUI
//!    foreground task, which applies them to the [`shell::PhoenixShell`] and repaints.

pub mod archive_search_view;
pub mod archive_view;
pub mod board_common;
pub mod board_views;
pub mod boardnav;
pub mod boards_modal;
pub mod boot;
pub mod captcha;
pub mod captcha_web;
pub mod catalog_model;
pub mod catalog_view;
pub mod comment_render;
pub mod dev_mock;
pub mod flags;
pub mod frame_stats;
pub mod full_media;
pub mod gallery;
pub mod gallery_model;
pub mod header;
pub mod icons;
pub mod index_model;
pub mod index_view;
pub mod media_model;
pub mod media_view;
pub mod menu;
pub mod oekaki;
pub mod paths;
pub mod post_menu;
pub mod post_view;
pub mod qr_model;
pub mod quick_reply;
pub mod quote_model;
pub mod runtime;
pub mod scroll_restore;
pub mod settings_modal;
pub mod settings_model;
pub mod shell;
pub mod shortcuts;
pub mod tab_state;
pub mod tab_strip;
pub mod textarea;
pub mod theme;
pub mod thread_model;
pub mod thread_source;
pub mod thread_unread;
pub mod thread_update;
pub mod thread_view;
pub mod thumbs;
pub mod watcher_model;
pub mod watcher_view;
pub mod widgets;
pub mod win_os;

use std::path::PathBuf;
use std::time::Instant;

use gpui::{
    App, AppContext, Bounds, Global, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};

use runtime::{BackgroundRuntime, UiChannel};
use shell::{PhoenixShell, ShellEvent};

/// GPUI global giving views access to the background runtime.
pub struct Runtime(pub tokio::runtime::Handle);

impl Global for Runtime {}

/// Starts the background boot job; events go to `events`.
fn start_boot(rt: &BackgroundRuntime, data_dir: Option<PathBuf>, events: UiChannel<ShellEvent>) {
    let handle = rt.handle();
    rt.spawn(async move {
        let loaded = handle
            .spawn_blocking(move || boot::load(data_dir.as_deref()))
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
        let boot = match loaded {
            Ok(boot) => boot,
            Err(error) => {
                events.send(ShellEvent::BootFailed(error));
                return;
            }
        };
        let have_boards = boot.cached_boards.is_some();
        events.send(ShellEvent::Booted {
            db: boot.db.clone(),
            settings: Box::new(boot.settings.clone()),
            boards: boot.cached_boards.clone(),
            watched: boot.watched.clone(),
            elapsed: boot.elapsed,
        });
        if !have_boards {
            match boot::fetch_boards(boot.core.clone()).await {
                Ok(boards) => events.send(ShellEvent::BoardsLoaded(boards)),
                Err(error) => events.send(ShellEvent::BoardsFailed(error)),
            };
        }
        events.send(ShellEvent::CoreReady(Box::new(boot.core)));
    });
}

fn log_phase(process_start: Instant, phase: &str) {
    eprintln!(
        "[phoenix-gui] {:>5} ms  {phase}",
        process_start.elapsed().as_millis()
    );
}

/// Runs the app until the last window closes.
pub fn run(process_start: Instant) -> Result<(), String> {
    let rt = BackgroundRuntime::new(BackgroundRuntime::default_worker_threads())
        .map_err(|e| format!("failed to start Tokio runtime: {e}"))?;
    let data_dir = paths::data_dir();
    let (events, mut event_rx) = UiChannel::new();
    start_boot(&rt, data_dir, events);
    let handle = rt.handle();
    log_phase(process_start, "runtime started, boot queued");

    let app = gpui_platform::application();
    log_phase(process_start, "GPUI platform initialized");
    app.run(move |cx: &mut App| {
        log_phase(process_start, "GPUI event loop entered");
        cx.set_global(Runtime(handle));
        cx.on_window_closed(|cx, _window_id| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let bounds = Bounds::centered(None, size(px(1280.0), px(800.0)), cx);
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Phoenix".into()),
                    ..Default::default()
                }),
                app_id: Some(win_os::APP_USER_MODEL_ID.into()),
                ..Default::default()
            },
            move |window, cx| {
                let view = cx.new(|cx: &mut gpui::Context<PhoenixShell>| {
                    cx.spawn(async move |this, cx| {
                        while let Some(event) = event_rx.recv().await {
                            let booted = matches!(event, ShellEvent::Booted { .. });
                            let core_ready = matches!(event, ShellEvent::CoreReady(_));
                            let alive = this.update(cx, |shell: &mut PhoenixShell, cx| {
                                if shell.apply(event) {
                                    cx.notify();
                                }
                                if core_ready {
                                    shell.core_ready(cx);
                                }
                                if booted {
                                    eprintln!(
                                        "[phoenix-gui] boot data applied at {} ms: theme {} | {} tabs | {}",
                                        process_start.elapsed().as_millis(),
                                        shell.theme.label(),
                                        shell.tabs.as_ref().map_or(0, |t| t.model.tabs().len()),
                                        shell.status_line()
                                    );
                                }
                            });
                            if alive.is_err() {
                                break;
                            }
                        }
                    })
                    .detach();
                    cx.on_app_quit(|shell: &mut PhoenixShell, _cx| {
                        shell.flush_tab_save_blocking();
                        async {}
                    })
                    .detach();
                    PhoenixShell::new()
                });
                let weak = view.downgrade();
                window.on_next_frame(move |_window, cx| {
                    let ms = process_start.elapsed().as_millis();
                    eprintln!("[phoenix-gui] first frame presented at {ms} ms after process start");
                    let _ = weak.update(cx, |shell, cx| {
                        shell.first_frame_ms = Some(ms);
                        cx.notify();
                    });
                });
                eprintln!(
                    "[phoenix-gui] window created + initial frame built at {} ms",
                    process_start.elapsed().as_millis()
                );
                view
            },
        );
        // gpui 0.3 opens the window on the next foreground tick and reports failure here.
        cx.spawn(async move |cx| {
            if let Err(error) = opened.await {
                eprintln!("[phoenix-gui] failed to open window: {error:#}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.activate(true);
    });
    drop(rt);
    Ok(())
}
