//! Pure, UI-agnostic state and logic for the Settings Modal (Step 5.5).
//!
//! Covers all 7 tabs (`Main`, `Filter`, `Sauce`, `Rice`, `Keybinds`, `Advanced`,
//! `ImportExport`), bidirectional `AppSettings <-> xt_conf` synchronization, structured
//! 15-field filter editing + live `XtFilterEngine` testing, keybind recording +
//! conflict detection, and import/export state.

use std::collections::{BTreeMap, HashMap};

use app_core::filter_ui::{self, LineCounts, LineKind, RuleLine};
use app_core::hotkeys::{self, HOTKEY_ACTIONS, HotkeyAction};
use app_core::sauce::XT_DEFAULT_SAUCES;
use app_core::service::ImportSummary;
use app_core::xt_config::{self, XT_MAIN, XtOption, XtSection, XtStatus};
use filters::{ALL_FILTER_FIELDS, EvalOptions, XtFilterEngine, XtMatch, XtPost};
use serde_json::{Map, Value};
use storage::AppSettings;

use crate::shortcuts::{Mods, xt_key_string};
use crate::theme::{PAGE_FONT_SIZE_PX, ThemeName};

/// All 15 4chan XT filter fields in canonical order.
pub const FILTER_FIELDS: &[&str] = ALL_FILTER_FIELDS;

/// Settings modal tabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Main,
    Filter,
    Sauce,
    Rice,
    Keybinds,
    Advanced,
    ImportExport,
}

impl SettingsTab {
    pub const ALL: [SettingsTab; 7] = [
        SettingsTab::Main,
        SettingsTab::Filter,
        SettingsTab::Sauce,
        SettingsTab::Rice,
        SettingsTab::Keybinds,
        SettingsTab::Advanced,
        SettingsTab::ImportExport,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            SettingsTab::Main => "Main",
            SettingsTab::Filter => "Filter",
            SettingsTab::Sauce => "Sauce",
            SettingsTab::Rice => "Rice",
            SettingsTab::Keybinds => "Keybinds",
            SettingsTab::Advanced => "Advanced",
            SettingsTab::ImportExport => "Import / Export",
        }
    }
}

/// A filtered section on the Main tab.
#[derive(Debug, Clone, Copy)]
pub struct FilteredSection {
    pub section: &'static XtSection,
    pub options: &'static [XtOption],
    /// Indices into `options` that matched the query (empty means use `matches` slice).
    pub matched_indices: [bool; 64],
}

impl FilteredSection {
    pub fn visible_options(&self) -> impl Iterator<Item = &'static XtOption> + '_ {
        self.options
            .iter()
            .enumerate()
            .filter(|(i, _)| *i < 64 && self.matched_indices[*i])
            .map(|(_, o)| o)
    }
}

/// Status badge for non-live XT options.
pub const fn status_badge(status: XtStatus) -> Option<&'static str> {
    match status {
        XtStatus::Live => None,
        XtStatus::On => Some("Always on"),
        XtStatus::Na => Some("n/a in desktop"),
        XtStatus::Todo => Some("Todo"),
    }
}

/// Whether an XT option checkbox can be toggled by the user.
pub const fn is_xt_interactive(status: XtStatus) -> bool {
    matches!(status, XtStatus::Live)
}

/// Sample post inputs for the Live Filter Tester.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterTestInput {
    pub board: String,
    pub name: String,
    pub subject: String,
    pub comment: String,
    pub is_op: bool,
}

impl Default for FilterTestInput {
    fn default() -> Self {
        Self {
            board: "g".to_owned(),
            name: "Anonymous".to_owned(),
            subject: String::new(),
            comment: String::new(),
            is_op: false,
        }
    }
}

/// Result of compiling and testing current filter rules against [`FilterTestInput`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilterTestResult {
    pub matched: bool,
    pub action: String,
    pub reason: Option<String>,
    pub matched_rules: Vec<String>,
}

/// Outcome of pressing a key while recording a keybind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordOutcome {
    NotRecording,
    Cancelled,
    Ignored,
    Bound(String),
}

/// Masks a secret token or PIN for display.
pub fn mask_secret(value: &str) -> String {
    if value.is_empty() {
        String::new()
    } else {
        "•".repeat(value.chars().count().min(24))
    }
}

/// Pure state model for [`crate::settings_modal::SettingsModalView`].
#[derive(Debug, Clone)]
pub struct SettingsModel {
    pub active_tab: SettingsTab,
    pub settings: AppSettings,
    pub xt_conf: Map<String, Value>,

