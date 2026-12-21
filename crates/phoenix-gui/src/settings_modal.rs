//! GPUI Settings Modal (`SettingsModalView`, Step 5.5).
//!
//! Centered modal (~860x640 clamped to viewport) with 7 tabs:
//! Main, Filter, Sauce, Rice, Keybinds, Advanced, and Import / Export.

use std::collections::BTreeMap;

use app_core::filter_ui::{LineKind, field_menu_label};
use app_core::hotkeys::display_key;
use app_core::service::ImportSummary;
use app_core::xt_config::{self, XtStatus};
use gpui::{
    AnyElement, App, AppContext, Context, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder, px,
    rgba,
};
use serde_json::{Map, Value};
use storage::AppSettings;

use crate::settings_model::{
    FILTER_FIELDS, RecordOutcome, SettingsModel, SettingsTab, is_xt_interactive, mask_secret,
    status_badge,
};
use crate::shortcuts::Mods;
use crate::textarea::{TextArea, TextAreaEvent};
use crate::theme::{ThemeName, ThemePalette};
use crate::widgets::{TextInput, TextInputEvent, tooltip};

/// Events emitted by [`SettingsModalView`] to [`crate::shell::PhoenixShell`].
#[derive(Debug, Clone)]
pub enum SettingsEvent {
    Close,
    SettingsChanged(Box<AppSettings>, Map<String, Value>),
    ThemeChanged(ThemeName),
    KeybindsChanged(BTreeMap<String, String>),
    FiltersSaved,
    HiddenCleared,
    Imported(Box<ImportSummary>),
    Toast(String, bool),
}

pub struct SettingsModalView {
    focus: FocusHandle,
    pub model: SettingsModel,
    palette: &'static ThemePalette,
    core: Option<app_core::AppCore>,
    _subs: Vec<Subscription>,

    // Main tab
    main_search_input: Entity<TextInput>,

    // Filter tab
    filter_search_input: Entity<TextInput>,
    filter_new_input: Entity<TextInput>,
    filter_edit_input: Entity<TextInput>,
    filter_raw_area: Entity<TextArea>,
    test_board_input: Entity<TextInput>,
    test_name_input: Entity<TextInput>,
    test_subject_input: Entity<TextInput>,
    test_comment_input: Entity<TextInput>,

    // Sauce tab
    sauce_area: Entity<TextArea>,

    // Rice tab
    boardnav_area: Entity<TextArea>,
    custom_css_area: Entity<TextArea>,

    // Keybinds tab
    keybinds_search_input: Entity<TextInput>,

    // Advanced tab
    time_format_input: Entity<TextInput>,
    file_info_input: Entity<TextInput>,
    backlink_input: Entity<TextInput>,
    image_host_input: Entity<TextInput>,
    pasted_name_input: Entity<TextInput>,
    personas_area: Entity<TextArea>,
    pass_token_input: Entity<TextInput>,
    pass_pin_input: Entity<TextInput>,
}

impl EventEmitter<SettingsEvent> for SettingsModalView {}

