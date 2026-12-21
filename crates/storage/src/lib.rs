//! Local storage for phoenix, backed by SQLite.
//!
//! Stores user settings, the thread watcher list, and per-thread reading state
//! in a single WAL-mode SQLite database (`phoenix.sqlite3`) inside the app data
//! folder, with versioned forward-only schema migrations.

mod models;
mod schema;
mod store;
mod xt_hidden;

pub use models::{
    AppSettings, BoardTitle, DEFAULT_FAVORITE_BOARDS, ExportBundle, HiddenPost, HiddenPosterId,
    HiddenThread, ReadState, WatchedThread,
};
pub use store::{FOURCHAN_X_DOC_KEY, Store, now_unix_secs};
pub use xt_hidden::{XtHidden, XtHiddenCounts, parse_xt_hidden};

/// File name of the database inside the app data folder.
pub const DB_FILE_NAME: &str = "phoenix.sqlite3";

/// Schema version this build writes. Migrations bump this via `PRAGMA user_version`.
pub const SCHEMA_VERSION: u32 = 3;

/// Errors returned by [`Store`] operations.
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("serialization error: {0}")]
    Serde(#[from] serde_json::Error),

    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),

    #[error("database mutex poisoned")]
    LockPoisoned,

    #[error("unsupported schema version {found} (max supported: {supported})")]
    UnsupportedSchemaVersion { found: u32, supported: u32 },
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use rusqlite::{Connection, params};
    use tempfile::tempdir;

    fn assert_send_sync<T: Send + Sync>() {}

    fn sample_watched(board: &str, thread_no: u64, updated_at: i64) -> WatchedThread {
        WatchedThread {
            board: board.to_string(),
            thread_no,
            subject: format!("Subject #{thread_no}"),
            teaser: "Sample teaser text".to_string(),
            thumb_tim: Some(1_700_000_000_123),
            total_replies: 10,
            unread_count: 0,
            last_seen_no: thread_no + 10,
            dead: false,
            archived: false,
            updated_at,
        }
    }

    #[test]
    fn constants_and_thread_safety() {
        assert_eq!(DB_FILE_NAME, "phoenix.sqlite3");
        assert_eq!(SCHEMA_VERSION, 3);
        assert_send_sync::<Store>();
    }

    #[test]
    fn open_in_memory_and_file_backed_migration_idempotency() {
        let mem = Store::open_in_memory().expect("open in-memory store");
        assert_eq!(mem.schema_version().unwrap(), SCHEMA_VERSION);

        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("nested").join(DB_FILE_NAME);

        {
            let store = Store::open(&db_path).expect("open file-backed store");
            assert_eq!(store.schema_version().unwrap(), SCHEMA_VERSION);
            let settings = AppSettings {
                theme: "yotsuba-b".to_string(),
                ..AppSettings::default()
            };
            store.save_settings(&settings).unwrap();
        }

        // Verify WAL mode is active on the file-backed database.
        {
            let conn = Connection::open(&db_path).unwrap();
            let mode: String = conn
                .query_row("PRAGMA journal_mode;", [], |row| row.get(0))
                .unwrap();
            assert_eq!(mode.to_ascii_lowercase(), "wal");
        }

        // Re-opening must be idempotent and preserve existing data.
        {
            let reopened = Store::open(&db_path).expect("reopen file-backed store");
            assert_eq!(reopened.schema_version().unwrap(), SCHEMA_VERSION);
            let loaded = reopened.get_settings().unwrap();
            assert_eq!(loaded.theme, "yotsuba-b");
        }
    }

    #[test]
    fn configures_fast_sqlite_pragmas() {
        let store = Store::open_in_memory().unwrap();
        let (synchronous, temp_store, foreign_keys, busy_timeout) = store.debug_pragmas().unwrap();
        assert_eq!(synchronous, 1); // NORMAL
        assert_eq!(temp_store, 2); // MEMORY
        assert_eq!(foreign_keys, 1); // ON
        assert_eq!(busy_timeout, 5000);
    }

    #[test]
    fn default_settings_and_partial_json_loading() {
        let store = Store::open_in_memory().unwrap();
        let defaults = store.get_settings().unwrap();

        assert_eq!(defaults.theme, "tomorrow");
        assert_eq!(
            defaults.favorite_boards,
            vec!["g", "a", "v", "vg", "mu", "fit", "diy", "lit"]
        );
        assert_eq!(defaults.auto_update_secs, 30);
        assert!(defaults.image_hover);
        assert!(defaults.inline_quotes);
        assert_eq!(defaults.catalog_sort, "bump");
        assert!(!defaults.show_nsfw_boards);
        assert!(!defaults.use_media_proxy);
        assert!(!defaults.enable_custom_css);
        assert_eq!(defaults.custom_css, "");
        assert_eq!(defaults.boardnav, "");
        assert!(defaults.auto_watch_reply);
        assert!(defaults.auto_watch_thread);
        assert!(defaults.recursive_hiding);
        assert!(defaults.filter_stubs);
        assert_eq!(defaults.qr_name, "");
        assert_eq!(defaults.qr_pwd, "");
        assert_eq!(defaults.captcha_ticket, "");

        // Partial/legacy v1 JSON loads cleanly with defaults for missing fields.
        let partial: AppSettings = serde_json::from_str(r#"{"theme":"yotsuba"}"#).unwrap();
        assert_eq!(partial.theme, "yotsuba");
        assert_eq!(partial.favorite_boards, defaults.favorite_boards);
        assert_eq!(partial.auto_update_secs, 30);
        assert!(partial.image_hover);
        assert!(partial.inline_quotes);
        assert_eq!(partial.catalog_sort, "bump");
        assert!(!partial.show_nsfw_boards);
        assert!(!partial.use_media_proxy);
        assert!(!partial.enable_custom_css);
        assert_eq!(partial.custom_css, "");
        assert_eq!(partial.boardnav, "");
        assert!(partial.auto_watch_reply);
        assert!(partial.auto_watch_thread);
        assert!(partial.recursive_hiding);
        assert!(partial.filter_stubs);
        assert_eq!(partial.qr_name, "");
        assert_eq!(partial.qr_pwd, "");
        assert_eq!(partial.captcha_ticket, "");

        // Empty JSON also yields exact AppSettings::default().
        let empty: AppSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(empty, AppSettings::default());
    }

    #[test]
    fn save_and_load_settings_roundtrip() {
        let store = Store::open_in_memory().unwrap();
        let custom = AppSettings {
            theme: "yotsuba-b".to_string(),
            favorite_boards: vec!["g".to_string(), "diy".to_string(), "p".to_string()],
            auto_update_secs: 60,
            image_hover: false,
            inline_quotes: false,
            catalog_sort: "replies".to_string(),
            show_nsfw_boards: true,
            use_media_proxy: true,
            enable_custom_css: true,
            custom_css: "body { background: #111; }".to_string(),
            boardnav: "g-replace a-replace [ diy ]".to_string(),
            auto_watch_reply: false,
            auto_watch_thread: false,
            recursive_hiding: false,
            filter_stubs: false,
            qr_name: "Anonymous#trip".to_string(),
            qr_pwd: "secret123".to_string(),
            captcha_ticket: "ticket-abc".to_string(),
            index_mode: "paged".to_string(),
            archive_redirect: false,
            resurrect_quotes: false,
            ..AppSettings::default()
        };

        store.save_settings(&custom).unwrap();
        let loaded = store.get_settings().unwrap();
        assert_eq!(loaded, custom);

        let updated = AppSettings {
            theme: "tomorrow".to_string(),
            ..custom
        };
        store.save_settings(&updated).unwrap();
        assert_eq!(store.get_settings().unwrap(), updated);
    }

    #[test]
    fn watched_thread_crud_and_ordering() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.list_watched_threads().unwrap().is_empty());

        let t1 = sample_watched("g", 1001, 100);
        let t2 = sample_watched("a", 2002, 300);
        let t3 = sample_watched("v", 3003, 200);

        store.upsert_watched_thread(&t1).unwrap();
        store.upsert_watched_thread(&t2).unwrap();
        store.upsert_watched_thread(&t3).unwrap();

        let listed = store.list_watched_threads().unwrap();
        assert_eq!(listed, vec![t2.clone(), t3.clone(), t1.clone()]);

        // Upsert updates existing row in place.
        let mut t1_updated = t1.clone();
        t1_updated.subject = "Updated Subject".to_string();
        t1_updated.updated_at = 500;
        store.upsert_watched_thread(&t1_updated).unwrap();

        let listed = store.list_watched_threads().unwrap();
        assert_eq!(listed.len(), 3);
        assert_eq!(listed[0], t1_updated);

        // Remove existing returns true; removing missing returns false.
        assert!(store.remove_watched_thread("a", 2002).unwrap());
        assert!(!store.remove_watched_thread("a", 2002).unwrap());
        assert_eq!(store.list_watched_threads().unwrap().len(), 2);
    }

    #[test]
    fn watched_unread_accumulation_and_mark_read_reset() {
        let store = Store::open_in_memory().unwrap();
        let thread = sample_watched("g", 4242, 1000);
        store.upsert_watched_thread(&thread).unwrap();

        // Missing thread returns None.
        assert_eq!(
            store
                .update_watched_stats("g", 9999, 5, false, false)
                .unwrap(),
            None
        );

        // Replies grow from 10 -> 14 (+4 unread).
        let updated = store
            .update_watched_stats("g", 4242, 14, false, false)
            .unwrap()
            .expect("watched thread exists");
        assert_eq!(updated.total_replies, 14);
        assert_eq!(updated.unread_count, 4);
        assert!(!updated.dead);
        assert!(!updated.archived);

        // Replies grow again from 14 -> 19 (+5 unread => 9 total unread).
        let updated = store
            .update_watched_stats("g", 4242, 19, false, true)
            .unwrap()
            .unwrap();
        assert_eq!(updated.total_replies, 19);
        assert_eq!(updated.unread_count, 9);
        assert!(updated.archived);

        // Marking read resets unread_count to 0 and advances last_seen_no.
        store.mark_watched_read("g", 4242, 4299, Some(19)).unwrap();
        let after_read = store.get_watched_thread("g", 4242).unwrap().unwrap();
        assert_eq!(after_read.unread_count, 0);
        assert_eq!(after_read.last_seen_no, 4299);
        assert_eq!(after_read.total_replies, 19);

        // Further replies after mark_read accumulate from the new baseline (19 -> 22 => 3).
        let after_more = store
            .update_watched_stats("g", 4242, 22, false, false)
            .unwrap()
            .unwrap();
        assert_eq!(after_more.total_replies, 22);
        assert_eq!(after_more.unread_count, 3);

        // Marking read with total_replies = None preserves total_replies while resetting unread.
        store.mark_watched_read("g", 4242, 4310, None).unwrap();
        let after_read_none = store.get_watched_thread("g", 4242).unwrap().unwrap();
        assert_eq!(after_read_none.unread_count, 0);
        assert_eq!(after_read_none.last_seen_no, 4310);
        assert_eq!(after_read_none.total_replies, 22);

        // New reply arrives (22 -> 25 => 3 unread), then thread 404s with 0 replies.
        let before_dead = store
            .update_watched_stats("g", 4242, 25, false, false)
            .unwrap()
            .unwrap();
        assert_eq!(before_dead.unread_count, 3);

        // Marking dead with 0 replies preserves last known reply count and unread count.
        let after_dead = store
            .update_watched_stats("g", 4242, 0, true, false)
            .unwrap()
            .unwrap();
        assert!(after_dead.dead);
        assert_eq!(after_dead.total_replies, 25);
        assert_eq!(after_dead.unread_count, 3);
    }

    #[test]
    fn prune_dead_watched_only_removes_dead_threads() {
        let store = Store::open_in_memory().unwrap();

        let alive = sample_watched("g", 1, 100);
        let mut archived = sample_watched("g", 2, 200);
        archived.archived = true;
        let mut dead1 = sample_watched("g", 3, 300);
        dead1.dead = true;
        let mut dead2 = sample_watched("a", 4, 400);
        dead2.dead = true;
        dead2.archived = true;

        for t in [&alive, &archived, &dead1, &dead2] {
            store.upsert_watched_thread(t).unwrap();
        }

        let pruned = store.prune_dead_watched().unwrap();
        assert_eq!(pruned, 2);

        let remaining = store.list_watched_threads().unwrap();
        assert_eq!(remaining, vec![archived, alive]);
    }

    #[test]
    fn read_state_save_and_load() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.get_read_state("g", 555).unwrap(), None);

        let initial = ReadState {
            board: "g".to_string(),
            thread_no: 555,
            last_seen_no: 600,
            scroll_y: 412.5,
            updated_at: 1_700_000_000,
        };
        store.save_read_state(&initial).unwrap();
        assert_eq!(store.get_read_state("g", 555).unwrap(), Some(initial));

        let updated = ReadState {
            board: "g".to_string(),
            thread_no: 555,
            last_seen_no: 725,
            scroll_y: 1280.25,
            updated_at: 1_700_000_500,
        };
        store.save_read_state(&updated).unwrap();
        assert_eq!(store.get_read_state("g", 555).unwrap(), Some(updated));
    }

    #[test]
    fn rejects_newer_schema_version() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join(DB_FILE_NAME);
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
                .unwrap();
        }

        let err = Store::open(&db_path).err().expect("should fail");
        assert!(matches!(
            err,
            StorageError::UnsupportedSchemaVersion {
                found,
                supported
            } if found == SCHEMA_VERSION + 1 && supported == SCHEMA_VERSION
        ));
    }

    #[test]
    fn upgrades_v1_database_to_v2_preserving_all_existing_data() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join(DB_FILE_NAME);

        // Build an authentic v1 database with legacy 7-field settings JSON, watcher, and read state.
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(schema::MIGRATION_V1_SQL).unwrap();
            conn.pragma_update(None, "user_version", 1u32).unwrap();

            let legacy_v1_settings = r#"{
                "theme": "yotsuba",
                "favorite_boards": ["g", "diy"],
                "auto_update_secs": 45,
                "image_hover": false,
                "inline_quotes": true,
                "catalog_sort": "images",
                "show_nsfw_boards": true
            }"#;
            conn.execute(
                "INSERT INTO settings (key, value_json, updated_at) VALUES (?1, ?2, ?3)",
                params!["app_settings", legacy_v1_settings, 1_700_000_000i64],
            )
            .unwrap();

            conn.execute(
                "INSERT INTO watched_threads (
                    board, thread_no, subject, teaser, thumb_tim,
                    total_replies, unread_count, last_seen_no,
                    dead, archived, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    "g",
                    12345i64,
                    "Legacy Thread",
                    "Kept across migration",
                    999999i64,
                    42i64,
                    3i64,
                    12399i64,
                    0i64,
                    0i64,
                    1_700_000_100i64,
                ],
            )
            .unwrap();

            conn.execute(
                "INSERT INTO read_states (board, thread_no, last_seen_no, scroll_y, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params!["g", 12345i64, 12399i64, 777.5f64, 1_700_000_200i64],
            )
            .unwrap();
        }

        // Open with v3 Store -> upgrades cleanly through v2 -> v3 and preserves everything.
        let store = Store::open(&db_path).expect("v1 -> v3 migration should succeed");
        assert_eq!(store.schema_version().unwrap(), 3);

        let settings = store.get_settings().unwrap();
        assert_eq!(settings.theme, "yotsuba");
        assert_eq!(settings.favorite_boards, vec!["g", "diy"]);
        assert_eq!(settings.auto_update_secs, 45);
        assert!(!settings.image_hover);
        assert!(settings.inline_quotes);
        assert_eq!(settings.catalog_sort, "images");
        assert!(settings.show_nsfw_boards);
        assert!(!settings.use_media_proxy);
        assert!(!settings.enable_custom_css);
        assert_eq!(settings.custom_css, "");
        assert_eq!(settings.boardnav, "");
        assert!(settings.auto_watch_reply);
        assert!(settings.auto_watch_thread);
        assert!(settings.recursive_hiding);
        assert!(settings.filter_stubs);
        assert_eq!(settings.qr_name, "");
        assert_eq!(settings.qr_pwd, "");
        assert_eq!(settings.captcha_ticket, "");

        let watched = store.list_watched_threads().unwrap();
        assert_eq!(watched.len(), 1);
        assert_eq!(watched[0].board, "g");
        assert_eq!(watched[0].thread_no, 12345);
        assert_eq!(watched[0].subject, "Legacy Thread");
        assert_eq!(watched[0].unread_count, 3);

        let read_state = store.get_read_state("g", 12345).unwrap().unwrap();
        assert_eq!(read_state.last_seen_no, 12399);
        assert_eq!(read_state.scroll_y, 777.5);

        // New v2 and v3 tables work immediately.
        assert!(store.get_filters().unwrap().is_empty());
        assert_eq!(store.get_cached_json("boards_json").unwrap(), None);
        assert!(store.list_your_posts("g", None).unwrap().is_empty());
        assert!(store.list_hidden_posts("g", 12345).unwrap().is_empty());
        assert!(store.list_hidden_poster_ids("g", 12345).unwrap().is_empty());
        assert!(store.list_hidden_threads("g").unwrap().is_empty());

        // Re-opening is idempotent.
        drop(store);
        let reopened = Store::open(&db_path).unwrap();
        assert_eq!(reopened.schema_version().unwrap(), 3);
        assert_eq!(reopened.get_settings().unwrap().theme, "yotsuba");
    }

    #[test]
    fn upgrades_v2_database_to_v3_preserving_all_existing_data() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join(DB_FILE_NAME);

        // Build an authentic v2 database with v2 settings, filters, watched threads, read states, and kv_cache.
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(schema::MIGRATION_V1_SQL).unwrap();
            conn.execute_batch(schema::MIGRATION_V2_SQL).unwrap();
            conn.pragma_update(None, "user_version", 2u32).unwrap();

            let v2_settings = r#"{
                "theme": "yotsuba-b",
                "favorite_boards": ["g", "v", "diy"],
                "auto_update_secs": 25,
                "image_hover": true,
                "inline_quotes": false,
                "catalog_sort": "replies",
                "show_nsfw_boards": false,
                "use_media_proxy": true,
                "enable_custom_css": true,
                "custom_css": ".post { color: #eee; }"
            }"#;
            conn.execute(
                "INSERT INTO settings (key, value_json, updated_at) VALUES (?1, ?2, ?3)",
                params!["app_settings", v2_settings, 1_700_000_000i64],
            )
            .unwrap();

            conn.execute(
                "INSERT INTO filters (field, rules, updated_at) VALUES (?1, ?2, ?3)",
                params!["comment", "/spam/i;boards:g", 1_700_000_050i64],
            )
            .unwrap();

            conn.execute(
                "INSERT INTO watched_threads (
                    board, thread_no, subject, teaser, thumb_tim,
                    total_replies, unread_count, last_seen_no,
                    dead, archived, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    "g",
                    54321i64,
                    "V2 Thread",
                    "Preserved across v2 -> v3",
                    888888i64,
                    77i64,
                    5i64,
                    54400i64,
                    0i64,
                    0i64,
                    1_700_000_100i64,
                ],
            )
            .unwrap();

            conn.execute(
                "INSERT INTO read_states (board, thread_no, last_seen_no, scroll_y, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params!["g", 54321i64, 54400i64, 320.25f64, 1_700_000_200i64],
            )
            .unwrap();

            conn.execute(
                "INSERT INTO kv_cache (key, value, updated_at) VALUES (?1, ?2, ?3)",
                params!["boards_json", r#"[{"board":"g"}]"#, 1_700_000_300i64],
            )
            .unwrap();
        }

        // Open with v3 Store -> upgrades cleanly and preserves all v2 data.
        let store = Store::open(&db_path).expect("v2 -> v3 migration should succeed");
        assert_eq!(store.schema_version().unwrap(), 3);

        let settings = store.get_settings().unwrap();
        assert_eq!(settings.theme, "yotsuba-b");
        assert_eq!(settings.favorite_boards, vec!["g", "v", "diy"]);
        assert_eq!(settings.auto_update_secs, 25);
        assert!(settings.image_hover);
        assert!(!settings.inline_quotes);
        assert_eq!(settings.catalog_sort, "replies");
        assert!(!settings.show_nsfw_boards);
        assert!(settings.use_media_proxy);
        assert!(settings.enable_custom_css);
        assert_eq!(settings.custom_css, ".post { color: #eee; }");
        // New v3 fields default cleanly.
        assert_eq!(settings.boardnav, "");
        assert!(settings.auto_watch_reply);
        assert!(settings.auto_watch_thread);
        assert!(settings.recursive_hiding);
        assert!(settings.filter_stubs);
        assert_eq!(settings.qr_name, "");
        assert_eq!(settings.qr_pwd, "");
        assert_eq!(settings.captcha_ticket, "");

        let filters = store.get_filters().unwrap();
        assert_eq!(
            filters.get("comment").map(String::as_str),
            Some("/spam/i;boards:g")
        );

        let watched = store.list_watched_threads().unwrap();
        assert_eq!(watched.len(), 1);
        assert_eq!(watched[0].board, "g");
        assert_eq!(watched[0].thread_no, 54321);
        assert_eq!(watched[0].subject, "V2 Thread");
        assert_eq!(watched[0].unread_count, 5);

        let read_state = store.get_read_state("g", 54321).unwrap().unwrap();
        assert_eq!(read_state.last_seen_no, 54400);
        assert_eq!(read_state.scroll_y, 320.25);

        assert_eq!(
            store.get_cached_json("boards_json").unwrap(),
            Some((r#"[{"board":"g"}]"#.to_string(), 1_700_000_300))
        );

        // New v3 tables work immediately.
        store.add_your_post("g", 54321, 54401).unwrap();
        assert_eq!(
            store.list_your_posts("g", Some(54321)).unwrap(),
            vec![54401]
        );

        // Re-opening is idempotent and keeps both v2 and v3 data.
        drop(store);
        let reopened = Store::open(&db_path).unwrap();
        assert_eq!(reopened.schema_version().unwrap(), 3);
        assert_eq!(
            reopened.list_your_posts("g", Some(54321)).unwrap(),
            vec![54401]
        );
        assert_eq!(
            reopened.get_cached_json("boards_json").unwrap(),
            Some((r#"[{"board":"g"}]"#.to_string(), 1_700_000_300))
        );
    }

    #[test]
    fn filters_crud_and_transactional_replace() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.get_filters().unwrap().is_empty());

        let mut initial = BTreeMap::new();
        initial.insert("comment".to_string(), "/spam/i;boards:g".to_string());
        initial.insert(
            "general".to_string(),
            "/rust/i;highlight:rust;top:yes".to_string(),
        );
        initial.insert("name".to_string(), "   \n  ".to_string()); // blank -> skipped
        initial.insert("   ".to_string(), "/ignored/i".to_string()); // blank key -> skipped

        store.save_filters(&initial).unwrap();
        let loaded = store.get_filters().unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(
            loaded.get("comment").map(String::as_str),
            Some("/spam/i;boards:g")
        );
        assert_eq!(
            loaded.get("general").map(String::as_str),
            Some("/rust/i;highlight:rust;top:yes")
        );

        // Replacing with a new map removes old fields not present in the new map.
        let mut replaced = BTreeMap::new();
        replaced.insert("MD5".to_string(), "abc123==".to_string());
        store.save_filters(&replaced).unwrap();

        let loaded_after = store.get_filters().unwrap();
        assert_eq!(loaded_after, replaced);
    }

    #[test]
    fn kv_cache_crud_and_overwrite() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.get_cached_json("boards_json").unwrap(), None);

        store
            .save_cached_json("boards_json", r#"[{"board":"g"}]"#, 1_700_000_000)
            .unwrap();
        assert_eq!(
            store.get_cached_json("boards_json").unwrap(),
            Some((r#"[{"board":"g"}]"#.to_string(), 1_700_000_000))
        );

        // Overwrite updates both value and timestamp.
        store
            .save_cached_json(
                "boards_json",
                r#"[{"board":"g"},{"board":"a"}]"#,
                1_700_000_999,
            )
            .unwrap();
        assert_eq!(
            store.get_cached_json("boards_json").unwrap(),
            Some((
                r#"[{"board":"g"},{"board":"a"}]"#.to_string(),
                1_700_000_999
            ))
        );
    }

    #[test]
    fn export_bundle_json_serializes_complete_snapshot() {
        let store = Store::open_in_memory().unwrap();
        let settings = AppSettings {
            theme: "yotsuba-b".to_string(),
            favorite_boards: vec!["g".to_string(), "diy".to_string()],
            auto_update_secs: 20,
            use_media_proxy: false,
            enable_custom_css: true,
            custom_css: ".post { padding: 8px; }".to_string(),
            ..AppSettings::default()
        };
        store.save_settings(&settings).unwrap();

        let mut filters = BTreeMap::new();
        filters.insert("comment".to_string(), "/noise/i;stub:no".to_string());
        store.save_filters(&filters).unwrap();

        let watched = sample_watched("g", 88888, 1_700_000_500);
        store.upsert_watched_thread(&watched).unwrap();

        let raw_json = store.export_bundle_json().unwrap();
        let bundle: ExportBundle = serde_json::from_str(&raw_json).expect("valid export bundle");

        assert_eq!(bundle.phoenix_version, env!("CARGO_PKG_VERSION"));
        assert!(bundle.exported_at > 0);
        assert_eq!(bundle.settings, settings);
        assert_eq!(bundle.filters, filters);
        assert_eq!(bundle.watched_threads, vec![watched]);
    }

    #[test]
    fn your_posts_crud_and_filtering() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.list_your_posts("g", None).unwrap().is_empty());
        assert!(store.list_your_posts("g", Some(100)).unwrap().is_empty());

        store.add_your_post("g", 100, 105).unwrap();
        store.add_your_post("g", 100, 101).unwrap();
        store.add_your_post("g", 200, 205).unwrap();
        store.add_your_post("a", 100, 101).unwrap();

        // Duplicate insert is idempotent.
        store.add_your_post("g", 100, 105).unwrap();

        assert_eq!(
            store.list_your_posts("g", Some(100)).unwrap(),
            vec![101, 105]
        );
        assert_eq!(store.list_your_posts("g", Some(200)).unwrap(), vec![205]);
        assert_eq!(
            store.list_your_posts("g", None).unwrap(),
            vec![101, 105, 205]
        );
        assert_eq!(store.list_your_posts("a", None).unwrap(), vec![101]);
        assert!(store.list_your_posts("v", None).unwrap().is_empty());
    }

    #[test]
    fn hidden_posts_crud_and_isolation() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.list_hidden_posts("g", 1000).unwrap().is_empty());

        let p1 = HiddenPost {
            board: "g".to_string(),
            thread_no: 1000,
            post_no: 1020,
            make_stub: true,
            hide_recursively: true,
            reason: "off-topic".to_string(),
            created_at: 1_700_000_001,
        };
        let p2 = HiddenPost {
            board: "g".to_string(),
            thread_no: 1000,
            post_no: 1010,
            make_stub: false,
            hide_recursively: false,
            reason: String::new(),
            created_at: 1_700_000_002,
        };
        let other_thread = HiddenPost {
            board: "g".to_string(),
            thread_no: 2000,
            post_no: 2010,
            make_stub: true,
            hide_recursively: true,
            reason: "spam".to_string(),
            created_at: 1_700_000_003,
        };
        let other_board = HiddenPost {
            board: "a".to_string(),
            thread_no: 1000,
            post_no: 1010,
            make_stub: true,
            hide_recursively: true,
            reason: String::new(),
            created_at: 1_700_000_004,
        };

        store.hide_post(&p1).unwrap();
        store.hide_post(&p2).unwrap();
        store.hide_post(&other_thread).unwrap();
        store.hide_post(&other_board).unwrap();

        // Ordered by post_no ASC and scoped to (board, thread_no).
        assert_eq!(
            store.list_hidden_posts("g", 1000).unwrap(),
            vec![p2.clone(), p1.clone()]
        );
        assert_eq!(
            store.list_hidden_posts("g", 2000).unwrap(),
            vec![other_thread]
        );
        assert_eq!(
            store.list_hidden_posts("a", 1000).unwrap(),
            vec![other_board]
        );

        // Upsert updates existing row in place.
        let p1_updated = HiddenPost {
            make_stub: false,
            reason: "updated reason".to_string(),
            created_at: 1_700_000_099,
            ..p1
        };
        store.hide_post(&p1_updated).unwrap();
        assert_eq!(
            store.list_hidden_posts("g", 1000).unwrap(),
            vec![p2.clone(), p1_updated]
        );

        // Unhide existing returns true; missing returns false.
        assert!(store.unhide_post("g", 1020).unwrap());
        assert!(!store.unhide_post("g", 1020).unwrap());
        assert_eq!(store.list_hidden_posts("g", 1000).unwrap(), vec![p2]);
    }

    #[test]
    fn hidden_poster_ids_crud_and_isolation() {
        let store = Store::open_in_memory().unwrap();
        assert!(
            store
                .list_hidden_poster_ids("pol", 5000)
                .unwrap()
                .is_empty()
        );

        let id_b = HiddenPosterId {
            board: "pol".to_string(),
            thread_no: 5000,
            poster_id: "Zx99AbCd".to_string(),
            make_stub: true,
            hide_recursively: true,
            created_at: 1_700_000_010,
        };
        let id_a = HiddenPosterId {
            board: "pol".to_string(),
            thread_no: 5000,
            poster_id: "Aa11BbCc".to_string(),
            make_stub: false,
            hide_recursively: true,
            created_at: 1_700_000_011,
        };
        let other_thread = HiddenPosterId {
            board: "pol".to_string(),
            thread_no: 6000,
            poster_id: "Aa11BbCc".to_string(),
            make_stub: true,
            hide_recursively: false,
            created_at: 1_700_000_012,
        };

        store.hide_poster_id(&id_b).unwrap();
        store.hide_poster_id(&id_a).unwrap();
        store.hide_poster_id(&other_thread).unwrap();

        assert_eq!(
            store.list_hidden_poster_ids("pol", 5000).unwrap(),
            vec![id_a.clone(), id_b.clone()]
        );
        assert_eq!(
            store.list_hidden_poster_ids("pol", 6000).unwrap(),
            vec![other_thread.clone()]
        );

        // Upsert updates flags.
        let id_a_updated = HiddenPosterId {
            make_stub: true,
            hide_recursively: false,
            created_at: 1_700_000_050,
            ..id_a
        };
        store.hide_poster_id(&id_a_updated).unwrap();
        assert_eq!(
            store.list_hidden_poster_ids("pol", 5000).unwrap(),
            vec![id_a_updated, id_b.clone()]
        );

        // Unhide only removes matching (board, thread_no, poster_id).
        assert!(store.unhide_poster_id("pol", 5000, "Aa11BbCc").unwrap());
        assert!(!store.unhide_poster_id("pol", 5000, "Aa11BbCc").unwrap());
        assert_eq!(
            store.list_hidden_poster_ids("pol", 5000).unwrap(),
            vec![id_b]
        );
        assert_eq!(
            store.list_hidden_poster_ids("pol", 6000).unwrap(),
            vec![other_thread]
        );
    }

    #[test]
    fn hidden_threads_crud_and_isolation() {
        let store = Store::open_in_memory().unwrap();
        assert!(store.list_hidden_threads("g").unwrap().is_empty());

        let t2 = HiddenThread {
            board: "g".to_string(),
            thread_no: 9002,
            make_stub: true,
            reason: "manual".to_string(),
            created_at: 1_700_000_100,
        };
        let t1 = HiddenThread {
            board: "g".to_string(),
            thread_no: 9001,
            make_stub: false,
            reason: String::new(),
            created_at: 1_700_000_101,
        };
        let other_board = HiddenThread {
            board: "v".to_string(),
            thread_no: 9001,
            make_stub: true,
            reason: "dup".to_string(),
            created_at: 1_700_000_102,
        };

        store.hide_thread(&t2).unwrap();
        store.hide_thread(&t1).unwrap();
        store.hide_thread(&other_board).unwrap();

        assert_eq!(
            store.list_hidden_threads("g").unwrap(),
            vec![t1.clone(), t2.clone()]
        );
        assert_eq!(
            store.list_hidden_threads("v").unwrap(),
            vec![other_board.clone()]
        );

        // Upsert updates existing row.
        let t1_updated = HiddenThread {
            make_stub: true,
            reason: "changed".to_string(),
            created_at: 1_700_000_200,
            ..t1
        };
        store.hide_thread(&t1_updated).unwrap();
        assert_eq!(
            store.list_hidden_threads("g").unwrap(),
            vec![t1_updated, t2.clone()]
        );

        // Unhide existing returns true; missing returns false; other board untouched.
        assert!(store.unhide_thread("g", 9001).unwrap());
        assert!(!store.unhide_thread("g", 9001).unwrap());
        assert_eq!(store.list_hidden_threads("g").unwrap(), vec![t2]);
        assert_eq!(store.list_hidden_threads("v").unwrap(), vec![other_board]);
    }

    #[test]
    fn count_and_clear_hidden_on_all_boards() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.count_hidden().unwrap(), 0);
        store
            .hide_thread(&HiddenThread {
                board: "g".to_string(),
                thread_no: 1,
                make_stub: true,
                reason: String::new(),
                created_at: 1,
            })
            .unwrap();
        store
            .hide_post(&HiddenPost {
                board: "v".to_string(),
                thread_no: 2,
                post_no: 3,
                make_stub: true,
                hide_recursively: false,
                reason: String::new(),
                created_at: 1,
            })
            .unwrap();
        store
            .hide_poster_id(&HiddenPosterId {
                board: "pol".to_string(),
                thread_no: 4,
                poster_id: "abc".to_string(),
                make_stub: true,
                hide_recursively: true,
                created_at: 1,
            })
            .unwrap();
        assert_eq!(store.count_hidden().unwrap(), 3);
        assert_eq!(store.clear_hidden().unwrap(), 3);
        assert_eq!(store.count_hidden().unwrap(), 0);
        assert!(store.list_hidden_threads("g").unwrap().is_empty());
    }

    #[test]
    fn xt_posting_and_quote_option_defaults() {
        let d: AppSettings = serde_json::from_str("{}").unwrap();
        assert!(!d.qr_persistent);
        assert!(d.qr_auto_hide);
        assert!(d.qr_new_thread_option);
        assert!(d.qr_upload_progress);
        assert!(!d.qr_post_on_captcha);
        assert_eq!(d.qr_personas, "#options:\"sage\";boards:jp;always");
        assert_eq!(d.qr_pasted_name, "file");
        assert_eq!(d.qr_custom_cooldown, 0);
        assert!(d.menu_report_link && d.menu_delete_link && d.menu_edit_link);
        assert!(d.forward_hiding && d.quote_highlighting && d.custom_board_titles);
        assert!(!d.bottom_backlinks && !d.anonymize && !d.filtered_backlinks);
        assert!(d.board_titles.is_empty());
        let s: AppSettings =
            serde_json::from_str(r#"{"board_titles":{"g":{"title":"Tech","orig":"Technology"}}}"#)
                .unwrap();
        assert_eq!(s.board_titles["g"].title, "Tech");
        assert_eq!(s.board_titles["g"].orig, "Technology");
    }
}
