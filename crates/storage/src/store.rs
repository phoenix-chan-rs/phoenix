use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::StorageError;
use crate::models::{
    AppSettings, ExportBundle, HiddenPost, HiddenPosterId, HiddenThread, ReadState, WatchedThread,
};
use crate::schema::{configure_connection, migrate};

const APP_SETTINGS_KEY: &str = "app_settings";

/// Settings-table key holding the last imported 4chan X / XT document, kept verbatim.
pub const FOURCHAN_X_DOC_KEY: &str = "fourchan_x_doc";

/// Returns the current Unix timestamp in seconds.
pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs().min(i64::MAX as u64) as i64)
        .unwrap_or(0)
}

/// Thread-safe SQLite store for phoenix settings, watched threads, and read state.
pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    /// Opens (or creates) a file-backed SQLite database at `path`, applying WAL
    /// and performance PRAGMAs and running any pending schema migrations.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        Self::init(conn, true)
    }

    /// Opens an in-memory SQLite database, applying performance PRAGMAs and
    /// running all schema migrations.
    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn, false)
    }

    fn init(mut conn: Connection, file_backed: bool) -> Result<Self, StorageError> {
        configure_connection(&conn, file_backed)?;
        migrate(&mut conn)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Connection>, StorageError> {
        self.conn.lock().map_err(|_| StorageError::LockPoisoned)
    }

    /// Returns the database's current `PRAGMA user_version`.
    pub fn schema_version(&self) -> Result<u32, StorageError> {
        let conn = self.lock()?;
        let version = conn.query_row("PRAGMA user_version;", [], |row| row.get(0))?;
        Ok(version)
    }

    #[cfg(test)]
    pub(crate) fn debug_pragmas(&self) -> Result<(i64, i64, i64, i64), StorageError> {
        let conn = self.lock()?;
        let synchronous: i64 = conn.query_row("PRAGMA synchronous;", [], |r| r.get(0))?;
        let temp_store: i64 = conn.query_row("PRAGMA temp_store;", [], |r| r.get(0))?;
        let foreign_keys: i64 = conn.query_row("PRAGMA foreign_keys;", [], |r| r.get(0))?;
        let busy_timeout: i64 = conn.query_row("PRAGMA busy_timeout;", [], |r| r.get(0))?;
        Ok((synchronous, temp_store, foreign_keys, busy_timeout))
    }

    /// Loads persisted application settings, or returns defaults if none are saved yet.
    pub fn get_settings(&self) -> Result<AppSettings, StorageError> {
        let conn = self.lock()?;
        load_settings(&conn)
    }

    /// Saves application settings to SQLite.
    pub fn save_settings(&self, settings: &AppSettings) -> Result<(), StorageError> {
        let json = serde_json::to_string(settings)?;
        let updated_at = now_unix_secs();
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO settings (key, value_json, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET
                value_json = excluded.value_json,
                updated_at = excluded.updated_at",
            params![APP_SETTINGS_KEY, json, updated_at],
        )?;
        Ok(())
    }

    /// Loads a JSON value stored in the settings table under `key` (other than app settings).
    pub fn get_setting_json(&self, key: &str) -> Result<Option<serde_json::Value>, StorageError> {
        let conn = self.lock()?;
        load_setting_json(&conn, key)
    }

    /// Stores a JSON value in the settings table under `key`, replacing any previous value.
    pub fn save_setting_json(
        &self,
        key: &str,
        value: &serde_json::Value,
    ) -> Result<(), StorageError> {
        let json = serde_json::to_string(value)?;
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO settings (key, value_json, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET
                value_json = excluded.value_json,
                updated_at = excluded.updated_at",
            params![key, json, now_unix_secs()],
        )?;
        Ok(())
    }

    /// Lists all watched threads ordered by `updated_at DESC`.
    pub fn list_watched_threads(&self) -> Result<Vec<WatchedThread>, StorageError> {
        let conn = self.lock()?;
        load_watched_threads(&conn)
    }

    /// Looks up a single watched thread by `(board, thread_no)`.
    pub fn get_watched_thread(
        &self,
        board: &str,
        thread_no: u64,
    ) -> Result<Option<WatchedThread>, StorageError> {
        let conn = self.lock()?;
        query_watched_thread(&conn, board, thread_no)
    }

    /// Inserts or replaces a watched thread record.
    pub fn upsert_watched_thread(&self, thread: &WatchedThread) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO watched_threads (
                board, thread_no, subject, teaser, thumb_tim,
                total_replies, unread_count, last_seen_no,
                dead, archived, updated_at
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(board, thread_no) DO UPDATE SET
                subject = excluded.subject,
                teaser = excluded.teaser,
                thumb_tim = excluded.thumb_tim,
                total_replies = excluded.total_replies,
                unread_count = excluded.unread_count,
                last_seen_no = excluded.last_seen_no,
                dead = excluded.dead,
                archived = excluded.archived,
                updated_at = excluded.updated_at",
            params![
                thread.board,
                u64_to_i64(thread.thread_no),
                thread.subject,
                thread.teaser,
                thread.thumb_tim.map(u64_to_i64),
                i64::from(thread.total_replies),
                i64::from(thread.unread_count),
                u64_to_i64(thread.last_seen_no),
                thread.dead,
                thread.archived,
                thread.updated_at,
            ],
        )?;
        Ok(())
    }

    /// Removes a watched thread. Returns `true` if a row was deleted.
    pub fn remove_watched_thread(&self, board: &str, thread_no: u64) -> Result<bool, StorageError> {
        let conn = self.lock()?;
        let affected = conn.execute(
            "DELETE FROM watched_threads WHERE board = ?1 AND thread_no = ?2",
            params![board, u64_to_i64(thread_no)],
        )?;
        Ok(affected > 0)
    }

    /// Marks a watched thread as read, resetting `unread_count` to 0 and advancing `last_seen_no`.
    pub fn mark_watched_read(
        &self,
        board: &str,
        thread_no: u64,
        last_seen_no: u64,
        total_replies: Option<u32>,
    ) -> Result<(), StorageError> {
        let conn = self.lock()?;
        let updated_at = now_unix_secs();
        if let Some(replies) = total_replies {
            conn.execute(
                "UPDATE watched_threads
                 SET unread_count = 0,
                     last_seen_no = MAX(last_seen_no, ?3),
                     total_replies = ?4,
                     updated_at = MAX(updated_at, ?5)
                 WHERE board = ?1 AND thread_no = ?2",
                params![
                    board,
                    u64_to_i64(thread_no),
                    u64_to_i64(last_seen_no),
                    i64::from(replies),
                    updated_at,
                ],
            )?;
        } else {
            conn.execute(
                "UPDATE watched_threads
                 SET unread_count = 0,
                     last_seen_no = MAX(last_seen_no, ?3),
                     updated_at = MAX(updated_at, ?4)
                 WHERE board = ?1 AND thread_no = ?2",
                params![
                    board,
                    u64_to_i64(thread_no),
                    u64_to_i64(last_seen_no),
                    updated_at,
                ],
            )?;
        }
        Ok(())
    }

    /// Records reading progress in a watched thread: advances `last_seen_no` (never moves it
    /// back) and sets `unread_count` to the posts still unread. No-op if not watched.
    pub fn set_watched_progress(
        &self,
        board: &str,
        thread_no: u64,
        last_seen_no: u64,
        unread_count: u32,
    ) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE watched_threads
             SET last_seen_no = MAX(last_seen_no, ?3),
                 unread_count = ?4
             WHERE board = ?1 AND thread_no = ?2",
            params![
                board,
                u64_to_i64(thread_no),
                u64_to_i64(last_seen_no),
                i64::from(unread_count),
            ],
        )?;
        Ok(())
    }

    /// Updates reply counts and dead/archived status for a watched thread.
    ///
    /// When `total_replies` increases over the stored value, `unread_count` is
    /// incremented by the delta. Returns `Ok(None)` if the thread is not watched.
    pub fn update_watched_stats(
        &self,
        board: &str,
        thread_no: u64,
        total_replies: u32,
        dead: bool,
        archived: bool,
    ) -> Result<Option<WatchedThread>, StorageError> {
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;

        let Some(mut existing) = query_watched_thread(&tx, board, thread_no)? else {
            return Ok(None);
        };

        let next_total_replies = if dead && total_replies == 0 && existing.total_replies > 0 {
            existing.total_replies
        } else {
            total_replies
        };

        let delta = next_total_replies.saturating_sub(existing.total_replies);
        let next_unread = existing.unread_count.saturating_add(delta);
        let changed = delta > 0
            || next_total_replies != existing.total_replies
            || dead != existing.dead
            || archived != existing.archived;
        let next_updated_at = if changed {
            now_unix_secs().max(existing.updated_at)
        } else {
            existing.updated_at
        };

        tx.execute(
            "UPDATE watched_threads
             SET total_replies = ?3,
                 unread_count = ?4,
                 dead = ?5,
                 archived = ?6,
                 updated_at = ?7
             WHERE board = ?1 AND thread_no = ?2",
            params![
                board,
                u64_to_i64(thread_no),
                i64::from(next_total_replies),
                i64::from(next_unread),
                dead,
                archived,
                next_updated_at,
            ],
        )?;
        tx.commit()?;

        existing.total_replies = next_total_replies;
        existing.unread_count = next_unread;
        existing.dead = dead;
        existing.archived = archived;
        existing.updated_at = next_updated_at;

        Ok(Some(existing))
    }

    /// Deletes all watched threads marked `dead = true`, returning how many were removed.
    pub fn prune_dead_watched(&self) -> Result<usize, StorageError> {
        let conn = self.lock()?;
        let deleted = conn.execute("DELETE FROM watched_threads WHERE dead != 0", [])?;
        Ok(deleted)
    }

    /// Loads saved reading state for `(board, thread_no)`, if any.
    pub fn get_read_state(
        &self,
        board: &str,
        thread_no: u64,
    ) -> Result<Option<ReadState>, StorageError> {
        let conn = self.lock()?;
        let state = conn
            .query_row(
                "SELECT board, thread_no, last_seen_no, scroll_y, updated_at
                 FROM read_states
                 WHERE board = ?1 AND thread_no = ?2",
                params![board, u64_to_i64(thread_no)],
                |row| {
                    Ok(ReadState {
                        board: row.get(0)?,
                        thread_no: i64_to_u64(row.get(1)?),
                        last_seen_no: i64_to_u64(row.get(2)?),
                        scroll_y: row.get(3)?,
                        updated_at: row.get(4)?,
                    })
                },
            )
            .optional()?;
        Ok(state)
    }

    /// Every saved reading position (for the 4chan XT export's `lastReadPosts`).
    pub fn list_read_states(&self) -> Result<Vec<ReadState>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT board, thread_no, last_seen_no, scroll_y, updated_at
             FROM read_states ORDER BY board, thread_no",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok(ReadState {
                board: row.get(0)?,
                thread_no: i64_to_u64(row.get(1)?),
                last_seen_no: i64_to_u64(row.get(2)?),
                scroll_y: row.get(3)?,
                updated_at: row.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Every `(You)` post as `(board, thread_no, post_no)` (for the XT export's `yourPosts`).
    pub fn list_all_your_posts(&self) -> Result<Vec<(String, u64, u64)>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT board, thread_no, post_no FROM your_posts ORDER BY board, thread_no, post_no",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                i64_to_u64(row.get(1)?),
                i64_to_u64(row.get(2)?),
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Inserts or updates the reading state for a thread.
    pub fn save_read_state(&self, state: &ReadState) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO read_states (board, thread_no, last_seen_no, scroll_y, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(board, thread_no) DO UPDATE SET
                last_seen_no = excluded.last_seen_no,
                scroll_y = excluded.scroll_y,
                updated_at = excluded.updated_at",
            params![
                state.board,
                u64_to_i64(state.thread_no),
                u64_to_i64(state.last_seen_no),
                state.scroll_y,
                state.updated_at,
            ],
        )?;
        Ok(())
    }

    /// Loads all persisted 4chan X filter fields and their rule blocks.
    pub fn get_filters(&self) -> Result<BTreeMap<String, String>, StorageError> {
        let conn = self.lock()?;
        load_filters(&conn)
    }

    /// Transactionally replaces all saved filter fields with non-empty entries from `filters`.
    pub fn save_filters(&self, filters: &BTreeMap<String, String>) -> Result<(), StorageError> {
        let updated_at = now_unix_secs();
        let mut conn = self.lock()?;
        let tx = conn.transaction()?;

        tx.execute("DELETE FROM filters", [])?;
        {
            let mut stmt =
                tx.prepare("INSERT INTO filters (field, rules, updated_at) VALUES (?1, ?2, ?3)")?;
            for (field, rules) in filters {
                let field_trimmed = field.trim();
                if field_trimmed.is_empty() || rules.trim().is_empty() {
                    continue;
                }
                stmt.execute(params![field_trimmed, rules, updated_at])?;
            }
        }

        tx.commit()?;
        Ok(())
    }

    /// Loads a cached JSON blob and its `updated_at` timestamp from `kv_cache`.
    pub fn get_cached_json(&self, key: &str) -> Result<Option<(String, i64)>, StorageError> {
        let conn = self.lock()?;
        let entry = conn
            .query_row(
                "SELECT value, updated_at FROM kv_cache WHERE key = ?1",
                params![key],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        Ok(entry)
    }

    /// Inserts or replaces a cached JSON blob in `kv_cache`.
    pub fn save_cached_json(
        &self,
        key: &str,
        value: &str,
        updated_at: i64,
    ) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO kv_cache (key, value, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET
                value = excluded.value,
                updated_at = excluded.updated_at",
            params![key, value, updated_at],
        )?;
        Ok(())
    }

    /// Records a post made by `(You)` in `your_posts`.
    pub fn add_your_post(
        &self,
        board: &str,
        thread_no: u64,
        post_no: u64,
    ) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO your_posts (board, thread_no, post_no, created_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(board, post_no) DO UPDATE SET
                thread_no = excluded.thread_no",
            params![
                board,
                u64_to_i64(thread_no),
                u64_to_i64(post_no),
                now_unix_secs(),
            ],
        )?;
        Ok(())
    }

    /// Lists `(You)` post numbers for `board`, optionally filtered to a single `thread_no`.
    pub fn list_your_posts(
        &self,
        board: &str,
        thread_no: Option<u64>,
    ) -> Result<Vec<u64>, StorageError> {
        let conn = self.lock()?;
        let mut posts = Vec::new();
        if let Some(thread_no) = thread_no {
            let mut stmt = conn.prepare(
                "SELECT post_no
                 FROM your_posts
                 WHERE board = ?1 AND thread_no = ?2
                 ORDER BY post_no ASC",
            )?;
            let rows = stmt.query_map(params![board, u64_to_i64(thread_no)], |row| {
                Ok(i64_to_u64(row.get(0)?))
            })?;
            for row in rows {
                posts.push(row?);
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT post_no
                 FROM your_posts
                 WHERE board = ?1
                 ORDER BY post_no ASC",
            )?;
            let rows = stmt.query_map(params![board], |row| Ok(i64_to_u64(row.get(0)?)))?;
            for row in rows {
                posts.push(row?);
            }
        }
        Ok(posts)
    }

    /// Inserts or updates a manually hidden post entry.
    pub fn hide_post(&self, entry: &HiddenPost) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO hidden_posts (
                board, thread_no, post_no, make_stub, hide_recursively, reason, created_at
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(board, post_no) DO UPDATE SET
                thread_no = excluded.thread_no,
                make_stub = excluded.make_stub,
                hide_recursively = excluded.hide_recursively,
                reason = excluded.reason,
                created_at = excluded.created_at",
            params![
                entry.board,
                u64_to_i64(entry.thread_no),
                u64_to_i64(entry.post_no),
                entry.make_stub,
                entry.hide_recursively,
                entry.reason,
                entry.created_at,
            ],
        )?;
        Ok(())
    }

    /// Removes a manually hidden post. Returns `true` if a row was deleted.
    pub fn unhide_post(&self, board: &str, post_no: u64) -> Result<bool, StorageError> {
        let conn = self.lock()?;
        let affected = conn.execute(
            "DELETE FROM hidden_posts WHERE board = ?1 AND post_no = ?2",
            params![board, u64_to_i64(post_no)],
        )?;
        Ok(affected > 0)
    }

    /// Lists all manually hidden posts in `(board, thread_no)` ordered by `post_no ASC`.
    pub fn list_hidden_posts(
        &self,
        board: &str,
        thread_no: u64,
    ) -> Result<Vec<HiddenPost>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT board, thread_no, post_no, make_stub, hide_recursively, reason, created_at
             FROM hidden_posts
             WHERE board = ?1 AND thread_no = ?2
             ORDER BY post_no ASC",
        )?;
        let rows = stmt.query_map(params![board, u64_to_i64(thread_no)], |row| {
            Ok(HiddenPost {
                board: row.get(0)?,
                thread_no: i64_to_u64(row.get(1)?),
                post_no: i64_to_u64(row.get(2)?),
                make_stub: row.get(3)?,
                hide_recursively: row.get(4)?,
                reason: row.get(5)?,
                created_at: row.get(6)?,
            })
        })?;
        let mut hidden = Vec::new();
        for row in rows {
            hidden.push(row?);
        }
        Ok(hidden)
    }

    /// Inserts or updates a manually hidden poster ID entry.
    pub fn hide_poster_id(&self, entry: &HiddenPosterId) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO hidden_poster_ids (
                board, thread_no, poster_id, make_stub, hide_recursively, created_at
             )
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(board, thread_no, poster_id) DO UPDATE SET
                make_stub = excluded.make_stub,
                hide_recursively = excluded.hide_recursively,
                created_at = excluded.created_at",
            params![
                entry.board,
                u64_to_i64(entry.thread_no),
                entry.poster_id,
                entry.make_stub,
                entry.hide_recursively,
                entry.created_at,
            ],
        )?;
        Ok(())
    }

    /// Removes a manually hidden poster ID. Returns `true` if a row was deleted.
    pub fn unhide_poster_id(
        &self,
        board: &str,
        thread_no: u64,
        poster_id: &str,
    ) -> Result<bool, StorageError> {
        let conn = self.lock()?;
        let affected = conn.execute(
            "DELETE FROM hidden_poster_ids
             WHERE board = ?1 AND thread_no = ?2 AND poster_id = ?3",
            params![board, u64_to_i64(thread_no), poster_id],
        )?;
        Ok(affected > 0)
    }

    /// Lists all manually hidden poster IDs in `(board, thread_no)` ordered by `poster_id ASC`.
    pub fn list_hidden_poster_ids(
        &self,
        board: &str,
        thread_no: u64,
    ) -> Result<Vec<HiddenPosterId>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT board, thread_no, poster_id, make_stub, hide_recursively, created_at
             FROM hidden_poster_ids
             WHERE board = ?1 AND thread_no = ?2
             ORDER BY poster_id ASC",
        )?;
        let rows = stmt.query_map(params![board, u64_to_i64(thread_no)], |row| {
            Ok(HiddenPosterId {
                board: row.get(0)?,
                thread_no: i64_to_u64(row.get(1)?),
                poster_id: row.get(2)?,
                make_stub: row.get(3)?,
                hide_recursively: row.get(4)?,
                created_at: row.get(5)?,
            })
        })?;
        let mut hidden = Vec::new();
        for row in rows {
            hidden.push(row?);
        }
        Ok(hidden)
    }

    /// Inserts or updates a manually hidden thread entry.
    pub fn hide_thread(&self, entry: &HiddenThread) -> Result<(), StorageError> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO hidden_threads (board, thread_no, make_stub, reason, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(board, thread_no) DO UPDATE SET
                make_stub = excluded.make_stub,
                reason = excluded.reason,
                created_at = excluded.created_at",
            params![
                entry.board,
                u64_to_i64(entry.thread_no),
                entry.make_stub,
                entry.reason,
                entry.created_at,
            ],
        )?;
        Ok(())
    }

    /// Removes a manually hidden thread. Returns `true` if a row was deleted.
    pub fn unhide_thread(&self, board: &str, thread_no: u64) -> Result<bool, StorageError> {
        let conn = self.lock()?;
        let affected = conn.execute(
            "DELETE FROM hidden_threads WHERE board = ?1 AND thread_no = ?2",
            params![board, u64_to_i64(thread_no)],
        )?;
        Ok(affected > 0)
    }

    /// Lists all manually hidden threads on `board` ordered by `thread_no ASC`.
    pub fn list_hidden_threads(&self, board: &str) -> Result<Vec<HiddenThread>, StorageError> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT board, thread_no, make_stub, reason, created_at
             FROM hidden_threads
             WHERE board = ?1
             ORDER BY thread_no ASC",
        )?;
        let rows = stmt.query_map(params![board], |row| {
            Ok(HiddenThread {
                board: row.get(0)?,
                thread_no: i64_to_u64(row.get(1)?),
                make_stub: row.get(2)?,
                reason: row.get(3)?,
                created_at: row.get(4)?,
            })
        })?;
        let mut hidden = Vec::new();
        for row in rows {
            hidden.push(row?);
        }
        Ok(hidden)
    }

    /// Number of manually hidden threads, posts and poster IDs on all boards (XT's
    /// "Hidden: N" button in the settings dialog).
    pub fn count_hidden(&self) -> Result<u64, StorageError> {
        let conn = self.lock()?;
        let n: i64 = conn.query_row(
            "SELECT (SELECT COUNT(*) FROM hidden_threads)
                  + (SELECT COUNT(*) FROM hidden_posts)
                  + (SELECT COUNT(*) FROM hidden_poster_ids)",
            [],
            |row| row.get(0),
        )?;
        Ok(i64_to_u64(n))
    }

    /// Removes every manually hidden thread, post and poster ID. Returns how many were removed.
    pub fn clear_hidden(&self) -> Result<u64, StorageError> {
        let conn = self.lock()?;
        let mut removed = 0usize;
        for table in ["hidden_threads", "hidden_posts", "hidden_poster_ids"] {
            removed += conn.execute(&format!("DELETE FROM {table}"), [])?;
        }
        Ok(removed as u64)
    }

    /// Serializes settings, filters, and watched threads as a pretty-printed Phoenix export JSON bundle.
    pub fn export_bundle_json(&self) -> Result<String, StorageError> {
        let conn = self.lock()?;
        let bundle = ExportBundle {
            phoenix_version: env!("CARGO_PKG_VERSION").to_string(),
            exported_at: now_unix_secs(),
            settings: load_settings(&conn)?,
            filters: load_filters(&conn)?,
            watched_threads: load_watched_threads(&conn)?,
            fourchan_x: load_setting_json(&conn, FOURCHAN_X_DOC_KEY)?,
        };
        Ok(serde_json::to_string_pretty(&bundle)?)
    }
}

