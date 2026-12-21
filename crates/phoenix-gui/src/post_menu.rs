//! The 4chan XT `▼` post menu (Step 5.3): what it shows for a post or thread, in the order
//! and with the visibility rules of `src/post_menu.ts` + `src/post_actions.ts`, plus the pure
//! helpers its actions use (filter lines, archive targets, links, the 4chan report page, the
//! deletion cooldown queue). The shell hosts the open menu and runs the actions
//! (`shell/post_menu_host.rs`); the views only describe the post ([`PostMenuContext`]).
//!
//! Safety: "Report" opens 4chan's own report page in the system browser (the user picks the
//! reason and does the captcha there; Phoenix never submits a report). "Delete" posts the XT
//! user-deletion form through `ChanClient::delete_post`; this crate exercises that path only
//! against a local mock server in tests.

use std::collections::BTreeMap;
use std::fmt;

use app_core::comment_ast::{decode_entities, strip_html_to_text};
use app_core::filter_ui::{build_filter_line, field_menu_label, menu_filter_values};
use chan_api::Post;
use gpui::WeakEntity;
use storage::AppSettings;

use crate::catalog_view::CatalogView;
use crate::index_view::IndexView;
use crate::menu::MenuEntry;
use crate::thread_view::ThreadView;

/// Thread view menu or thread-level (catalog / index) menu (`kind` in the TS context).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuScope {
    Thread,
    Catalog,
}

/// What the menu is about (`PostMenuContext` in `src/post_menu.ts`).
#[derive(Debug, Clone, PartialEq)]
pub struct PostMenuContext {
    pub scope: MenuScope,
    pub board: String,
    pub thread_no: u64,
    pub post: Post,
    pub is_op: bool,
    pub is_hidden: bool,
    pub hidden_by_poster_id: bool,
    pub is_stubbed: bool,
    pub is_watched: bool,
    /// Selected comment text inside this post (Filter → Comment selection).
    pub selected_text: Option<String>,
    /// The comment as plain text (Copy text); falls back to stripping `com`.
    pub plain_comment: Option<String>,
}

impl PostMenuContext {
    pub fn post_no(&self) -> u64 {
        self.post.no
    }
}

/// A menu entry's action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostAction {
    OpenInNewTab,
    /// Append `line` to the `field` filter list.
    Filter {
        field: String,
        line: String,
        label: String,
    },
    HidePost {
        make_stub: bool,
        recursive: bool,
    },
    ShowPost,
    HidePosterId,
    ShowPosterId,
    HideThread {
        make_stub: bool,
    },
    ShowThread,
    ToggleWatch,
    CopyText,
    CopyLink,
    /// Archive lookup: the post (no field) or a field search.
    Archive {
        field: Option<String>,
        value: Option<String>,
    },
    DownloadFile,
    /// XT Report Link: 4chan's report page in the system browser.
    Report,
    /// XT Delete Link (queued while 4chan's 60 s deletion cooldown runs).
    Delete {
        file_only: bool,
    },
    /// XT Edit image (the QR's drawing editor, Step 5.4).
    EditImage,
    ReportToArchives,
}

/// Which view the menu came from, so thread-local actions (hiding) go back to it.
#[derive(Clone)]
pub enum MenuTarget {
    Thread(WeakEntity<ThreadView>),
    Catalog(WeakEntity<CatalogView>),
    Index(WeakEntity<IndexView>),
}

impl fmt::Debug for MenuTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Thread(_) => "Thread",
            Self::Catalog(_) => "Catalog",
            Self::Index(_) => "Index",
        })
    }
}

/// A view asks the shell to open the menu (`anchor` = the `▼` click, window coordinates) or
/// to run one action directly (`run`: download icon, Shift+click Quick Filter MD5).
#[derive(Debug, Clone)]
pub struct PostMenuRequest {
    pub ctx: PostMenuContext,
    pub target: MenuTarget,
    pub anchor: (f32, f32),
    pub run: Option<PostAction>,
}

// ------------------------------------------------------------------ building --