    // Main tab
    pub main_search: String,
    pub hidden_count: u64,

    // Filter tab
    pub active_filter_field: String,
    pub filters: BTreeMap<String, String>,
    pub filter_search: String,
    pub filter_raw_mode: bool,
    pub filter_editing_line: Option<usize>,
    pub filter_new_rule: String,
    pub filter_error: Option<String>,
    pub filter_test_input: FilterTestInput,

    // Rice (Appearance) tab
    pub font_size_px: f32,
    pub compact_spacing: bool,

    // Keybinds tab
    pub keybinds_search: String,
    pub recording_action: Option<&'static str>,

    // Advanced tab (Pass credentials kept in memory / masked in UI)
    pub pass_token: String,
    pub pass_pin: String,

    // Import / Export tab
    pub export_include_history: bool,
    pub last_import_summary: Option<(String, ImportSummary)>,
    pub last_export_status: Option<(String, bool)>,
}

impl SettingsModel {
    pub fn new(
        settings: AppSettings,
        stored_conf: Option<&Map<String, Value>>,
        filters: BTreeMap<String, String>,
        hidden_count: u64,
    ) -> Self {
        let xt_conf = xt_config::effective_conf(stored_conf, &settings);
        let export_include_history = settings.export_history;
        Self {
            active_tab: SettingsTab::Main,
            settings,
            xt_conf,
            main_search: String::new(),
            hidden_count,
            active_filter_field: "general".to_owned(),
            filters,
            filter_search: String::new(),
            filter_raw_mode: false,
            filter_editing_line: None,
            filter_new_rule: String::new(),
            filter_error: None,
            filter_test_input: FilterTestInput::default(),
            font_size_px: PAGE_FONT_SIZE_PX,
            compact_spacing: true,
            keybinds_search: String::new(),
            recording_action: None,
            pass_token: String::new(),
            pass_pin: String::new(),
            export_include_history,
            last_import_summary: None,
            last_export_status: None,
        }
    }

    /// Re-syncs `xt_conf` from `self.settings`.
    pub fn sync_conf_from_settings(&mut self) {
        self.xt_conf = xt_config::settings_to_conf(&self.settings, &self.xt_conf);
    }

    // ----------------------------------------------------------------- Main --

    pub fn filtered_main_sections(&self) -> Vec<FilteredSection> {
        let q = self.main_search.trim().to_ascii_lowercase();
        let mut out = Vec::new();
        for section in XT_MAIN {
            let title_match = !q.is_empty() && section.title.to_ascii_lowercase().contains(&q);
            let mut matched_indices = [false; 64];
            let mut any = false;
            for (i, opt) in section.options.iter().enumerate() {
                if i >= 64 {
                    break;
                }
                let hit = q.is_empty()
                    || title_match
                    || opt.key.to_ascii_lowercase().contains(&q)
                    || opt.desc.to_ascii_lowercase().contains(&q)
                    || opt
                        .note
                        .is_some_and(|n| n.to_ascii_lowercase().contains(&q));
                matched_indices[i] = hit;
                any |= hit;
            }
            if any {
                out.push(FilteredSection {
                    section,
                    options: section.options,
                    matched_indices,
                });
            }
        }
        out
    }

    pub fn xt_bool(&self, opt: &XtOption) -> bool {
        self.xt_conf
            .get(opt.key)
            .and_then(Value::as_bool)
            .unwrap_or(opt.def)
    }

    pub fn set_xt_bool(&mut self, key: &str, value: bool) {
        self.xt_conf.insert(key.to_owned(), Value::Bool(value));
        self.settings = xt_config::conf_to_settings(&self.xt_conf, &self.settings, false);
        self.sync_conf_from_settings();
    }

    pub fn toggle_xt_bool(&mut self, key: &str, default: bool) -> bool {
        let cur = self
            .xt_conf
            .get(key)
            .and_then(Value::as_bool)
            .unwrap_or(default);
        let next = !cur;
        self.set_xt_bool(key, next);
        next
    }

    // --------------------------------------------------------------- Filter --

    pub fn filter_raw(&self, field: &str) -> &str {
        self.filters.get(field).map_or("", String::as_str)
    }

    pub fn set_filter_raw(&mut self, field: &str, text: String) {
        if text.trim().is_empty() {
            self.filters.remove(field);
        } else {
            self.filters.insert(field.to_owned(), text);
        }
    }