impl Focusable for SettingsModalView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl SettingsModalView {
    pub fn new(
        settings: AppSettings,
        stored_conf: Option<&Map<String, Value>>,
        filters: BTreeMap<String, String>,
        hidden_count: u64,
        palette: &'static ThemePalette,
        core: Option<app_core::AppCore>,
        cx: &mut Context<Self>,
    ) -> Self {
        let model = SettingsModel::new(settings.clone(), stored_conf, filters, hidden_count);
        let focus = cx.focus_handle();

        let main_search_input = cx.new(|cx| TextInput::new("Search settings…", palette, cx));
        let filter_search_input = cx.new(|cx| TextInput::new("Search rules…", palette, cx));
        let filter_new_input = cx.new(|cx| {
            TextInput::new(
                "Add rule (e.g. /spam/i;boards:g;reason:spam) + Enter",
                palette,
                cx,
            )
        });
        let filter_edit_input = cx.new(|cx| TextInput::new("Edit rule…", palette, cx));
        let filter_raw_area = cx.new(|cx| {
            let mut ta = TextArea::new("One rule per line…", palette, cx);
            ta.set_text(model.filter_raw(&model.active_filter_field), cx);
            ta
        });

        let test_board_input = cx.new(|cx| {
            let mut t = TextInput::new("board", palette, cx);
            t.set_text(&model.filter_test_input.board, cx);
            t
        });
        let test_name_input = cx.new(|cx| {
            let mut t = TextInput::new("Name", palette, cx);
            t.set_text(&model.filter_test_input.name, cx);
            t
        });
        let test_subject_input = cx.new(|cx| TextInput::new("Subject", palette, cx));
        let test_comment_input = cx.new(|cx| TextInput::new("Comment", palette, cx));

        let sauce_area = cx.new(|cx| {
            let mut ta = TextArea::new("Sauce rules…", palette, cx);
            ta.set_text(&settings.sauces, cx);
            ta
        });

        let boardnav_area = cx.new(|cx| {
            let mut ta = TextArea::new("g v a /pol/ (empty = favorites)", palette, cx);
            ta.set_text(&settings.boardnav, cx);
            ta
        });
        let custom_css_area = cx.new(|cx| {
            let mut ta = TextArea::new("Custom CSS…", palette, cx);
            ta.set_text(&settings.custom_css, cx);
            ta
        });

        let keybinds_search_input = cx.new(|cx| TextInput::new("Search keybinds…", palette, cx));

        let time_format_input = cx.new(|cx| {
            let mut t = TextInput::new("%m/%d/%y(%a)%H:%M:%S", palette, cx);
            t.set_text(&settings.time_format, cx);
            t
        });
        let file_info_input = cx.new(|cx| {
            let mut t = TextInput::new("%l (%s, %r)", palette, cx);
            t.set_text(&settings.file_info_format, cx);
            t
        });
        let backlink_input = cx.new(|cx| {
            let mut t = TextInput::new(">>%id", palette, cx);
            t.set_text(&settings.backlink_format, cx);
            t
        });
        let image_host_input = cx.new(|cx| {
            let mut t = TextInput::new("i.4cdn.org (optional)", palette, cx);
            t.set_text(&settings.image_host, cx);
            t
        });
        let pasted_name_input = cx.new(|cx| {
            let mut t = TextInput::new("file", palette, cx);
            t.set_text(&settings.qr_pasted_name, cx);
            t
        });
        let personas_area = cx.new(|cx| {
            let mut ta = TextArea::new("#options:\"sage\";boards:jp;always", palette, cx);
            ta.set_text(&settings.qr_personas, cx);
            ta
        });
        let pass_token_input = cx.new(|cx| TextInput::new("Pass Token", palette, cx));
        let pass_pin_input = cx.new(|cx| TextInput::new("Pass PIN", palette, cx));

        let mut subs = Vec::new();
        subs.push(cx.subscribe(
            &main_search_input,
            |this, _, e: &TextInputEvent, cx| match e {
                TextInputEvent::Changed(v) => {
                    this.model.main_search = v.clone();
                    cx.notify();
                }
                TextInputEvent::Escape => this.handle_escape(cx),
                TextInputEvent::Submit(_) => {}
            },
        ));
        subs.push(cx.subscribe(
            &filter_search_input,
            |this, _, e: &TextInputEvent, cx| match e {
                TextInputEvent::Changed(v) => {
                    this.model.filter_search = v.clone();
                    cx.notify();
                }
                TextInputEvent::Escape => this.handle_escape(cx),
                TextInputEvent::Submit(_) => {}
            },
        ));
        subs.push(cx.subscribe(
            &filter_new_input,
            |this, input, e: &TextInputEvent, cx| match e {
                TextInputEvent::Changed(v) => {
                    this.model.filter_new_rule = v.clone();
                    this.model.filter_error = None;
                    cx.notify();
                }
                TextInputEvent::Submit(v) => {
                    let field = this.model.active_filter_field.clone();
                    if this.model.add_filter_rule(&field, v).is_ok() {
                        input.update(cx, |i, cx| i.set_text("", cx));
                        this.sync_filter_raw_area(cx);
                    }
                    cx.notify();
                }
                TextInputEvent::Escape => this.handle_escape(cx),
            },
        ));
        subs.push(cx.subscribe(
            &filter_edit_input,
            |this, _, e: &TextInputEvent, cx| match e {
                TextInputEvent::Submit(v) => {
                    if let Some(idx) = this.model.filter_editing_line {
                        let field = this.model.active_filter_field.clone();
                        if this.model.edit_filter_line(&field, idx, v).is_ok() {
                            this.sync_filter_raw_area(cx);
                        }
                        cx.notify();
                    }
                }
                TextInputEvent::Escape => {
                    this.model.filter_editing_line = None;
                    cx.notify();
                }
                TextInputEvent::Changed(_) => {}
            },
        ));
        subs.push(
            cx.subscribe(&filter_raw_area, |this, _, e: &TextAreaEvent, cx| {
                let TextAreaEvent::Changed(v) = e;
                let field = this.model.active_filter_field.clone();
                this.model.set_filter_raw(&field, v.clone());
                cx.notify();
            }),
        );
        subs.push(
            cx.subscribe(&test_board_input, |this, _, e: &TextInputEvent, cx| {
                if let TextInputEvent::Changed(v) = e {
                    this.model.filter_test_input.board = v.clone();
                    cx.notify();
                }
            }),
        );
        subs.push(
            cx.subscribe(&test_name_input, |this, _, e: &TextInputEvent, cx| {
                if let TextInputEvent::Changed(v) = e {
                    this.model.filter_test_input.name = v.clone();
                    cx.notify();
                }
            }),
        );
        subs.push(
            cx.subscribe(&test_subject_input, |this, _, e: &TextInputEvent, cx| {
                if let TextInputEvent::Changed(v) = e {
                    this.model.filter_test_input.subject = v.clone();
                    cx.notify();
                }
            }),
        );
        subs.push(
            cx.subscribe(&test_comment_input, |this, _, e: &TextInputEvent, cx| {
                if let TextInputEvent::Changed(v) = e {
                    this.model.filter_test_input.comment = v.clone();
                    cx.notify();
                }
            }),
        );
        subs.push(cx.subscribe(&sauce_area, |this, _, e: &TextAreaEvent, cx| {
            let TextAreaEvent::Changed(v) = e;
            this.model.set_sauce_text(v.clone());
            this.emit_settings_changed(cx);
        }));
        subs.push(
            cx.subscribe(&boardnav_area, |this, _, e: &TextAreaEvent, cx| {
                let TextAreaEvent::Changed(v) = e;
                this.model.set_boardnav(v.clone());
                this.emit_settings_changed(cx);
            }),
        );
        subs.push(
            cx.subscribe(&custom_css_area, |this, _, e: &TextAreaEvent, cx| {
                let TextAreaEvent::Changed(v) = e;
                this.model.set_custom_css(v.clone());
                this.emit_settings_changed(cx);
            }),
        );
        subs.push(cx.subscribe(
            &keybinds_search_input,
            |this, _, e: &TextInputEvent, cx| match e {
                TextInputEvent::Changed(v) => {
                    this.model.keybinds_search = v.clone();
                    cx.notify();
                }
                TextInputEvent::Escape => this.handle_escape(cx),
                TextInputEvent::Submit(_) => {}
            },
        ));
        subs.push(
            cx.subscribe(&time_format_input, |this, _, e: &TextInputEvent, cx| {
                if let TextInputEvent::Changed(v) = e {
                    this.model.set_time_format(v.clone());
                    this.emit_settings_changed(cx);
                }
            }),
        );
        subs.push(
            cx.subscribe(&file_info_input, |this, _, e: &TextInputEvent, cx| {
                if let TextInputEvent::Changed(v) = e {
                    this.model.set_file_info_format(v.clone());
                    this.emit_settings_changed(cx);
                }
            }),
        );
        subs.push(
            cx.subscribe(&backlink_input, |this, _, e: &TextInputEvent, cx| {
                if let TextInputEvent::Changed(v) = e {
                    this.model.set_backlink_format(v.clone());
                    this.emit_settings_changed(cx);
                }
            }),
        );
        subs.push(
            cx.subscribe(&image_host_input, |this, _, e: &TextInputEvent, cx| {
                if let TextInputEvent::Changed(v) = e {
                    this.model.settings.image_host = v.clone();
                    this.model.sync_conf_from_settings();
                    this.emit_settings_changed(cx);
                }
            }),
        );
        subs.push(
            cx.subscribe(&pasted_name_input, |this, _, e: &TextInputEvent, cx| {
                if let TextInputEvent::Changed(v) = e {
                    this.model.settings.qr_pasted_name = v.clone();
                    this.model.sync_conf_from_settings();
                    this.emit_settings_changed(cx);
                }
            }),
        );
        subs.push(
            cx.subscribe(&personas_area, |this, _, e: &TextAreaEvent, cx| {
                let TextAreaEvent::Changed(v) = e;
                this.model.set_qr_personas(v.clone());
                this.emit_settings_changed(cx);
            }),
        );
        subs.push(
            cx.subscribe(&pass_token_input, |this, _, e: &TextInputEvent, cx| {
                if let TextInputEvent::Changed(v) = e {
                    this.model.pass_token = v.clone();
                    cx.notify();
                }
            }),
        );
        subs.push(
            cx.subscribe(&pass_pin_input, |this, _, e: &TextInputEvent, cx| {
                if let TextInputEvent::Changed(v) = e {
                    this.model.pass_pin = v.clone();
                    cx.notify();
                }
            }),
        );

        Self {
            focus,
            model,
            palette,
            core,
            _subs: subs,
            main_search_input,
            filter_search_input,
            filter_new_input,
            filter_edit_input,
            filter_raw_area,
            test_board_input,
            test_name_input,
            test_subject_input,
            test_comment_input,
            sauce_area,
            boardnav_area,
            custom_css_area,
            keybinds_search_input,
            time_format_input,
            file_info_input,
            backlink_input,
            image_host_input,
            pasted_name_input,
            personas_area,
            pass_token_input,
            pass_pin_input,
        }
    }