/// XT `Filter.menu` entries: `(field, label, line)`.
pub fn filter_options(ctx: &PostMenuContext) -> Vec<(String, String, String)> {
    let mut items = Vec::new();
    let sel = ctx
        .selected_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    for (field, values) in menu_filter_values(&ctx.post, ctx.is_op) {
        let label = field_menu_label(field);
        if field == "comment"
            && let Some(sel) = sel
        {
            items.push((
                field.to_owned(),
                format!("Comment selection (\"{}\")", short(sel, 22)),
                build_filter_line(field, sel, true),
            ));
        }
        let n = if field == "MD5" { 12 } else { 26 };
        for value in values {
            items.push((
                field.to_owned(),
                format!("{label} ({})", short(&value, n)),
                build_filter_line(field, &value, false),
            ));
        }
    }
    items
}

/// `short()` of `collectFilterOptions`: whitespace runs to one space, cut at `n` chars + `…`.
pub fn short(value: &str, n: usize) -> String {
    let one = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let one = if value.starts_with(char::is_whitespace) {
        format!(" {one}")
    } else {
        one
    };
    if one.chars().count() > n {
        format!("{}…", one.chars().take(n).collect::<String>())
    } else {
        one
    }
}

fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// `collectArchiveOptions`: `(label, field, value)`; the first entry is the post itself.
pub fn archive_options(post: &Post) -> Vec<(String, Option<String>, Option<String>)> {
    let mut items = vec![("Post".to_owned(), None, None)];
    let name = decode_entities(post.name.as_deref().unwrap_or(""))
        .trim()
        .to_owned();
    if !name.is_empty() && name != "Anonymous" {
        items.push((
            format!("Name ({})", take_chars(&name, 20)),
            Some("username".into()),
            Some(name),
        ));
    }
    if let Some(trip) = post.trip.as_deref().filter(|t| !t.is_empty()) {
        items.push((
            format!("Tripcode ({trip})"),
            Some("tripcode".into()),
            Some(trip.to_owned()),
        ));
    }
    let flag = post
        .country
        .as_deref()
        .filter(|s| !s.is_empty())
        .or(post.board_flag.as_deref().filter(|s| !s.is_empty()));
    if let Some(flag) = flag {
        let shown = post
            .country_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .or(post.flag_name.as_deref().filter(|s| !s.is_empty()))
            .unwrap_or(flag);
        items.push((
            format!("Flag ({shown})"),
            Some("country".into()),
            Some(flag.to_owned()),
        ));
    }
    if let Some(filename) = post.filename.as_deref().filter(|s| !s.is_empty()) {
        let fname = format!(
            "{}{}",
            decode_entities(filename),
            post.ext.as_deref().unwrap_or("")
        );
        items.push((
            format!("Filename ({})", take_chars(&fname, 20)),
            Some("filename".into()),
            Some(fname),
        ));
    }
    if let Some(md5) = post.md5.as_deref().filter(|s| !s.is_empty()) {
        items.push((
            "Image MD5".into(),
            Some("image".into()),
            Some(md5.to_owned()),
        ));
    }
    items
}

/// The post has a downloadable file (`post.tim && post.ext && post.filedeleted !== 1`).
pub fn has_download(post: &Post) -> bool {
    post.tim.is_some()
        && post.ext.as_deref().is_some_and(|e| !e.is_empty())
        && post.filedeleted != Some(1)
}

/// XT Edit image: images and videos only.
pub fn is_image_or_video(post: &Post) -> bool {
    has_download(post)
        && post.ext.as_deref().is_some_and(|e| {
            matches!(
                e.to_ascii_lowercase().as_str(),
                ".jpg" | ".jpeg" | ".png" | ".gif" | ".webm" | ".mp4"
            )
        })
}

