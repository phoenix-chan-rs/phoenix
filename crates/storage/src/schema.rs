use rusqlite::Connection;

use crate::{SCHEMA_VERSION, StorageError};

pub(crate) const MIGRATION_V1_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY NOT NULL,
    value_json TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS watched_threads (
    board TEXT NOT NULL,
    thread_no INTEGER NOT NULL,
    subject TEXT NOT NULL DEFAULT '',
    teaser TEXT NOT NULL DEFAULT '',
    thumb_tim INTEGER,
    total_replies INTEGER NOT NULL DEFAULT 0,
    unread_count INTEGER NOT NULL DEFAULT 0,
    last_seen_no INTEGER NOT NULL DEFAULT 0,
    dead INTEGER NOT NULL DEFAULT 0,
    archived INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (board, thread_no)
);

CREATE INDEX IF NOT EXISTS idx_watched_threads_updated_at
    ON watched_threads (updated_at DESC);

CREATE TABLE IF NOT EXISTS read_states (
    board TEXT NOT NULL,
    thread_no INTEGER NOT NULL,
    last_seen_no INTEGER NOT NULL DEFAULT 0,
    scroll_y REAL NOT NULL DEFAULT 0.0,
    updated_at INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (board, thread_no)
);
"#;

pub(crate) const MIGRATION_V2_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS filters (
    field TEXT PRIMARY KEY NOT NULL,
    rules TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS kv_cache (
    key TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL,
    updated_at INTEGER NOT NULL
);
"#;

const MIGRATION_V3_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS your_posts (
    board TEXT NOT NULL,
    thread_no INTEGER NOT NULL,
    post_no INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (board, post_no)
);

CREATE INDEX IF NOT EXISTS idx_your_posts_board_thread
    ON your_posts (board, thread_no);

CREATE TABLE IF NOT EXISTS hidden_posts (
    board TEXT NOT NULL,
    thread_no INTEGER NOT NULL,
    post_no INTEGER NOT NULL,
    make_stub INTEGER NOT NULL DEFAULT 1,
    hide_recursively INTEGER NOT NULL DEFAULT 1,
    reason TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    PRIMARY KEY (board, post_no)
);

CREATE INDEX IF NOT EXISTS idx_hidden_posts_board_thread
    ON hidden_posts (board, thread_no);

CREATE TABLE IF NOT EXISTS hidden_poster_ids (
    board TEXT NOT NULL,
    thread_no INTEGER NOT NULL,
    poster_id TEXT NOT NULL,
    make_stub INTEGER NOT NULL DEFAULT 1,
    hide_recursively INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL,
    PRIMARY KEY (board, thread_no, poster_id)
);

CREATE TABLE IF NOT EXISTS hidden_threads (
    board TEXT NOT NULL,
    thread_no INTEGER NOT NULL,
    make_stub INTEGER NOT NULL DEFAULT 1,
    reason TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL,
    PRIMARY KEY (board, thread_no)
);
"#;

/// Applies fast SQLite connection PRAGMAs.
pub(crate) fn configure_connection(
    conn: &Connection,
    file_backed: bool,
) -> Result<(), StorageError> {
    conn.execute_batch("PRAGMA busy_timeout = 5000;")?;
    if file_backed {
        conn.execute_batch("PRAGMA journal_mode = WAL;")?;
    }
    conn.execute_batch(
        "PRAGMA synchronous = NORMAL;\n\
         PRAGMA temp_store = MEMORY;\n\
         PRAGMA foreign_keys = ON;",
    )?;
    Ok(())
}

/// Runs forward-only schema migrations using SQLite's `PRAGMA user_version`.
pub(crate) fn migrate(conn: &mut Connection) -> Result<(), StorageError> {
    let mut version: u32 = conn.query_row("PRAGMA user_version;", [], |row| row.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(StorageError::UnsupportedSchemaVersion {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }

    if version < 1 {
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATION_V1_SQL)?;
        tx.pragma_update(None, "user_version", 1u32)?;
        tx.commit()?;
        version = 1;
    }

    if version < 2 {
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATION_V2_SQL)?;
        tx.pragma_update(None, "user_version", 2u32)?;
        tx.commit()?;
        version = 2;
    }

    if version < 3 {
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATION_V3_SQL)?;
        tx.pragma_update(None, "user_version", 3u32)?;
        tx.commit()?;
        version = 3;
    }

    debug_assert_eq!(version, SCHEMA_VERSION);
    Ok(())
}
