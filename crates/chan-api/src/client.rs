//! Async read-only 4chan HTTP client with priority rate limiting, in-flight
//! request deduplication (singleflight), conditional GET caching, and pooled
//! media fetching.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use reqwest::StatusCode;
use reqwest::header::{
    CONTENT_RANGE, CONTENT_TYPE, HeaderMap, IF_MODIFIED_SINCE, LAST_MODIFIED, RANGE, SET_COOKIE,
};
use tokio::sync::{Notify, watch};
use tokio::time::Instant;
use url::Url;

use crate::cache::{ByteLruCache, LruCache};
use crate::error::ChanError;
use crate::models::{BoardInfo, BoardsResponse, CatalogPage, FetchResult, Post, ThreadResponse};
use crate::{API_BASE, MEDIA_BASE, STATIC_BASE, SYS_BASE, validate_board};

/// Default minimum interval between outbound JSON API requests (4chan rule: 1 req/s).
pub const DEFAULT_RATE_LIMIT: Duration = Duration::from_secs(1);

/// Default TTL for cached `/boards.json` responses (15 minutes).
pub const DEFAULT_BOARDS_TTL: Duration = Duration::from_secs(15 * 60);

/// Default freshness TTL for cached `/{board}/catalog.json` responses (15 seconds;
/// still revalidates immediately on `force = true` manual refresh).
pub const DEFAULT_CATALOG_TTL: Duration = Duration::from_secs(15);

/// Default freshness TTL for cached `/{board}/thread/{no}.json` responses
/// (5 seconds; makes hover-prefetch followed by click instantaneous while still
/// revalidating immediately on `force = true` manual refresh or auto-update).
pub const DEFAULT_THREAD_TTL: Duration = Duration::from_secs(5);

/// Default maximum number of threads retained in the in-memory thread LRU cache.
pub const DEFAULT_THREAD_CACHE_CAPACITY: usize = 64;

/// Default maximum number of boards retained in the in-memory catalog LRU cache.
pub const DEFAULT_CATALOG_CACHE_CAPACITY: usize = 16;

/// Default total byte budget for the in-memory media LRU cache (32 MiB).
pub const DEFAULT_MEDIA_CACHE_BYTES: usize = 32 * 1024 * 1024;

/// Default per-entry size cap for the media cache (4 MiB) so large videos do not
/// evict hundreds of cached thumbnails.
pub const DEFAULT_MEDIA_MAX_ENTRY_BYTES: usize = 4 * 1024 * 1024;

/// Largest slice requested upstream for an open-ended media `Range` (`bytes=N-`) on a
/// cache miss (2 MiB): enough for a video to start, small enough to arrive quickly.
pub const MEDIA_RANGE_CHUNK_BYTES: u64 = 2 * 1024 * 1024;

/// Media body returned by [`ChanClient::fetch_media_range`].
#[derive(Debug, Clone)]
pub struct MediaResponse {
    pub bytes: Bytes,
    pub content_type: String,
    /// `Some` when `bytes` is only a slice of the file (relay as `206 Partial Content`);
    /// `None` when `bytes` is the whole file.
    pub partial: Option<MediaSlice>,
}

/// Position of a partial media body inside the whole file (inclusive byte indices).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaSlice {
    pub start: u64,
    pub end: u64,
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AllowedOrigin {
    scheme: String,
    host: String,
    port: u16,
}

impl AllowedOrigin {
    fn from_url(url: &Url) -> Result<Self, ChanError> {
        let scheme = url.scheme().to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return Err(ChanError::InvalidUrl(format!(
                "unsupported scheme in {url}"
            )));
        }
        let host = url
            .host_str()
            .ok_or_else(|| ChanError::InvalidUrl(format!("missing host in {url}")))?
            .to_ascii_lowercase();
        let port = url
            .port_or_known_default()
            .ok_or_else(|| ChanError::InvalidUrl(format!("missing port in {url}")))?;
        Ok(Self { scheme, host, port })
    }

    fn matches(&self, url: &Url) -> bool {
        let Some(host) = url.host_str() else {
            return false;
        };
        let Some(port) = url.port_or_known_default() else {
            return false;
        };
        self.scheme.eq_ignore_ascii_case(url.scheme())
            && self.host.eq_ignore_ascii_case(host)
            && self.port == port
    }
}

#[derive(Debug, Clone)]
struct CachedEntry<T> {
    data: Arc<T>,
    last_modified: Option<String>,
    cached_at: Instant,
    fetched_at: u64,
}

#[derive(Debug)]
enum BackgroundSlotError {
    InteractivePending,
    RateLimited(Instant),
}

#[derive(Debug)]
struct RateLimiter {
    min_interval: Duration,
    next_allowed: StdMutex<Option<Instant>>,
    pending_interactive: AtomicUsize,
    interactive_idle: Notify,
}

struct InteractiveGuard<'a> {
    limiter: &'a RateLimiter,
}

impl Drop for InteractiveGuard<'_> {
    fn drop(&mut self) {
        if self
            .limiter
            .pending_interactive
            .fetch_sub(1, Ordering::SeqCst)
            == 1
        {
            self.limiter.interactive_idle.notify_waiters();
        }
    }
}

impl RateLimiter {
    fn new(min_interval: Duration) -> Self {
        Self {
            min_interval,
            next_allowed: StdMutex::new(None),
            pending_interactive: AtomicUsize::new(0),
            interactive_idle: Notify::new(),
        }
    }

