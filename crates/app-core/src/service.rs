//! Core UI-agnostic services: catalog, threads, settings, filters, watched threads,
//! read state, hidden items, XT configuration, and archive helpers.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

use chan_api::{BoardInfo, CatalogPage, ChanClient, ChanError, Post};
use serde::Serialize;
use storage::{
    AppSettings, HiddenPost, HiddenPosterId, HiddenThread, ReadState, Store, WatchedThread,
    XtHiddenCounts,
};

use crate::AppCore;

/// Key in SQLite `kv_cache` storing the cached `/boards.json` payload.
pub const BOARDS_CACHE_KEY: &str = "boards_json";

/// Maximum age (12 hours) before a SQLite-cached `/boards.json` entry triggers a
/// silent background refresh after returning immediately.
pub const BOARDS_CACHE_STALE_SECS: i64 = 12 * 60 * 60;

/// Settings-table key holding the last known catalog page of each watched thread.
pub const WATCHED_PAGES_KEY: &str = "watcher_pages";

/// Settings-table key listing dead watched threads that a fresh request confirmed are gone
/// (`board:thread_no`), so they are not asked about again.
pub const GONE_THREADS_KEY: &str = "watcher_gone";

/// Largest settings file accepted by `import_settings_file` (real XT exports are ~0.2 MB).
const MAX_IMPORT_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Application metadata returned by `app_info`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct AppInfo {
    pub version: &'static str,
    pub api_base: &'static str,
    pub media_base: &'static str,
    pub filter_fields: usize,
    pub db_file: &'static str,
}

/// Catalog payload returned by `get_catalog`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CatalogPayload {
    pub board: String,
    pub pages: Arc<Vec<CatalogPage>>,
    pub not_modified: bool,
    pub last_modified: Option<String>,
    pub fetched_at: u64,
}

/// Live OP metadata returned alongside a thread payload.
#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
pub struct ThreadOpMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archived_on: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub closed: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sticky: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bumplimit: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub imagelimit: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replies: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub images: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unique_ips: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_modified: Option<u64>,
}

impl ThreadOpMeta {
    /// Extracts live OP fields from a 4chan [`Post`].
    pub fn from_post(post: &Post) -> Self {
        Self {
            archived: post.archived,
            archived_on: post.archived_on,
            closed: post.closed,
            sticky: post.sticky,
            bumplimit: post.bumplimit,
            imagelimit: post.imagelimit,
            replies: post.replies,
            images: post.images,
            unique_ips: post.unique_ips,
            last_modified: post.last_modified,
        }
    }
}

/// Thread payload returned by `get_thread` and `fetch_archived_thread`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ThreadPayload {
    pub board: String,
    pub thread_no: u64,
    pub posts: Arc<Vec<Post>>,
    pub not_modified: bool,
    pub last_modified: Option<String>,
    pub fetched_at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub op_meta: Option<ThreadOpMeta>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub present_post_nos: Option<Vec<u64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub archive_name: Option<String>,
}

/// Summary payload returned by `import_settings_json`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ImportSummary {
    pub source_format: String,
    pub source_version: Option<String>,
    pub boards_imported: usize,
    pub filter_rules_imported: usize,
    pub watched_imported: usize,
    pub settings_applied: Vec<String>,
    pub warnings: Vec<String>,
    /// Active filter rules imported per 4chan X filter field.
    pub filters_by_field: BTreeMap<String, usize>,
    /// Last-read positions imported from `lastReadPosts`.
    pub read_positions_imported: usize,
    /// Whether user CSS was imported.
    pub custom_css_imported: bool,
    /// What happened to each key of the imported 4chan X / XT `Conf`.
    pub key_report: filters::ConfKeyReport,
    pub settings: AppSettings,
    pub filters: BTreeMap<String, String>,
    pub watched_threads: Vec<WatchedThread>,
}

/// Builds the static `AppInfo` payload.
pub fn build_app_info(media_base: &'static str) -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION"),
        api_base: chan_api::API_BASE,
        media_base,
        filter_fields: filters::FILTER_FIELDS.len(),
        db_file: storage::DB_FILE_NAME,
    }
}

/// Formats `ChanError`, preserving both `"404"` and `"resource not found"`
/// for `ChanError::NotFound` so callers detect pruned/deleted threads reliably.
pub fn format_chan_error(err: &ChanError) -> String {
    match err {
        ChanError::NotFound(url) => format!("404 resource not found: {url}"),
        other => other.to_string(),
    }
}

/// Populates `updated_at` with the current Unix timestamp when the caller omits it (`0`).
pub fn normalize_watched_thread(mut thread: WatchedThread) -> WatchedThread {
    if thread.updated_at == 0 {
        thread.updated_at = storage::now_unix_secs();
    }
    thread
}

/// Populates `created_at` with the current Unix timestamp when the caller omits it (`0`).
pub fn normalize_hidden_post(mut entry: HiddenPost) -> HiddenPost {
    if entry.created_at == 0 {
        entry.created_at = storage::now_unix_secs();
    }
    entry
}

/// Populates `created_at` with the current Unix timestamp when the caller omits it (`0`).
pub fn normalize_hidden_poster_id(mut entry: HiddenPosterId) -> HiddenPosterId {
    if entry.created_at == 0 {
        entry.created_at = storage::now_unix_secs();
    }
    entry
}

/// Populates `created_at` with the current Unix timestamp when the caller omits it (`0`).
pub fn normalize_hidden_thread(mut entry: HiddenThread) -> HiddenThread {
    if entry.created_at == 0 {
        entry.created_at = storage::now_unix_secs();
    }
    entry
}

/// Extracts the live OP metadata from a full thread response.
///
/// 4chan attaches `archived`/`closed`/`replies`/limits to the OP only. Extracting it from
/// the unfiltered response keeps OP status fresh even on delta (`after_no`) polls.
pub fn extract_op_meta(posts: &[Post], thread_no: u64) -> Option<ThreadOpMeta> {
    posts
        .iter()
        .find(|p| p.no == thread_no || p.resto == 0)
        .map(ThreadOpMeta::from_post)
}

/// All post numbers present in a full thread response (used to detect deleted posts).
pub fn extract_present_post_nos(posts: &[Post]) -> Vec<u64> {
    posts.iter().map(|p| p.no).collect()
}

/// Builds the [`ThreadPayload`] returned for a thread loaded from a third-party archive.
pub fn archived_thread_payload(
    board: String,
    thread_no: u64,
    archive_name: String,
    posts: Vec<Post>,
) -> ThreadPayload {
    let present_post_nos = Some(extract_present_post_nos(&posts));
    ThreadPayload {
        board,
        thread_no,
        posts: Arc::new(posts),
        not_modified: false,
        last_modified: None,
        fetched_at: u64::try_from(storage::now_unix_secs()).unwrap_or(0),
        op_meta: None,
        present_post_nos,
        archive_name: Some(archive_name),
    }
}

/// Sanitizes `scroll_y` so non-finite (`NaN`, `±Inf`) or negative values never reach SQLite
/// as `NULL` or invalid offsets.
pub fn sanitize_scroll_y(scroll_y: f64) -> f64 {
    if scroll_y.is_finite() && scroll_y >= 0.0 {
        scroll_y
    } else {
        0.0
    }
}

/// 1-based page of every thread listed in a catalog.
pub(crate) fn catalog_pages_map(pages: &[CatalogPage]) -> BTreeMap<u64, u32> {
    let mut out = BTreeMap::new();
    for (i, page) in pages.iter().enumerate() {
        let n = if page.page > 0 {
            page.page
        } else {
            u32::try_from(i + 1).unwrap_or(u32::MAX)
        };
        for t in &page.threads {
            out.insert(t.no, n);
        }
    }
    out
}

/// Stores the catalog page of `threads` (watched threads of `board`); best effort.
pub(crate) fn record_watched_pages_inner(
    store: &Store,
    board: &str,
    catalog: &[CatalogPage],
    threads: &[WatchedThread],
) {
    let by_no = catalog_pages_map(catalog);
    let mut pages: BTreeMap<String, u32> = store
        .get_setting_json(WATCHED_PAGES_KEY)
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    for t in threads {
        let key = format!("{board}:{}", t.thread_no);
        match by_no.get(&t.thread_no) {
            Some(&p) => {
                pages.insert(key, p);
            }
            None => {
                pages.remove(&key);
            }
        }
    }
    if let Ok(value) = serde_json::to_value(&pages) {
        let _ = store.save_setting_json(WATCHED_PAGES_KEY, &value);
    }
}

