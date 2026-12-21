//! Locates the data directory and SQLite database.
//!
//! On Windows, Phoenix stores its data in `%APPDATA%\Phoenix\phoenix.sqlite3`
//! (`storage::DB_FILE_NAME`). Set `PHOENIX_DATA_DIR` to use a different directory (for
//! portable installs, testing, or multiple profiles).

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Application data folder name under `%APPDATA%` (kept stable across releases).
pub const APP_IDENTIFIER: &str = "Phoenix";

/// Environment variable that points Phoenix at another data directory
/// (tests, a scratch copy of the database, portable installs).
pub const DATA_DIR_ENV: &str = "PHOENIX_DATA_DIR";

/// Resolves the data directory from an explicit override or the roaming app data root.
///
/// Pure so it can be unit-tested; [`data_dir`] feeds it the real environment.
pub fn resolve_data_dir(
    override_dir: Option<OsString>,
    appdata: Option<OsString>,
) -> Option<PathBuf> {
    if let Some(dir) = override_dir.filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    appdata
        .filter(|d| !d.is_empty())
        .map(|root| PathBuf::from(root).join(APP_IDENTIFIER))
}

/// The default data directory (`%APPDATA%\Phoenix` on Windows,
/// `~/Library/Application Support/Phoenix` on macOS, or
/// `$XDG_DATA_HOME`/`~/.local/share/Phoenix` on Linux), unless
/// `PHOENIX_DATA_DIR` overrides it.
pub fn data_dir() -> Option<PathBuf> {
    let override_dir = std::env::var_os(DATA_DIR_ENV);
    let appdata = if cfg!(windows) {
        std::env::var_os("APPDATA")
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join("Library/Application Support")
                .into_os_string()
        })
    } else {
        std::env::var_os("XDG_DATA_HOME").or_else(|| {
            std::env::var_os("HOME")
                .map(|home| PathBuf::from(home).join(".local/share").into_os_string())
        })
    };
    resolve_data_dir(override_dir, appdata)
}

/// `<data_dir>\phoenix.sqlite3`, the file `AppCore::open` opens.
pub fn db_path(data_dir: &Path) -> PathBuf {
    data_dir.join(storage::DB_FILE_NAME)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appdata_root_gets_the_app_identifier() {
        let dir = resolve_data_dir(None, Some(OsString::from(r"C:\Users\me\AppData\Roaming")));
        assert_eq!(
            dir,
            Some(PathBuf::from(r"C:\Users\me\AppData\Roaming").join("Phoenix"))
        );
    }

    #[test]
    fn override_wins_and_empty_values_are_ignored() {
        let dir = resolve_data_dir(
            Some(OsString::from("D:/scratch")),
            Some(OsString::from("C:/x")),
        );
        assert_eq!(dir, Some(PathBuf::from("D:/scratch")));
        let dir = resolve_data_dir(Some(OsString::new()), Some(OsString::from("C:/x")));
        assert_eq!(dir, Some(PathBuf::from("C:/x").join(APP_IDENTIFIER)));
        assert_eq!(resolve_data_dir(None, Some(OsString::new())), None);
        assert_eq!(resolve_data_dir(None, None), None);
    }

    #[test]
    fn db_file_matches_app_core() {
        let path = db_path(Path::new("C:/data"));
        assert_eq!(path, Path::new("C:/data").join("phoenix.sqlite3"));
        assert_eq!(storage::DB_FILE_NAME, "phoenix.sqlite3");
    }
}
