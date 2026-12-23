//! Pure media path/URL validation, HTTP byte-range parsing, and atomic disk media cache.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use chan_api::ChanError;

use crate::AppCore;

/// Maximum allowed length for a 4chan media filename segment.
const MAX_FILENAME_LEN: usize = 128;

/// Immutable 24-hour cache policy for 4chan media assets (whose filenames are
/// microsecond-timestamped and immutable once uploaded).
pub const MEDIA_CACHE_CONTROL: &str = "public, max-age=86400, immutable";

/// Validates a `/{board}/{filename}` media path and returns `(board, filename)`.
pub fn parse_media_path(path: &str) -> Result<(&str, &str), &'static str> {
    let trimmed = path.strip_prefix('/').ok_or("missing leading slash")?;
    let mut segments = trimmed.split('/');
    let board = segments.next().ok_or("missing board segment")?;
    let filename = segments.next().ok_or("missing filename segment")?;
    if segments.next().is_some() {
        return Err("unexpected extra path segments");
    }

    chan_api::validate_board(board).map_err(|_| "invalid board slug")?;
    validate_media_filename(filename)?;

    Ok((board, filename))
}

/// Validates a `chanmedia` request path (`/{board}/{filename}`) and resolves it to the
/// corresponding `https://i.4cdn.org/{board}/{filename}` URL.
///
/// Rejects path traversal, extra path segments, invalid board slugs, percent-encoding,
/// backslashes, and unsafe characters before any network request is attempted.
pub fn resolve_chanmedia_url(path: &str) -> Result<String, &'static str> {
    let (board, filename) = parse_media_path(path)?;
    Ok(format!("{}/{board}/{filename}", chan_api::MEDIA_BASE))
}

/// Validates a 4chan media filename segment (`1700000000123s.jpg`, `1700000000123.webm`, etc.).
pub fn validate_media_filename(filename: &str) -> Result<(), &'static str> {
    if filename.is_empty() || filename.len() > MAX_FILENAME_LEN {
        return Err("invalid filename length");
    }
    if filename.starts_with('.') || filename.contains("..") {
        return Err("path traversal in filename");
    }
    if !filename
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err("invalid characters in filename");
    }
    Ok(())
}

/// Parses a single HTTP `Range: bytes=...` header value against `total_len`.
///
/// - Returns `None` if the header syntax is unsupported/multi-range (caller falls back to 200 OK).
/// - Returns `Some(Ok((start, end)))` with inclusive byte indices for a satisfiable range.
/// - Returns `Some(Err(()))` if the byte range is syntactically valid but unsatisfiable (416).
pub fn parse_byte_range(header: &str, total_len: usize) -> Option<Result<(usize, usize), ()>> {
    let spec = header.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (start_str, end_str) = spec.split_once('-')?;
    if total_len == 0 {
        return Some(Err(()));
    }

    if start_str.is_empty() {
        let suffix: usize = end_str.parse().ok()?;
        if suffix == 0 {
            return Some(Err(()));
        }
        let start = total_len.saturating_sub(suffix);
        return Some(Ok((start, total_len - 1)));
    }

    let start: usize = start_str.parse().ok()?;
    if start >= total_len {
        return Some(Err(()));
    }

    let end = if end_str.is_empty() {
        total_len - 1
    } else {
        let parsed_end: usize = end_str.parse().ok()?;
        if parsed_end < start {
            return Some(Err(()));
        }
        parsed_end.min(total_len - 1)
    };

    Some(Ok((start, end)))
}

/// Computes the validated on-disk cache path for `(board, filename)` under `cache_dir`.
pub fn media_cache_path(
    cache_dir: &Path,
    board: &str,
    filename: &str,
) -> Result<PathBuf, &'static str> {
    chan_api::validate_board(board).map_err(|_| "invalid board slug")?;
    validate_media_filename(filename)?;
    Ok(cache_dir.join(board).join(filename))
}

/// Size limit of the disk cache; the oldest files are removed beyond it.
pub const MEDIA_CACHE_MAX_BYTES: u64 = 1 << 30;
/// How much may be written between two size checks.
const PRUNE_EVERY_BYTES: u64 = 64 << 20;
/// Sub-directory of the cache for the audio of sound posts.
pub const SOUND_CACHE_DIR: &str = "sound";

/// [`write_atomic`] for a file of the media cache under `cache_dir`, keeping the cache
/// within [`MEDIA_CACHE_MAX_BYTES`].
pub fn store_cached(cache_dir: &Path, target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    // Starts full, so the first write of a run also checks what earlier runs left.
    static UNCHECKED: AtomicU64 = AtomicU64::new(PRUNE_EVERY_BYTES);
    static PRUNING: Mutex<()> = Mutex::new(());

    write_atomic(target, bytes)?;
    let len = bytes.len() as u64;
    if UNCHECKED.fetch_add(len, Ordering::Relaxed) + len >= PRUNE_EVERY_BYTES
        && let Ok(_guard) = PRUNING.try_lock()
    {
        UNCHECKED.store(0, Ordering::Relaxed);
        prune_media_cache(cache_dir, MEDIA_CACHE_MAX_BYTES);
    }
    Ok(())
}