/// Fast catalog-based batch refresh for all live watched threads.
///
/// Groups non-dead watched threads by unique board, calls `chan.catalog_background(&board, true)`
/// once per board so background refreshes never stall interactive requests, reconciles reply
/// counts and archived/dead status via `store.update_watched_stats`, and returns the freshly
/// ordered list from SQLite. Already-dead threads are skipped.
pub async fn refresh_watched_threads_inner(
    chan: &ChanClient,
    store: &Store,
) -> Result<Vec<WatchedThread>, String> {
    let watched = store.list_watched_threads().map_err(|e| e.to_string())?;
    let key = |t: &WatchedThread| format!("{}:{}", t.board, t.thread_no);
    let mut gone: BTreeSet<String> = store
        .get_setting_json(GONE_THREADS_KEY)
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default();
    let keys: BTreeSet<String> = watched.iter().map(key).collect();
    gone.retain(|k| keys.contains(k));

    // Threads the catalog can't answer for, each needing a request of its own: missing from
    // it, or marked dead without that having been confirmed.
    let mut unsure: Vec<WatchedThread> = Vec::new();
    let mut by_board: BTreeMap<String, Vec<WatchedThread>> = BTreeMap::new();
    for thread in watched {
        if thread.dead {
            if !thread.archived && !gone.contains(&key(&thread)) {
                unsure.push(thread);
            }
            continue;
        }
        by_board
            .entry(thread.board.clone())
            .or_default()
            .push(thread);
    }

    for (board, threads) in by_board {
        let Ok(catalog) = chan.catalog_background(&board, true).await else {
            // Skip transient network/server errors without falsely marking live threads dead.
            continue;
        };

        let mut catalog_index: HashMap<u64, &Post> = HashMap::new();
        for page in catalog.data.iter() {
            for post in &page.threads {
                catalog_index.insert(post.no, post);
            }
        }
        // XT "Show Page": remember the page each watched thread is on.
        record_watched_pages_inner(store, &board, &catalog.data, &threads);

        for thread in threads {
            if let Some(op) = catalog_index.get(&thread.thread_no) {
                let total_replies = op.replies.unwrap_or(thread.total_replies);
                let archived = op.archived.unwrap_or(0) != 0;
                store
                    .update_watched_stats(
                        &thread.board,
                        thread.thread_no,
                        total_replies,
                        false,
                        archived,
                    )
                    .map_err(|e| e.to_string())?;
            } else {
                unsure.push(thread);
            }
        }
    }

    // Only a fresh answer about the thread itself changes its state: an error or timeout says
    // neither that it is dead nor that it is alive.
    for thread in unsure {
        let (replies, dead, archived) =
            match chan.thread(&thread.board, thread.thread_no, true).await {
                Ok(res) => {
                    let op = res.data.iter().find(|p| p.no == thread.thread_no);
                    if op.is_some_and(|op| op.archived.unwrap_or(0) != 0) {
                        (0, true, true)
                    } else {
                        let replies = op.and_then(|op| op.replies);
                        (replies.unwrap_or(thread.total_replies), false, false)
                    }
                }
                Err(ChanError::NotFound(_)) => {
                    gone.insert(key(&thread));
                    // 0 replies with dead=true keeps the last known reply & unread counts.
                    (0, true, thread.archived)
                }
                Err(_) => continue,
            };
        store
            .update_watched_stats(&thread.board, thread.thread_no, replies, dead, archived)
            .map_err(|e| e.to_string())?;
    }
    let gone = serde_json::to_value(&gone).map_err(|e| e.to_string())?;
    store
        .save_setting_json(GONE_THREADS_KEY, &gone)
        .map_err(|e| e.to_string())?;

    store.list_watched_threads().map_err(|e| e.to_string())
}

/// Loads boards with an instant SQLite `kv_cache` fast path.
///
/// When `!force`, checks `store.get_cached_json("boards_json")`: if valid `Vec<BoardInfo>`,
/// returns it immediately with zero network wait, flagging `needs_bg_refresh = true` whenever
/// the cached snapshot is older than 12 hours. On cache miss, parse failure, or `force = true`,
/// fetches from `chan.boards(force)` and persists the JSON snapshot to SQLite.
pub async fn get_boards_inner(
    chan: &ChanClient,
    store: &Store,
    force: bool,
) -> Result<(Arc<Vec<BoardInfo>>, bool), String> {
    if !force
        && let Ok(Some((cached_json, updated_at))) = store.get_cached_json(BOARDS_CACHE_KEY)
        && let Ok(boards) = serde_json::from_str::<Vec<BoardInfo>>(&cached_json)
        && !boards.is_empty()
    {
        let age_secs = storage::now_unix_secs().saturating_sub(updated_at);
        let is_stale = age_secs > BOARDS_CACHE_STALE_SECS;
        return Ok((Arc::new(boards), is_stale));
    }

    let res = (if force {
        chan.boards(true).await
    } else {
        // Non-forced loads are startup/background refreshes and must not reserve an
        // interactive rate-limit slot ahead of the first catalog/thread request.
        chan.boards_background(false).await
    })
    .map_err(|e| format_chan_error(&e))?;
    if let Ok(json) = serde_json::to_string(res.data.as_ref()) {
        let _ = store.save_cached_json(BOARDS_CACHE_KEY, &json, storage::now_unix_secs());
    }
    Ok((res.data, false))
}

/// Fetches a board catalog.
pub async fn get_catalog_inner(
    chan: &ChanClient,
    board: String,
    force: bool,
) -> Result<CatalogPayload, String> {
    let res = chan
        .catalog(&board, force)
        .await
        .map_err(|e| format_chan_error(&e))?;
    Ok(CatalogPayload {
        board,
        pages: res.data,
        not_modified: res.not_modified,
        last_modified: res.last_modified,
        fetched_at: res.fetched_at,
    })
}

/// Fetches a thread with optional incremental delta filtering (`after_no`).
///
/// When `after_no` is `Some(after)` with `after > 0`:
/// - On HTTP 304 (`res.not_modified`), returns an empty `posts` vector to minimize IPC JSON.
/// - Otherwise returns only posts with `p.no > after`.
pub async fn get_thread_inner(
    chan: &ChanClient,
    board: String,
    thread_no: u64,
    force: bool,
    after_no: Option<u64>,
) -> Result<ThreadPayload, String> {
    let res = chan
        .thread(&board, thread_no, force)
        .await
        .map_err(|e| format_chan_error(&e))?;

    let (op_meta, present_post_nos) = if res.not_modified {
        (None, None)
    } else {
        (
            extract_op_meta(&res.data, thread_no),
            Some(extract_present_post_nos(&res.data)),
        )
    };

    let posts = match after_no {
        Some(after) if after > 0 => {
            if res.not_modified {
                Arc::new(Vec::new())
            } else {
                Arc::new(res.data.iter().filter(|p| p.no > after).cloned().collect())
            }
        }
        _ => res.data,
    };

    Ok(ThreadPayload {
        board,
        thread_no,
        posts,
        not_modified: res.not_modified,
        last_modified: res.last_modified,
        fetched_at: res.fetched_at,
        op_meta,
        present_post_nos,
        archive_name: None,
    })
}

/// Exports the full Phoenix settings, filters, and watched threads JSON bundle from SQLite.
pub fn export_settings_json_inner(store: &Store) -> Result<String, String> {
    store.export_bundle_json().map_err(|e| e.to_string())
}

/// Reads a settings export from disk as UTF-8 text, with plain-language errors.
pub fn read_settings_file(path: &Path) -> Result<String, String> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let meta = std::fs::metadata(path).map_err(|e| format!("Could not open \"{name}\": {e}"))?;
    if meta.is_dir() {
        return Err(format!("\"{name}\" is a folder, not a settings file."));
    }
    if meta.len() > MAX_IMPORT_FILE_BYTES {
        return Err(format!(
            "\"{name}\" is too large ({} MB) to be a 4chan X / XT settings export.",
            meta.len() / (1024 * 1024)
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Could not read \"{name}\": {e}"))?;
    String::from_utf8(bytes).map_err(|_| {
        format!("\"{name}\" is not a text file, so it cannot be a 4chan X / XT settings export.")
    })
}