    pub fn focus_modal(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus, cx);
    }

    pub fn set_palette(&mut self, palette: &'static ThemePalette, cx: &mut Context<Self>) {
        self.palette = palette;
        for input in [
            &self.main_search_input,
            &self.filter_search_input,
            &self.filter_new_input,
            &self.filter_edit_input,
            &self.test_board_input,
            &self.test_name_input,
            &self.test_subject_input,
            &self.test_comment_input,
            &self.keybinds_search_input,
            &self.time_format_input,
            &self.file_info_input,
            &self.backlink_input,
            &self.image_host_input,
            &self.pasted_name_input,
            &self.pass_token_input,
            &self.pass_pin_input,
        ] {
            input.update(cx, |i, _| i.set_palette(palette));
        }
        for area in [
            &self.filter_raw_area,
            &self.sauce_area,
            &self.boardnav_area,
            &self.custom_css_area,
            &self.personas_area,
        ] {
            area.update(cx, |a, _| a.set_palette(palette));
        }
        cx.notify();
    }

    pub fn sync_from_shell(
        &mut self,
        settings: AppSettings,
        stored_conf: Option<&Map<String, Value>>,
        filters: BTreeMap<String, String>,
        hidden_count: u64,
        cx: &mut Context<Self>,
    ) {
        let tab = self.model.active_tab;
        let field = self.model.active_filter_field.clone();
        self.model = SettingsModel::new(settings.clone(), stored_conf, filters, hidden_count);
        self.model.active_tab = tab;
        self.model.active_filter_field = field;
        self.sauce_area
            .update(cx, |a, cx| a.set_text(&settings.sauces, cx));
        self.boardnav_area
            .update(cx, |a, cx| a.set_text(&settings.boardnav, cx));
        self.custom_css_area
            .update(cx, |a, cx| a.set_text(&settings.custom_css, cx));
        self.time_format_input
            .update(cx, |t, cx| t.set_text(&settings.time_format, cx));
        self.file_info_input
            .update(cx, |t, cx| t.set_text(&settings.file_info_format, cx));
        self.backlink_input
            .update(cx, |t, cx| t.set_text(&settings.backlink_format, cx));
        self.image_host_input
            .update(cx, |t, cx| t.set_text(&settings.image_host, cx));
        self.pasted_name_input
            .update(cx, |t, cx| t.set_text(&settings.qr_pasted_name, cx));
        self.personas_area
            .update(cx, |a, cx| a.set_text(&settings.qr_personas, cx));
        self.sync_filter_raw_area(cx);
        cx.notify();
    }

    fn sync_filter_raw_area(&self, cx: &mut Context<Self>) {
        let raw = self
            .model
            .filter_raw(&self.model.active_filter_field)
            .to_owned();
        self.filter_raw_area
            .update(cx, |a, cx| a.set_text(&raw, cx));
    }

    fn emit_settings_changed(&self, cx: &mut Context<Self>) {
        cx.emit(SettingsEvent::SettingsChanged(
            Box::new(self.model.settings.clone()),
            self.model.xt_conf.clone(),
        ));
    }

    fn emit_keybinds_changed(&self, cx: &mut Context<Self>) {
        cx.emit(SettingsEvent::KeybindsChanged(
            self.model.settings.hotkeys.clone(),
        ));
        self.emit_settings_changed(cx);
    }

    pub fn handle_escape(&mut self, cx: &mut Context<Self>) {
        if self.model.cancel_recording() {
            cx.notify();
            return;
        }
        if self.model.filter_editing_line.take().is_some() {
            cx.notify();
            return;
        }
        cx.emit(SettingsEvent::Close);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let mods = Mods {
            ctrl: ks.modifiers.control,
            alt: ks.modifiers.alt,
            shift: ks.modifiers.shift,
            meta: ks.modifiers.platform,
        };
        if self.model.recording_action.is_some() {
            match self.model.record_key(&ks.key, mods) {
                RecordOutcome::Bound(_) => {
                    self.emit_keybinds_changed(cx);
                    cx.notify();
                }
                RecordOutcome::Cancelled | RecordOutcome::Ignored => {
                    cx.notify();
                }
                RecordOutcome::NotRecording => {}
            }
            cx.stop_propagation();
            return;
        }
        if ks.key == "escape" && !mods.ctrl && !mods.alt && !mods.shift && !mods.meta {
            self.handle_escape(cx);
            cx.stop_propagation();
        }
    }

    fn save_filters(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.core.clone() else {
            cx.emit(SettingsEvent::Toast("Engine not ready yet".into(), true));
            return;
        };
        let filters = self.model.filters.clone();
        let handle = cx.global::<crate::Runtime>().0.clone();
        let task =
            crate::runtime::spawn_on(&handle, async move { core.save_filters(filters).await });
        cx.spawn(async move |this, cx| {
            let res = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |_, cx| match res {
                Ok(_) => {
                    cx.emit(SettingsEvent::FiltersSaved);
                    cx.emit(SettingsEvent::Toast("Filters saved".into(), false));
                }
                Err(e) => {
                    cx.emit(SettingsEvent::Toast(
                        format!("Save filters failed: {e}"),
                        true,
                    ));
                }
            });
        })
        .detach();
    }

    fn clear_hidden(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.core.clone() else {
            return;
        };
        let handle = cx.global::<crate::Runtime>().0.clone();
        let task = crate::runtime::spawn_on(&handle, async move { core.clear_hidden().await });
        cx.spawn(async move |this, cx| {
            let res = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |view, cx| match res {
                Ok(n) => {
                    view.model.hidden_count = 0;
                    cx.emit(SettingsEvent::HiddenCleared);
                    cx.emit(SettingsEvent::Toast(
                        format!("Cleared {n} hidden items"),
                        false,
                    ));
                    cx.notify();
                }
                Err(e) => {
                    cx.emit(SettingsEvent::Toast(
                        format!("Clear hidden failed: {e}"),
                        true,
                    ));
                }
            });
        })
        .detach();
    }

    fn reset_all_xt(&mut self, cx: &mut Context<Self>) {
        let (conf, reset_s) =
            xt_config::reset_conf(Some(&self.model.xt_conf), &self.model.settings);
        self.model.xt_conf = conf;
        self.model.settings = reset_s.clone();
        let theme = self.model.theme();
        self.set_palette(theme.palette(), cx);
        self.sauce_area
            .update(cx, |a, cx| a.set_text(&reset_s.sauces, cx));
        self.boardnav_area
            .update(cx, |a, cx| a.set_text(&reset_s.boardnav, cx));
        self.custom_css_area
            .update(cx, |a, cx| a.set_text(&reset_s.custom_css, cx));
        cx.emit(SettingsEvent::ThemeChanged(theme));
        cx.emit(SettingsEvent::KeybindsChanged(reset_s.hotkeys.clone()));
        self.emit_settings_changed(cx);
        cx.emit(SettingsEvent::Toast(
            "Settings reset to defaults".into(),
            false,
        ));
        cx.notify();
    }

    fn import_json(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.core.clone() else {
            return;
        };
        let dialog = rfd::AsyncFileDialog::new()
            .set_title("Import 4chan X / XT or Phoenix Settings")
            .add_filter("JSON", &["json"])
            .add_filter("All files", &["*"]);
        let handle = cx.global::<crate::Runtime>().0.clone();
        cx.spawn(async move |this, cx| {
            let Some(file) = dialog.pick_file().await else {
                return;
            };
            let path = file.path().to_path_buf();
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("settings.json")
                .to_owned();
            let h2 = handle.clone();
            let task = crate::runtime::spawn_on(&handle, async move {
                h2.spawn_blocking(move || core.import_settings_file(&path))
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r)
            });
            let res = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |view, cx| match res {
                Ok(summary) => {
                    view.model.settings = summary.settings.clone();
                    view.model.filters = summary.filters.clone();
                    view.model.sync_conf_from_settings();
                    view.model.last_import_summary = Some((name.clone(), summary.clone()));
                    let theme = ThemeName::from_setting(&summary.settings.theme);
                    view.set_palette(theme.palette(), cx);
                    cx.emit(SettingsEvent::Imported(Box::new(summary)));
                    cx.emit(SettingsEvent::Toast(
                        format!("Imported settings from {name}"),
                        false,
                    ));
                    cx.notify();
                }
                Err(e) => {
                    view.model.last_export_status = Some((format!("Import failed: {e}"), true));
                    cx.emit(SettingsEvent::Toast(format!("Import failed: {e}"), true));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn export_xt_json(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.core.clone() else {
            return;
        };
        let include_history = self.model.export_include_history;
        let handle = cx.global::<crate::Runtime>().0.clone();
        let dialog = rfd::AsyncFileDialog::new()
            .set_title("Export 4chan XT JSON")
            .set_file_name("4chan-xt-settings.json")
            .add_filter("JSON", &["json"]);
        cx.spawn(async move |this, cx| {
            let Some(file) = dialog.save_file().await else {
                return;
            };
            let path = file.path().to_path_buf();
            let h2 = handle.clone();
            let task = crate::runtime::spawn_on(&handle, async move {
                h2.spawn_blocking(move || {
                    let json = core.export_4chan_xt_json(Some(include_history))?;
                    app_core::service::save_export_file(&path, &json)?;
                    Ok::<_, String>(path.display().to_string())
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r)
            });
            let res = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |view, cx| match res {
                Ok(dest) => {
                    let msg = format!("Exported 4chan XT JSON to {dest}");
                    view.model.last_export_status = Some((msg.clone(), false));
                    cx.emit(SettingsEvent::Toast(msg, false));
                    cx.notify();
                }
                Err(e) => {
                    let msg = format!("Export failed: {e}");
                    view.model.last_export_status = Some((msg.clone(), true));
                    cx.emit(SettingsEvent::Toast(msg, true));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn export_phoenix_json(&mut self, cx: &mut Context<Self>) {
        let Some(core) = self.core.clone() else {
            return;
        };
        let handle = cx.global::<crate::Runtime>().0.clone();
        let dialog = rfd::AsyncFileDialog::new()
            .set_title("Export Phoenix Settings JSON")
            .set_file_name("phoenix-settings.json")
            .add_filter("JSON", &["json"]);
        cx.spawn(async move |this, cx| {
            let Some(file) = dialog.save_file().await else {
                return;
            };
            let path = file.path().to_path_buf();
            let h2 = handle.clone();
            let task = crate::runtime::spawn_on(&handle, async move {
                h2.spawn_blocking(move || {
                    let json = core.export_settings_json()?;
                    app_core::service::save_export_file(&path, &json)?;
                    Ok::<_, String>(path.display().to_string())
                })
                .await
                .map_err(|e| e.to_string())
                .and_then(|r| r)
            });
            let res = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            let _ = this.update(cx, |view, cx| match res {
                Ok(dest) => {
                    let msg = format!("Exported Phoenix JSON to {dest}");
                    view.model.last_export_status = Some((msg.clone(), false));
                    cx.emit(SettingsEvent::Toast(msg, false));
                    cx.notify();
                }
                Err(e) => {
                    let msg = format!("Export failed: {e}");
                    view.model.last_export_status = Some((msg.clone(), true));
                    cx.emit(SettingsEvent::Toast(msg, true));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn btn(
        &self,
        id: impl Into<gpui::ElementId>,
        label: impl Into<SharedString>,
    ) -> gpui::Stateful<gpui::Div> {
        let p = self.palette;
        div()
            .id(id)
            .px(px(7.0))
            .py(px(2.0))
            .border_1()
            .border_color(p.border_input.to_gpui())
            .rounded(px(3.0))
            .bg(p.bg_button.to_gpui())
            .text_color(p.text_primary.to_gpui())
            .cursor_pointer()
            .hover(|s| s.bg(p.bg_hover.to_gpui()))
            .child(label.into())
    }

    fn render_main_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let sections = self.model.filtered_main_sections();

        let top_bar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .pb(px(6.0))
            .child(
                div()
                    .flex_1()
                    .h(px(24.0))
                    .child(self.main_search_input.clone()),
            )
            .child(
                div()
                    .text_color(p.text_muted.to_gpui())
                    .child(format!("Hidden: {}", self.model.hidden_count)),
            )
            .child(
                self.btn("settings-clear-hidden", "Clear Hidden")
                    .on_click(cx.listener(|this, _, _, cx| this.clear_hidden(cx))),
            )
            .child(
                self.btn("settings-reset-xt", "Reset Defaults")
                    .on_click(cx.listener(|this, _, _, cx| this.reset_all_xt(cx))),
            );

        let mut list = div()
            .id("settings-main-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .pr(px(4.0));

        if sections.is_empty() {
            list = list.child(
                div()
                    .text_color(p.text_muted.to_gpui())
                    .child("No settings match your search."),
            );
        }

        for sec in sections {
            let mut box_el = div()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .p(px(6.0))
                .border_1()
                .border_color(p.border_subtle.to_gpui())
                .bg(p.bg_surface.to_gpui())
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_color(p.text_subject.to_gpui())
                        .pb(px(2.0))
                        .child(sec.section.title),
                );

            for opt in sec.visible_options() {
                let interactive = is_xt_interactive(opt.status);
                let checked = match opt.status {
                    XtStatus::On => true,
                    XtStatus::Na => false,
                    _ => self.model.xt_bool(opt),
                };
                let key = opt.key;
                let def = opt.def;
                let indent = f32::from(opt.depth) * 18.0;
                let tip = match opt.note {
                    Some(n) => format!("{}\nNote: {n}", opt.desc),
                    None => opt.desc.to_owned(),
                };

                let mut row = div()
                    .id(("xt-opt", key.as_ptr() as usize))
                    .pl(px(indent))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .py(px(1.5))
                    .tooltip(tooltip(tip, p));

                if interactive {
                    row = row
                        .cursor_pointer()
                        .hover(|s| s.bg(p.bg_hover.to_gpui()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.model.toggle_xt_bool(key, def);
                            this.emit_settings_changed(cx);
                            cx.notify();
                        }));
                }

                row = row
                    .child(
                        div()
                            .w(px(14.0))
                            .text_color(if interactive {
                                p.text_primary.to_gpui()
                            } else {
                                p.text_muted.to_gpui()
                            })
                            .child(if checked { "☑" } else { "☐" }),
                    )
                    .child(
                        div()
                            .text_color(if interactive {
                                p.text_primary.to_gpui()
                            } else {
                                p.text_muted.to_gpui()
                            })
                            .child(opt.key),
                    );

                if let Some(badge) = status_badge(opt.status) {
                    row = row.child(
                        div()
                            .px(px(4.0))
                            .rounded(px(2.0))
                            .bg(p.bg_elevated.to_gpui())
                            .text_size(px(10.0))
                            .text_color(p.text_muted.to_gpui())
                            .child(badge),
                    );
                }

                box_el = box_el.child(row);
            }
            list = list.child(box_el);
        }

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(top_bar)
            .child(list)
            .into_any_element()
    }

    fn render_filter_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let active_field = &self.model.active_filter_field;

        let mut field_tabs = div().flex().flex_row().flex_wrap().gap(px(3.0)).pb(px(6.0));
        for &field in FILTER_FIELDS {
            let active = field == active_field;
            let counts = self.model.filter_counts(field);
            let label = if counts.enabled > 0 {
                format!("{} ({})", field_menu_label(field), counts.enabled)
            } else {
                field_menu_label(field).to_owned()
            };
            let f_owned = field.to_owned();
            field_tabs = field_tabs.child(
                div()
                    .id(("filter-field", field.as_ptr() as usize))
                    .px(px(6.0))
                    .py(px(2.0))
                    .border_1()
                    .border_color(if active {
                        p.border_highlight.to_gpui()
                    } else {
                        p.border_input.to_gpui()
                    })
                    .rounded(px(3.0))
                    .bg(if active {
                        p.bg_hover.to_gpui()
                    } else {
                        p.bg_button.to_gpui()
                    })
                    .text_size(px(11.0))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.model.active_filter_field = f_owned.clone();
                        this.model.filter_editing_line = None;
                        this.model.filter_error = None;
                        this.sync_filter_raw_area(cx);
                        cx.notify();
                    }))
                    .child(label),
            );
        }

        let controls = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .pb(px(6.0))
            .child(
                div()
                    .flex_1()
                    .h(px(24.0))
                    .child(self.filter_search_input.clone()),
            )
            .child(
                self.btn(
                    "filter-raw-toggle",
                    if self.model.filter_raw_mode {
                        "Structured Mode"
                    } else {
                        "Raw Text"
                    },
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.model.filter_raw_mode = !this.model.filter_raw_mode;
                    if this.model.filter_raw_mode {
                        this.sync_filter_raw_area(cx);
                    }
                    cx.notify();
                })),
            )
            .child(
                self.btn("filter-save-btn", "Save Filters")
                    .on_click(cx.listener(|this, _, _, cx| this.save_filters(cx))),
            );

        let editor: AnyElement = if self.model.filter_raw_mode {
            div()
                .flex_1()
                .min_h(px(160.0))
                .border_1()
                .border_color(p.border_input.to_gpui())
                .child(self.filter_raw_area.clone())
                .into_any_element()
        } else {
            let lines = self.model.filtered_rule_lines(active_field);
            let mut list = div()
                .id("filter-rules-scroll")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .p(px(4.0))
                .border_1()
                .border_color(p.border_subtle.to_gpui())
                .bg(p.bg_surface.to_gpui());

            if lines.is_empty() {
                list = list.child(
                    div()
                        .text_color(p.text_muted.to_gpui())
                        .child("No rules in this field yet."),
                );
            }

            for line in lines {
                let idx = line.index;
                let enabled = line.kind == LineKind::Rule;
                let is_comment = line.kind == LineKind::Comment;
                let editing = self.model.filter_editing_line == Some(idx);

                let mut row = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .py(px(2.0))
                    .px(px(4.0))
                    .bg(p.bg_elevated.to_gpui())
                    .rounded(px(2.0));

                if !is_comment {
                    row = row.child(
                        div()
                            .id(("filter-toggle", idx))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let field = this.model.active_filter_field.clone();
                                this.model.toggle_filter_line(&field, idx);
                                this.sync_filter_raw_area(cx);
                                cx.notify();
                            }))
                            .child(if enabled { "☑" } else { "☐" }),
                    );
                }

                if editing {
                    row = row
                        .child(
                            div()
                                .flex_1()
                                .h(px(22.0))
                                .child(self.filter_edit_input.clone()),
                        )
                        .child(
                            self.btn(("filter-edit-save", idx), "Apply")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let val = this.filter_edit_input.read(cx).text().to_owned();
                                    let field = this.model.active_filter_field.clone();
                                    if this.model.edit_filter_line(&field, idx, &val).is_ok() {
                                        this.sync_filter_raw_area(cx);
                                    }
                                    cx.notify();
                                })),
                        );
                } else {
                    let text_color = match line.kind {
                        LineKind::Invalid => p.text_error.to_gpui(),
                        LineKind::Disabled | LineKind::Comment => p.text_muted.to_gpui(),
                        _ => p.text_primary.to_gpui(),
                    };
                    let txt = line.text.clone();
                    row = row
                        .child(
                            div()
                                .flex_1()
                                .overflow_hidden()
                                .text_color(text_color)
                                .child(line.text.clone()),
                        )
                        .when_some(line.error, |d, err| {
                            d.child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(p.text_error.to_gpui())
                                    .child(err),
                            )
                        })
                        .child(self.btn(("filter-edit", idx), "Edit").on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.model.filter_editing_line = Some(idx);
                                this.filter_edit_input.update(cx, |i, cx| {
                                    i.set_text(&txt, cx);
                                    i.focus(window, cx);
                                });
                                cx.notify();
                            },
                        )));
                }

                row = row.child(self.btn(("filter-del", idx), "✕").on_click(cx.listener(
                    move |this, _, _, cx| {
                        let field = this.model.active_filter_field.clone();
                        this.model.delete_filter_line(&field, idx);
                        this.sync_filter_raw_area(cx);
                        cx.notify();
                    },
                )));

                list = list.child(row);
            }

            let add_bar = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .pt(px(4.0))
                .child(
                    div()
                        .flex_1()
                        .h(px(24.0))
                        .child(self.filter_new_input.clone()),
                )
                .child(
                    self.btn("filter-add-btn", "+ Add Rule")
                        .on_click(cx.listener(|this, _, _, cx| {
                            let val = this.filter_new_input.read(cx).text().to_owned();
                            let field = this.model.active_filter_field.clone();
                            if this.model.add_filter_rule(&field, &val).is_ok() {
                                this.filter_new_input.update(cx, |i, cx| i.set_text("", cx));
                                this.sync_filter_raw_area(cx);
                            }
                            cx.notify();
                        })),
                );

            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(list)
                .child(add_bar)
                .when_some(self.model.filter_error.clone(), |d, err| {
                    d.child(div().text_color(p.text_error.to_gpui()).child(err))
                })
                .into_any_element()
        };

        let test_res = self.model.test_filters();
        let tester = div()
            .mt(px(6.0))
            .p(px(6.0))
            .border_1()
            .border_color(p.border_subtle.to_gpui())
            .bg(p.bg_surface.to_gpui())
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .child("Live Filter Tester (XtFilterEngine)"),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(4.0))
                    .items_center()
                    .child(
                        div()
                            .w(px(64.0))
                            .h(px(22.0))
                            .child(self.test_board_input.clone()),
                    )
                    .child(
                        div()
                            .w(px(120.0))
                            .h(px(22.0))
                            .child(self.test_name_input.clone()),
                    )
                    .child(
                        div()
                            .w(px(140.0))
                            .h(px(22.0))
                            .child(self.test_subject_input.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h(px(22.0))
                            .child(self.test_comment_input.clone()),
                    )
                    .child(
                        div()
                            .id("filter-test-op")
                            .cursor_pointer()
                            .px(px(4.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.model.filter_test_input.is_op =
                                    !this.model.filter_test_input.is_op;
                                cx.notify();
                            }))
                            .child(if self.model.filter_test_input.is_op {
                                "☑ OP"
                            } else {
                                "☐ OP"
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.0))
                    .items_center()
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_color(if test_res.matched {
                                p.text_subject.to_gpui()
                            } else {
                                p.text_muted.to_gpui()
                            })
                            .child(format!("Result: {}", test_res.action)),
                    )
                    .when_some(test_res.reason, |d, r| {
                        d.child(
                            div()
                                .text_color(p.text_muted.to_gpui())
                                .child(format!("Reason: {r}")),
                        )
                    })
                    .when(!test_res.matched_rules.is_empty(), |d| {
                        d.child(
                            div()
                                .text_color(p.text_muted.to_gpui())
                                .child(format!("Matched: {}", test_res.matched_rules.join(" | "))),
                        )
                    }),
            );

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(field_tabs)
            .child(controls)
            .child(editor)
            .child(tester)
            .into_any_element()
    }

    fn render_sauce_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_color(p.text_muted.to_gpui())
                            .child("Sauce links appear after file info (%IMG, %URL, %TURL, %MD5, %sMD5, %hMD5, %name, %board)."),
                    )
                    .child(
                        self.btn("sauce-reset-btn", "Reset to Default Sauces")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.model.reset_sauces();
                                let def = this.model.sauce_text().to_owned();
                                this.sauce_area.update(cx, |a, cx| a.set_text(&def, cx));
                                this.emit_settings_changed(cx);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_1()
                    .border_color(p.border_input.to_gpui())
                    .child(self.sauce_area.clone()),
            )
            .into_any_element()
    }

    fn render_rice_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let current_theme = self.model.theme();

        let theme_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(div().w(px(120.0)).child("Theme:"))
            .children(ThemeName::ALL.into_iter().map(|t| {
                let active = t == current_theme;
                div()
                    .id(("rice-theme", t as usize))
                    .px(px(8.0))
                    .py(px(3.0))
                    .border_1()
                    .border_color(if active {
                        p.border_highlight.to_gpui()
                    } else {
                        p.border_input.to_gpui()
                    })
                    .rounded(px(3.0))
                    .bg(if active {
                        p.bg_hover.to_gpui()
                    } else {
                        p.bg_button.to_gpui()
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.model.set_theme(t);
                        this.set_palette(t.palette(), cx);
                        cx.emit(SettingsEvent::ThemeChanged(t));
                        this.emit_settings_changed(cx);
                    }))
                    .child(t.label())
            }));

        let font_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(div().w(px(120.0)).child("Font size:"))
            .child(
                self.btn("rice-font-dec", "−")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let next = this.model.font_size_px - 1.0;
                        this.model.set_font_size_px(next);
                        cx.notify();
                    })),
            )
            .child(div().child(format!("{:.1} px", self.model.font_size_px)))
            .child(
                self.btn("rice-font-inc", "+")
                    .on_click(cx.listener(|this, _, _, cx| {
                        let next = this.model.font_size_px + 1.0;
                        this.model.set_font_size_px(next);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("rice-compact")
                    .ml(px(16.0))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.model.compact_spacing = !this.model.compact_spacing;
                        cx.notify();
                    }))
                    .child(if self.model.compact_spacing {
                        "☑ Compact spacing"
                    } else {
                        "☐ Compact spacing"
                    }),
            );

        div()
            .id("settings-rice-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(theme_row)
            .child(font_row)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .child("Custom Board Navigation (boardnav)"),
                    )
                    .child(
                        div()
                            .h(px(90.0))
                            .border_1()
                            .border_color(p.border_input.to_gpui())
                            .child(self.boardnav_area.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id("rice-custom-css-toggle")
                            .cursor_pointer()
                            .font_weight(FontWeight::BOLD)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let on = !this.model.settings.enable_custom_css;
                                this.model.set_enable_custom_css(on);
                                this.emit_settings_changed(cx);
                                cx.notify();
                            }))
                            .child(if self.model.settings.enable_custom_css {
                                "☑ Enable Custom CSS"
                            } else {
                                "☐ Enable Custom CSS"
                            }),
                    )
                    .child(
                        div()
                            .h(px(140.0))
                            .border_1()
                            .border_color(p.border_input.to_gpui())
                            .child(self.custom_css_area.clone()),
                    ),
            )
            .into_any_element()
    }

    fn render_keybinds_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let actions = self.model.filtered_hotkey_actions();
        let bindings = self.model.effective_bindings();

        let top_bar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .pb(px(6.0))
            .child(
                div()
                    .flex_1()
                    .h(px(24.0))
                    .child(self.keybinds_search_input.clone()),
            )
            .child(
                div()
                    .text_color(p.text_muted.to_gpui())
                    .child(format!("{} actions", actions.len())),
            )
            .child(
                self.btn("keybinds-reset-all", "Reset All Defaults")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.model.reset_all_hotkeys();
                        this.emit_keybinds_changed(cx);
                        cx.notify();
                    })),
            );

        let mut list = div()
            .id("settings-keybinds-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .pr(px(4.0));

        for action in actions {
            let id = action.id;
            let recording = self.model.recording_action == Some(id);
            let cur = bindings.get(id).map_or("", String::as_str);
            let is_default = cur == action.default_key;
            let conflicts = self.model.conflicts_for(id);

            let key_label = if recording {
                "Press key…".to_owned()
            } else {
                display_key(cur)
            };

            let mut row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .px(px(6.0))
                .py(px(3.0))
                .bg(p.bg_surface.to_gpui())
                .border_1()
                .border_color(if !conflicts.is_empty() {
                    p.text_error.to_gpui()
                } else {
                    p.border_subtle.to_gpui()
                })
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .child(div().font_weight(FontWeight::BOLD).child(action.id))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(p.text_muted.to_gpui())
                                .child(action.description),
                        ),
                );

            if !conflicts.is_empty() {
                row = row.child(
                    div()
                        .px(px(4.0))
                        .text_size(px(10.0))
                        .text_color(p.text_error.to_gpui())
                        .child(format!("Conflict: {}", conflicts.join(", "))),
                );
            }

            row = row
                .child(
                    div()
                        .id(("kb-record", id.as_ptr() as usize))
                        .min_w(px(110.0))
                        .px(px(8.0))
                        .py(px(2.0))
                        .border_1()
                        .border_color(if recording {
                            p.border_highlight.to_gpui()
                        } else {
                            p.border_input.to_gpui()
                        })
                        .rounded(px(3.0))
                        .bg(if recording {
                            p.bg_hover.to_gpui()
                        } else {
                            p.bg_button.to_gpui()
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.model.recording_action == Some(id) {
                                this.model.cancel_recording();
                            } else {
                                this.model.start_recording(id);
                                window.focus(&this.focus, cx);
                            }
                            cx.notify();
                        }))
                        .child(key_label),
                )
                .child(
                    self.btn(("kb-clear", id.as_ptr() as usize), "Clear")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.model.clear_hotkey(id);
                            this.emit_keybinds_changed(cx);
                            cx.notify();
                        })),
                )
                .when(!is_default, |d| {
                    d.child(
                        self.btn(("kb-reset", id.as_ptr() as usize), "Reset")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.model.reset_hotkey(id);
                                this.emit_keybinds_changed(cx);
                                cx.notify();
                            })),
                    )
                });

            list = list.child(row);
        }

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(top_bar)
            .child(list)
            .into_any_element()
    }

    fn render_advanced_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let s = &self.model.settings;

        let stepper = |id: &'static str,
                       label: &'static str,
                       value_str: String,
                       on_dec: fn(&mut Self, &mut Context<Self>),
                       on_inc: fn(&mut Self, &mut Context<Self>)| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(div().w(px(200.0)).child(label))
                .child(
                    self.btn((id, 0usize), "−")
                        .on_click(cx.listener(move |this, _, _, cx| on_dec(this, cx))),
                )
                .child(div().min_w(px(70.0)).child(value_str))
                .child(
                    self.btn((id, 1usize), "+")
                        .on_click(cx.listener(move |this, _, _, cx| on_inc(this, cx))),
                )
        };

        let text_row = |label: &'static str, input: &Entity<TextInput>| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(div().w(px(200.0)).child(label))
                .child(div().flex_1().h(px(24.0)).child(input.clone()))
        };

        div()
            .id("settings-adv-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .pr(px(4.0))
            .child(text_row("Time Format:", &self.time_format_input))
            .child(text_row("File Info Format:", &self.file_info_input))
            .child(text_row("Backlink Format:", &self.backlink_input))
            .child(text_row("Override Image Host:", &self.image_host_input))
            .child(text_row("Pasted Filename:", &self.pasted_name_input))
            .child(stepper(
                "adv-updater",
                "Thread Updater Interval:",
                format!("{} s", s.auto_update_secs),
                |this, cx| {
                    let v = this.model.settings.auto_update_secs.saturating_sub(5);
                    this.model.set_auto_update_secs(v);
                    this.emit_settings_changed(cx);
                    cx.notify();
                },
                |this, cx| {
                    let v = this.model.settings.auto_update_secs.saturating_add(5);
                    this.model.set_auto_update_secs(v);
                    this.emit_settings_changed(cx);
                    cx.notify();
                },
            ))
            .child(stepper(
                "adv-watcher",
                "Watcher Refresh Interval:",
                format!("{} s", s.watcher_refresh_secs),
                |this, cx| {
                    let v = this.model.settings.watcher_refresh_secs.saturating_sub(10);
                    this.model.set_watcher_refresh_secs(v);
                    this.emit_settings_changed(cx);
                    cx.notify();
                },
                |this, cx| {
                    let v = this.model.settings.watcher_refresh_secs.saturating_add(10);
                    this.model.set_watcher_refresh_secs(v);
                    this.emit_settings_changed(cx);
                    cx.notify();
                },
            ))
            .child(stepper(
                "adv-slide",
                "Gallery Slide Delay:",
                format!("{} ms", s.gallery_slide_delay_ms),
                |this, cx| {
                    let v = this
                        .model
                        .settings
                        .gallery_slide_delay_ms
                        .saturating_sub(500);
                    this.model.set_gallery_slide_delay_ms(v);
                    this.emit_settings_changed(cx);
                    cx.notify();
                },
                |this, cx| {
                    let v = this
                        .model
                        .settings
                        .gallery_slide_delay_ms
                        .saturating_add(500);
                    this.model.set_gallery_slide_delay_ms(v);
                    this.emit_settings_changed(cx);
                    cx.notify();
                },
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .child("Quick Reply Personas (qr_personas)"),
                    )
                    .child(
                        div()
                            .h(px(80.0))
                            .border_1()
                            .border_color(p.border_input.to_gpui())
                            .child(self.personas_area.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .p(px(6.0))
                    .border_1()
                    .border_color(p.border_subtle.to_gpui())
                    .bg(p.bg_surface.to_gpui())
                    .child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .child("4chan Pass (masked)"),
                    )
                    .child(text_row("Pass Token:", &self.pass_token_input))
                    .child(text_row("Pass PIN:", &self.pass_pin_input))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.text_muted.to_gpui())
                            .child(format!(
                                "Token: {}  PIN: {}",
                                if self.model.pass_token.is_empty() {
                                    "(not set)".to_owned()
                                } else {
                                    mask_secret(&self.model.pass_token)
                                },
                                if self.model.pass_pin.is_empty() {
                                    "(not set)".to_owned()
                                } else {
                                    mask_secret(&self.model.pass_pin)
                                }
                            )),
                    ),
            )
            .into_any_element()
    }

    fn render_import_export_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette;
        let mut col = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        self.btn("ie-import-btn", "Import JSON (4chan X / XT or Phoenix)…")
                            .on_click(cx.listener(|this, _, _, cx| this.import_json(cx))),
                    )
                    .child(
                        self.btn("ie-export-xt-btn", "Export 4chan XT JSON…")
                            .on_click(cx.listener(|this, _, _, cx| this.export_xt_json(cx))),
                    )
                    .child(
                        self.btn("ie-export-phx-btn", "Export Phoenix JSON…")
                            .on_click(cx.listener(|this, _, _, cx| this.export_phoenix_json(cx))),
                    ),
            )
            .child(
                div()
                    .id("ie-history-check")
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let next = !this.model.export_include_history;
                        this.model.set_export_include_history(next);
                        this.emit_settings_changed(cx);
                        cx.notify();
                    }))
                    .child(if self.model.export_include_history {
                        "☑ Include history (last-read posts & your posts) in 4chan XT export"
                    } else {
                        "☐ Include history (last-read posts & your posts) in 4chan XT export"
                    }),
            );

        if let Some((msg, err)) = &self.model.last_export_status {
            col = col.child(
                div()
                    .text_color(if *err {
                        p.text_error.to_gpui()
                    } else {
                        p.text_subject.to_gpui()
                    })
                    .child(msg.clone()),
            );
        }

        if let Some((file_name, summary)) = &self.model.last_import_summary {
            let mut card = div()
                .p(px(8.0))
                .border_1()
                .border_color(p.border_highlight.to_gpui())
                .bg(p.bg_surface.to_gpui())
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(div().font_weight(FontWeight::BOLD).child(format!(
                    "Imported {} {} from {file_name}",
                    summary.source_format,
                    summary.source_version.as_deref().unwrap_or("")
                )))
                .child(div().child(format!(
                    "Filter rules imported: {}",
                    summary.filter_rules_imported
                )))
                .child(div().child(format!(
                    "Watched threads imported: {}",
                    summary.watched_imported
                )))
                .child(div().child(format!(
                    "Favorite boards imported: {}",
                    summary.boards_imported
                )))
                .child(div().child(format!(
                    "Last-read positions imported: {}",
                    summary.read_positions_imported
                )));
            if !summary.warnings.is_empty() {
                card = card.child(
                    div()
                        .text_color(p.text_error.to_gpui())
                        .child(format!("Warnings: {}", summary.warnings.join("; "))),
                );
            }
            col = col.child(card);
        }

        col.into_any_element()
    }
}

