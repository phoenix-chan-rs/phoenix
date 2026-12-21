//! Opens (or creates) `AppCore` and its SQLite database on startup.
//!
//! Safety rules:
//!
//! * The database path is first probed through a **read-only** SQLite connection to inspect its
//!   `PRAGMA user_version`.
//! * When no database file exists yet (fresh install), `AppCore::open` creates the data
//!   directory and initializes `<data_dir>\phoenix.sqlite3` at `storage::SCHEMA_VERSION`.
//! * Existing databases at `<= storage::SCHEMA_VERSION` are opened via `AppCore::open`
//!   (running forward-only migrations if needed; no-op when already current).
//! * A database with a newer schema version (`> storage::SCHEMA_VERSION`) or an unreadable/corrupt
//!   file is left untouched on disk: the GUI falls back to an in-memory store and reports why.
//! * Startup reads boards only from the SQLite `/boards.json` cache; the network is used
//!   only when no cached list exists (see [`fetch_boards`]).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use app_core::AppCore;
use chan_api::{BoardInfo, ChanClient};
use rusqlite::{Connection, OpenFlags};
use storage::{AppSettings, Store, WatchedThread};

/// Where the store behind the loaded [`AppCore`] came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbSource {
    /// An existing Phoenix database, opened in place.
    Existing { path: PathBuf, schema: u32 },
    /// A brand-new database created on first launch.
    Created { path: PathBuf, schema: u32 },
    /// The database has a newer schema version than this build supports; left untouched.
    SchemaMismatch {
        path: PathBuf,
        found: u32,
        expected: u32,
    },
    /// The read-only probe or `AppCore::open` failed; left untouched.
    Unreadable { path: PathBuf, error: String },
    /// No data directory could be resolved (`%APPDATA%` unset).
    NoDataDir,
}

impl DbSource {
    /// Whether settings, caches, and watcher state are backed by a persistent database on disk.
    pub fn is_persistent(&self) -> bool {
        matches!(self, Self::Existing { .. } | Self::Created { .. })
    }

    /// One-line status for startup logging and fallback views.
    pub fn summary(&self) -> String {
        match self {
            Self::Existing { path, schema } => format!("DB v{schema}: {}", path.display()),
            Self::Created { path, schema } => format!("DB v{schema} (new): {}", path.display()),
            Self::SchemaMismatch {
                found, expected, ..
            } => format!("DB schema v{found} > v{expected}, left untouched (in-memory)"),
            Self::Unreadable { error, .. } => format!("DB unreadable: {error} (in-memory)"),
            Self::NoDataDir => "no data dir (in-memory)".to_owned(),
        }
    }
}

/// Result of the read-only probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbProbe {
    Missing,
    Version(u32),
    Error(String),
}