/// Marks a cached file as just used, so it is the last to be pruned.
pub fn touch_cached(path: &Path) {
    if let Ok(file) = std::fs::File::options().write(true).open(path) {
        let _ = file.set_modified(SystemTime::now());
    }
}

/// Whether `name` in the cache folder `dir` is a file Phoenix itself put there:
/// `{tim}{ext}` / `{tim}s.jpg` under a board, `{hash}.snd` under [`SOUND_CACHE_DIR`].
fn is_cache_file(dir: &str, name: &str) -> bool {
    let Some((stem, ext)) = name.split_once('.') else {
        return false;
    };
    if dir == SOUND_CACHE_DIR {
        return ext == "snd" && stem.len() == 16 && stem.bytes().all(|b| b.is_ascii_hexdigit());
    }
    let tim = stem.strip_suffix('s').unwrap_or(stem);
    !tim.is_empty()
        && tim.bytes().all(|b| b.is_ascii_digit())
        && matches!(
            ext,
            "jpg" | "jpeg" | "png" | "gif" | "webp" | "bmp" | "webm" | "mp4" | "pdf"
        )
}

/// Deletes the oldest cached files until the cache holds at most `max_bytes`, and temp files
/// left by a crash. Anything that is not named like a cache entry is left alone, and links are
/// not followed.
pub fn prune_media_cache(cache_dir: &Path, max_bytes: u64) {
    let mut files: Vec<(SystemTime, u64, PathBuf)> = Vec::new();
    let Ok(dirs) = std::fs::read_dir(cache_dir) else {
        return;
    };
    for dir in dirs.flatten() {
        let dir_name = dir.file_name().to_string_lossy().into_owned();
        let ours = dir_name == SOUND_CACHE_DIR || chan_api::validate_board(&dir_name).is_ok();
        if !ours || !dir.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(dir.path()) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let Ok(modified) = meta.modified() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if is_cache_file(&dir_name, &name) {
                files.push((modified, meta.len(), entry.path()));
            } else if name.starts_with('.')
                && name.ends_with(".tmp")
                && modified
                    .elapsed()
                    .is_ok_and(|age| age > Duration::from_secs(3600))
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= max_bytes {
        return;
    }
    // Some headroom, so the next write doesn't have to prune again.
    let goal = max_bytes - max_bytes / 10;
    files.sort();
    for (_, len, path) in files {
        if total <= goal {
            break;
        }
        // A file that is open (being played) stays; try the next one.
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
        }
    }
}

/// A temp name next to `target` that no other writer, in this process or another, is using.
fn temp_path(target: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let file_name = target
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    target.with_file_name(format!(".{file_name}.{}.{n}.tmp", std::process::id()))
}