    fn enter_interactive(&self) -> InteractiveGuard<'_> {
        self.pending_interactive.fetch_add(1, Ordering::SeqCst);
        InteractiveGuard { limiter: self }
    }

    async fn acquire_interactive(&self) {
        if self.min_interval.is_zero() {
            return;
        }
        let _guard = self.enter_interactive();
        let wait_until = {
            let mut guard = self.next_allowed.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            let scheduled = match *guard {
                Some(next) if next > now => next,
                _ => now,
            };
            *guard = Some(scheduled + self.min_interval);
            scheduled
        };
        let now = Instant::now();
        if wait_until > now {
            tokio::time::sleep_until(wait_until).await;
        }
    }

    /// Non-blocking immediate slot acquisition for background/prefetch work.
    ///
    /// Succeeds (and advances `next_allowed = now + min_interval`) ONLY when
    /// no interactive request is pending AND the limiter has no active
    /// cooldown/backlog (`next_allowed <= now`). Never reserves a future slot.
    fn try_acquire_background_slot(&self) -> Result<(), BackgroundSlotError> {
        if self.pending_interactive.load(Ordering::SeqCst) > 0 {
            return Err(BackgroundSlotError::InteractivePending);
        }
        if self.min_interval.is_zero() {
            return Ok(());
        }
        let mut guard = self.next_allowed.lock().unwrap_or_else(|e| e.into_inner());
        if self.pending_interactive.load(Ordering::SeqCst) > 0 {
            return Err(BackgroundSlotError::InteractivePending);
        }
        let now = Instant::now();
        if let Some(next) = *guard
            && next > now
        {
            return Err(BackgroundSlotError::RateLimited(next));
        }
        *guard = Some(now + self.min_interval);
        Ok(())
    }

    async fn wait_interactive_idle(&self) {
        let mut notified = std::pin::pin!(self.interactive_idle.notified());
        notified.as_mut().enable();
        if self.pending_interactive.load(Ordering::SeqCst) > 0 {
            notified.await;
        }
    }
}

type FlightResult<T> = Result<FetchResult<Arc<T>>, ChanError>;
type FlightSender<T> = watch::Sender<Option<FlightResult<T>>>;
type FlightReceiver<T> = watch::Receiver<Option<FlightResult<T>>>;

#[derive(Debug)]
struct InFlightMap<K, T> {
    map: StdMutex<HashMap<K, FlightSender<T>>>,
}

enum FlightRole<'a, K, T>
where
    K: Eq + Hash + Clone,
{
    Leader(FlightGuard<'a, K, T>),
    Follower(FlightReceiver<T>),
}

enum BackgroundFlight<'a, K, T>
where
    K: Eq + Hash + Clone,
{
    Leader(FlightGuard<'a, K, T>),
    Follower(FlightReceiver<T>),
    Wait(BackgroundSlotError),
}

struct FlightGuard<'a, K, T>
where
    K: Eq + Hash + Clone,
{
    map: &'a StdMutex<HashMap<K, FlightSender<T>>>,
    key: K,
    tx: FlightSender<T>,
    active: bool,
}

impl<K, T> FlightGuard<'_, K, T>
where
    K: Eq + Hash + Clone,
{
    fn complete(mut self, result: FlightResult<T>) -> FlightResult<T> {
        {
            let mut guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&self.key);
            self.active = false;
        }
        let _ = self.tx.send(Some(result.clone()));
        result
    }
}

impl<K, T> Drop for FlightGuard<'_, K, T>
where
    K: Eq + Hash + Clone,
{
    fn drop(&mut self) {
        if self.active {
            let mut guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
            guard.remove(&self.key);
            self.active = false;
        }
    }
}

impl<K, T> InFlightMap<K, T>
where
    K: Eq + Hash + Clone,
{
    fn new() -> Self {
        Self {
            map: StdMutex::new(HashMap::new()),
        }
    }

    fn acquire_or_join(&self, key: K) -> FlightRole<'_, K, T> {
        let mut guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = guard.get(&key) {
            return FlightRole::Follower(tx.subscribe());
        }
        let (tx, _rx) = watch::channel(None);
        guard.insert(key.clone(), tx.clone());
        FlightRole::Leader(FlightGuard {
            map: &self.map,
            key,
            tx,
            active: true,
        })
    }

    /// Atomically checks for an existing in-flight request or attempts to claim
    /// an immediate background rate-limit slot and register as leader.
    fn try_start_background(&self, key: K, limiter: &RateLimiter) -> BackgroundFlight<'_, K, T> {
        let mut guard = self.map.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = guard.get(&key) {
            return BackgroundFlight::Follower(tx.subscribe());
        }
        match limiter.try_acquire_background_slot() {
            Ok(()) => {
                let (tx, _rx) = watch::channel(None);
                guard.insert(key.clone(), tx.clone());
                BackgroundFlight::Leader(FlightGuard {
                    map: &self.map,
                    key,
                    tx,
                    active: true,
                })
            }
            Err(wait) => BackgroundFlight::Wait(wait),
        }
    }
}

async fn await_flight<T>(mut rx: FlightReceiver<T>) -> Option<FlightResult<T>> {
    loop {
        if let Some(res) = rx.borrow_and_update().clone() {
            return Some(res);
        }
        if rx.changed().await.is_err() {
            return rx.borrow().clone();
        }
    }
}

type ThreadKey = (String, u64);
type ThreadCache = LruCache<ThreadKey, CachedEntry<Vec<Post>>>;
type CatalogCache = LruCache<String, CachedEntry<Vec<CatalogPage>>>;

#[derive(Debug)]
struct ChanClientInner {
    http: reqwest::Client,
    api_base: String,
    media_base: String,
    sys_base: String,
    allowed_media_origins: Vec<AllowedOrigin>,
    rate_limiter: RateLimiter,
    boards_ttl: Duration,
    catalog_ttl: Duration,
    thread_ttl: Duration,
    thread_cache_capacity: usize,
    media_cache_bytes: usize,
    media_max_entry_bytes: usize,
    boards_cache: StdMutex<Option<CachedEntry<Vec<BoardInfo>>>>,
    catalog_cache: StdMutex<CatalogCache>,
    thread_cache: StdMutex<ThreadCache>,
    media_cache: StdMutex<ByteLruCache>,
    cookies: StdMutex<HashMap<String, String>>,
    in_flight_boards: InFlightMap<(), Vec<BoardInfo>>,
    in_flight_catalogs: InFlightMap<String, Vec<CatalogPage>>,
    in_flight_threads: InFlightMap<ThreadKey, Vec<Post>>,
}