/// Writes an export string to disk.
pub fn save_export_file(path: &Path, contents: &str) -> Result<(), String> {
    std::fs::write(path, contents).map_err(|e| format!("Could not save the export: {e}"))
}

/// Builds a 4chan XT export from Phoenix state plus the preserved original `Conf`.
pub fn export_4chan_xt_json_inner(store: &Store) -> Result<String, String> {
    let settings = store.get_settings().map_err(|e| e.to_string())?;
    let filters = store.get_filters().map_err(|e| e.to_string())?;
    let preserved = store
        .get_setting_json(storage::FOURCHAN_X_DOC_KEY)
        .map_err(|e| e.to_string())?;
    let watched: Vec<filters::ImportedWatchedThread> = store
        .list_watched_threads()
        .map_err(|e| e.to_string())?
        .into_iter()
        .map(|t| {
            let text = if t.subject.is_empty() {
                &t.teaser
            } else {
                &t.subject
            };
            filters::ImportedWatchedThread {
                excerpt: if text.is_empty() {
                    String::new()
                } else {
                    format!("/{}/ - {}", t.board, text)
                },
                board: t.board,
                thread_no: t.thread_no,
                dead: t.dead,
                archived: t.archived,
                last_seen_no: t.last_seen_no,
                total_replies: t.total_replies,
                unread: t.unread_count,
            }
        })
        .collect();
    let doc = filters::build_4chan_xt_export(&filters::XtExportInput {
        preserved: preserved.as_ref(),
        favorite_boards: &settings.favorite_boards,
        auto_update_secs: settings.auto_update_secs,
        image_hover: settings.image_hover,
        inline_quotes: settings.inline_quotes,
        enable_custom_css: settings.enable_custom_css,
        custom_css: &settings.custom_css,
        filters: &filters,
        watched_threads: &watched,
        date_ms: storage::now_unix_secs().saturating_mul(1000),
    });
    serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())
}

/// The XT export with or without history (XT `Export History`); `None` follows the setting.
pub fn export_4chan_xt_json_with_history(
    store: &Store,
    include_history: Option<bool>,
) -> Result<String, String> {
    let json = export_4chan_xt_json_inner(store)?;
    let include = match include_history {
        Some(v) => v,
        None => {
            store
                .get_settings()
                .map_err(|e| e.to_string())?
                .export_history
        }
    };
    let mut doc: serde_json::Value = serde_json::from_str(&json).map_err(|e| e.to_string())?;
    let history = if include {
        Some(crate::xt_history::load_history(store)?)
    } else {
        None
    };
    crate::xt_history::apply_history(&mut doc, history);
    serde_json::to_string_pretty(&doc).map_err(|e| e.to_string())
}

/// Parses a 4chan X, 4chan XT, or Phoenix settings JSON export, merges settings/filters/watched
/// threads into SQLite, and returns an [`ImportSummary`].
pub fn import_settings_json_inner(store: &Store, json: &str) -> Result<ImportSummary, String> {
    let imported = filters::parse_4chan_x_json(json).map_err(|e| e.to_string())?;

    if let Some(doc) = &imported.preserved {
        store
            .save_setting_json(storage::FOURCHAN_X_DOC_KEY, doc)
            .map_err(|e| e.to_string())?;
    }

    let mut merged = store.get_settings().map_err(|e| e.to_string())?;
    let mut boards_imported = 0usize;
    let custom_css_imported = imported.custom_css.is_some();

    if let Some(theme) = imported.theme {
        merged.theme = theme;
    }
    if let Some(boards) = imported.favorite_boards {
        boards_imported = boards.len();
        merged.favorite_boards = boards;
    }
    if let Some(secs) = imported.auto_update_secs {
        merged.auto_update_secs = secs;
    }
    if let Some(image_hover) = imported.image_hover {
        merged.image_hover = image_hover;
    }
    if let Some(inline_quotes) = imported.inline_quotes {
        merged.inline_quotes = inline_quotes;
    }
    if let Some(catalog_sort) = imported.catalog_sort {
        merged.catalog_sort = catalog_sort;
    }
    if let Some(show_nsfw_boards) = imported.show_nsfw_boards {
        merged.show_nsfw_boards = show_nsfw_boards;
    }
    if let Some(use_media_proxy) = imported.use_media_proxy {
        merged.use_media_proxy = use_media_proxy;
    }
    if let Some(enable_custom_css) = imported.enable_custom_css {
        merged.enable_custom_css = enable_custom_css;
    }
    if let Some(custom_css) = imported.custom_css {
        merged.custom_css = custom_css;
    }

    store.save_settings(&merged).map_err(|e| e.to_string())?;

    let mut merged_filters = store.get_filters().map_err(|e| e.to_string())?;
    for (field, rules) in imported.filters {
        if !rules.trim().is_empty() {
            merged_filters.insert(field, rules);
        }
    }
    store
        .save_filters(&merged_filters)
        .map_err(|e| e.to_string())?;
    let saved_filters = store.get_filters().map_err(|e| e.to_string())?;

    let now = storage::now_unix_secs();
    let mut watched_imported = 0usize;
    for item in &imported.watched_threads {
        let (subject, teaser) = extract_subject_and_teaser(&item.board, &item.excerpt);
        let existing = store
            .get_watched_thread(&item.board, item.thread_no)
            .map_err(|e| e.to_string())?;
        let record = match existing {
            Some(mut prev) => {
                if !subject.is_empty() {
                    prev.subject = subject;
                }
                if !teaser.is_empty() {
                    prev.teaser = teaser;
                }
                prev.dead = item.dead;
                prev.archived = prev.archived || item.archived;
                prev.total_replies = prev.total_replies.max(item.total_replies);
                prev.last_seen_no = prev.last_seen_no.max(item.last_seen_no);
                prev.updated_at = now;
                prev
            }
            None => WatchedThread {
                board: item.board.clone(),
                thread_no: item.thread_no,
                subject,
                teaser,
                thumb_tim: None,
                total_replies: item.total_replies,
                unread_count: item.unread,
                last_seen_no: item.last_seen_no,
                dead: item.dead,
                archived: item.archived,
                updated_at: now,
            },
        };
        store
            .upsert_watched_thread(&record)
            .map_err(|e| e.to_string())?;
        watched_imported += 1;
    }

    let mut read_positions_imported = 0usize;
    for pos in &imported.read_positions {
        let existing = store
            .get_read_state(&pos.board, pos.thread_no)
            .map_err(|e| e.to_string())?;
        if existing
            .as_ref()
            .is_some_and(|s| s.last_seen_no >= pos.last_read_no)
        {
            continue;
        }
        store
            .save_read_state(&ReadState {
                board: pos.board.clone(),
                thread_no: pos.thread_no,
                last_seen_no: pos.last_read_no,
                scroll_y: existing.map_or(0.0, |s| s.scroll_y),
                updated_at: now,
            })
            .map_err(|e| e.to_string())?;
        read_positions_imported += 1;
    }

    let watched_threads = store.list_watched_threads().map_err(|e| e.to_string())?;

    Ok(ImportSummary {
        source_format: imported.source_format,
        source_version: imported.source_version,
        boards_imported,
        filter_rules_imported: imported.filter_rules_count,
        watched_imported,
        settings_applied: imported.applied_keys,
        warnings: imported.warnings,
        filters_by_field: imported.filters_by_field,
        read_positions_imported,
        custom_css_imported,
        key_report: imported.key_report,
        settings: merged,
        filters: saved_filters,
        watched_threads,
    })
}

/// Replaces the `Conf` object of the stored 4chan XT document.
/// The document's `version` and `date` are kept; without a stored document a new one is made.
pub fn save_xt_conf_inner(store: &Store, conf: serde_json::Value) -> Result<(), String> {
    if !conf.is_object() {
        return Err("4chan XT settings must be a JSON object.".into());
    }
    let mut doc = store
        .get_setting_json(storage::FOURCHAN_X_DOC_KEY)
        .map_err(|e| e.to_string())?
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({ "version": filters::XT_EXPORT_VERSION }));
    if let Some(root) = doc.as_object_mut() {
        root.insert("Conf".into(), conf);
    }
    store
        .save_setting_json(storage::FOURCHAN_X_DOC_KEY, &doc)
        .map_err(|e| e.to_string())
}