fn load_settings(conn: &Connection) -> Result<AppSettings, StorageError> {
    let json: Option<String> = conn
        .query_row(
            "SELECT value_json FROM settings WHERE key = ?1",
            params![APP_SETTINGS_KEY],
            |row| row.get(0),
        )
        .optional()?;

    match json {
        Some(raw) => Ok(serde_json::from_str(&raw)?),
        None => Ok(AppSettings::default()),
    }
}

fn load_setting_json(
    conn: &Connection,
    key: &str,
) -> Result<Option<serde_json::Value>, StorageError> {
    let json: Option<String> = conn
        .query_row(
            "SELECT value_json FROM settings WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()?;
    match json {
        Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
        None => Ok(None),
    }
}

fn load_filters(conn: &Connection) -> Result<BTreeMap<String, String>, StorageError> {
    let mut stmt = conn.prepare("SELECT field, rules FROM filters ORDER BY field ASC")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut filters = BTreeMap::new();
    for row in rows {
        let (field, rules) = row?;
        filters.insert(field, rules);
    }
    Ok(filters)
}

fn load_watched_threads(conn: &Connection) -> Result<Vec<WatchedThread>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT board, thread_no, subject, teaser, thumb_tim,
                total_replies, unread_count, last_seen_no,
                dead, archived, updated_at
         FROM watched_threads
         ORDER BY updated_at DESC, board ASC, thread_no DESC",
    )?;
    let rows = stmt.query_map([], row_to_watched_thread)?;
    let mut threads = Vec::new();
    for row in rows {
        threads.push(row?);
    }
    Ok(threads)
}