/// Fast, polite, cheaply cloneable async client for the read-only 4chan JSON API
/// and media CDN.
#[derive(Debug, Clone)]
pub struct ChanClient {
    inner: Arc<ChanClientInner>,
}

impl ChanClient {
    /// Creates a client configured for the official 4chan endpoints
    /// ([`API_BASE`] and [`MEDIA_BASE`]).
    pub fn new() -> Result<Self, ChanError> {
        Self::with_bases(API_BASE, MEDIA_BASE)
    }

    /// Creates a client pointing at custom API and media base URLs (useful for
    /// offline tests against a local mock server).
    pub fn with_bases(
        api_base: impl Into<String>,
        media_base: impl Into<String>,
    ) -> Result<Self, ChanError> {
        let api_base_raw = api_base.into();
        let media_base_raw = media_base.into();

        let api_url = Url::parse(&api_base_raw)
            .map_err(|e| ChanError::InvalidUrl(format!("{api_base_raw}: {e}")))?;
        let _ = AllowedOrigin::from_url(&api_url)?;

        let media_url = Url::parse(&media_base_raw)
            .map_err(|e| ChanError::InvalidUrl(format!("{media_base_raw}: {e}")))?;
        let configured_media_origin = AllowedOrigin::from_url(&media_url)?;

        let mut allowed_media_origins = Vec::with_capacity(3);
        for default_origin in [MEDIA_BASE, STATIC_BASE] {
            let parsed = Url::parse(default_origin)
                .map_err(|e| ChanError::InvalidUrl(format!("{default_origin}: {e}")))?;
            let origin = AllowedOrigin::from_url(&parsed)?;
            if !allowed_media_origins.contains(&origin) {
                allowed_media_origins.push(origin);
            }
        }
        if !allowed_media_origins.contains(&configured_media_origin) {
            allowed_media_origins.push(configured_media_origin);
        }

        let api_base = api_base_raw.trim_end_matches('/').to_owned();
        let media_base = media_base_raw.trim_end_matches('/').to_owned();
        let sys_base = SYS_BASE.trim_end_matches('/').to_owned();

        let http = build_http_client(&api_url, &media_url, &sys_base, &allowed_media_origins)?;

        Ok(Self {
            inner: Arc::new(ChanClientInner {
                http,
                api_base,
                media_base,
                sys_base,
                allowed_media_origins,
                rate_limiter: RateLimiter::new(DEFAULT_RATE_LIMIT),
                boards_ttl: DEFAULT_BOARDS_TTL,
                catalog_ttl: DEFAULT_CATALOG_TTL,
                thread_ttl: DEFAULT_THREAD_TTL,
                thread_cache_capacity: DEFAULT_THREAD_CACHE_CAPACITY,
                media_cache_bytes: DEFAULT_MEDIA_CACHE_BYTES,
                media_max_entry_bytes: DEFAULT_MEDIA_MAX_ENTRY_BYTES,
                boards_cache: StdMutex::new(None),
                catalog_cache: StdMutex::new(LruCache::new(DEFAULT_CATALOG_CACHE_CAPACITY)),
                thread_cache: StdMutex::new(LruCache::new(DEFAULT_THREAD_CACHE_CAPACITY)),
                media_cache: StdMutex::new(ByteLruCache::new(
                    DEFAULT_MEDIA_CACHE_BYTES,
                    DEFAULT_MEDIA_MAX_ENTRY_BYTES,
                )),
                cookies: StdMutex::new(HashMap::new()),
                in_flight_boards: InFlightMap::new(),
                in_flight_catalogs: InFlightMap::new(),
                in_flight_threads: InFlightMap::new(),
            }),
        })
    }

    /// Overrides the `sys.4chan.org` base URL used for TCaptcha and post submission
    /// (useful for offline tests against a local mock TCP server).
    pub fn with_sys_base(self, sys_base: impl Into<String>) -> Self {
        let sys_base = sys_base.into().trim_end_matches('/').to_owned();
        self.rebuild_with(|inner| {
            inner.sys_base = sys_base;
            if let (Ok(api_url), Ok(media_url)) =
                (Url::parse(&inner.api_base), Url::parse(&inner.media_base))
                && let Ok(http) = build_http_client(
                    &api_url,
                    &media_url,
                    &inner.sys_base,
                    &inner.allowed_media_origins,
                )
            {
                inner.http = http;
            }
        })
    }

    /// Overrides the minimum interval between outbound JSON API requests.
    /// Set to [`Duration::ZERO`] in unit tests to run without sleep delays.
    pub fn with_rate_limit(self, min_interval: Duration) -> Self {
        self.rebuild_with(|inner| {
            inner.rate_limiter = RateLimiter::new(min_interval);
        })
    }

    /// Overrides the freshness TTL for cached `/boards.json` responses.
    pub fn with_boards_ttl(self, ttl: Duration) -> Self {
        self.rebuild_with(|inner| {
            inner.boards_ttl = ttl;
        })
    }

    /// Overrides the freshness TTL for cached `/{board}/catalog.json` responses.
    pub fn with_catalog_ttl(self, ttl: Duration) -> Self {
        self.rebuild_with(|inner| {
            inner.catalog_ttl = ttl;
        })
    }

    /// Overrides the freshness TTL for cached `/{board}/thread/{no}.json` responses.
    pub fn with_thread_ttl(self, ttl: Duration) -> Self {
        self.rebuild_with(|inner| {
            inner.thread_ttl = ttl;
        })
    }