/// Extracts a clean `(subject, teaser)` pair from a 4chan X / 4chan XT watched-thread excerpt.
pub fn extract_subject_and_teaser(board: &str, excerpt: &str) -> (String, String) {
    let trimmed = excerpt.trim();
    if trimmed.is_empty() {
        return (String::new(), String::new());
    }

    let prefix_dash = format!("/{board}/ - ");
    let prefix_space = format!("/{board}/ ");
    let cleaned = if trimmed
        .get(..prefix_dash.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(&prefix_dash))
    {
        trimmed[prefix_dash.len()..].trim()
    } else if trimmed
        .get(..prefix_space.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(&prefix_space))
    {
        trimmed[prefix_space.len()..].trim()
    } else {
        trimmed
    };

    if cleaned.is_empty() {
        return (String::new(), String::new());
    }

    if let Some((first, rest)) = cleaned.split_once('\n') {
        let subject = truncate_chars(&collapse_whitespace(first), 120);
        let teaser = truncate_chars(&collapse_whitespace(rest), 200);
        return (subject, teaser);
    }

    let single = collapse_whitespace(cleaned);
    if single.chars().count() <= 120 {
        (single, String::new())
    } else {
        let subject = truncate_chars(&single, 120);
        let teaser = truncate_chars(&single, 200);
        (subject, teaser)
    }
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((idx, _)) => text[..idx].trim_end().to_owned(),
        None => text.to_owned(),
    }
}

/// Builds external FoolFuuka archive links for a board, thread, post, or field search.
pub fn get_archive_links(
    board: &str,
    thread_no: Option<u64>,
    post_no: Option<u64>,
    field: Option<&str>,
    value: Option<&str>,
) -> Result<Vec<archive::ArchiveLink>, String> {
    chan_api::validate_board(board).map_err(|e| e.to_string())?;
    Ok(archive::archive_links_for(
        board, thread_no, post_no, field, value,
    ))
}

/// Fetches a dead or pruned thread from the built-in FoolFuuka archive list.
pub async fn fetch_archived_thread(board: String, thread_no: u64) -> Result<ThreadPayload, String> {
    let archives = archive::archives_for_board(&board);
    let (archive_name, posts) = archive::fetch_archived_thread(&board, thread_no, &archives)
        .await
        .map_err(|e| e.to_string())?;
    Ok(archived_thread_payload(
        board,
        thread_no,
        archive_name,
        posts,
    ))
}

/// Searches built-in FoolFuuka archives for posts matching `query`.
pub async fn search_archive(
    query: &archive::ArchiveSearchQuery,
) -> Result<archive::ArchiveSearchResult, String> {
    let archives = archive::archives_for_board(&query.board);
    archive::search_archive(query, &archives)
        .await
        .map_err(|e| e.to_string())
}

/// Returns the archive names that accept reports for `board`.
pub fn archive_report_targets(board: &str) -> Vec<String> {
    archive::report_archives_for_board(board)
        .into_iter()
        .map(|a| a.name)
        .collect()
}

/// Reports a post to every archive that takes reports for its board (XT Archive Report).
pub async fn report_to_archives(
    board: &str,
    post_no: u64,
    reason: &str,
) -> Result<Vec<archive::ArchiveReportResult>, String> {
    let archives = archive::report_archives_for_board(board);
    archive::report_to_archives(board, post_no, reason, &archives)
        .await
        .map_err(|e| e.to_string())
}

impl AppCore {
    /// Returns board list using the SQLite fast path and spawns a silent background refresh if stale.
    pub async fn get_boards(&self, force: bool) -> Result<Arc<Vec<BoardInfo>>, String> {
        let (boards, needs_bg_refresh) = get_boards_inner(&self.chan, &self.store, force).await?;
        if needs_bg_refresh {
            let chan = self.chan.clone();
            let store = Arc::clone(&self.store);
            tokio::spawn(async move {
                if let Ok(res) = chan.boards_background(true).await
                    && let Ok(json) = serde_json::to_string(res.data.as_ref())
                {
                    let _ =
                        store.save_cached_json(BOARDS_CACHE_KEY, &json, storage::now_unix_secs());
                }
            });
        }
        Ok(boards)
    }

    /// Fetches a board catalog.
    pub async fn get_catalog(&self, board: String, force: bool) -> Result<CatalogPayload, String> {
        get_catalog_inner(&self.chan, board, force).await
    }

    /// Fetches a thread, optionally returning only posts newer than `after_no`.
    pub async fn get_thread(
        &self,
        board: String,
        thread_no: u64,
        force: bool,
        after_no: Option<u64>,
    ) -> Result<ThreadPayload, String> {
        get_thread_inner(&self.chan, board, thread_no, force, after_no).await
    }

    /// Spawns a background prefetch for a thread.
    pub fn prefetch_thread(&self, board: String, thread_no: u64) {
        if chan_api::validate_board(&board).is_err() {
            return;
        }
        let chan = self.chan.clone();
        tokio::spawn(async move {
            let _ = chan.prefetch_thread(&board, thread_no).await;
        });
    }

    pub async fn get_settings(&self) -> Result<AppSettings, String> {
        self.with_store(|store| store.get_settings()).await
    }

    pub async fn save_settings(&self, settings: AppSettings) -> Result<AppSettings, String> {
        self.with_store(move |store| {
            store.save_settings(&settings)?;
            Ok(settings)
        })
        .await
    }

    pub async fn get_filters(&self) -> Result<BTreeMap<String, String>, String> {
        self.with_store(|store| store.get_filters()).await
    }

    pub async fn save_filters(
        &self,
        filters: BTreeMap<String, String>,
    ) -> Result<BTreeMap<String, String>, String> {
        self.with_store(move |store| {
            store.save_filters(&filters)?;
            store.get_filters()
        })
        .await
    }

    pub fn export_settings_json(&self) -> Result<String, String> {
        export_settings_json_inner(&self.store)
    }

    pub fn import_settings_json(&self, json: &str) -> Result<ImportSummary, String> {
        import_settings_json_inner(&self.store, json)
    }

    pub fn import_settings_file(&self, path: &Path) -> Result<ImportSummary, String> {
        let json = read_settings_file(path)?;
        import_settings_json_inner(&self.store, &json)
    }

    pub fn export_4chan_xt_json(&self, include_history: Option<bool>) -> Result<String, String> {
        export_4chan_xt_json_with_history(&self.store, include_history)
    }

    pub async fn list_watched_threads(&self) -> Result<Vec<WatchedThread>, String> {
        self.with_store(|store| store.list_watched_threads()).await
    }

    pub async fn watch_thread(&self, thread: WatchedThread) -> Result<WatchedThread, String> {
        let thread = normalize_watched_thread(thread);
        self.with_store(move |store| {
            store.upsert_watched_thread(&thread)?;
            Ok(thread)
        })
        .await
    }

    pub async fn unwatch_thread(&self, board: String, thread_no: u64) -> Result<(), String> {
        self.with_store(move |store| store.remove_watched_thread(&board, thread_no).map(|_| ()))
            .await
    }

    pub async fn mark_thread_read(
        &self,
        board: String,
        thread_no: u64,
        last_seen_no: u64,
    ) -> Result<(), String> {
        self.with_store(move |store| store.mark_watched_read(&board, thread_no, last_seen_no, None))
            .await
    }

    pub async fn refresh_watched_threads(&self) -> Result<Vec<WatchedThread>, String> {
        refresh_watched_threads_inner(&self.chan, &self.store).await
    }

    pub async fn prune_dead_watched(&self) -> Result<usize, String> {
        self.with_store(|store| store.prune_dead_watched()).await
    }

    pub async fn get_read_state(
        &self,
        board: String,
        thread_no: u64,
    ) -> Result<Option<ReadState>, String> {
        self.with_store(move |store| store.get_read_state(&board, thread_no))
            .await
    }

    pub async fn save_read_state(
        &self,
        board: String,
        thread_no: u64,
        last_seen_no: u64,
        scroll_y: f64,
    ) -> Result<(), String> {
        let read_state = ReadState {
            board,
            thread_no,
            last_seen_no,
            scroll_y: sanitize_scroll_y(scroll_y),
            updated_at: storage::now_unix_secs(),
        };
        self.with_store(move |store| store.save_read_state(&read_state))
            .await
    }