    pub fn filter_lines(&self, field: &str) -> Vec<RuleLine> {
        let lines = filter_ui::split_lines(self.filters.get(field).map(String::as_str));
        filter_ui::describe_lines(field, &lines)
    }

    pub fn filtered_rule_lines(&self, field: &str) -> Vec<RuleLine> {
        let q = self.filter_search.trim().to_ascii_lowercase();
        self.filter_lines(field)
            .into_iter()
            .filter(|line| {
                if q.is_empty() {
                    line.kind != LineKind::Blank
                } else {
                    line.text.to_ascii_lowercase().contains(&q)
                }
            })
            .collect()
    }

    pub fn filter_counts(&self, field: &str) -> LineCounts {
        filter_ui::count_lines(field, self.filters.get(field).map(String::as_str))
    }

    pub fn toggle_filter_line(&mut self, field: &str, index: usize) -> bool {
        let mut lines = filter_ui::split_lines(self.filters.get(field).map(String::as_str));
        let Some(line) = lines.get_mut(index) else {
            return false;
        };
        let (kind, _) = filter_ui::classify_line(field, line);
        let enable = kind == LineKind::Disabled;
        *line = filter_ui::set_line_enabled(line, enable);
        self.set_filter_raw(field, filter_ui::join_lines(&lines));
        true
    }

    pub fn add_filter_rule(&mut self, field: &str, rule: &str) -> Result<(), String> {
        let trimmed = rule.trim();
        if trimmed.is_empty() {
            return Err("Rule cannot be empty".to_owned());
        }
        if let Some(err) = filter_ui::filter_line_error(field, trimmed) {
            self.filter_error = Some(err.clone());
            return Err(err);
        }
        self.filter_error = None;
        let next = filter_ui::append_line(self.filters.get(field).map(String::as_str), trimmed);
        self.set_filter_raw(field, next);
        self.filter_new_rule.clear();
        Ok(())
    }

    pub fn edit_filter_line(
        &mut self,
        field: &str,
        index: usize,
        new_text: &str,
    ) -> Result<(), String> {
        let trimmed = new_text.trim();
        if let Some(err) = filter_ui::filter_line_error(field, trimmed) {
            self.filter_error = Some(err.clone());
            return Err(err);
        }
        let mut lines = filter_ui::split_lines(self.filters.get(field).map(String::as_str));
        if index >= lines.len() {
            return Err("Line index out of range".to_owned());
        }
        self.filter_error = None;
        lines[index] = trimmed.to_owned();
        self.set_filter_raw(field, filter_ui::join_lines(&lines));
        self.filter_editing_line = None;
        Ok(())
    }

    pub fn delete_filter_line(&mut self, field: &str, index: usize) -> bool {
        let mut lines = filter_ui::split_lines(self.filters.get(field).map(String::as_str));
        if index >= lines.len() {
            return false;
        }
        lines.remove(index);
        self.set_filter_raw(field, filter_ui::join_lines(&lines));
        if self.filter_editing_line == Some(index) {
            self.filter_editing_line = None;
        }
        true
    }

    /// Compiles current `self.filters` with [`XtFilterEngine`] and evaluates against
    /// [`Self::filter_test_input`].
    pub fn test_filters(&self) -> FilterTestResult {
        let engine = XtFilterEngine::new(&self.filters);
        let input = &self.filter_test_input;
        let values = |field: &str| -> Vec<String> {
            match field {
                "name" => vec![input.name.clone()],
                "subject" => {
                    if input.subject.is_empty() && !input.is_op {
                        Vec::new()
                    } else {
                        vec![input.subject.clone()]
                    }
                }
                "comment" => vec![input.comment.clone()],
                _ => Vec::new(),
            }
        };
        let post = XtPost {
            board: &input.board,
            is_op: input.is_op,
            has_file: false,
            values: &values,
        };
        let m: XtMatch = engine.evaluate(
            &post,
            EvalOptions {
                hideable: true,
                default_stub: self.settings.filter_stubs,
            },
        );

        let mut matched_rules = Vec::new();
        for &field in FILTER_FIELDS {
            let texts: Vec<&str> = match field {
                "name" => vec![input.name.as_str()],
                "subject" => vec![input.subject.as_str()],
                "comment" => vec![input.comment.as_str()],
                "general" => vec![
                    input.name.as_str(),
                    input.subject.as_str(),
                    input.comment.as_str(),
                ],
                _ => Vec::new(),
            };
            if texts.is_empty() {
                continue;
            }
            for rule in self.filter_lines(field) {
                if rule.kind != LineKind::Rule {
                    continue;
                }
                if texts
                    .iter()
                    .any(|t| filter_ui::line_matches_text(field, &rule.text, t) == Some(true))
                {
                    matched_rules.push(format!("[{field}] {}", rule.text));
                }
            }
        }

        let mut actions = Vec::new();
        if m.hidden {
            actions.push(if m.stub {
                "Hide (stub)"
            } else {
                "Hide (no stub)"
            });
        }
        if m.highlight {
            actions.push("Highlight");
        }
        if m.top {
            actions.push("Top");
        }
        if m.notify {
            actions.push("Notify");
        }
        if m.poster {
            actions.push("Mark poster");
        }
        if m.replies {
            actions.push("Hide replies");
        }

        let action = if actions.is_empty() {
            "No match".to_owned()
        } else {
            actions.join(", ")
        };

        FilterTestResult {
            matched: m.is_match(),
            action,
            reason: m.reason,
            matched_rules,
        }
    }