/// The menu for `ctx`: `extras top` (Report), Open in new tab, Filter ▸, Hide ▸ / Show / Hide
/// ▸, divider, Copy text, Copy link, Archive ▸, Download file, then the bottom extras (Delete
/// ▸, Edit image, Report to archives). `queued(file_only)` = a deletion is queued;
/// `now_secs` drives the `Delete (N)` cooldown label.
pub fn build_menu(
    ctx: &PostMenuContext,
    settings: &AppSettings,
    now_secs: f64,
    queued: &dyn Fn(bool) -> bool,
) -> Vec<MenuEntry<PostAction>> {
    let mut list = Vec::new();
    let post = &ctx.post;

    // XT Report Link (place "top").
    if settings.menu_report_link {
        list.push(MenuEntry::item("Report", PostAction::Report));
    }

    // 0. Open in new tab.
    list.push(MenuEntry::item("Open in new tab", PostAction::OpenInNewTab));

    // 1. Filter ▸
    let filters: Vec<_> = filter_options(ctx)
        .into_iter()
        .map(|(field, label, line)| {
            MenuEntry::item(label.clone(), PostAction::Filter { field, line, label })
        })
        .collect();
    if !filters.is_empty() {
        list.push(MenuEntry::submenu("Filter", filters));
    }

    // 2. Hide ▸ (watch lives here in thread-level menus).
    let hide = hide_entries(ctx);
    let show_hide = ctx.scope == MenuScope::Catalog
        || !ctx.is_op
        || post.id.as_deref().is_some_and(|s| !s.is_empty())
        || ctx.is_hidden;
    if show_hide && !hide.is_empty() {
        let label = if ctx.is_hidden { "Show / Hide" } else { "Hide" };
        list.push(MenuEntry::submenu(label, hide));
    }

    list.push(MenuEntry::Divider);

    // 3. Copy text & Copy link.
    list.push(MenuEntry::item("Copy text", PostAction::CopyText));
    list.push(MenuEntry::item("Copy link", PostAction::CopyLink));

    // 4. Archive ▸
    let archive = archive_options(post)
        .into_iter()
        .map(|(label, field, value)| MenuEntry::item(label, PostAction::Archive { field, value }))
        .collect();
    list.push(MenuEntry::submenu("Archive", archive));

    // 5. Download file.
    if has_download(post) {
        list.push(MenuEntry::item("Download file", PostAction::DownloadFile));
    }

    // Bottom extras (post_actions.ts `xtMenuEntries`).
    if settings.menu_delete_link && ctx.scope == MenuScope::Thread {
        let secs = app_core::xt_config::delete_cooldown_secs(Some(post.time), now_secs);
        let label = |file_only: bool| {
            let text = if file_only { "File" } else { "Post" };
            if queued(file_only) {
                format!("Deleting {}...", text.to_lowercase())
            } else {
                text.to_owned()
            }
        };
        let mut children = vec![MenuEntry::item(
            label(false),
            PostAction::Delete { file_only: false },
        )];
        if post.tim.is_some() && post.filedeleted != Some(1) {
            children.push(MenuEntry::item(
                label(true),
                PostAction::Delete { file_only: true },
            ));
        }
        let title = if secs > 0 {
            format!("Delete ({secs})")
        } else {
            "Delete".to_owned()
        };
        list.push(MenuEntry::submenu(title, children));
    }
    if settings.menu_edit_link && is_image_or_video(post) {
        list.push(MenuEntry::item("Edit image", PostAction::EditImage));
    }
    if settings.archive_report {
        list.push(MenuEntry::item(
            "Report to archives",
            PostAction::ReportToArchives,
        ));
    }
    list
}

fn hide_entries(ctx: &PostMenuContext) -> Vec<MenuEntry<PostAction>> {
    let mut out = Vec::new();
    let pid = ctx.post.id.as_deref().filter(|s| !s.is_empty());
    match ctx.scope {
        MenuScope::Thread => {
            if ctx.is_hidden {
                out.push(MenuEntry::item("Show post", PostAction::ShowPost));
                if ctx.is_stubbed {
                    out.push(MenuEntry::item(
                        "Hide stub completely",
                        PostAction::HidePost {
                            make_stub: false,
                            recursive: true,
                        },
                    ));
                }
                if ctx.hidden_by_poster_id
                    && let Some(pid) = pid
                {
                    out.push(MenuEntry::item(
                        format!("Show Poster ID ({pid})"),
                        PostAction::ShowPosterId,
                    ));
                }
            } else {
                if !ctx.is_op {
                    out.push(MenuEntry::item(
                        "Hide this post",
                        PostAction::HidePost {
                            make_stub: true,
                            recursive: false,
                        },
                    ));
                    out.push(MenuEntry::item(
                        "Hide post + replies (recursive)",
                        PostAction::HidePost {
                            make_stub: true,
                            recursive: true,
                        },
                    ));
                    out.push(MenuEntry::item(
                        "Hide without stub",
                        PostAction::HidePost {
                            make_stub: false,
                            recursive: true,
                        },
                    ));
                }
                if let Some(pid) = pid {
                    out.push(MenuEntry::item(
                        format!("Hide by Poster ID ({pid})"),
                        PostAction::HidePosterId,
                    ));
                }
            }
        }
        MenuScope::Catalog => {
            if ctx.is_hidden {
                out.push(MenuEntry::item("Show thread", PostAction::ShowThread));
                if ctx.is_stubbed {
                    out.push(MenuEntry::item(
                        "Hide thread completely",
                        PostAction::HideThread { make_stub: false },
                    ));
                }
            } else {
                out.push(MenuEntry::item(
                    "Hide thread (stub)",
                    PostAction::HideThread { make_stub: true },
                ));
                out.push(MenuEntry::item(
                    "Hide thread completely",
                    PostAction::HideThread { make_stub: false },
                ));
            }
            out.push(MenuEntry::item(
                if ctx.is_watched {
                    "Unwatch thread"
                } else {
                    "Watch thread"
                },
                PostAction::ToggleWatch,
            ));
        }
    }
    out
}

