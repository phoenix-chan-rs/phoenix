//! UI-agnostic application engine for Phoenix.
//!
//! Holds all pure-Rust domain services (4chan API orchestration, SQLite persistence,
//! 4chan XT configuration and filtering, tab/unread/quote logic, watcher polling, and
//! link metadata) with zero GUI or webview dependencies.

pub mod board_index;
pub mod comment_ast;
pub mod filter_ui;
pub mod format;
pub mod hotkeys;
pub mod link_info;
pub mod links;
pub mod media_cache;
pub mod quotes;
pub mod sauce;
pub mod service;
pub mod tabs;
pub mod unread;
pub mod watcher_poll;
pub mod xt_config;
pub mod xt_history;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use chan_api::ChanClient;
use linkinfo::LinkClient;
use storage::Store;
use thiserror::Error;

pub use board_index::{BoardArchivePayload, IndexPagePayload};
pub use service::{
    AppInfo, BOARDS_CACHE_KEY, BOARDS_CACHE_STALE_SECS, CatalogPayload, ImportSummary,
    ThreadOpMeta, ThreadPayload,
};
pub use watcher_poll::{WatchedThreadStatus, WatcherPollResult, YouReply};

/// Errors returned when constructing [`AppCore`].
#[derive(Debug, Error)]
pub enum AppCoreError {
    #[error("failed to create app data directory: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to open SQLite store: {0}")]
    Storage(#[from] storage::StorageError),
    #[error("failed to initialize 4chan API client: {0}")]
    ChanApi(#[from] chan_api::ChanError),
    #[error("failed to initialize link info client: {0}")]
    LinkInfo(#[from] linkinfo::LinkInfoError),
}

/// Shared UI-agnostic application engine holding the network clients, SQLite store, and cache paths.
#[derive(Clone)]
pub struct AppCore {
    pub chan: ChanClient,
    pub store: Arc<Store>,
    pub links: LinkClient,
    pub media_cache_dir: PathBuf,
}

impl AppCore {
    /// Opens SQLite at `<data_dir>/phoenix.db`, prepares `<data_dir>/media_cache`, and initializes
    /// the HTTP clients.
    pub fn open(data_dir: &Path) -> Result<Self, AppCoreError> {
        std::fs::create_dir_all(data_dir)?;
        let db_path = data_dir.join(storage::DB_FILE_NAME);
        let media_cache_dir = data_dir.join("media_cache");
        let store = Arc::new(Store::open(&db_path)?);
        let chan = ChanClient::new()?;
        let links = LinkClient::new()?;
        Ok(Self {
            chan,
            store,
            links,
            media_cache_dir,
        })
    }

    /// Constructs an [`AppCore`] from already-initialized parts (useful for tests and custom setups).
    pub fn from_parts(
        chan: ChanClient,
        store: Arc<Store>,
        links: LinkClient,
        media_cache_dir: PathBuf,
    ) -> Self {
        Self {
            chan,
            store,
            links,
            media_cache_dir,
        }
    }

    /// Runs a blocking SQLite store operation on Tokio's blocking thread pool.
    pub async fn with_store<T, F>(&self, f: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(&Store) -> Result<T, storage::StorageError> + Send + 'static,
    {
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || f(&store))
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())
    }

    /// Runs a blocking store operation returning `Result<T, String>` on Tokio's blocking pool.
    pub async fn with_store_result<T, F>(&self, f: F) -> Result<T, String>
    where
        T: Send + 'static,
        F: FnOnce(&Store) -> Result<T, String> + Send + 'static,
    {
        let store = Arc::clone(&self.store);
        tokio::task::spawn_blocking(move || f(&store))
            .await
            .map_err(|e| e.to_string())?
    }
}