impl Render for SettingsModalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let vp = window.viewport_size();
        let modal_w = (f32::from(vp.width) - 32.0).clamp(480.0, 860.0);
        let modal_h = (f32::from(vp.height) - 32.0).clamp(360.0, 640.0);

        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .pb(px(6.0))
            .child(
                div()
                    .flex_1()
                    .font_weight(FontWeight::BOLD)
                    .child("Settings"),
            )
            .child(
                self.btn("settings-close-btn", "×")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Close))),
            );

        let tabs = div()
            .flex()
            .flex_row()
            .gap(px(4.0))
            .pb(px(8.0))
            .border_b_1()
            .border_color(p.border_subtle.to_gpui())
            .children(SettingsTab::ALL.into_iter().map(|tab| {
                let active = tab == self.model.active_tab;
                div()
                    .id(("settings-tab", tab as usize))
                    .px(px(8.0))
                    .py(px(3.0))
                    .border_1()
                    .border_color(if active {
                        p.border_highlight.to_gpui()
                    } else {
                        p.border_input.to_gpui()
                    })
                    .rounded(px(3.0))
                    .bg(if active {
                        p.bg_hover.to_gpui()
                    } else {
                        p.bg_button.to_gpui()
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.model.active_tab = tab;
                        this.model.cancel_recording();
                        cx.notify();
                    }))
                    .child(tab.label())
            }));

        let body: AnyElement = match self.model.active_tab {
            SettingsTab::Main => self.render_main_tab(cx),
            SettingsTab::Filter => self.render_filter_tab(cx),
            SettingsTab::Sauce => self.render_sauce_tab(cx),
            SettingsTab::Rice => self.render_rice_tab(cx),
            SettingsTab::Keybinds => self.render_keybinds_tab(cx),
            SettingsTab::Advanced => self.render_advanced_tab(cx),
            SettingsTab::ImportExport => self.render_import_export_tab(cx),
        };

        div()
            .id("settings-modal-backdrop")
            .absolute()
            .inset_0()
            .bg(rgba(0x00000088))
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Close)))
            .child(
                div()
                    .id("settings-modal-panel")
                    .track_focus(&self.focus)
                    .on_key_down(cx.listener(Self::on_key_down))
                    .w(px(modal_w))
                    .h(px(modal_h))
                    .p(px(12.0))
                    .bg(p.bg_elevated.to_gpui())
                    .border_1()
                    .border_color(p.border_strong.to_gpui())
                    .text_color(p.text_primary.to_gpui())
                    .flex()
                    .flex_col()
                    .on_click(cx.listener(|_, _, _, cx| cx.stop_propagation()))
                    .child(header)
                    .child(tabs)
                    .child(
                        div()
                            .pt(px(8.0))
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(body),
                    ),
            )
    }
}