// ------------------------------------------------------------------ helpers --

/// `appendFilterRule` (`src/filters.ts`): the field's text with trailing whitespace trimmed,
/// then `\n` + the line.
pub fn append_filter_rule(filters: &mut BTreeMap<String, String>, field: &str, line: &str) {
    let existing = filters
        .get(field)
        .map(|s| s.trim_end().to_owned())
        .unwrap_or_default();
    let next = if existing.is_empty() {
        line.to_owned()
    } else {
        format!("{existing}\n{line}")
    };
    filters.insert(field.to_owned(), next);
}

/// `removeFilterRuleExact`: drops the last line equal to `line` (Undo).
pub fn remove_filter_rule_exact(filters: &mut BTreeMap<String, String>, field: &str, line: &str) {
    let Some(raw) = filters.get(field) else {
        return;
    };
    let mut lines: Vec<&str> = raw
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    if let Some(idx) = lines.iter().rposition(|l| *l == line) {
        lines.remove(idx);
        let joined = lines.join("\n");
        filters.insert(field.to_owned(), joined);
    }
}

/// Quick Filter MD5 (Shift+click a thumbnail, XT keybind): `/md5/` on the MD5 list.
pub fn quick_md5_action(md5: &str) -> PostAction {
    PostAction::Filter {
        field: "MD5".into(),
        line: build_filter_line("MD5", md5.trim(), false),
        label: format!("MD5 {}…", take_chars(md5, 12)),
    }
}

/// Copy text: the plain comment (as rendered) or the stripped HTML.
pub fn copy_text(ctx: &PostMenuContext) -> String {
    match &ctx.plain_comment {
        Some(t) => t.clone(),
        None => strip_html_to_text(ctx.post.com.as_deref().unwrap_or("")),
    }
}

/// Copy link: `https://boards.4chan.org/{board}/thread/{thread}#p{no}`.
pub fn post_link(board: &str, thread_no: u64, post_no: u64) -> String {
    format!("https://boards.4chan.org/{board}/thread/{thread_no}#p{post_no}")
}

/// 4chan's own report page for a post (`report_page_url` in `src-tauri/src/post_actions.rs`).
pub fn report_page_url(board: &str, post_no: u64) -> Result<String, String> {
    chan_api::validate_board(board).map_err(|e| e.to_string())?;
    if post_no == 0 {
        return Err("invalid post number".into());
    }
    Ok(format!(
        "{}/{board}/imgboard.php?mode=report&no={post_no}",
        chan_api::SYS_BASE.trim_end_matches('/')
    ))
}

/// File name for Download file: `<original name or tim><ext>`, made safe for Windows.
pub fn download_file_name(post: &Post) -> String {
    let base = decode_entities(post.filename.as_deref().unwrap_or(""));
    let base = if base.trim().is_empty() {
        post.tim
            .map(|t| t.to_string())
            .unwrap_or_else(|| "file".into())
    } else {
        base
    };
    let name: String = format!("{base}{}", post.ext.as_deref().unwrap_or(""))
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    name
}