    pub async fn list_your_posts(
        &self,
        board: String,
        thread_no: Option<u64>,
    ) -> Result<Vec<u64>, String> {
        self.with_store(move |store| store.list_your_posts(&board, thread_no))
            .await
    }

    pub async fn add_your_post(
        &self,
        board: String,
        thread_no: u64,
        post_no: u64,
    ) -> Result<(), String> {
        self.with_store(move |store| store.add_your_post(&board, thread_no, post_no))
            .await
    }

    pub async fn list_hidden_posts(
        &self,
        board: String,
        thread_no: u64,
    ) -> Result<Vec<HiddenPost>, String> {
        self.with_store(move |store| store.list_hidden_posts(&board, thread_no))
            .await
    }

    pub async fn hide_post(&self, entry: HiddenPost) -> Result<(), String> {
        let entry = normalize_hidden_post(entry);
        self.with_store(move |store| store.hide_post(&entry)).await
    }

    pub async fn unhide_post(&self, board: String, post_no: u64) -> Result<(), String> {
        self.with_store(move |store| store.unhide_post(&board, post_no).map(|_| ()))
            .await
    }

    pub async fn list_hidden_poster_ids(
        &self,
        board: String,
        thread_no: u64,
    ) -> Result<Vec<HiddenPosterId>, String> {
        self.with_store(move |store| store.list_hidden_poster_ids(&board, thread_no))
            .await
    }

    pub async fn hide_poster_id(&self, entry: HiddenPosterId) -> Result<(), String> {
        let entry = normalize_hidden_poster_id(entry);
        self.with_store(move |store| store.hide_poster_id(&entry))
            .await
    }

    pub async fn unhide_poster_id(
        &self,
        board: String,
        thread_no: u64,
        poster_id: String,
    ) -> Result<(), String> {
        self.with_store(move |store| {
            store
                .unhide_poster_id(&board, thread_no, &poster_id)
                .map(|_| ())
        })
        .await
    }

    pub async fn list_hidden_threads(&self, board: String) -> Result<Vec<HiddenThread>, String> {
        self.with_store(move |store| store.list_hidden_threads(&board))
            .await
    }

    pub async fn hide_thread(&self, entry: HiddenThread) -> Result<(), String> {
        let entry = normalize_hidden_thread(entry);
        self.with_store(move |store| store.hide_thread(&entry))
            .await
    }

    pub async fn unhide_thread(&self, board: String, thread_no: u64) -> Result<(), String> {
        self.with_store(move |store| store.unhide_thread(&board, thread_no).map(|_| ()))
            .await
    }

    pub async fn import_xt_hidden(&self) -> Result<Option<XtHiddenCounts>, String> {
        self.with_store(|store| store.import_xt_hidden_once()).await
    }

    pub async fn get_xt_conf(&self) -> Result<Option<serde_json::Value>, String> {
        self.with_store(|store| {
            store
                .get_setting_json(storage::FOURCHAN_X_DOC_KEY)
                .map(|doc| doc.and_then(|d| d.get("Conf").filter(|c| c.is_object()).cloned()))
        })
        .await
    }

    pub async fn save_xt_conf(&self, conf: serde_json::Value) -> Result<(), String> {
        self.with_store_result(move |store| save_xt_conf_inner(store, conf))
            .await
    }

    pub async fn count_hidden(&self) -> Result<u64, String> {
        self.with_store(|store| store.count_hidden()).await
    }

    pub async fn clear_hidden(&self) -> Result<u64, String> {
        self.with_store(|store| store.clear_hidden()).await
    }

    /// Searches built-in FoolFuuka archives for a native Archive Search tab.
    pub async fn search_archive(
        &self,
        query: &archive::ArchiveSearchQuery,
    ) -> Result<archive::ArchiveSearchResult, String> {
        search_archive(query).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    use super::*;

    fn sample_post(no: u64, resto: u64) -> Post {
        Post {
            no,
            resto,
            ..Post::default()
        }
    }

    fn sample_watched(board: &str, thread_no: u64, replies: u32, dead: bool) -> WatchedThread {
        WatchedThread {
            board: board.to_owned(),
            thread_no,
            subject: format!("Thread #{thread_no}"),
            teaser: "Teaser".to_owned(),
            thumb_tim: Some(1_700_000_000_123),
            total_replies: replies,
            unread_count: 0,
            last_seen_no: thread_no,
            dead,
            archived: false,
            updated_at: 1_700_000_000,
        }
    }

    async fn spawn_mock_catalog_server<F>(handler: F) -> (String, Arc<Mutex<Vec<String>>>)
    where
        F: Fn(&str) -> (&'static str, Vec<u8>) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_bg = Arc::clone(&recorded);
        let handler = Arc::new(handler);

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let recorded = Arc::clone(&recorded_bg);
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        let n = match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => n,
                        };
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }

                    let req_text = String::from_utf8_lossy(&buf);
                    let path = req_text
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .to_owned();

                    recorded.lock().await.push(path.clone());
                    let (status, body) = handler(&path);
                    let wire = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(wire.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        (format!("http://{addr}"), recorded)
    }