fn query_watched_thread(
    conn: &Connection,
    board: &str,
    thread_no: u64,
) -> Result<Option<WatchedThread>, StorageError> {
    let thread = conn
        .query_row(
            "SELECT board, thread_no, subject, teaser, thumb_tim,
                    total_replies, unread_count, last_seen_no,
                    dead, archived, updated_at
             FROM watched_threads
             WHERE board = ?1 AND thread_no = ?2",
            params![board, u64_to_i64(thread_no)],
            row_to_watched_thread,
        )
        .optional()?;
    Ok(thread)
}

fn row_to_watched_thread(row: &Row<'_>) -> rusqlite::Result<WatchedThread> {
    let thumb_tim: Option<i64> = row.get(4)?;
    Ok(WatchedThread {
        board: row.get(0)?,
        thread_no: i64_to_u64(row.get(1)?),
        subject: row.get(2)?,
        teaser: row.get(3)?,
        thumb_tim: thumb_tim.map(i64_to_u64),
        total_replies: i64_to_u32(row.get(5)?),
        unread_count: i64_to_u32(row.get(6)?),
        last_seen_no: i64_to_u64(row.get(7)?),
        dead: row.get(8)?,
        archived: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

#[inline]
fn u64_to_i64(value: u64) -> i64 {
    value.min(i64::MAX as u64) as i64
}

#[inline]
fn i64_to_u64(value: i64) -> u64 {
    u64::try_from(value).unwrap_or(0)
}

#[inline]
fn i64_to_u32(value: i64) -> u32 {
    u32::try_from(value).unwrap_or(0)
}