/// Open in new tab: the thread (at the post unless it is the OP) with the OP's subject hint.
pub fn open_tab_target(ctx: &PostMenuContext) -> (Option<u64>, Option<String>) {
    if ctx.is_op {
        let sub = decode_entities(ctx.post.sub.as_deref().unwrap_or(""))
            .trim()
            .to_owned();
        (None, (!sub.is_empty()).then_some(sub))
    } else {
        (Some(ctx.post.no), None)
    }
}

/// Key of a queued deletion (`board.post.fileOnly`).
pub type DeleteKey = (String, u64, bool);

/// XT Delete Link: deletes your post (or only its file) with the deletion password through
/// `client` (the engine's `ChanClient`; tests point it at a local mock). Returns the toast.
pub async fn delete_post(
    client: &chan_api::ChanClient,
    board: &str,
    post_no: u64,
    file_only: bool,
    pwd: &str,
) -> Result<String, String> {
    delete_message(
        post_no,
        file_only,
        client.delete_post(board, post_no, file_only, pwd).await,
    )
}

/// The toast text for a deletion's outcome (`Err` = shown as an error).
pub fn delete_message(
    post_no: u64,
    file_only: bool,
    result: Result<chan_api::DeleteOutcome, chan_api::PostError>,
) -> Result<String, String> {
    match result {
        Ok(_) => Ok(if file_only {
            format!("Deleted the file of No.{post_no}")
        } else {
            format!("Deleted No.{post_no}")
        }),
        Err(chan_api::PostError::Network(detail)) => {
            Err(format!("Connection error, please retry ({detail})."))
        }
        Err(e) => Err(e.to_string()),
    }
}

