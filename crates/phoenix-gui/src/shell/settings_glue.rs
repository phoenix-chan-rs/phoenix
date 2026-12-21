//! Settings Modal integration in `PhoenixShell` (Step 5.5).
//!
//! Kept apart from `shell.rs` to minimize merge conflicts.

use std::collections::BTreeMap;

use app_core::service::ImportSummary;
use gpui::{AnyElement, AppContext, Context, Entity, IntoElement, Subscription, Window};
use serde_json::{Map, Value};

use super::PhoenixShell;
use crate::settings_modal::{SettingsEvent, SettingsModalView};
use crate::shortcuts::ShortcutDispatcher;
use crate::theme::ThemeName;

#[derive(Default)]
pub struct SettingsHost {
    view: Option<(Entity<SettingsModalView>, Subscription)>,
    open: bool,
    need_focus: bool,
}

impl PhoenixShell {
    fn ensure_settings_view(&mut self, cx: &mut Context<Self>) -> Entity<SettingsModalView> {
        if let Some((v, _)) = self.settings_host.view.as_ref() {
            return v.clone();
        }
        let palette = self.theme.palette();
        let settings = self.settings.clone();
        let core = self.core.clone();
        let view = cx.new(|cx| {
            SettingsModalView::new(settings, None, BTreeMap::new(), 0, palette, core, cx)
        });
        let sub = cx.subscribe(&view, |shell, _, event: &SettingsEvent, cx| {
            shell.on_settings_event(event, cx);
        });
        self.settings_host.view = Some((view.clone(), sub));
        view
    }

    pub fn settings_is_open(&self) -> bool {
        self.settings_host.open
    }

    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        self.theme_menu_open = false;
        self.boards_modal = None;
        self.settings_host.open = true;
        self.settings_host.need_focus = true;
        let view = self.ensure_settings_view(cx);
        let palette = self.theme.palette();
        view.update(cx, |v, cx| v.set_palette(palette, cx));

        if let Some(core) = self.core.clone() {
            let settings = self.settings.clone();
            let handle = cx.global::<crate::Runtime>().0.clone();
            let task = crate::runtime::spawn_on(&handle, async move {
                let conf = core.get_xt_conf().await.ok().flatten();
                let filters = core.get_filters().await.unwrap_or_default();
                let hidden = core.count_hidden().await.unwrap_or(0);
                (conf, filters, hidden)
            });
            cx.spawn(async move |_, cx| {
                let Ok((conf, filters, hidden)) = task.await else {
                    return;
                };
                let conf_map: Option<Map<String, Value>> =
                    conf.and_then(|v| v.as_object().cloned());
                view.update(cx, |v, cx| {
                    v.sync_from_shell(settings, conf_map.as_ref(), filters, hidden, cx);
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub fn close_settings(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.settings_host.open {
            return false;
        }
        self.settings_host.open = false;
        self.pending_focus = Some(super::PendingFocus::Root);
        cx.notify();
        true
    }

    pub fn on_settings_event(&mut self, event: &SettingsEvent, cx: &mut Context<Self>) {
        match event {
            SettingsEvent::Close => {
                self.close_settings(cx);
            }
            SettingsEvent::SettingsChanged(new_settings, conf) => {
                let cloned = (**new_settings).clone();
                self.persist(
                    "settings",
                    move |s| {
                        *s = cloned.clone();
                    },
                    cx,
                );
                if let Some(core) = self.core.clone() {
                    let val = Value::Object(conf.clone());
                    let handle = cx.global::<crate::Runtime>().0.clone();
                    crate::runtime::spawn_on(&handle, async move {
                        let _ = core.save_xt_conf(val).await;
                    });
                }
                self.sync_watcher_panel(cx);
                cx.notify();
            }
            SettingsEvent::ThemeChanged(theme) => {
                self.theme = *theme;
                self.bump_env();
                cx.notify();
            }
            SettingsEvent::KeybindsChanged(hotkeys) => {
                self.settings.hotkeys = hotkeys.clone();
                self.dispatcher = ShortcutDispatcher::new(&self.settings.hotkeys);
                self.bump_env();
                cx.notify();
            }
            SettingsEvent::FiltersSaved => {
                self.reload_filters(cx);
            }
            SettingsEvent::HiddenCleared => {
                self.bump_env();
                cx.notify();
            }
            SettingsEvent::Imported(summary) => {
                self.reload_after_import(summary, cx);
            }
            SettingsEvent::Toast(msg, err) => {
                self.toast(msg.clone(), *err, cx);
            }
        }
    }

    pub fn reload_after_import(&mut self, summary: &ImportSummary, cx: &mut Context<Self>) {
        self.settings = summary.settings.clone();
        self.theme = ThemeName::from_setting(&self.settings.theme);
        self.dispatcher = ShortcutDispatcher::new(&self.settings.hotkeys);
        self.watched = summary.watched_threads.clone();
        if let Some((v, _)) = self.settings_host.view.as_ref() {
            let palette = self.theme.palette();
            v.update(cx, |view, cx| view.set_palette(palette, cx));
        }
        self.reload_filters(cx);
        self.sync_watcher_panel(cx);
        self.bump_env();
        cx.notify();
    }

    pub fn render_settings_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.settings_host.open {
            return None;
        }
        let view = self.ensure_settings_view(cx);
        if self.settings_host.need_focus {
            self.settings_host.need_focus = false;
            view.update(cx, |v, cx| v.focus_modal(window, cx));
        }
        Some(view.into_any_element())
    }
}