    /// Overrides the maximum number of threads held in the thread LRU cache.
    pub fn with_thread_cache_capacity(self, capacity: usize) -> Self {
        self.rebuild_with(|inner| {
            inner.thread_cache_capacity = capacity;
            inner.thread_cache = StdMutex::new(LruCache::new(capacity));
        })
    }

    /// Overrides the total byte budget for the in-memory media LRU cache.
    pub fn with_media_cache_bytes(self, max_bytes: usize) -> Self {
        self.rebuild_with(|inner| {
            inner.media_cache_bytes = max_bytes;
            inner.media_cache =
                StdMutex::new(ByteLruCache::new(max_bytes, inner.media_max_entry_bytes));
        })
    }

    fn rebuild_with(self, mutate: impl FnOnce(&mut ChanClientInner)) -> Self {
        let mut inner = match Arc::try_unwrap(self.inner) {
            Ok(inner) => inner,
            Err(shared) => {
                let cookies = shared
                    .cookies
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                ChanClientInner {
                    http: shared.http.clone(),
                    api_base: shared.api_base.clone(),
                    media_base: shared.media_base.clone(),
                    sys_base: shared.sys_base.clone(),
                    allowed_media_origins: shared.allowed_media_origins.clone(),
                    rate_limiter: RateLimiter::new(shared.rate_limiter.min_interval),
                    boards_ttl: shared.boards_ttl,
                    catalog_ttl: shared.catalog_ttl,
                    thread_ttl: shared.thread_ttl,
                    thread_cache_capacity: shared.thread_cache_capacity,
                    media_cache_bytes: shared.media_cache_bytes,
                    media_max_entry_bytes: shared.media_max_entry_bytes,
                    boards_cache: StdMutex::new(None),
                    catalog_cache: StdMutex::new(LruCache::new(DEFAULT_CATALOG_CACHE_CAPACITY)),
                    thread_cache: StdMutex::new(LruCache::new(shared.thread_cache_capacity)),
                    media_cache: StdMutex::new(ByteLruCache::new(
                        shared.media_cache_bytes,
                        shared.media_max_entry_bytes,
                    )),
                    cookies: StdMutex::new(cookies),
                    in_flight_boards: InFlightMap::new(),
                    in_flight_catalogs: InFlightMap::new(),
                    in_flight_threads: InFlightMap::new(),
                }
            }
        };
        mutate(&mut inner);
        Self {
            inner: Arc::new(inner),
        }
    }

    /// Configured JSON API base URL (no trailing slash).
    pub fn api_base(&self) -> &str {
        &self.inner.api_base
    }

    /// Configured media CDN base URL (no trailing slash).
    pub fn media_base(&self) -> &str {
        &self.inner.media_base
    }

    /// Configured `sys.4chan.org` base URL (no trailing slash).
    pub fn sys_base(&self) -> &str {
        &self.inner.sys_base
    }

    /// Stores or clears a cookie in the client's in-memory `sys.4chan.org` cookie jar.
    ///
    /// Passing an empty value removes the cookie.
    pub fn set_cookie(&self, name: impl Into<String>, value: impl Into<String>) {
        let name = name.into();
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        let value = value.into();
        let mut guard = self.inner.cookies.lock().unwrap_or_else(|e| e.into_inner());
        if value.is_empty() {
            guard.remove(name);
        } else {
            guard.insert(name.to_owned(), value);
        }
    }

    /// Returns a stored cookie value from the `sys.4chan.org` cookie jar, if present.
    pub fn get_cookie(&self, name: &str) -> Option<String> {
        let guard = self.inner.cookies.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(name).cloned()
    }

    /// Returns `true` when the cookie jar indicates an active 4chan Pass (`pass_enabled=1`).
    pub fn has_pass(&self) -> bool {
        let guard = self.inner.cookies.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get("pass_enabled")
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    }

    pub(crate) fn http_client(&self) -> &reqwest::Client {
        &self.inner.http
    }

    /// Waits for an interactive slot on the shared 1 request/second JSON API limiter.
    pub(crate) async fn acquire_interactive_slot(&self) {
        self.inner.rate_limiter.acquire_interactive().await;
    }

    pub(crate) fn cookie_header(&self) -> Option<String> {
        let guard = self.inner.cookies.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_empty() {
            return None;
        }
        let mut pairs: Vec<(&str, &str)> = guard
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        pairs.sort_unstable_by_key(|(k, _)| *k);
        let mut out = String::new();
        for (i, (k, v)) in pairs.into_iter().enumerate() {
            if i > 0 {
                out.push_str("; ");
            }
            out.push_str(k);
            out.push('=');
            out.push_str(v);
        }
        Some(out)
    }

    pub(crate) fn capture_set_cookies(&self, headers: &HeaderMap) {
        let mut updates: Vec<(String, Option<String>)> = Vec::new();
        for val in headers.get_all(SET_COOKIE) {
            let Ok(raw) = val.to_str() else {
                continue;
            };
            let mut parts = raw.split(';');
            let Some(pair) = parts.next() else {
                continue;
            };
            let Some((name, value)) = pair.split_once('=') else {
                continue;
            };
            let name = name.trim();
            let value = value.trim();
            if name.is_empty() {
                continue;
            }
            let mut expired = value.is_empty() || value.eq_ignore_ascii_case("deleted");
            for attr in parts {
                if let Some((k, v)) = attr.split_once('=')
                    && k.trim().eq_ignore_ascii_case("max-age")
                    && let Ok(secs) = v.trim().parse::<i64>()
                    && secs <= 0
                {
                    expired = true;
                }
            }
            if expired {
                updates.push((name.to_owned(), None));
            } else {
                updates.push((name.to_owned(), Some(value.to_owned())));
            }
        }
        if updates.is_empty() {
            return;
        }
        let mut guard = self.inner.cookies.lock().unwrap_or_else(|e| e.into_inner());
        for (name, val) in updates {
            match val {
                Some(v) => {
                    guard.insert(name, v);
                }
                None => {
                    guard.remove(&name);
                }
            }
        }
    }