/// XT retries a deletion 5 s later when 4chan says to wait.
pub fn delete_should_retry(message: &str) -> bool {
    message
        .split(|c: char| !c.is_alphanumeric())
        .any(|w| w.eq_ignore_ascii_case("wait"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(no: u64) -> Post {
        serde_json::from_value(serde_json::json!({
            "no": no, "resto": 100, "time": 1_700_000_000u64,
            "name": "Anonymous", "com": "hello <b>world</b>"
        }))
        .unwrap()
    }

    fn ctx(p: Post) -> PostMenuContext {
        PostMenuContext {
            scope: MenuScope::Thread,
            board: "g".into(),
            thread_no: 100,
            is_op: p.no == 100,
            post: p,
            is_hidden: false,
            hidden_by_poster_id: false,
            is_stubbed: false,
            is_watched: false,
            selected_text: None,
            plain_comment: None,
        }
    }

    fn labels(entries: &[MenuEntry<PostAction>]) -> Vec<String> {
        entries
            .iter()
            .map(|e| e.label().unwrap_or("---").to_owned())
            .collect()
    }

    fn child_labels(entries: &[MenuEntry<PostAction>], name: &str) -> Vec<String> {
        entries
            .iter()
            .find_map(|e| match e {
                MenuEntry::Submenu { label, children } if label.starts_with(name) => {
                    Some(labels(children))
                }
                _ => None,
            })
            .unwrap_or_default()
    }

    fn defaults() -> AppSettings {
        AppSettings::default()
    }

    fn never(_: bool) -> bool {
        false
    }

    const LATER: f64 = 1_800_000_000.0;

    #[test]
    fn reply_menu_order_matches_the_tauri_app() {
        let mut p = post(123);
        p.tim = Some(1_700_000_000_123);
        p.ext = Some(".png".into());
        p.filename = Some("cat".into());
        p.md5 = Some("abcdefghijklmnopqrstuv==".into());
        p.id = Some("Ab12Cd34".into());
        let m = build_menu(&ctx(p), &defaults(), LATER, &never);
        assert_eq!(
            labels(&m),
            [
                "Report",
                "Open in new tab",
                "Filter",
                "Hide",
                "---",
                "Copy text",
                "Copy link",
                "Archive",
                "Download file",
                "Delete",
                "Edit image",
                "Report to archives"
            ]
        );
        assert_eq!(
            child_labels(&m, "Hide"),
            [
                "Hide this post",
                "Hide post + replies (recursive)",
                "Hide without stub",
                "Hide by Poster ID (Ab12Cd34)"
            ]
        );
        assert_eq!(child_labels(&m, "Delete"), ["Post", "File"]);
        assert_eq!(
            child_labels(&m, "Archive"),
            ["Post", "Filename (cat.png)", "Image MD5"]
        );
    }

    #[test]
    fn xt_menu_options_hide_their_entries() {
        let mut s = defaults();
        s.menu_report_link = false;
        s.menu_delete_link = false;
        s.menu_edit_link = false;
        s.archive_report = false;
        let m = build_menu(&ctx(post(5)), &s, LATER, &never);
        assert_eq!(
            labels(&m),
            [
                "Open in new tab",
                "Filter",
                "Hide",
                "---",
                "Copy text",
                "Copy link",
                "Archive"
            ]
        );
    }

    #[test]
    fn op_without_id_has_no_hide_submenu_and_hidden_posts_offer_show() {
        let op = post(100);
        let m = build_menu(&ctx(op.clone()), &defaults(), LATER, &never);
        assert!(!labels(&m).iter().any(|l| l == "Hide"));
        let mut c = ctx(op);
        c.post.id = Some("Zz".into());
        let m = build_menu(&c, &defaults(), LATER, &never);
        assert_eq!(child_labels(&m, "Hide"), ["Hide by Poster ID (Zz)"]);

        let mut c = ctx(post(7));
        c.post.id = Some("Qq".into());
        c.is_hidden = true;
        c.is_stubbed = true;
        c.hidden_by_poster_id = true;
        let m = build_menu(&c, &defaults(), LATER, &never);
        assert_eq!(
            child_labels(&m, "Show / Hide"),
            ["Show post", "Hide stub completely", "Show Poster ID (Qq)"]
        );
        c.is_stubbed = false;
        c.hidden_by_poster_id = false;
        let m = build_menu(&c, &defaults(), LATER, &never);
        assert_eq!(child_labels(&m, "Show / Hide"), ["Show post"]);
    }

    #[test]
    fn thread_level_menu_has_thread_hiding_and_watch_but_no_delete() {
        let mut c = ctx(post(100));
        c.scope = MenuScope::Catalog;
        let m = build_menu(&c, &defaults(), LATER, &never);
        assert!(!labels(&m).iter().any(|l| l.starts_with("Delete")));
        assert_eq!(
            child_labels(&m, "Hide"),
            [
                "Hide thread (stub)",
                "Hide thread completely",
                "Watch thread"
            ]
        );
        c.is_hidden = true;
        c.is_stubbed = true;
        c.is_watched = true;
        let m = build_menu(&c, &defaults(), LATER, &never);
        assert_eq!(
            child_labels(&m, "Show / Hide"),
            ["Show thread", "Hide thread completely", "Unwatch thread"]
        );
        c.is_stubbed = false;
        let m = build_menu(&c, &defaults(), LATER, &never);
        assert_eq!(
            child_labels(&m, "Show / Hide"),
            ["Show thread", "Unwatch thread"]
        );
    }

    #[test]
    fn delete_shows_the_cooldown_and_queued_entries() {
        let mut p = post(9);
        p.time = 1_000;
        p.tim = Some(1);
        p.ext = Some(".jpg".into());
        let m = build_menu(&ctx(p.clone()), &defaults(), 1_020.2, &|f| f);
        assert!(labels(&m).contains(&"Delete (40)".to_owned()));
        assert_eq!(child_labels(&m, "Delete"), ["Post", "Deleting file..."]);
        p.filedeleted = Some(1);
        let m = build_menu(&ctx(p), &defaults(), LATER, &never);
        assert_eq!(child_labels(&m, "Delete"), ["Post"]);
        assert!(!labels(&m).contains(&"Download file".to_owned()));
        assert!(!labels(&m).contains(&"Edit image".to_owned()));
    }

    #[test]
    fn filter_lines_per_field_match_xt() {
        let mut p = post(55);
        p.name = Some("Bob &amp; Co".into());
        p.trip = Some("!Tr1p".into());
        p.id = Some("Ab12Cd34".into());
        p.country = Some("US".into());
        p.country_name = Some("United States".into());
        p.sub = Some("Hello (world)".into());
        p.tim = Some(1);
        p.ext = Some(".webm".into());
        p.filename = Some("my.file".into());
        p.md5 = Some("0123456789abcdefABCDEF==".into());
        p.w = Some(640);
        p.h = Some(480);
        p.fsize = Some(2048);
        let mut c = ctx(p);
        c.selected_text = Some("  a.b selection  ".into());
        let opts = filter_options(&c);
        let find = |field: &str| -> Vec<(String, String)> {
            opts.iter()
                .filter(|(f, _, _)| f == field)
                .map(|(_, l, line)| (l.clone(), line.clone()))
                .collect()
        };
        assert_eq!(
            find("name"),
            [("Name (Bob & Co)".into(), "/^Bob & Co$/".into())]
        );
        assert_eq!(
            find("tripcode"),
            [("Tripcode (!Tr1p)".into(), "/^!Tr1p$/".into())]
        );
        assert_eq!(
            find("uniqueID"),
            [("Unique ID (Ab12Cd34)".into(), "/Ab12Cd34/".into())]
        );
        assert_eq!(find("subject")[0].1, "/^Hello \\(world\\)$/");
        let comment = find("comment");
        assert_eq!(
            comment[0],
            (
                "Comment selection (\"a.b selection\")".into(),
                "/a\\.b selection/".into()
            )
        );
        assert_eq!(comment[1].1, "/^hello world$/");
        assert_eq!(find("flag")[0].1, "/^United States$/");
        assert_eq!(find("filename")[0].1, "/^my\\.file\\.webm$/");
        assert_eq!(
            find("MD5"),
            [(
                "Image MD5 (0123456789ab…)".into(),
                "/0123456789abcdefABCDEF==/".into()
            )]
        );
        // Order of fields follows XT.
        let fields: Vec<&str> = opts.iter().map(|(f, _, _)| f.as_str()).collect();
        let pos = |f: &str| fields.iter().position(|x| *x == f).unwrap();
        assert!(pos("name") < pos("uniqueID") && pos("uniqueID") < pos("tripcode"));
        assert!(pos("comment") < pos("flag") && pos("filename") < pos("MD5"));
    }

    #[test]
    fn short_labels_collapse_whitespace_and_cut() {
        assert_eq!(short("a\n\n b", 26), "a b");
        assert_eq!(short("abcdefghij", 4), "abcd…");
        assert_eq!(short("äöüßé", 5), "äöüßé");
    }

    #[test]
    fn filter_rules_append_and_undo_like_the_tauri_app() {
        let mut f = BTreeMap::new();
        append_filter_rule(&mut f, "MD5", "/abc/");
        assert_eq!(f["MD5"], "/abc/");
        f.insert("name".into(), "/^x$/\n\n".into());
        append_filter_rule(&mut f, "name", "/^y$/");
        assert_eq!(f["name"], "/^x$/\n/^y$/");
        append_filter_rule(&mut f, "name", "/^x$/");
        remove_filter_rule_exact(&mut f, "name", "/^x$/");
        assert_eq!(f["name"], "/^x$/\n/^y$/", "the last equal line goes");
        remove_filter_rule_exact(&mut f, "name", "/^nope$/");
        assert_eq!(f["name"], "/^x$/\n/^y$/");
        assert_eq!(
            quick_md5_action("abcdefghijklmnop=="),
            PostAction::Filter {
                field: "MD5".into(),
                line: "/abcdefghijklmnop==/".into(),
                label: "MD5 abcdefghijkl…".into()
            }
        );
    }

    #[test]
    fn archive_options_cover_name_trip_flag_file_md5() {
        let mut p = post(1);
        p.name = Some("Some Very Long Name Indeed".into());
        p.trip = Some("!abc".into());
        p.board_flag = Some("PC".into());
        p.flag_name = Some("Pirate".into());
        p.filename = Some("pic".into());
        p.ext = Some(".jpg".into());
        p.md5 = Some("m==".into());
        let o = archive_options(&p);
        let labels: Vec<&str> = o.iter().map(|(l, _, _)| l.as_str()).collect();
        assert_eq!(
            labels,
            [
                "Post",
                "Name (Some Very Long Name )",
                "Tripcode (!abc)",
                "Flag (Pirate)",
                "Filename (pic.jpg)",
                "Image MD5"
            ]
        );
        assert_eq!(o[1].1.as_deref(), Some("username"));
        assert_eq!(o[3].2.as_deref(), Some("PC"));
        assert_eq!(
            o[5],
            ("Image MD5".into(), Some("image".into()), Some("m==".into()))
        );
    }

    #[test]
    fn links_text_and_report_page() {
        assert_eq!(
            post_link("g", 100, 123),
            "https://boards.4chan.org/g/thread/100#p123"
        );
        assert_eq!(
            report_page_url("g", 123).unwrap(),
            "https://sys.4chan.org/g/imgboard.php?mode=report&no=123"
        );
        assert!(report_page_url("../x", 1).is_err());
        assert!(report_page_url("g", 0).is_err());
        let c = ctx(post(5));
        assert_eq!(copy_text(&c), "hello world");
        let mut c2 = c.clone();
        c2.plain_comment = Some("rendered".into());
        assert_eq!(copy_text(&c2), "rendered");
        assert_eq!(open_tab_target(&c), (Some(5), None));
        let mut op = ctx(post(100));
        op.post.sub = Some("Sub &amp; ject".into());
        assert_eq!(open_tab_target(&op), (None, Some("Sub & ject".into())));
        let mut p = post(1);
        p.tim = Some(42);
        p.ext = Some(".png".into());
        assert_eq!(download_file_name(&p), "42.png");
        p.filename = Some("a:b?c".into());
        assert_eq!(download_file_name(&p), "a_b_c.png");
        assert!(delete_should_retry(
            "You must wait longer before deleting this post."
        ));
        assert!(!delete_should_retry("Password incorrect."));
    }

    /// The deletion path runs only against a local mock server here (never 4chan).
    #[test]
    fn delete_goes_through_chan_client_to_a_local_mock_only() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                let mut bodies = Vec::new();
                for reply in [
                    "<html><head><title>Updating index...</title></head></html>",
                    "<html><body><span id=\"errmsg\">Error: You must wait longer before deleting this post.</span></body></html>",
                ] {
                    let (mut sock, _) = listener.accept().await.unwrap();
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        let n = sock.read(&mut chunk).await.unwrap();
                        buf.extend_from_slice(&chunk[..n]);
                        let text = String::from_utf8_lossy(&buf).to_string();
                        if let Some(head_end) = text.find("\r\n\r\n") {
                            let len = text[..head_end]
                                .lines()
                                .find_map(|l| {
                                    let (k, v) = l.split_once(':')?;
                                    k.eq_ignore_ascii_case("content-length")
                                        .then(|| v.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .unwrap_or(0);
                            if buf.len() >= head_end + 4 + len {
                                break;
                            }
                        }
                        if n == 0 {
                            break;
                        }
                    }
                    bodies.push(String::from_utf8_lossy(&buf).to_string());
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                        reply.len()
                    );
                    sock.write_all(resp.as_bytes()).await.unwrap();
                    let _ = sock.shutdown().await;
                }
                bodies
            });
            let client = chan_api::ChanClient::new()
                .unwrap()
                .with_sys_base(format!("http://{addr}"));
            let ok = delete_post(&client, "g", 4242, true, "pw1").await;
            assert_eq!(ok, Ok("Deleted the file of No.4242".into()));
            let err = delete_post(&client, "g", 4243, false, "pw2").await.unwrap_err();
            assert!(delete_should_retry(&err), "{err}");
            let bodies = server.await.unwrap();
            assert!(bodies[0].starts_with("POST /g/imgboard.php"));
            assert!(bodies[0].contains("usrdel") && bodies[0].contains("onlyimgdel"));
            assert!(bodies[0].contains("pw1") && bodies[0].contains("name=\"4242\""));
            assert!(!bodies[1].contains("onlyimgdel") && bodies[1].contains("pw2"));
        });
        assert!(delete_post_rejects_bad_boards());
    }

    fn delete_post_rejects_bad_boards() -> bool {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            // An invalid board never reaches the network.
            let client = chan_api::ChanClient::new()
                .unwrap()
                .with_sys_base("http://127.0.0.1:9");
            delete_post(&client, "../x", 1, false, "").await.is_err()
        })
    }
}