    // ---------------------------------------------------------------- Sauce --

    pub fn sauce_text(&self) -> &str {
        &self.settings.sauces
    }

    pub fn set_sauce_text(&mut self, text: String) {
        self.settings.sauces = text;
        self.sync_conf_from_settings();
    }

    pub fn reset_sauces(&mut self) {
        self.settings.sauces = XT_DEFAULT_SAUCES.to_owned();
        self.sync_conf_from_settings();
    }

    // ----------------------------------------------------------------- Rice --

    pub fn theme(&self) -> ThemeName {
        ThemeName::from_setting(&self.settings.theme)
    }

    pub fn set_theme(&mut self, theme: ThemeName) {
        self.settings.theme = theme.setting_value().to_owned();
    }

    pub fn set_font_size_px(&mut self, size: f32) {
        self.font_size_px = size.clamp(10.0, 24.0);
    }

    pub fn set_boardnav(&mut self, text: String) {
        self.settings.boardnav = text;
        self.sync_conf_from_settings();
    }

    pub fn set_enable_custom_css(&mut self, enabled: bool) {
        self.settings.enable_custom_css = enabled;
        self.sync_conf_from_settings();
    }

    pub fn set_custom_css(&mut self, css: String) {
        self.settings.custom_css = css;
        self.sync_conf_from_settings();
    }

    // ------------------------------------------------------------- Keybinds --