    /// Fetches the board list from `/boards.json`.
    ///
    /// Returns the in-memory cached list immediately (without hitting the rate
    /// limiter) when `!force` and the entry is within `boards_ttl`. Concurrent
    /// callers coalesce onto a single in-flight request. Otherwise sends a
    /// conditional `If-Modified-Since` request and handles HTTP 304.
    pub async fn boards(&self, force: bool) -> Result<FetchResult<Arc<Vec<BoardInfo>>>, ChanError> {
        loop {
            if !force && let Some(hit) = self.fresh_boards_hit() {
                return Ok(hit);
            }

            match self.inner.in_flight_boards.acquire_or_join(()) {
                FlightRole::Follower(rx) => {
                    if let Some(res) = await_flight(rx).await {
                        return res;
                    }
                }
                FlightRole::Leader(flight) => {
                    if !force && let Some(hit) = self.fresh_boards_hit() {
                        return flight.complete(Ok(hit));
                    }
                    self.inner.rate_limiter.acquire_interactive().await;
                    let res = self.fetch_boards_network().await;
                    return flight.complete(res);
                }
            }
        }
    }

    /// Low-priority variant of [`Self::boards`] for silent background refreshes.
    ///
    /// Like [`Self::catalog_background`], it yields while any interactive request is
    /// waiting on the rate limiter, so a stale-cache refresh at startup never delays the
    /// first catalog load by a rate-limit slot.
    pub async fn boards_background(
        &self,
        force: bool,
    ) -> Result<FetchResult<Arc<Vec<BoardInfo>>>, ChanError> {
        loop {
            if !force && let Some(hit) = self.fresh_boards_hit() {
                return Ok(hit);
            }

            match self
                .inner
                .in_flight_boards
                .try_start_background((), &self.inner.rate_limiter)
            {
                BackgroundFlight::Follower(rx) => {
                    if let Some(res) = await_flight(rx).await {
                        return res;
                    }
                }
                BackgroundFlight::Leader(flight) => {
                    let res = self.fetch_boards_network().await;
                    return flight.complete(res);
                }
                BackgroundFlight::Wait(BackgroundSlotError::InteractivePending) => {
                    self.inner.rate_limiter.wait_interactive_idle().await;
                }
                BackgroundFlight::Wait(BackgroundSlotError::RateLimited(deadline)) => {
                    tokio::time::sleep_until(deadline).await;
                }
            }
        }
    }

    /// Fetches a board's catalog from `/{board}/catalog.json`.
    ///
    /// When `!force` and a fresh entry exists (within `catalog_ttl`), returns
    /// the cached `Arc<Vec<CatalogPage>>` immediately without waiting on the
    /// rate limiter. Concurrent callers coalesce onto a single in-flight
    /// request. When revalidating, sends `If-Modified-Since` so a 304 Not
    /// Modified response skips JSON parsing and returns the cached `Arc`.
    pub async fn catalog(
        &self,
        board: &str,
        force: bool,
    ) -> Result<FetchResult<Arc<Vec<CatalogPage>>>, ChanError> {
        validate_board(board)?;

        loop {
            if !force && let Some(hit) = self.fresh_catalog_hit(board) {
                return Ok(hit);
            }

            match self
                .inner
                .in_flight_catalogs
                .acquire_or_join(board.to_owned())
            {
                FlightRole::Follower(rx) => {
                    if let Some(res) = await_flight(rx).await {
                        return res;
                    }
                }
                FlightRole::Leader(flight) => {
                    if !force && let Some(hit) = self.fresh_catalog_hit(board) {
                        return flight.complete(Ok(hit));
                    }
                    self.inner.rate_limiter.acquire_interactive().await;
                    let res = self.fetch_catalog_network(board).await;
                    return flight.complete(res);
                }
            }
        }
    }

    /// Low-priority variant of [`Self::catalog`] for background tasks such as
    /// watched-thread refreshes.
    ///
    /// Yields while any interactive request is pending on the rate limiter and
    /// never reserves a future rate-limit slot ahead of interactive user clicks.
    /// Coalesces with any in-flight fetch for the same board.
    pub async fn catalog_background(
        &self,
        board: &str,
        force: bool,
    ) -> Result<FetchResult<Arc<Vec<CatalogPage>>>, ChanError> {
        validate_board(board)?;

        loop {
            if !force && let Some(hit) = self.fresh_catalog_hit(board) {
                return Ok(hit);
            }

            match self
                .inner
                .in_flight_catalogs
                .try_start_background(board.to_owned(), &self.inner.rate_limiter)
            {
                BackgroundFlight::Follower(rx) => {
                    if let Some(res) = await_flight(rx).await {
                        return res;
                    }
                }
                BackgroundFlight::Leader(flight) => {
                    let res = self.fetch_catalog_network(board).await;
                    return flight.complete(res);
                }
                BackgroundFlight::Wait(BackgroundSlotError::InteractivePending) => {
                    self.inner.rate_limiter.wait_interactive_idle().await;
                }
                BackgroundFlight::Wait(BackgroundSlotError::RateLimited(deadline)) => {
                    tokio::time::sleep_until(deadline).await;
                }
            }
        }
    }