/// Writes `bytes` to `target` atomically via a sibling `.tmp` file.
pub fn write_atomic(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = target.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = temp_path(target);
    if let Err(err) = std::fs::write(&tmp, bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    match std::fs::rename(&tmp, target) {
        Ok(()) => Ok(()),
        Err(err) => {
            let _ = std::fs::remove_file(&tmp);
            // On Windows, rename fails if target already exists concurrently.
            if target.exists() { Ok(()) } else { Err(err) }
        }
    }
}

/// Guesses MIME type from a 4chan media filename extension.
pub fn guess_content_type(filename: &str) -> &'static str {
    let ext = filename
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "webm" => "video/webm",
        "mp4" => "video/mp4",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

impl AppCore {
    /// Fetches a 4chan media asset (`board`, `filename`), checking the local disk cache first
    /// and persisting downloaded bytes atomically on miss.
    pub async fn fetch_media_bytes(&self, board: &str, filename: &str) -> Result<Vec<u8>, String> {
        let cache_path = media_cache_path(&self.media_cache_dir, board, filename)?;
        let read_path = cache_path.clone();
        if let Ok(Ok(bytes)) = tokio::task::spawn_blocking(move || std::fs::read(&read_path)).await
            && !bytes.is_empty()
        {
            return Ok(bytes);
        }

        let url = format!("{}/{board}/{filename}", chan_api::MEDIA_BASE);
        let (raw_bytes, _content_type) = self
            .chan
            .fetch_media(&url)
            .await
            .map_err(|e: ChanError| e.to_string())?;
        let bytes = raw_bytes.to_vec();
        let to_write = bytes.clone();
        let cache_dir = self.media_cache_dir.clone();
        let _ =
            tokio::task::spawn_blocking(move || store_cached(&cache_dir, &cache_path, &to_write))
                .await;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chanmedia_resolves_valid_paths_and_rejects_traversal() {
        assert_eq!(
            resolve_chanmedia_url("/g/1700000000123s.jpg").unwrap(),
            "https://i.4cdn.org/g/1700000000123s.jpg"
        );
        assert_eq!(
            resolve_chanmedia_url("/g/1700000000123.webm").unwrap(),
            "https://i.4cdn.org/g/1700000000123.webm"
        );
        assert_eq!(
            resolve_chanmedia_url("/s/1700000000999s.jpg").unwrap(),
            "https://i.4cdn.org/s/1700000000999s.jpg"
        );
        assert_eq!(
            resolve_chanmedia_url("/s4s/file_name-01.png").unwrap(),
            "https://i.4cdn.org/s4s/file_name-01.png"
        );

        for invalid in [
            "",
            "/",
            "/g",
            "/g/",
            "g/123s.jpg",
            "/g/123s.jpg/extra",
            "/../etc/passwd",
            "/g/..",
            "/g/.",
            "/g/.hidden.jpg",
            "/g/123..jpg",
            "/g/%2e%2e/secret.jpg",
            "/g/..\\secret.jpg",
            "/G/123s.jpg",
            "/bad_board/123s.jpg",
            "/g/bad file.jpg",
            "/g/123s.jpg?evil=1",
            "/g/123s.jpg#frag",
        ] {
            assert!(
                resolve_chanmedia_url(invalid).is_err(),
                "expected {invalid:?} to be rejected"
            );
        }
    }

    #[test]
    fn chanmedia_byte_range_parsing() {
        assert_eq!(parse_byte_range("bytes=0-99", 1000), Some(Ok((0, 99))));
        assert_eq!(parse_byte_range("bytes=500-", 1000), Some(Ok((500, 999))));
        assert_eq!(parse_byte_range("bytes=0-5000", 1000), Some(Ok((0, 999))));
        assert_eq!(parse_byte_range("bytes=-200", 1000), Some(Ok((800, 999))));
        assert_eq!(parse_byte_range("bytes=1000-", 1000), Some(Err(())));
        assert_eq!(parse_byte_range("bytes=500-100", 1000), Some(Err(())));
        assert_eq!(parse_byte_range("bytes=0-10,20-30", 1000), None);
        assert_eq!(parse_byte_range("items=0-10", 1000), None);
    }

    #[test]
    fn temp_names_are_unique_within_a_process() {
        let target = Path::new("cache").join("g").join("1.jpg");
        assert_ne!(temp_path(&target), temp_path(&target));
    }

    #[test]
    fn pruning_removes_the_oldest_cache_files_and_nothing_else() {
        let dir =
            std::env::temp_dir().join(format!("phoenix-app-core-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let put = |rel: &str, age: u64| {
            let path = dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, [0u8; 100]).unwrap();
            let file = std::fs::File::options().write(true).open(&path).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(age))
                .unwrap();
            path
        };
        // Oldest of all, but not cache entries: a user's own files are never removed.
        let kept = [
            put("g/my holiday.jpg", 90_000),
            put("g/notes.txt", 90_000),
            put("1700.jpg", 90_000),
            put("My Saves/1700000000001.jpg", 90_000),
        ];
        let stale_tmp = put("g/.1.jpg.9.0.tmp", 90_000);
        let old = put("g/1700000000001.jpg", 300);
        let sound = put("sound/0123456789abcdef.snd", 200);
        let new = put("wsg/1700000000002s.jpg", 100);

        prune_media_cache(&dir, 1000);
        assert!(old.exists() && sound.exists() && new.exists());
        assert!(!stale_tmp.exists());

        prune_media_cache(&dir, 250);
        assert!(!old.exists() && sound.exists() && new.exists());
        prune_media_cache(&dir, 150);
        assert!(!sound.exists() && new.exists());
        assert!(kept.iter().all(|p| p.exists()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_cache_path_and_atomic_write_round_trip() {
        let dir =
            std::env::temp_dir().join(format!("phoenix-app-core-media-{}", std::process::id()));
        let path = media_cache_path(&dir, "g", "1700000000123s.jpg").unwrap();
        assert!(path.ends_with(Path::new("g").join("1700000000123s.jpg")));
        assert!(media_cache_path(&dir, "../g", "a.jpg").is_err());
        assert!(media_cache_path(&dir, "g", "../a.jpg").is_err());

        write_atomic(&path, b"hello media").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"hello media");
        assert_eq!(guess_content_type("123.webm"), "video/webm");
        assert_eq!(guess_content_type("123s.jpg"), "image/jpeg");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