/// Reads `PRAGMA user_version` through a read-only connection (never creates the file).
pub fn probe_db(path: &Path) -> DbProbe {
    if !path.is_file() {
        return DbProbe::Missing;
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let result = Connection::open_with_flags(path, flags).and_then(|conn| {
        conn.busy_timeout(Duration::from_secs(2))?;
        conn.query_row("PRAGMA user_version;", [], |row| row.get::<_, u32>(0))
    });
    match result {
        Ok(version) => DbProbe::Version(version),
        Err(e) => DbProbe::Error(e.to_string()),
    }
}

/// Everything the shell needs from the first background load.
pub struct BootData {
    pub core: AppCore,
    pub db: DbSource,
    pub settings: AppSettings,
    /// Boards from the SQLite cache, if any.
    pub cached_boards: Option<Arc<Vec<BoardInfo>>>,
    /// Thread watcher rows (tab labels, unread counts and the watcher badge).
    pub watched: Vec<WatchedThread>,
    /// Time spent probing + opening the DB and reading settings and boards.
    pub elapsed: Duration,
}

/// Opens or creates `AppCore` following the safety rules in the module docs.
pub fn open_core(data_dir: Option<&Path>) -> Result<(AppCore, DbSource), String> {
    let Some(data_dir) = data_dir else {
        return Ok((in_memory_core(None)?, DbSource::NoDataDir));
    };
    let path = crate::paths::db_path(data_dir);
    let source = match probe_db(&path) {
        DbProbe::Missing => match AppCore::open(data_dir) {
            Ok(core) => {
                return Ok((
                    core,
                    DbSource::Created {
                        path,
                        schema: storage::SCHEMA_VERSION,
                    },
                ));
            }
            Err(e) => DbSource::Unreadable {
                path,
                error: e.to_string(),
            },
        },
        DbProbe::Error(error) => DbSource::Unreadable { path, error },
        DbProbe::Version(v) if v > storage::SCHEMA_VERSION => DbSource::SchemaMismatch {
            path,
            found: v,
            expected: storage::SCHEMA_VERSION,
        },
        DbProbe::Version(_) => match AppCore::open(data_dir) {
            Ok(core) => {
                return Ok((
                    core,
                    DbSource::Existing {
                        path,
                        schema: storage::SCHEMA_VERSION,
                    },
                ));
            }
            Err(e) => DbSource::Unreadable {
                path,
                error: e.to_string(),
            },
        },
    };
    Ok((in_memory_core(Some(data_dir))?, source))
}

/// An `AppCore` over an in-memory store used when no persistent database can be opened.
fn in_memory_core(data_dir: Option<&Path>) -> Result<AppCore, String> {
    let store = Store::open_in_memory().map_err(|e| e.to_string())?;
    let chan = ChanClient::new().map_err(|e| e.to_string())?;
    let links = linkinfo::LinkClient::new().map_err(|e| e.to_string())?;
    let media_cache_dir = data_dir
        .map(|d| d.join("media_cache"))
        .unwrap_or_else(|| std::env::temp_dir().join("phoenix-media-cache"));
    Ok(AppCore::from_parts(
        chan,
        Arc::new(store),
        links,
        media_cache_dir,
    ))
}

/// Reads the SQLite-cached `/boards.json` list without touching the network.
pub fn cached_boards(store: &Store) -> Option<Arc<Vec<BoardInfo>>> {
    let (json, _updated_at) = store
        .get_cached_json(app_core::BOARDS_CACHE_KEY)
        .ok()
        .flatten()?;
    let boards: Vec<BoardInfo> = serde_json::from_str(&json).ok()?;
    (!boards.is_empty()).then(|| Arc::new(boards))
}

/// Blocking boot: open the DB, read settings and cached boards. Run it on the blocking pool.
pub fn load(data_dir: Option<&Path>) -> Result<BootData, String> {
    let started = Instant::now();
    let (core, db) = open_core(data_dir)?;
    let settings = core.store.get_settings().map_err(|e| e.to_string())?;
    let cached_boards = cached_boards(&core.store);
    let watched = core.store.list_watched_threads().unwrap_or_default();
    Ok(BootData {
        core,
        db,
        settings,
        cached_boards,
        watched,
        elapsed: started.elapsed(),
    })
}

/// Network fallback when no boards are cached: one background `/boards.json` request via
/// `AppCore::get_boards` (which stores the result in the boards cache).
pub async fn fetch_boards(core: AppCore) -> Result<Arc<Vec<BoardInfo>>, String> {
    core.get_boards(false).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file_snapshot(dir: &Path) -> Vec<(String, Vec<u8>)> {
        let mut files: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.is_file())
            .map(|p| {
                (
                    p.file_name().unwrap().to_string_lossy().into_owned(),
                    std::fs::read(&p).unwrap(),
                )
            })
            .collect();
        files.sort();
        files
    }

    #[test]
    fn missing_db_is_created_and_persists_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path().join("Phoenix");
        let boot = load(Some(&data_dir)).unwrap();
        let db_file = crate::paths::db_path(&data_dir);
        assert_eq!(
            boot.db,
            DbSource::Created {
                path: db_file.clone(),
                schema: storage::SCHEMA_VERSION,
            }
        );
        assert!(boot.db.is_persistent());
        assert!(db_file.is_file(), "fresh boot should create the database");
        assert_eq!(boot.settings.theme, "tomorrow");
        assert!(boot.cached_boards.is_none());

        let mut updated = boot.settings.clone();
        updated.theme = "yotsuba".into();
        boot.core.store.save_settings(&updated).unwrap();
        drop(boot);

        let reloaded = load(Some(&data_dir)).unwrap();
        assert_eq!(
            reloaded.db,
            DbSource::Existing {
                path: db_file,
                schema: storage::SCHEMA_VERSION,
            }
        );
        assert_eq!(reloaded.settings.theme, "yotsuba");
    }

    #[test]
    fn no_data_dir_uses_memory() {
        let boot = load(None).unwrap();
        assert_eq!(boot.db, DbSource::NoDataDir);
        assert!(!boot.db.is_persistent());
    }

    #[test]
    fn existing_db_loads_settings_and_cached_boards() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        {
            let store = Store::open(crate::paths::db_path(data_dir)).unwrap();
            let mut settings = store.get_settings().unwrap();
            settings.theme = "yotsuba-b".into();
            settings.favorite_boards = vec!["g".into(), "a".into()];
            store.save_settings(&settings).unwrap();
            let boards = vec![
                BoardInfo {
                    board: "g".into(),
                    title: "Technology".into(),
                    ..Default::default()
                },
                BoardInfo {
                    board: "a".into(),
                    title: "Anime & Manga".into(),
                    ..Default::default()
                },
            ];
            store
                .save_cached_json(
                    app_core::BOARDS_CACHE_KEY,
                    &serde_json::to_string(&boards).unwrap(),
                    storage::now_unix_secs(),
                )
                .unwrap();
        }
        let boot = load(Some(data_dir)).unwrap();
        assert_eq!(
            boot.db,
            DbSource::Existing {
                path: crate::paths::db_path(data_dir),
                schema: storage::SCHEMA_VERSION
            }
        );
        assert_eq!(boot.settings.theme, "yotsuba-b");
        assert_eq!(boot.settings.favorite_boards, vec!["g", "a"]);
        let boards = boot.cached_boards.expect("cached boards");
        assert_eq!(boards.len(), 2);
        assert_eq!(boards[0].board, "g");
    }

    #[test]
    fn older_schema_migrates_forward() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let path = crate::paths::db_path(data_dir);
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE settings (key TEXT PRIMARY KEY NOT NULL, value_json TEXT NOT NULL, updated_at INTEGER NOT NULL);
                 INSERT INTO settings VALUES ('app_settings', '{\"theme\":\"yotsuba\"}', 0);
                 PRAGMA user_version = 1;",
            )
            .unwrap();
        }
        let boot = load(Some(data_dir)).unwrap();
        assert_eq!(
            boot.db,
            DbSource::Existing {
                path,
                schema: storage::SCHEMA_VERSION
            }
        );
        assert_eq!(boot.settings.theme, "yotsuba");
    }

    #[test]
    fn newer_schema_version_is_left_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let data_dir = tmp.path();
        let path = crate::paths::db_path(data_dir);
        let future = storage::SCHEMA_VERSION + 1;
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(&format!(
                "CREATE TABLE settings (key TEXT PRIMARY KEY, value_json TEXT);
                 INSERT INTO settings VALUES ('app_settings', '{{\"theme\":\"yotsuba\"}}');
                 PRAGMA user_version = {future};"
            ))
            .unwrap();
        }
        let before = file_snapshot(data_dir);
        let boot = load(Some(data_dir)).unwrap();
        assert_eq!(
            boot.db,
            DbSource::SchemaMismatch {
                path,
                found: future,
                expected: storage::SCHEMA_VERSION
            }
        );
        assert!(!boot.db.is_persistent());
        drop(boot);
        assert_eq!(
            file_snapshot(data_dir),
            before,
            "newer DB must stay byte-identical"
        );
    }

    #[test]
    fn probe_reports_missing_and_garbage() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("phoenix.sqlite3");
        assert_eq!(probe_db(&path), DbProbe::Missing);
        assert!(!path.exists());
        std::fs::write(&path, b"definitely not sqlite, just some bytes here....").unwrap();
        assert!(matches!(probe_db(&path), DbProbe::Error(_)));
    }
}