    /// Fetches a single thread from `/{board}/thread/{thread_no}.json`.
    ///
    /// Uses a bounded LRU cache (default 64 threads), singleflight in-flight
    /// deduplication (joining an in-flight prefetch or concurrent request with
    /// zero extra HTTP call or rate-limit wait), and conditional
    /// `If-Modified-Since` requests so HTTP 304 returns the cached
    /// `Arc<Vec<Post>>` immediately with `not_modified: true`. Returns
    /// [`ChanError::NotFound`] on HTTP 404 (and evicts any stale cache entry).
    pub async fn thread(
        &self,
        board: &str,
        thread_no: u64,
        force: bool,
    ) -> Result<FetchResult<Arc<Vec<Post>>>, ChanError> {
        validate_board(board)?;
        let key = (board.to_owned(), thread_no);

        loop {
            if !force && let Some(hit) = self.fresh_thread_hit(&key) {
                return Ok(hit);
            }

            match self.inner.in_flight_threads.acquire_or_join(key.clone()) {
                FlightRole::Follower(rx) => {
                    if let Some(res) = await_flight(rx).await {
                        return res;
                    }
                }
                FlightRole::Leader(flight) => {
                    if !force && let Some(hit) = self.fresh_thread_hit(&key) {
                        return flight.complete(Ok(hit));
                    }
                    self.inner.rate_limiter.acquire_interactive().await;
                    let res = self.fetch_thread_network(&key).await;
                    return flight.complete(res);
                }
            }
        }
    }

    /// Best-effort low-priority prefetch that populates the in-memory thread
    /// cache if it is not already fresh.
    ///
    /// Skips immediately (returning `Ok(())` without sleeping or reserving a
    /// future rate-limit slot) if:
    /// - the thread is already fresh in cache, OR
    /// - a fetch for `(board, thread_no)` is already in flight, OR
    /// - the rate limiter currently has any wait/backlog or an interactive
    ///   request is waiting.
    pub async fn prefetch_thread(&self, board: &str, thread_no: u64) -> Result<(), ChanError> {
        validate_board(board)?;
        let key = (board.to_owned(), thread_no);

        if self.fresh_thread_hit(&key).is_some() {
            return Ok(());
        }

        match self
            .inner
            .in_flight_threads
            .try_start_background(key.clone(), &self.inner.rate_limiter)
        {
            BackgroundFlight::Follower(_) | BackgroundFlight::Wait(_) => Ok(()),
            BackgroundFlight::Leader(flight) => {
                let res = self.fetch_thread_network(&key).await;
                flight.complete(res).map(|_| ())
            }
        }
    }

    /// Fetches a media or static asset from an allowlisted host (`i.4cdn.org`,
    /// `s.4cdn.org`, or the configured `media_base`).
    ///
    /// Uses connection pooling and a bounded in-memory byte LRU cache (default
    /// 32 MiB) without applying the 1 req/s JSON API throttle.
    pub async fn fetch_media(&self, url: &str) -> Result<(Bytes, String), ChanError> {
        let parsed = self.validate_media_url(url)?;
        let cache_key = parsed.as_str().to_owned();

        {
            let mut guard = self
                .inner
                .media_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(hit) = guard.get(&cache_key) {
                return Ok(hit);
            }
        }

        let resp = self.inner.http.get(parsed).send().await?;
        let status = resp.status();

        if status == StatusCode::NOT_FOUND {
            return Err(ChanError::NotFound(cache_key));
        }
        if !status.is_success() {
            return Err(ChanError::UnexpectedStatus {
                status: status.as_u16(),
                url: cache_key,
            });
        }

        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
            .unwrap_or_else(|| "application/octet-stream".to_owned());
        let bytes = resp.bytes().await?;

        {
            let mut guard = self
                .inner
                .media_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.insert(cache_key, bytes.clone(), content_type.clone());
        }

        Ok((bytes, content_type))
    }

    /// Fetches media like [`Self::fetch_media`], honouring an HTTP `Range` header.
    ///
    /// A cached file is always returned whole (the caller slices it). On a cache miss with
    /// a single `bytes=` range, only that slice is requested upstream, and an open-ended
    /// range (`bytes=N-`) is capped at [`MEDIA_RANGE_CHUNK_BYTES`], so a video starts
    /// playing after one chunk instead of after the whole file has downloaded, and files
    /// too big for the media cache are not downloaded again for every range request.
    pub async fn fetch_media_range(
        &self,
        url: &str,
        range: Option<&str>,
    ) -> Result<MediaResponse, ChanError> {
        let Some((start, end)) = range.and_then(parse_single_range) else {
            let (bytes, content_type) = self.fetch_media(url).await?;
            return Ok(MediaResponse {
                bytes,
                content_type,
                partial: None,
            });
        };

        let parsed = self.validate_media_url(url)?;
        let cache_key = parsed.as_str().to_owned();
        {
            let mut guard = self
                .inner
                .media_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some((bytes, content_type)) = guard.get(&cache_key) {
                return Ok(MediaResponse {
                    bytes,
                    content_type,
                    partial: None,
                });
            }
        }

        let end = end.unwrap_or_else(|| start.saturating_add(MEDIA_RANGE_CHUNK_BYTES - 1));
        let resp = self
            .inner
            .http
            .get(parsed)
            .header(RANGE, format!("bytes={start}-{end}"))
            .send()
            .await?;
        let status = resp.status();
        if status == StatusCode::NOT_FOUND {
            return Err(ChanError::NotFound(cache_key));
        }
        if !status.is_success() {
            return Err(ChanError::UnexpectedStatus {
                status: status.as_u16(),
                url: cache_key,
            });
        }

        let content_type = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
            .unwrap_or_else(|| "application/octet-stream".to_owned());
        let content_range = resp
            .headers()
            .get(CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range);
        let partial_status = status == StatusCode::PARTIAL_CONTENT;
        let bytes = resp.bytes().await?;

        match content_range {
            // The slice is the whole file: cache it and let the caller slice as usual.
            Some((0, slice_end, total)) if partial_status && slice_end + 1 == total => {}
            Some((slice_start, slice_end, total)) if partial_status => {
                return Ok(MediaResponse {
                    bytes,
                    content_type,
                    partial: Some(MediaSlice {
                        start: slice_start,
                        end: slice_end,
                        total,
                    }),
                });
            }
            // A 206 without a usable Content-Range cannot be relayed safely.
            None if partial_status => {
                return Err(ChanError::UnexpectedStatus {
                    status: status.as_u16(),
                    url: cache_key,
                });
            }
            // 200 OK: the server ignored the range and sent the whole file.
            _ => {}
        }

        {
            let mut guard = self
                .inner
                .media_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.insert(cache_key, bytes.clone(), content_type.clone());
        }
        Ok(MediaResponse {
            bytes,
            content_type,
            partial: None,
        })
    }