    async fn spawn_mock_http_server<F>(handler: F) -> (String, Arc<Mutex<Vec<String>>>)
    where
        F: Fn(&str, &str) -> (&'static str, Vec<(&'static str, &'static str)>, Vec<u8>)
            + Send
            + Sync
            + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_bg = Arc::clone(&recorded);
        let handler = Arc::new(handler);

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let recorded = Arc::clone(&recorded_bg);
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        let n = match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => n,
                        };
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }

                    let req_text = String::from_utf8_lossy(&buf).into_owned();
                    let path = req_text
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .to_owned();

                    recorded.lock().await.push(path.clone());
                    let (status, extra_headers, body) = handler(&path, &req_text);
                    let mut wire = format!("HTTP/1.1 {status}\r\n");
                    for (k, v) in extra_headers {
                        wire.push_str(&format!("{k}: {v}\r\n"));
                    }
                    wire.push_str(&format!(
                        "Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    ));
                    let _ = stream.write_all(wire.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        (format!("http://{addr}"), recorded)
    }

    fn xt_fixture_path() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../filters/tests/fixtures/4chan-xt-export.json")
    }

    #[test]
    fn extract_op_meta_reads_op_fields_and_omits_absent_ones() {
        let op = Post {
            no: 1000,
            archived: Some(1),
            archived_on: Some(1_700_000_500),
            closed: Some(1),
            sticky: Some(1),
            bumplimit: Some(1),
            imagelimit: Some(1),
            replies: Some(42),
            images: Some(7),
            unique_ips: Some(13),
            last_modified: Some(1_700_000_400),
            ..Post::default()
        };
        let reply = Post {
            replies: Some(999),
            ..sample_post(1005, 1000)
        };
        let meta = extract_op_meta(&[op, reply], 1000).unwrap();
        assert_eq!(
            meta,
            ThreadOpMeta {
                archived: Some(1),
                archived_on: Some(1_700_000_500),
                closed: Some(1),
                sticky: Some(1),
                bumplimit: Some(1),
                imagelimit: Some(1),
                replies: Some(42),
                images: Some(7),
                unique_ips: Some(13),
                last_modified: Some(1_700_000_400),
            }
        );
        let json = serde_json::to_value(&meta).unwrap();
        assert_eq!(json["archived"], 1);
        assert_eq!(json["replies"], 42);
        assert_eq!(json["unique_ips"], 13);

        let by_resto = extract_op_meta(&[sample_post(1000, 0)], 9999).unwrap();
        assert_eq!(by_resto, ThreadOpMeta::default());
        let json = serde_json::to_value(&by_resto).unwrap();
        assert_eq!(json.as_object().unwrap().len(), 0);

        assert_eq!(extract_op_meta(&[sample_post(1005, 1000)], 1000), None);
        assert_eq!(
            extract_present_post_nos(&[sample_post(1000, 0), sample_post(1005, 1000)]),
            vec![1000, 1005]
        );
    }

    #[test]
    fn hidden_entries_default_created_at_only_when_zero() {
        let before = storage::now_unix_secs();
        let post = normalize_hidden_post(HiddenPost {
            board: "g".into(),
            thread_no: 100,
            post_no: 105,
            make_stub: true,
            hide_recursively: false,
            reason: "spam".into(),
            created_at: 0,
        });
        assert!(post.created_at >= before);
        assert_eq!(
            normalize_hidden_post(HiddenPost {
                created_at: 123,
                ..post
            })
            .created_at,
            123
        );

        let poster = normalize_hidden_poster_id(HiddenPosterId {
            board: "g".into(),
            thread_no: 100,
            poster_id: "abc123".into(),
            make_stub: false,
            hide_recursively: true,
            created_at: 0,
        });
        assert!(poster.created_at >= before);
        assert_eq!(
            normalize_hidden_poster_id(HiddenPosterId {
                created_at: 456,
                ..poster
            })
            .created_at,
            456
        );

        let thread = normalize_hidden_thread(HiddenThread {
            board: "g".into(),
            thread_no: 100,
            make_stub: true,
            reason: "offtopic".into(),
            created_at: 0,
        });
        assert!(thread.created_at >= before);
        assert_eq!(
            normalize_hidden_thread(HiddenThread {
                created_at: 789,
                ..thread
            })
            .created_at,
            789
        );
    }

    #[test]
    fn archive_links_have_name_url_ipc_shape() {
        let links = get_archive_links("g", Some(123), None, None, None).unwrap();
        assert!(!links.is_empty());
        let first = &links[0];
        assert!(!first.name.is_empty());
        assert!(first.url.contains("/g/thread/123"));
        let json = serde_json::to_value(first).unwrap();
        let obj = json.as_object().unwrap();
        assert_eq!(obj.len(), 2);
        assert!(obj.contains_key("name"));
        assert!(obj.contains_key("url"));

        let search = get_archive_links("g", None, None, Some("text"), Some("hello world")).unwrap();
        assert!(search[0].url.contains("/g/search/text/hello%20world/"));
        assert!(get_archive_links("../bad", None, None, None, None).is_err());
    }

    #[test]
    fn archived_thread_payload_sets_archive_fields_and_post_nos() {
        let payload = archived_thread_payload(
            "g".into(),
            123,
            "archived.moe".into(),
            vec![sample_post(123, 0), sample_post(124, 123)],
        );
        assert!(!payload.not_modified);
        assert!(payload.last_modified.is_none());
        assert_eq!(payload.archive_name.as_deref(), Some("archived.moe"));
        assert_eq!(payload.present_post_nos, Some(vec![123, 124]));
        assert!(payload.op_meta.is_none());
        assert!(payload.fetched_at > 0);

        let json = serde_json::to_value(&payload).unwrap();
        assert_eq!(json["archive_name"], "archived.moe");
        assert_eq!(json["present_post_nos"][0], 123);
        assert_eq!(json["present_post_nos"][1], 124);
        assert!(json.get("op_meta").is_none());
    }

    #[tokio::test]
    async fn refresh_watched_threads_batches_per_board_detects_unread_archived_dead_and_skips_dead()
    {
        let (base, recorded) = spawn_mock_catalog_server(|path| match path {
            "/g/catalog.json" => (
                "200 OK",
                br#"[
                    {
                        "page": 1,
                        "threads": [
                            {"no": 100, "resto": 0, "replies": 17, "archived": 0},
                            {"no": 200, "resto": 0, "replies": 42, "archived": 1}
                        ]
                    }
                ]"#
                .to_vec(),
            ),
            _ => ("404 Not Found", b"{}".to_vec()),
        })
        .await;

        let chan = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::ZERO);
        let store = Store::open_in_memory().unwrap();

        store
            .upsert_watched_thread(&sample_watched("g", 100, 10, false))
            .unwrap();
        store
            .upsert_watched_thread(&sample_watched("g", 200, 40, false))
            .unwrap();
        store
            .upsert_watched_thread(&sample_watched("g", 300, 25, false))
            .unwrap();
        store
            .upsert_watched_thread(&sample_watched("a", 400, 12, true))
            .unwrap();

        let refreshed = refresh_watched_threads_inner(&chan, &store).await.unwrap();

        // 300 left the catalog and 400 was never confirmed dead: each is asked about (404).
        let paths = recorded.lock().await;
        assert_eq!(
            paths.as_slice(),
            &[
                "/g/catalog.json",
                "/a/thread/400.json",
                "/g/thread/300.json"
            ]
        );

        let by_key = |board: &str, no: u64| -> &WatchedThread {
            refreshed
                .iter()
                .find(|t| t.board == board && t.thread_no == no)
                .expect("watched thread present")
        };

        let t100 = by_key("g", 100);
        assert_eq!(t100.total_replies, 17);
        assert_eq!(t100.unread_count, 7);
        assert!(!t100.dead);
        assert!(!t100.archived);

        let t200 = by_key("g", 200);
        assert_eq!(t200.total_replies, 42);
        assert_eq!(t200.unread_count, 2);
        assert!(!t200.dead);
        assert!(t200.archived);

        let t300 = by_key("g", 300);
        assert!(t300.dead);
        assert_eq!(t300.total_replies, 25);
        assert_eq!(t300.unread_count, 0);

        let t400 = by_key("a", 400);
        assert!(t400.dead);
        assert_eq!(t400.total_replies, 12);
    }

    #[test]
    fn sanitizes_scroll_y_and_defaults_watch_timestamp() {
        assert_eq!(sanitize_scroll_y(f64::NAN), 0.0);
        assert_eq!(sanitize_scroll_y(f64::INFINITY), 0.0);
        assert_eq!(sanitize_scroll_y(f64::NEG_INFINITY), 0.0);
        assert_eq!(sanitize_scroll_y(-42.5), 0.0);
        assert_eq!(sanitize_scroll_y(0.0), 0.0);
        assert_eq!(sanitize_scroll_y(512.75), 512.75);

        let store = Store::open_in_memory().unwrap();
        let state = ReadState {
            board: "g".to_owned(),
            thread_no: 777,
            last_seen_no: 800,
            scroll_y: sanitize_scroll_y(f64::NAN),
            updated_at: storage::now_unix_secs(),
        };
        store.save_read_state(&state).unwrap();
        let loaded = store.get_read_state("g", 777).unwrap().unwrap();
        assert_eq!(loaded.scroll_y, 0.0);

        let mut zero_ts = sample_watched("g", 101, 5, false);
        zero_ts.updated_at = 0;
        let normalized = normalize_watched_thread(zero_ts);
        assert!(normalized.updated_at > 0);

        let explicit_ts = sample_watched("g", 102, 5, false);
        let kept = normalize_watched_thread(explicit_ts);
        assert_eq!(kept.updated_at, 1_700_000_000);
    }

    #[test]
    fn formats_not_found_error_and_serializes_ipc_payload_shapes() {
        let err_msg = format_chan_error(&ChanError::NotFound(
            "https://a.4cdn.org/g/thread/999.json".to_owned(),
        ));
        assert!(err_msg.contains("404"));
        assert!(err_msg.to_ascii_lowercase().contains("resource not found"));

        let info_json = serde_json::to_value(build_app_info(chan_api::MEDIA_BASE)).unwrap();
        assert_eq!(info_json["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(info_json["api_base"], chan_api::API_BASE);
        assert_eq!(info_json["media_base"], chan_api::MEDIA_BASE);
        assert_eq!(info_json["filter_fields"], filters::FILTER_FIELDS.len());
        assert_eq!(info_json["db_file"], storage::DB_FILE_NAME);

        let catalog = CatalogPayload {
            board: "g".to_owned(),
            pages: Arc::new(vec![CatalogPage {
                page: 1,
                threads: vec![Post {
                    no: 123,
                    time: 1_700_000_000,
                    ..Post::default()
                }],
            }]),
            not_modified: false,
            last_modified: Some("Thu, 01 Jan 2026 00:00:00 GMT".to_owned()),
            fetched_at: 1_700_000_100,
        };
        let cat_json = serde_json::to_value(&catalog).unwrap();
        assert_eq!(cat_json["board"], "g");
        assert_eq!(cat_json["pages"][0]["page"], 1);
        assert_eq!(cat_json["pages"][0]["threads"][0]["no"], 123);
        assert_eq!(cat_json["not_modified"], false);
        assert_eq!(cat_json["last_modified"], "Thu, 01 Jan 2026 00:00:00 GMT");
        assert_eq!(cat_json["fetched_at"], 1_700_000_100);

        let thread = ThreadPayload {
            board: "g".to_owned(),
            thread_no: 123,
            posts: Arc::new(vec![Post {
                no: 123,
                time: 1_700_000_000,
                ..Post::default()
            }]),
            not_modified: true,
            last_modified: None,
            fetched_at: 1_700_000_200,
            op_meta: None,
            present_post_nos: None,
            archive_name: None,
        };
        let thr_json = serde_json::to_value(&thread).unwrap();
        assert_eq!(thr_json["board"], "g");
        assert_eq!(thr_json["thread_no"], 123);
        assert_eq!(thr_json["posts"][0]["no"], 123);
        assert_eq!(thr_json["not_modified"], true);
        assert!(thr_json["last_modified"].is_null());
        assert_eq!(thr_json["fetched_at"], 1_700_000_200);
        assert!(thr_json.get("op_meta").is_none());
        assert!(thr_json.get("present_post_nos").is_none());
        assert!(thr_json.get("archive_name").is_none());
    }

    #[test]
    fn import_settings_json_persists_4chan_xt_export_and_matches_summary_schema() {
        let store = Store::open_in_memory().unwrap();
        let initial_settings = AppSettings {
            show_nsfw_boards: true,
            ..AppSettings::default()
        };
        store.save_settings(&initial_settings).unwrap();
        let mut initial_filters = BTreeMap::new();
        initial_filters.insert("email".to_owned(), "/sage/i".to_owned());
        store.save_filters(&initial_filters).unwrap();

        let xt_json = r##"{
            "version": "2.15.4.0",
            "date": 1730000000000,
            "Conf": {
                "boardnav": "[ toggle-all ]\n[ g / a / diy-index / lit-catalog / 4chan.org/mu-replace ]",
                "Interval": 15,
                "Image Hover": false,
                "Quote Inline": true,
                "Index Sort": "creation",
                "Theme": "Yotsuba B",
                "Custom CSS": true,
                "usercss": ".post { border-radius: 4px; }",
                "general": "# ignore me\n/spam/i;boards:g;stub:no\n",
                "subject": "/^\\/dpt\\//i;boards:g;highlight:dpt;top:yes",
                "watchedThreads": {
                    "4chan.org": {
                        "boards": {
                            "g": {
                                "100200": {
                                    "excerpt": "/g/ - Daily Programming Thread",
                                    "isDead": false,
                                    "last": 100299
                                }
                            },
                            "a": {
                                "555666": {
                                    "excerpt": "Seasonal Discussion\nEpisode 12 reactions",
                                    "isDead": true,
                                    "last": 555700
                                }
                            }
                        }
                    }
                }
            }
        }"##;

        let summary = import_settings_json_inner(&store, xt_json).expect("valid 4chan XT JSON");
        assert_eq!(summary.source_format, "4chan-xt");
        assert_eq!(summary.source_version.as_deref(), Some("2.15.4.0"));
        assert_eq!(summary.boards_imported, 5);
        assert_eq!(summary.filter_rules_imported, 2);
        assert_eq!(summary.watched_imported, 2);
        assert!(summary.warnings.is_empty());

        let val = serde_json::to_value(&summary).unwrap();
        let obj = val.as_object().unwrap();
        assert_eq!(obj.len(), 14);

        let persisted_settings = store.get_settings().unwrap();
        assert_eq!(persisted_settings, summary.settings);
        assert_eq!(persisted_settings.theme, "yotsuba-b");
        assert_eq!(
            persisted_settings.favorite_boards,
            vec!["g", "a", "diy", "lit", "mu"]
        );
        assert_eq!(persisted_settings.auto_update_secs, 15);
        assert!(!persisted_settings.image_hover);
        assert!(persisted_settings.inline_quotes);
        assert_eq!(persisted_settings.catalog_sort, "newest");
        assert!(persisted_settings.show_nsfw_boards);
        assert!(persisted_settings.enable_custom_css);
        assert_eq!(
            persisted_settings.custom_css,
            ".post { border-radius: 4px; }"
        );
    }

    #[test]
    fn export_and_import_settings_json_roundtrip() {
        let src_store = Store::open_in_memory().unwrap();
        let settings = AppSettings {
            theme: "yotsuba".to_owned(),
            favorite_boards: vec!["g".to_owned(), "v".to_owned(), "mu".to_owned()],
            auto_update_secs: 45,
            image_hover: false,
            inline_quotes: false,
            catalog_sort: "replies".to_owned(),
            show_nsfw_boards: true,
            use_media_proxy: true,
            enable_custom_css: true,
            custom_css: "body { line-height: 1.5; }".to_owned(),
            ..AppSettings::default()
        };
        src_store.save_settings(&settings).unwrap();

        let mut filters = BTreeMap::new();
        filters.insert("general".to_owned(), "/bait/i;boards:g".to_owned());
        filters.insert(
            "comment".to_owned(),
            "# keep rust threads\n/rust/i;highlight:rust;top:yes".to_owned(),
        );
        src_store.save_filters(&filters).unwrap();

        let watched = WatchedThread {
            board: "g".to_owned(),
            thread_no: 777_888,
            subject: "Rust Systems General".to_owned(),
            teaser: "Zero-cost abstractions".to_owned(),
            thumb_tim: Some(1_700_000_000_123),
            total_replies: 84,
            unread_count: 5,
            last_seen_no: 777_999,
            dead: false,
            archived: false,
            updated_at: 1_700_000_500,
        };
        src_store.upsert_watched_thread(&watched).unwrap();

        let exported_json = export_settings_json_inner(&src_store).expect("export bundle JSON");

        let dst_store = Store::open_in_memory().unwrap();
        let summary = import_settings_json_inner(&dst_store, &exported_json)
            .expect("round-trip import should succeed");

        assert_eq!(summary.source_format, "phoenix");
        assert_eq!(summary.boards_imported, 3);
        assert_eq!(summary.filter_rules_imported, 2);
        assert_eq!(summary.watched_imported, 1);
        assert!(summary.warnings.is_empty());
        assert_eq!(dst_store.get_settings().unwrap(), settings);
        assert_eq!(dst_store.get_filters().unwrap(), filters);
    }

    #[test]
    fn save_xt_conf_replaces_conf_and_keeps_the_document() {
        let store = Store::open_in_memory().unwrap();
        save_xt_conf_inner(&store, serde_json::json!({ "Linkify": false })).unwrap();
        let doc = store
            .get_setting_json(storage::FOURCHAN_X_DOC_KEY)
            .unwrap()
            .unwrap();
        assert_eq!(doc["Conf"]["Linkify"], serde_json::json!(false));
        assert!(doc["version"].is_string());
        assert!(save_xt_conf_inner(&store, serde_json::json!([1])).is_err());

        let json = read_settings_file(&xt_fixture_path()).unwrap();
        import_settings_json_inner(&store, &json).unwrap();
        let before = store
            .get_setting_json(storage::FOURCHAN_X_DOC_KEY)
            .unwrap()
            .unwrap();
        let mut conf = before["Conf"].clone();
        conf["Linkify"] = serde_json::json!(false);
        conf["sauces"] = serde_json::json!("https://example.invalid/?u=%URL");
        save_xt_conf_inner(&store, conf).unwrap();
        let after = store
            .get_setting_json(storage::FOURCHAN_X_DOC_KEY)
            .unwrap()
            .unwrap();
        assert_eq!(after["date"], before["date"]);
        assert_eq!(after["version"], before["version"]);
        let out: serde_json::Value =
            serde_json::from_str(&export_4chan_xt_json_inner(&store).unwrap()).unwrap();
        assert_eq!(out["Conf"]["Linkify"], serde_json::json!(false));
        assert_eq!(
            out["Conf"]["sauces"],
            serde_json::json!("https://example.invalid/?u=%URL")
        );
    }

    #[test]
    fn import_settings_file_imports_xt_export_and_round_trips() {
        let store = Store::open_in_memory().unwrap();
        let json = read_settings_file(&xt_fixture_path()).expect("fixture readable");
        let summary = import_settings_json_inner(&store, &json).expect("XT file imports");
        assert_eq!(summary.source_format, "4chan-xt");
        assert_eq!(summary.filter_rules_imported, 15);
        assert_eq!(summary.filters_by_field["MD5"], 3);
        assert_eq!(summary.watched_imported, 3);
        assert_eq!(summary.read_positions_imported, 3);
        assert!(summary.custom_css_imported);
        assert_eq!(summary.key_report.total, 87);
        assert_eq!(summary.key_report.applied.len(), 15);
        assert_eq!(summary.boards_imported, 0);

        let preserved = store
            .get_setting_json(storage::FOURCHAN_X_DOC_KEY)
            .unwrap()
            .expect("Conf preserved");
        assert_eq!(preserved["Conf"].as_object().unwrap().len(), 87);
        let xt_out = export_4chan_xt_json_inner(&store).expect("XT export");
        let again = Store::open_in_memory().unwrap();
        let summary2 = import_settings_json_inner(&again, &xt_out).expect("re-import");
        assert_eq!(summary2.filter_rules_imported, 15);
        assert_eq!(summary2.watched_imported, 3);
        assert_eq!(summary2.key_report.total, 87);
        assert_eq!(again.get_filters().unwrap(), store.get_filters().unwrap());
    }

    #[test]
    fn import_settings_file_reports_unreadable_files_plainly() {
        let dir =
            std::env::temp_dir().join(format!("phoenix-app-core-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let missing = read_settings_file(&dir.join("nope.json")).unwrap_err();
        assert!(missing.contains("Could not open \"nope.json\""));
        let binary = dir.join("image.json");
        std::fs::write(&binary, [0xff, 0xfe, 0x00, 0x9f]).unwrap();
        assert!(
            read_settings_file(&binary)
                .unwrap_err()
                .contains("not a text file")
        );
        let not_export = dir.join("other.json");
        std::fs::write(&not_export, r#"{"name": "something else"}"#).unwrap();
        let store = Store::open_in_memory().unwrap();
        let err = import_settings_json_inner(&store, &read_settings_file(&not_export).unwrap())
            .unwrap_err();
        assert!(err.contains("not a 4chan X / 4chan XT settings export"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn get_thread_delta_filtering_handles_not_modified_and_new_posts() {
        let req_count = Arc::new(AtomicUsize::new(0));
        let req_count_bg = Arc::clone(&req_count);

        let (base, _recorded) = spawn_mock_http_server(move |path, req_text| {
            assert_eq!(path, "/g/thread/1000.json");
            let n = req_count_bg.fetch_add(1, Ordering::SeqCst);
            match n {
                0 => (
                    "200 OK",
                    vec![("Last-Modified", "Thu, 01 Jan 2026 00:00:00 GMT")],
                    br#"{"posts":[
                        {"no":1000,"resto":0,"time":1700000000,"com":"OP","archived":0,"replies":1,"images":0},
                        {"no":1005,"resto":1000,"time":1700000010,"com":"Reply 1"}
                    ]}"#
                    .to_vec(),
                ),
                1 => {
                    assert!(
                        req_text
                            .to_ascii_lowercase()
                            .contains("if-modified-since: thu, 01 jan 2026 00:00:00 gmt")
                    );
                    ("304 Not Modified", vec![], Vec::new())
                }
                _ => (
                    "200 OK",
                    vec![("Last-Modified", "Thu, 01 Jan 2026 00:01:00 GMT")],
                    br#"{"posts":[
                        {"no":1000,"resto":0,"time":1700000000,"com":"OP","archived":1,"archived_on":1700000999,"closed":1,"replies":3,"images":2},
                        {"no":1005,"resto":1000,"time":1700000010,"com":"Reply 1"},
                        {"no":1010,"resto":1000,"time":1700000020,"com":"Reply 2"},
                        {"no":1015,"resto":1000,"time":1700000030,"com":"Reply 3"}
                    ]}"#
                    .to_vec(),
                ),
            }
        })
        .await;

        let chan = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::ZERO);

        let full = get_thread_inner(&chan, "g".to_owned(), 1000, false, None)
            .await
            .unwrap();
        assert!(!full.not_modified);
        assert_eq!(full.posts.len(), 2);
        assert_eq!(full.present_post_nos, Some(vec![1000, 1005]));

        let unchanged = get_thread_inner(&chan, "g".to_owned(), 1000, true, Some(1005))
            .await
            .unwrap();
        assert!(unchanged.not_modified);
        assert!(unchanged.posts.is_empty());
        assert!(unchanged.op_meta.is_none());

        let delta = get_thread_inner(&chan, "g".to_owned(), 1000, true, Some(1005))
            .await
            .unwrap();
        assert!(!delta.not_modified);
        let nos: Vec<u64> = delta.posts.iter().map(|p| p.no).collect();
        assert_eq!(nos, vec![1010, 1015]);
        assert_eq!(delta.present_post_nos, Some(vec![1000, 1005, 1010, 1015]));
        assert_eq!(
            delta.op_meta,
            Some(ThreadOpMeta {
                archived: Some(1),
                archived_on: Some(1_700_000_999),
                closed: Some(1),
                replies: Some(3),
                images: Some(2),
                ..ThreadOpMeta::default()
            })
        );
    }

    #[tokio::test]
    async fn get_boards_uses_sqlite_cache_immediately_and_flags_stale_refresh() {
        let (base, recorded) = spawn_mock_http_server(|path, _req| {
            assert_eq!(path, "/boards.json");
            (
                "200 OK",
                vec![],
                br#"{"boards":[{"board":"v","title":"Video Games","ws_board":1,"per_page":15,"pages":10,"max_filesize":4194304,"max_webm_filesize":4194304,"max_comment_chars":2000,"bump_limit":300,"image_limit":150,"meta_description":"Video Games"}]}"#.to_vec(),
            )
        })
        .await;

        let chan = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::ZERO);
        let store = Store::open_in_memory().unwrap();

        let cached_boards = vec![BoardInfo {
            board: "g".to_owned(),
            title: "Technology".to_owned(),
            ws_board: 1,
            per_page: 15,
            pages: 10,
            max_filesize: 4_194_304,
            max_webm_filesize: 4_194_304,
            max_comment_chars: 2000,
            bump_limit: 300,
            image_limit: 150,
            meta_description: "Technology".to_owned(),
            is_archived: Some(1),
            ..BoardInfo::default()
        }];
        let cached_json = serde_json::to_string(&cached_boards).unwrap();
        let now = storage::now_unix_secs();

        store
            .save_cached_json(BOARDS_CACHE_KEY, &cached_json, now)
            .unwrap();
        let (boards, needs_bg) = get_boards_inner(&chan, &store, false).await.unwrap();
        assert_eq!(boards.len(), 1);
        assert_eq!(boards[0].board, "g");
        assert!(!needs_bg);
        assert!(recorded.lock().await.is_empty());

        store
            .save_cached_json(
                BOARDS_CACHE_KEY,
                &cached_json,
                now - BOARDS_CACHE_STALE_SECS - 60,
            )
            .unwrap();
        let (stale_boards, needs_bg_stale) = get_boards_inner(&chan, &store, false).await.unwrap();
        assert_eq!(stale_boards[0].board, "g");
        assert!(needs_bg_stale);
        assert!(recorded.lock().await.is_empty());

        let (fresh_boards, needs_bg_force) = get_boards_inner(&chan, &store, true).await.unwrap();
        assert_eq!(fresh_boards.len(), 1);
        assert_eq!(fresh_boards[0].board, "v");
        assert!(!needs_bg_force);
        assert_eq!(recorded.lock().await.as_slice(), &["/boards.json"]);
    }

    #[tokio::test]
    async fn app_core_async_store_methods_round_trip() {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let chan = ChanClient::with_bases("http://127.0.0.1:1", "http://127.0.0.1:1")
            .unwrap()
            .with_rate_limit(Duration::ZERO);
        let links = linkinfo::LinkClient::new().unwrap();
        let core = AppCore::from_parts(chan, store, links, std::env::temp_dir());

        let s = core.get_settings().await.unwrap();
        assert_eq!(s.theme, AppSettings::default().theme);

        core.hide_post(HiddenPost {
            board: "g".into(),
            thread_no: 100,
            post_no: 105,
            make_stub: true,
            hide_recursively: false,
            reason: "spam".into(),
            created_at: 0,
        })
        .await
        .unwrap();
        assert_eq!(core.count_hidden().await.unwrap(), 1);
        assert_eq!(core.clear_hidden().await.unwrap(), 1);
        assert_eq!(core.count_hidden().await.unwrap(), 0);
    }
}