    pub fn effective_bindings(&self) -> HashMap<&'static str, String> {
        hotkeys::effective_bindings(&self.settings.hotkeys)
    }

    pub fn filtered_hotkey_actions(&self) -> Vec<&'static HotkeyAction> {
        let q = self.keybinds_search.trim().to_ascii_lowercase();
        if q.is_empty() {
            return HOTKEY_ACTIONS.iter().collect();
        }
        let bindings = self.effective_bindings();
        HOTKEY_ACTIONS
            .iter()
            .filter(|a| {
                let cur = bindings.get(a.id).map_or("", String::as_str);
                a.id.to_ascii_lowercase().contains(&q)
                    || a.description.to_ascii_lowercase().contains(&q)
                    || cur.to_ascii_lowercase().contains(&q)
            })
            .collect()
    }

    pub fn conflicts_for(&self, id: &str) -> Vec<&'static str> {
        let bindings = self.effective_bindings();
        hotkeys::find_conflicts(&bindings, id)
    }

    pub fn start_recording(&mut self, id: &'static str) {
        self.recording_action = Some(id);
    }

    pub fn cancel_recording(&mut self) -> bool {
        self.recording_action.take().is_some()
    }

    pub fn record_key(&mut self, key: &str, mods: Mods) -> RecordOutcome {
        let Some(id) = self.recording_action else {
            return RecordOutcome::NotRecording;
        };
        if key == "escape" && !mods.ctrl && !mods.alt && !mods.shift && !mods.meta {
            self.recording_action = None;
            return RecordOutcome::Cancelled;
        }
        if key == "backspace" && !mods.ctrl && !mods.alt && !mods.shift && !mods.meta {
            self.clear_hotkey(id);
            self.recording_action = None;
            return RecordOutcome::Bound(String::new());
        }
        let Some(chord) = xt_key_string(key, mods) else {
            return RecordOutcome::Ignored;
        };
        self.settings.hotkeys = hotkeys::with_binding(&self.settings.hotkeys, id, &chord);
        self.sync_conf_from_settings();
        self.recording_action = None;
        RecordOutcome::Bound(chord)
    }

    pub fn clear_hotkey(&mut self, id: &str) {
        self.settings.hotkeys = hotkeys::with_binding(&self.settings.hotkeys, id, "");
        self.sync_conf_from_settings();
    }

    pub fn reset_hotkey(&mut self, id: &str) {
        if let Some(action) = hotkeys::get_hotkey_action(id) {
            self.settings.hotkeys =
                hotkeys::with_binding(&self.settings.hotkeys, id, action.default_key);
            self.sync_conf_from_settings();
        }
    }

    pub fn reset_all_hotkeys(&mut self) {
        self.settings.hotkeys.clear();
        self.recording_action = None;
        self.sync_conf_from_settings();
    }

    // ------------------------------------------------------------- Advanced --

    pub fn set_time_format(&mut self, fmt: String) {
        self.settings.time_format = fmt;
        self.sync_conf_from_settings();
    }

    pub fn set_file_info_format(&mut self, fmt: String) {
        self.settings.file_info_format = fmt;
        self.sync_conf_from_settings();
    }

    pub fn set_backlink_format(&mut self, fmt: String) {
        self.settings.backlink_format = fmt;
        self.sync_conf_from_settings();
    }

    pub fn set_auto_update_secs(&mut self, secs: u32) {
        self.settings.auto_update_secs = secs.clamp(5, 3600);
        self.sync_conf_from_settings();
    }

    pub fn set_watcher_refresh_secs(&mut self, secs: u32) {
        self.settings.watcher_refresh_secs = secs.clamp(10, 3600);
        self.sync_conf_from_settings();
    }

    pub fn set_gallery_slide_delay_ms(&mut self, ms: u32) {
        self.settings.gallery_slide_delay_ms = ms.clamp(500, 120_000);
        self.sync_conf_from_settings();
    }

    pub fn set_qr_personas(&mut self, text: String) {
        self.settings.qr_personas = text;
        self.sync_conf_from_settings();
    }

    pub fn set_export_include_history(&mut self, include: bool) {
        self.export_include_history = include;
        self.settings.export_history = include;
        self.sync_conf_from_settings();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_model() -> SettingsModel {
        SettingsModel::new(AppSettings::default(), None, BTreeMap::new(), 0)
    }

    #[test]
    fn main_search_and_bidirectional_xt_toggle() {
        let mut m = sample_model();
        m.main_search = "recursive hiding".into();
        let secs = m.filtered_main_sections();
        assert!(!secs.is_empty());
        assert!(
            secs.iter()
                .flat_map(|s| s.visible_options())
                .any(|o| o.key == "Recursive Hiding")
        );

        let before = m.settings.recursive_hiding;
        let next = m.toggle_xt_bool("Recursive Hiding", true);
        assert_eq!(next, !before);
        assert_eq!(m.settings.recursive_hiding, !before);
        assert_eq!(
            m.xt_conf.get("Recursive Hiding").and_then(Value::as_bool),
            Some(!before)
        );
    }

    #[test]
    fn filter_crud_raw_and_live_tester() {
        let mut m = sample_model();
        assert_eq!(FILTER_FIELDS.len(), 15);
        assert!(
            m.add_filter_rule("comment", "/crypto/i;reason:spam")
                .is_ok()
        );
        assert!(m.add_filter_rule("comment", "/[unclosed").is_err());

        let lines = m.filter_lines("comment");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].kind, LineKind::Rule);

        // Live Filter Tester matches enabled rule
        m.filter_test_input.comment = "Buy CRYPTO now".into();
        let res = m.test_filters();
        assert!(res.matched);
        assert!(res.action.contains("Hide"));
        assert_eq!(res.reason.as_deref(), Some("spam"));
        assert_eq!(res.matched_rules.len(), 1);

        // Toggle disable (#) stops matching
        assert!(m.toggle_filter_line("comment", 0));
        assert_eq!(m.filter_lines("comment")[0].kind, LineKind::Disabled);
        let res2 = m.test_filters();
        assert!(!res2.matched);

        // Re-enable, edit, and delete
        assert!(m.toggle_filter_line("comment", 0));
        assert!(
            m.edit_filter_line("comment", 0, "/scam/i;highlight")
                .is_ok()
        );
        m.filter_test_input.comment = "This is a scam".into();
        let res3 = m.test_filters();
        assert!(res3.matched);
        assert!(res3.action.contains("Highlight"));

        assert!(m.delete_filter_line("comment", 0));
        assert!(m.filter_lines("comment").is_empty());
    }

    #[test]
    fn sauce_and_rice_edits_sync() {
        let mut m = sample_model();
        m.set_sauce_text("https://example.com/%MD5".into());
        assert_eq!(m.sauce_text(), "https://example.com/%MD5");
        assert_eq!(
            m.xt_conf.get("sauces").and_then(Value::as_str),
            Some("https://example.com/%MD5")
        );
        m.reset_sauces();
        assert_eq!(m.sauce_text(), XT_DEFAULT_SAUCES);

        m.set_theme(ThemeName::YotsubaB);
        assert_eq!(m.theme(), ThemeName::YotsubaB);
        m.set_font_size_px(30.0);
        assert_eq!(m.font_size_px, 24.0);
        m.set_boardnav("g v /a/".into());
        assert_eq!(m.settings.boardnav, "g v /a/");
    }

    #[test]
    fn keybinds_record_conflict_clear_and_reset() {
        let mut m = sample_model();
        assert!(m.filtered_hotkey_actions().len() >= 57);

        // Record Ctrl+Shift+o for "Open settings"
        m.start_recording("Open settings");
        let outcome = m.record_key(
            "o",
            Mods {
                ctrl: true,
                shift: true,
                alt: false,
                meta: false,
            },
        );
        assert_eq!(outcome, RecordOutcome::Bound("Shift+Ctrl+o".into()));
        assert_eq!(
            m.effective_bindings()
                .get("Open settings")
                .map(String::as_str),
            Some("Shift+Ctrl+o")
        );

        // Conflict detection: bind "Open QR" to same key as "Open empty QR" (q)
        m.start_recording("Open QR");
        let _ = m.record_key("q", Mods::default());
        let conflicts = m.conflicts_for("Open QR");
        assert!(conflicts.contains(&"Open empty QR"));

        // Esc cancels recording
        m.start_recording("Open settings");
        assert_eq!(
            m.record_key("escape", Mods::default()),
            RecordOutcome::Cancelled
        );
        assert!(m.recording_action.is_none());

        // Clear & reset single & reset all
        m.clear_hotkey("Open settings");
        assert_eq!(
            m.effective_bindings()
                .get("Open settings")
                .map(String::as_str),
            Some("")
        );
        m.reset_hotkey("Open settings");
        assert_eq!(
            m.effective_bindings()
                .get("Open settings")
                .map(String::as_str),
            Some("Alt+o")
        );
        m.reset_all_hotkeys();
        assert!(m.settings.hotkeys.is_empty());
    }

    #[test]
    fn advanced_and_round_trip_xt_import_export_via_app_core() {
        let mut m = sample_model();
        m.set_time_format("%Y-%m-%d %H:%M".into());
        m.set_auto_update_secs(15);
        m.set_gallery_slide_delay_ms(4000);
        assert_eq!(m.settings.time_format, "%Y-%m-%d %H:%M");
        assert_eq!(m.settings.auto_update_secs, 15);
        assert_eq!(m.settings.gallery_slide_delay_ms, 4000);
        assert_eq!(mask_secret("secret"), "••••••");

        // Round-trip 4chan XT JSON export -> import through AppCore
        let tmp = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let core = app_core::AppCore::open(tmp.path()).unwrap();

        let mut filters = BTreeMap::new();
        filters.insert("comment".into(), "/roundtrip/i".into());
        rt.block_on(core.save_filters(filters)).unwrap();

        let mut s = rt.block_on(core.get_settings()).unwrap();
        s.favorite_boards = vec!["g".into(), "wg".into()];
        s.auto_update_secs = 25;
        rt.block_on(core.save_settings(s)).unwrap();

        let exported = core.export_4chan_xt_json(Some(false)).unwrap();
        assert!(exported.contains("roundtrip"));

        let summary = core.import_settings_json(&exported).unwrap();
        assert!(summary.filter_rules_imported >= 1);
        assert_eq!(summary.settings.auto_update_secs, 25);
        assert_eq!(
            summary.filters.get("comment").map(String::as_str),
            Some("/roundtrip/i")
        );
    }
}