    fn fresh_boards_hit(&self) -> Option<FetchResult<Arc<Vec<BoardInfo>>>> {
        let guard = self
            .inner
            .boards_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = guard.as_ref()?;
        if entry.cached_at.elapsed() < self.inner.boards_ttl {
            Some(FetchResult {
                data: Arc::clone(&entry.data),
                not_modified: true,
                last_modified: entry.last_modified.clone(),
                fetched_at: entry.fetched_at,
            })
        } else {
            None
        }
    }

    fn fresh_catalog_hit(&self, board: &str) -> Option<FetchResult<Arc<Vec<CatalogPage>>>> {
        let mut guard = self
            .inner
            .catalog_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = guard.get(board)?;
        if entry.cached_at.elapsed() < self.inner.catalog_ttl {
            Some(FetchResult {
                data: Arc::clone(&entry.data),
                not_modified: true,
                last_modified: entry.last_modified.clone(),
                fetched_at: entry.fetched_at,
            })
        } else {
            None
        }
    }

    fn fresh_thread_hit(&self, key: &ThreadKey) -> Option<FetchResult<Arc<Vec<Post>>>> {
        let mut guard = self
            .inner
            .thread_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let entry = guard.get(key)?;
        if entry.cached_at.elapsed() < self.inner.thread_ttl {
            Some(FetchResult {
                data: Arc::clone(&entry.data),
                not_modified: true,
                last_modified: entry.last_modified.clone(),
                fetched_at: entry.fetched_at,
            })
        } else {
            None
        }
    }

    async fn fetch_boards_network(&self) -> Result<FetchResult<Arc<Vec<BoardInfo>>>, ChanError> {
        let cached = {
            let guard = self
                .inner
                .boards_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.clone()
        };

        let url = format!("{}/boards.json", self.inner.api_base);
        let mut req = self.inner.http.get(&url);
        if let Some(lm) = cached.as_ref().and_then(|e| e.last_modified.as_deref()) {
            req = req.header(IF_MODIFIED_SINCE, lm);
        }

        let resp = req.send().await?;
        let status = resp.status();

        if status == StatusCode::NOT_MODIFIED
            && let Some(prev) = cached
        {
            let fetched_at = unix_now();
            let last_modified = header_last_modified(&resp).or(prev.last_modified);
            let updated = CachedEntry {
                data: Arc::clone(&prev.data),
                last_modified: last_modified.clone(),
                cached_at: Instant::now(),
                fetched_at,
            };
            let mut guard = self
                .inner
                .boards_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *guard = Some(updated);
            return Ok(FetchResult {
                data: prev.data,
                not_modified: true,
                last_modified,
                fetched_at,
            });
        }

        if status == StatusCode::NOT_FOUND {
            return Err(ChanError::NotFound(url));
        }

        if !status.is_success() {
            return Err(ChanError::UnexpectedStatus {
                status: status.as_u16(),
                url,
            });
        }

        let last_modified = header_last_modified(&resp);
        let bytes = resp.bytes().await?;
        let parsed: BoardsResponse = serde_json::from_slice(&bytes)?;
        let data = Arc::new(parsed.boards);
        let fetched_at = unix_now();

        let entry = CachedEntry {
            data: Arc::clone(&data),
            last_modified: last_modified.clone(),
            cached_at: Instant::now(),
            fetched_at,
        };
        {
            let mut guard = self
                .inner
                .boards_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *guard = Some(entry);
        }

        Ok(FetchResult {
            data,
            not_modified: false,
            last_modified,
            fetched_at,
        })
    }

    async fn fetch_catalog_network(
        &self,
        board: &str,
    ) -> Result<FetchResult<Arc<Vec<CatalogPage>>>, ChanError> {
        let cached = {
            let mut guard = self
                .inner
                .catalog_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.get(board).cloned()
        };

        let url = format!("{}/{board}/catalog.json", self.inner.api_base);
        let mut req = self.inner.http.get(&url);
        if let Some(lm) = cached.as_ref().and_then(|e| e.last_modified.as_deref()) {
            req = req.header(IF_MODIFIED_SINCE, lm);
        }

        let resp = req.send().await?;
        let status = resp.status();

        if status == StatusCode::NOT_MODIFIED
            && let Some(prev) = cached
        {
            let fetched_at = unix_now();
            let last_modified = header_last_modified(&resp).or(prev.last_modified);
            let updated = CachedEntry {
                data: Arc::clone(&prev.data),
                last_modified: last_modified.clone(),
                cached_at: Instant::now(),
                fetched_at,
            };
            let mut guard = self
                .inner
                .catalog_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.insert(board.to_owned(), updated);
            return Ok(FetchResult {
                data: prev.data,
                not_modified: true,
                last_modified,
                fetched_at,
            });
        }

        if status == StatusCode::NOT_FOUND {
            let mut guard = self
                .inner
                .catalog_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.remove(board);
            return Err(ChanError::NotFound(url));
        }

        if !status.is_success() {
            return Err(ChanError::UnexpectedStatus {
                status: status.as_u16(),
                url,
            });
        }

        let last_modified = header_last_modified(&resp);
        let bytes = resp.bytes().await?;
        let pages: Vec<CatalogPage> = serde_json::from_slice(&bytes)?;
        let data = Arc::new(pages);
        let fetched_at = unix_now();

        let entry = CachedEntry {
            data: Arc::clone(&data),
            last_modified: last_modified.clone(),
            cached_at: Instant::now(),
            fetched_at,
        };
        {
            let mut guard = self
                .inner
                .catalog_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.insert(board.to_owned(), entry);
        }

        Ok(FetchResult {
            data,
            not_modified: false,
            last_modified,
            fetched_at,
        })
    }

