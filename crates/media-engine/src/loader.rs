//! Deduplicated asynchronous media fetcher, atomic disk cache reader/writer,
//! and bounded Rayon decode worker pool with cancellation support.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_core::media_cache::{SOUND_CACHE_DIR, media_cache_path, store_cached, touch_cached};
use chan_api::ChanClient;
use linkinfo::public_net::{AllowIp, client_builder, is_public_ip};
use tokio::sync::{broadcast, oneshot};
use tokio_util::sync::CancellationToken;

use crate::MediaError;
use crate::decoder::{DecodedMedia, decode_image_bytes};
use crate::sound::{MAX_SOUND_BYTES, fetch_sound};

/// Cache & deduplication key for a 4chan image/thumbnail asset.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MediaKey {
    pub board: String,
    pub filename: String,
    /// Optional `(max_width, max_height)` downscale target (`None` = full native resolution).
    pub max_bounds: Option<(u32, u32)>,
}

impl MediaKey {
    /// Key for a 4chan thumbnail (`{tim}s.jpg`).
    pub fn thumb(board: impl Into<String>, tim: u64, max_bounds: Option<(u32, u32)>) -> Self {
        Self {
            board: board.into(),
            filename: format!("{tim}s.jpg"),
            max_bounds,
        }
    }

    /// Key for a full-resolution 4chan file (`{tim}{ext}`).
    pub fn full(
        board: impl Into<String>,
        tim: u64,
        ext: &str,
        max_bounds: Option<(u32, u32)>,
    ) -> Self {
        Self {
            board: board.into(),
            filename: format!("{tim}{ext}"),
            max_bounds,
        }
    }
}

type InFlightSender = broadcast::Sender<Result<Arc<DecodedMedia>, String>>;

/// Deduplicated async fetcher + disk cache + bounded Rayon image decoder pool.
#[derive(Clone)]
pub struct MediaLoader {
    chan: ChanClient,
    media_base: String,
    cache_dir: PathBuf,
    decode_pool: Arc<rayon::ThreadPool>,
    in_flight: Arc<Mutex<HashMap<MediaKey, InFlightSender>>>,
    /// For sound links: public addresses only.
    sound_client: reqwest::Client,
    sound_allow: AllowIp,
}