    async fn fetch_thread_network(
        &self,
        key: &ThreadKey,
    ) -> Result<FetchResult<Arc<Vec<Post>>>, ChanError> {
        let cached = {
            let mut guard = self
                .inner
                .thread_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.get(key).cloned()
        };

        let url = format!("{}/{}/thread/{}.json", self.inner.api_base, key.0, key.1);
        let mut req = self.inner.http.get(&url);
        if let Some(lm) = cached.as_ref().and_then(|e| e.last_modified.as_deref()) {
            req = req.header(IF_MODIFIED_SINCE, lm);
        }

        let resp = req.send().await?;
        let status = resp.status();

        if status == StatusCode::NOT_MODIFIED
            && let Some(prev) = cached
        {
            let fetched_at = unix_now();
            let last_modified = header_last_modified(&resp).or(prev.last_modified);
            let updated = CachedEntry {
                data: Arc::clone(&prev.data),
                last_modified: last_modified.clone(),
                cached_at: Instant::now(),
                fetched_at,
            };
            let mut guard = self
                .inner
                .thread_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.insert(key.clone(), updated);
            return Ok(FetchResult {
                data: prev.data,
                not_modified: true,
                last_modified,
                fetched_at,
            });
        }

        if status == StatusCode::NOT_FOUND {
            let mut guard = self
                .inner
                .thread_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.remove(key);
            return Err(ChanError::NotFound(url));
        }

        if !status.is_success() {
            return Err(ChanError::UnexpectedStatus {
                status: status.as_u16(),
                url,
            });
        }

        let last_modified = header_last_modified(&resp);
        let bytes = resp.bytes().await?;
        let parsed: ThreadResponse = serde_json::from_slice(&bytes)?;
        let data = Arc::new(parsed.posts);
        let fetched_at = unix_now();

        let entry = CachedEntry {
            data: Arc::clone(&data),
            last_modified: last_modified.clone(),
            cached_at: Instant::now(),
            fetched_at,
        };
        {
            let mut guard = self
                .inner
                .thread_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            guard.insert(key.clone(), entry);
        }

        Ok(FetchResult {
            data,
            not_modified: false,
            last_modified,
            fetched_at,
        })
    }

    fn validate_media_url(&self, raw: &str) -> Result<Url, ChanError> {
        let parsed = Url::parse(raw).map_err(|e| ChanError::InvalidUrl(format!("{raw}: {e}")))?;

        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(ChanError::DisallowedHost(raw.to_owned()));
        }

        let allowed = self
            .inner
            .allowed_media_origins
            .iter()
            .any(|origin| origin.matches(&parsed));

        if !allowed {
            let host = parsed.host_str().unwrap_or(raw).to_owned();
            return Err(ChanError::DisallowedHost(host));
        }

        Ok(parsed)
    }
}

fn build_http_client(
    api_url: &Url,
    media_url: &Url,
    sys_base: &str,
    allowed_media_origins: &[AllowedOrigin],
) -> Result<reqwest::Client, ChanError> {
    let api_origin = AllowedOrigin::from_url(api_url)?;
    let mut redirect_origins = allowed_media_origins.to_vec();
    let sys_url = Url::parse(sys_base).ok();
    if let Some(ref url) = sys_url
        && let Ok(sys_origin) = AllowedOrigin::from_url(url)
        && !redirect_origins.contains(&sys_origin)
    {
        redirect_origins.push(sys_origin);
    }

    let mut builder = reqwest::Client::builder()
        .user_agent(concat!("phoenix/", env!("CARGO_PKG_VERSION")))
        .pool_max_idle_per_host(16)
        .pool_idle_timeout(Duration::from_secs(90))
        .http2_adaptive_window(true)
        .tcp_nodelay(true)
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .gzip(true)
        .brotli(true)
        .deflate(true)
        .redirect(reqwest::redirect::Policy::custom(move |attempt| {
            if attempt.previous().len() >= 5 {
                return attempt.error("too many redirects");
            }
            let next = attempt.url();
            let allowed = api_origin.matches(next)
                || redirect_origins.iter().any(|origin| origin.matches(next));
            if allowed {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }));
    if is_loopback_host(api_url)
        || is_loopback_host(media_url)
        || sys_url.as_ref().is_some_and(is_loopback_host)
    {
        builder = builder.no_proxy();
    }
    Ok(builder.build()?)
}

fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

/// Parses a single `bytes=START-[END]` range. Suffix ranges (`bytes=-N`) and multi-range
/// requests return `None` so the caller falls back to fetching the whole file.
fn parse_single_range(header: &str) -> Option<(u64, Option<u64>)> {
    let spec = header.trim().strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let (start, end) = spec.split_once('-')?;
    let start: u64 = start.trim().parse().ok()?;
    let end = match end.trim() {
        "" => None,
        raw => {
            let end: u64 = raw.parse().ok()?;
            if end < start {
                return None;
            }
            Some(end)
        }
    };
    Some((start, end))
}

/// Parses `Content-Range: bytes START-END/TOTAL` (total must be known).
fn parse_content_range(header: &str) -> Option<(u64, u64, u64)> {
    let spec = header.trim().strip_prefix("bytes ")?;
    let (range, total) = spec.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let (start, end, total): (u64, u64, u64) = (
        start.trim().parse().ok()?,
        end.trim().parse().ok()?,
        total.trim().parse().ok()?,
    );
    (start <= end && end < total).then_some((start, end, total))
}

fn header_last_modified(resp: &reqwest::Response) -> Option<String> {
    resp.headers()
        .get(LAST_MODIFIED)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