fn sound_client(allow: AllowIp) -> Result<reqwest::Client, MediaError> {
    client_builder(allow)
        .user_agent(concat!("phoenix/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| MediaError::Fetch(e.to_string()))
}

impl MediaLoader {
    /// Creates a new [`MediaLoader`] using `https://i.4cdn.org` and a bounded decode worker pool.
    pub fn new(chan: ChanClient, cache_dir: PathBuf) -> Result<Self, MediaError> {
        Self::with_media_base(chan, chan_api::MEDIA_BASE, cache_dir)
    }

    /// Creates a [`MediaLoader`] with a custom `media_base` URL (useful for loopback tests).
    pub fn with_media_base(
        chan: ChanClient,
        media_base: impl Into<String>,
        cache_dir: PathBuf,
    ) -> Result<Self, MediaError> {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        let workers = (cores / 2).clamp(2, 6);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(workers)
            .thread_name(|i| format!("phoenix-media-dec-{i}"))
            .build()
            .map_err(|e| MediaError::Pool(e.to_string()))?;

        Ok(Self {
            chan,
            media_base: media_base.into().trim_end_matches('/').to_owned(),
            cache_dir,
            decode_pool: Arc::new(pool),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            sound_client: sound_client(is_public_ip)?,
            sound_allow: is_public_ip,
        })
    }

    /// The local copy of a sound post's audio, downloading it first if needed. Only public
    /// addresses are contacted.
    pub async fn ensure_sound_file(
        &self,
        url: &str,
        cancel: &CancellationToken,
    ) -> Result<PathBuf, MediaError> {
        if cancel.is_cancelled() {
            return Err(MediaError::Cancelled);
        }
        let mut hasher = DefaultHasher::new();
        url.hash(&mut hasher);
        let path = self
            .cache_dir
            .join(SOUND_CACHE_DIR)
            .join(format!("{:016x}.snd", hasher.finish()));
        if path.is_file() {
            touch_cached(&path);
            return Ok(path);
        }
        let bytes = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(MediaError::Cancelled),
            fetched = fetch_sound(&self.sound_client, url, self.sound_allow, MAX_SOUND_BYTES) => fetched?,
        };
        let (cache_dir, target) = (self.cache_dir.clone(), path.clone());
        tokio::task::spawn_blocking(move || store_cached(&cache_dir, &target, &bytes))
            .await
            .map_err(|e| MediaError::Io(e.to_string()))?
            .map_err(|e| MediaError::Io(e.to_string()))?;
        Ok(path)
    }

    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// Fetches (from disk cache or network) and decodes `key`, deduplicating concurrent callers
    /// and aborting promptly if `cancel` is triggered.
    pub async fn load(
        &self,
        key: MediaKey,
        cancel: CancellationToken,
    ) -> Result<Arc<DecodedMedia>, MediaError> {
        if cancel.is_cancelled() {
            return Err(MediaError::Cancelled);
        }

        // Validate path before entering the in-flight map.
        let cache_path = media_cache_path(&self.cache_dir, &key.board, &key.filename)
            .map_err(MediaError::InvalidPath)?;

        enum Role {
            Leader(InFlightSender),
            Follower(broadcast::Receiver<Result<Arc<DecodedMedia>, String>>),
        }

        let role = {
            let mut guard = self.in_flight.lock().unwrap();
            if let Some(existing) = guard.get(&key) {
                Role::Follower(existing.subscribe())
            } else {
                let (tx, _rx) = broadcast::channel(1);
                guard.insert(key.clone(), tx.clone());
                Role::Leader(tx)
            }
        };

        match role {
            Role::Follower(mut rx) => {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Err(MediaError::Cancelled),
                    res = rx.recv() => match res {
                        Ok(Ok(media)) => Ok(media),
                        Ok(Err(msg)) => Err(MediaError::Decode(msg)),
                        Err(_) => Err(MediaError::Cancelled),
                    }
                }
            }
            Role::Leader(tx) => {
                let result = self.fetch_and_decode(&key, &cache_path, &cancel).await;
                {
                    let mut guard = self.in_flight.lock().unwrap();
                    guard.remove(&key);
                }
                match &result {
                    Ok(media) => {
                        let _ = tx.send(Ok(Arc::clone(media)));
                    }
                    Err(err) => {
                        let _ = tx.send(Err(err.to_string()));
                    }
                }
                result
            }
        }
    }

    /// Ensures raw bytes for `(board, filename)` are present in the disk cache and returns the path.
    /// Used by the hardware video backend (`libmpv`) and image prefetcher.
    pub async fn ensure_cached_file(
        &self,
        board: &str,
        filename: &str,
        cancel: &CancellationToken,
    ) -> Result<PathBuf, MediaError> {
        if cancel.is_cancelled() {
            return Err(MediaError::Cancelled);
        }
        let cache_path =
            media_cache_path(&self.cache_dir, board, filename).map_err(MediaError::InvalidPath)?;
        let check_path = cache_path.clone();
        let exists = tokio::task::spawn_blocking(move || {
            let cached = std::fs::metadata(&check_path).is_ok_and(|m| m.len() > 0);
            if cached {
                touch_cached(&check_path);
            }
            cached
        })
        .await
        .unwrap_or(false);
        if exists {
            return Ok(cache_path);
        }

        let bytes = self.fetch_remote_bytes(board, filename, cancel).await?;
        let write_path = cache_path.clone();
        let cache_dir = self.cache_dir.clone();
        tokio::task::spawn_blocking(move || store_cached(&cache_dir, &write_path, &bytes))
            .await
            .map_err(|e| MediaError::Io(e.to_string()))?
            .map_err(|e| MediaError::Io(e.to_string()))?;
        Ok(cache_path)
    }

    async fn fetch_remote_bytes(
        &self,
        board: &str,
        filename: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>, MediaError> {
        let url = format!("{}/{board}/{filename}", self.media_base);
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(MediaError::Cancelled),
            fetched = self.chan.fetch_media(&url) => {
                let (bytes, _ct) = fetched.map_err(|e| MediaError::Fetch(e.to_string()))?;
                Ok(bytes.to_vec())
            }
        }
    }

    async fn fetch_and_decode(
        &self,
        key: &MediaKey,
        cache_path: &Path,
        cancel: &CancellationToken,
    ) -> Result<Arc<DecodedMedia>, MediaError> {
        if cancel.is_cancelled() {
            return Err(MediaError::Cancelled);
        }

        // 1. Disk cache lookup
        let read_path = cache_path.to_path_buf();
        let cached_bytes = tokio::task::spawn_blocking(move || std::fs::read(&read_path))
            .await
            .ok()
            .and_then(Result::ok)
            .filter(|b| !b.is_empty());

        let raw_bytes = match cached_bytes {
            Some(bytes) => bytes,
            None => {
                let bytes = self
                    .fetch_remote_bytes(&key.board, &key.filename, cancel)
                    .await?;
                let write_path = cache_path.to_path_buf();
                let to_write = bytes.clone();
                let cache_dir = self.cache_dir.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    store_cached(&cache_dir, &write_path, &to_write)
                })
                .await;
                bytes
            }
        };

        if cancel.is_cancelled() {
            return Err(MediaError::Cancelled);
        }

        // 2. Bounded Rayon decode pool with cancellation check before starting decode
        let (tx, rx) = oneshot::channel();
        let max_bounds = key.max_bounds;
        let cancel_worker = cancel.clone();
        self.decode_pool.spawn(move || {
            if cancel_worker.is_cancelled() {
                let _ = tx.send(Err(MediaError::Cancelled));
                return;
            }
            let decoded = decode_image_bytes(&raw_bytes, max_bounds).map(Arc::new);
            let _ = tx.send(decoded);
        });

        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(MediaError::Cancelled),
            res = rx => res.map_err(|_| MediaError::Cancelled)?,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use image::{DynamicImage, ImageBuffer, ImageFormat, Rgba, RgbaImage};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    fn sample_png_bytes(w: u32, h: u32) -> Vec<u8> {
        let img: RgbaImage = ImageBuffer::from_pixel(w, h, Rgba([200, 100, 50, 255]));
        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    async fn spawn_media_server(body: Vec<u8>) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        let body = Arc::new(body);

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let hits = Arc::clone(&hits_bg);
                let body = Arc::clone(&body);
                tokio::spawn(async move {
                    let mut buf = [0u8; 2048];
                    let _ = stream.read(&mut buf).await;
                    hits.fetch_add(1, Ordering::SeqCst);
                    // Small delay so concurrent callers hit the in-flight deduplication table.
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        (format!("http://{addr}"), hits)
    }

    #[tokio::test]
    async fn deduplicates_concurrent_fetches_hits_disk_cache_and_cancels() {
        let png = sample_png_bytes(160, 80);
        let (base, hits) = spawn_media_server(png).await;

        let cache_dir =
            std::env::temp_dir().join(format!("phoenix-media-engine-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&cache_dir);

        let chan = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::ZERO);
        let loader = MediaLoader::with_media_base(chan, &base, cache_dir.clone()).unwrap();

        let key = MediaKey::full("g", 1_700_000_000_123, ".png", Some((80, 80)));

        // Pre-cancelled token aborts before touching network or disk.
        let pre_cancel = CancellationToken::new();
        pre_cancel.cancel();
        assert!(matches!(
            loader.load(key.clone(), pre_cancel).await,
            Err(MediaError::Cancelled)
        ));
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        // Two concurrent callers for the exact same key share ONE HTTP fetch.
        let (r1, r2) = tokio::join!(
            loader.load(key.clone(), CancellationToken::new()),
            loader.load(key.clone(), CancellationToken::new()),
        );
        let m1 = r1.unwrap();
        let m2 = r2.unwrap();
        assert_eq!(m1.dimensions(), (80, 40));
        assert_eq!(m2.dimensions(), (80, 40));
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        // Subsequent request hits disk cache with ZERO additional HTTP requests.
        let m3 = loader
            .load(key.clone(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(m3.dimensions(), (80, 40));
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        let _ = std::fs::remove_dir_all(&cache_dir);
    }
}
