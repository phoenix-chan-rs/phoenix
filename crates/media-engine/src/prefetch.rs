//! Background image prefetcher matching 4chan XT's "Image Prefetching" option.
//!
//! XT's bolt button preloads every full-size file of the current thread/index page. The native
//! [`ImagePrefetcher`] does the same into the on-disk media cache with:
//! - **bounded concurrency** (a semaphore caps simultaneous downloads),
//! - **cancellation** of single items, of everything, or implicitly when disabled / dropped,
//! - **pausing while the tab is inactive** (in-flight downloads are cancelled and re-queued at the
//!   front, then resume when the tab becomes active again).
//!
//! The GUI should call `set_enabled(settings.image_prefetching && toggle_on && view is thread/index)`
//! and `set_tab_active(..)` on tab switches, then `enqueue` the page's files (skipping hidden posts).

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

use crate::MediaError;
use crate::loader::{MediaKey, MediaLoader};

/// Boxed future returned by [`PrefetchFetcher::prefetch`].
pub type PrefetchFuture = Pin<Box<dyn Future<Output = Result<(), MediaError>> + Send>>;

/// Something that can warm the cache for one media file.
pub trait PrefetchFetcher: Send + Sync + 'static {
    fn prefetch(&self, key: MediaKey, cancel: CancellationToken) -> PrefetchFuture;
}

/// Prefetching via [`MediaLoader`] downloads raw bytes into the disk cache (no decode), like a
/// browser `<img>` preload.
impl PrefetchFetcher for MediaLoader {
    fn prefetch(&self, key: MediaKey, cancel: CancellationToken) -> PrefetchFuture {
        let loader = self.clone();
        Box::pin(async move {
            loader
                .ensure_cached_file(&key.board, &key.filename, &cancel)
                .await
                .map(|_| ())
        })
    }
}

/// Counters describing the prefetcher's current state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PrefetchStats {
    pub queued: usize,
    pub in_flight: usize,
    pub completed: usize,
    pub failed: usize,
}

struct InFlight {
    job_id: u64,
    cancel: CancellationToken,
}

#[derive(Default)]
struct State {
    enabled: bool,
    tab_active: bool,
    queue: VecDeque<MediaKey>,
    queued: HashSet<MediaKey>,
    in_flight: HashMap<MediaKey, InFlight>,
    done: HashSet<MediaKey>,
    completed: usize,
    failed: usize,
    next_job_id: u64,
}

impl State {
    fn dispatchable(&self) -> bool {
        self.enabled && self.tab_active && !self.queue.is_empty()
    }

    fn cancel_in_flight(&mut self, requeue: bool) {
        let mut drained: Vec<(MediaKey, InFlight)> = self.in_flight.drain().collect();
        // Newest first, so pushing each to the front restores the original dispatch order.
        drained.sort_by_key(|a| std::cmp::Reverse(a.1.job_id));
        for (key, job) in drained {
            job.cancel.cancel();
            if requeue && self.queued.insert(key.clone()) {
                self.queue.push_front(key);
            }
        }
    }
}

struct Inner {
    fetcher: Arc<dyn PrefetchFetcher>,
    state: Mutex<State>,
    permits: Arc<Semaphore>,
    wake: Notify,
    shutdown: CancellationToken,
}

/// Background prefetcher with bounded concurrency, cancellation, and tab-inactive pausing.
///
/// Must be created inside a Tokio runtime (it spawns a driver task). Dropping the last handle
/// cancels all in-flight downloads and stops the driver.
pub struct ImagePrefetcher {
    inner: Arc<Inner>,
}

impl Drop for ImagePrefetcher {
    fn drop(&mut self) {
        self.inner.shutdown.cancel();
        self.inner.state.lock().unwrap().cancel_in_flight(false);
    }
}

impl ImagePrefetcher {
    /// Default number of simultaneous prefetch downloads.
    pub const DEFAULT_CONCURRENCY: usize = 3;

    /// Creates a prefetcher (disabled, tab active) running at most `max_concurrency` downloads.
    pub fn new(fetcher: Arc<dyn PrefetchFetcher>, max_concurrency: usize) -> Self {
        let inner = Arc::new(Inner {
            fetcher,
            state: Mutex::new(State {
                tab_active: true,
                ..State::default()
            }),
            permits: Arc::new(Semaphore::new(max_concurrency.max(1))),
            wake: Notify::new(),
            shutdown: CancellationToken::new(),
        });
        tokio::spawn(drive(Arc::clone(&inner)));
        Self { inner }
    }

    /// Turns prefetching on/off (XT `image_prefetching` + the header toggle). Turning it off
    /// cancels in-flight downloads and forgets the queue and the done set, like XT's toggle.
    pub fn set_enabled(&self, enabled: bool) {
        let mut st = self.inner.state.lock().unwrap();
        if st.enabled == enabled {
            return;
        }
        st.enabled = enabled;
        if !enabled {
            st.cancel_in_flight(false);
            st.queue.clear();
            st.queued.clear();
            st.done.clear();
        }
        drop(st);
        self.inner.wake.notify_one();
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.state.lock().unwrap().enabled
    }

    /// Pauses (inactive) or resumes (active) prefetching for the owning tab. Pausing cancels
    /// in-flight downloads and re-queues them at the front so they resume first.
    pub fn set_tab_active(&self, active: bool) {
        let mut st = self.inner.state.lock().unwrap();
        if st.tab_active == active {
            return;
        }
        st.tab_active = active;
        if !active {
            st.cancel_in_flight(true);
        }
        drop(st);
        self.inner.wake.notify_one();
    }

    pub fn is_tab_active(&self) -> bool {
        self.inner.state.lock().unwrap().tab_active
    }

    /// Queues files for prefetching, skipping ones already queued, running, or done, and PDFs.
    /// Returns how many were newly queued. Ignored while disabled.
    pub fn enqueue(&self, keys: impl IntoIterator<Item = MediaKey>) -> usize {
        let mut st = self.inner.state.lock().unwrap();
        if !st.enabled {
            return 0;
        }
        let mut added = 0;
        for key in keys {
            if key.filename.to_ascii_lowercase().ends_with(".pdf")
                || st.done.contains(&key)
                || st.in_flight.contains_key(&key)
                || st.queued.contains(&key)
            {
                continue;
            }
            st.queued.insert(key.clone());
            st.queue.push_back(key);
            added += 1;
        }
        drop(st);
        if added > 0 {
            self.inner.wake.notify_one();
        }
        added
    }

    /// Cancels one file (queued or in flight). Returns whether anything was cancelled.
    pub fn cancel(&self, key: &MediaKey) -> bool {
        let mut st = self.inner.state.lock().unwrap();
        let mut hit = false;
        if st.queued.remove(key) {
            st.queue.retain(|k| k != key);
            hit = true;
        }
        if let Some(job) = st.in_flight.remove(key) {
            job.cancel.cancel();
            hit = true;
        }
        hit
    }

    /// Cancels every queued and in-flight file (stays enabled; the done set is kept).
    pub fn cancel_all(&self) {
        let mut st = self.inner.state.lock().unwrap();
        st.cancel_in_flight(false);
        st.queue.clear();
        st.queued.clear();
    }

    pub fn stats(&self) -> PrefetchStats {
        let st = self.inner.state.lock().unwrap();
        PrefetchStats {
            queued: st.queue.len(),
            in_flight: st.in_flight.len(),
            completed: st.completed,
            failed: st.failed,
        }
    }

    pub fn is_done(&self, key: &MediaKey) -> bool {
        self.inner.state.lock().unwrap().done.contains(key)
    }
}

/// Driver loop: waits for a free permit, then for a dispatchable item, then spawns the download.
async fn drive(inner: Arc<Inner>) {
    loop {
        let permit: OwnedSemaphorePermit = tokio::select! {
            biased;
            _ = inner.shutdown.cancelled() => return,
            p = Arc::clone(&inner.permits).acquire_owned() => match p {
                Ok(p) => p,
                Err(_) => return,
            },
        };

        let (key, job_id, cancel) = loop {
            {
                let mut st = inner.state.lock().unwrap();
                if st.dispatchable() {
                    let key = st
                        .queue
                        .pop_front()
                        .expect("dispatchable implies non-empty");
                    st.queued.remove(&key);
                    st.next_job_id += 1;
                    let job_id = st.next_job_id;
                    let cancel = inner.shutdown.child_token();
                    st.in_flight.insert(
                        key.clone(),
                        InFlight {
                            job_id,
                            cancel: cancel.clone(),
                        },
                    );
                    break (key, job_id, cancel);
                }
            }
            // `notify_one` stores a permit if nobody is waiting, so a wake between the check
            // above and this await is never lost.
            tokio::select! {
                biased;
                _ = inner.shutdown.cancelled() => return,
                _ = inner.wake.notified() => {}
            }
        };

        let job_inner = Arc::clone(&inner);
        tokio::spawn(async move {
            let _permit = permit;
            let result = job_inner
                .fetcher
                .prefetch(key.clone(), cancel.clone())
                .await;
            let mut st = job_inner.state.lock().unwrap();
            // Only record the outcome if this job still owns the slot (not cancelled/re-queued).
            let owns = st.in_flight.get(&key).is_some_and(|j| j.job_id == job_id);
            if !owns {
                return;
            }
            st.in_flight.remove(&key);
            match result {
                Ok(()) => {
                    st.done.insert(key);
                    st.completed += 1;
                }
                Err(MediaError::Cancelled) => {}
                Err(_) => st.failed += 1,
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// Fetcher whose downloads block until the test releases a gate permit.
    struct GatedFetcher {
        gate: Arc<Semaphore>,
        started: Mutex<Vec<MediaKey>>,
        active: AtomicUsize,
        max_active: AtomicUsize,
        cancelled: AtomicUsize,
    }

    impl PrefetchFetcher for Arc<GatedFetcher> {
        fn prefetch(&self, key: MediaKey, cancel: CancellationToken) -> PrefetchFuture {
            let me = Arc::clone(self);
            Box::pin(async move {
                me.started.lock().unwrap().push(key);
                let now = me.active.fetch_add(1, Ordering::SeqCst) + 1;
                me.max_active.fetch_max(now, Ordering::SeqCst);
                let out = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => {
                        me.cancelled.fetch_add(1, Ordering::SeqCst);
                        Err(MediaError::Cancelled)
                    }
                    p = me.gate.acquire() => {
                        p.unwrap().forget();
                        Ok(())
                    }
                };
                me.active.fetch_sub(1, Ordering::SeqCst);
                out
            })
        }
    }

    impl Default for GatedFetcher {
        fn default() -> Self {
            Self {
                gate: Arc::new(Semaphore::new(0)),
                started: Mutex::default(),
                active: AtomicUsize::new(0),
                max_active: AtomicUsize::new(0),
                cancelled: AtomicUsize::new(0),
            }
        }
    }

    fn key(n: u64) -> MediaKey {
        MediaKey::full("g", n, ".jpg", None)
    }

    /// Lets spawned tasks run on the current-thread runtime until `cond` holds (no real sleeps).
    async fn settle(cond: impl Fn() -> bool) {
        for _ in 0..10_000 {
            if cond() {
                return;
            }
            tokio::task::yield_now().await;
        }
        panic!("condition not reached");
    }

    async fn idle() {
        for _ in 0..200 {
            tokio::task::yield_now().await;
        }
    }

    fn setup(concurrency: usize) -> (Arc<GatedFetcher>, ImagePrefetcher) {
        let fetcher = Arc::new(GatedFetcher::default());
        let pf = ImagePrefetcher::new(Arc::new(Arc::clone(&fetcher)), concurrency);
        pf.set_enabled(true);
        (fetcher, pf)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn respects_bounded_concurrency_and_completes_all() {
        let (f, pf) = setup(2);
        assert_eq!(pf.enqueue((1..=6).map(key)), 6);
        settle(|| pf.stats().in_flight == 2).await;
        idle().await;
        assert_eq!(f.active.load(Ordering::SeqCst), 2);
        assert_eq!(pf.stats().queued, 4);

        f.gate.add_permits(6);
        settle(|| pf.stats().completed == 6).await;
        assert_eq!(f.max_active.load(Ordering::SeqCst), 2);
        assert!(pf.is_done(&key(6)));

        // Done items, duplicates, and PDFs are not queued again.
        assert_eq!(
            pf.enqueue([key(1), key(7), key(7), MediaKey::full("g", 8, ".pdf", None)]),
            1
        );
        f.gate.add_permits(1);
        settle(|| pf.stats().completed == 7).await;
        // FIFO order is preserved.
        let started = f.started.lock().unwrap().clone();
        assert_eq!(started, (1..=7).map(key).collect::<Vec<_>>());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn cancels_single_items_and_everything() {
        let (f, pf) = setup(1);
        pf.enqueue([key(1), key(2), key(3)]);
        settle(|| pf.stats().in_flight == 1).await;

        // Cancel a queued item and the in-flight one.
        assert!(pf.cancel(&key(2)));
        assert!(pf.cancel(&key(1)));
        assert!(!pf.cancel(&key(99)));
        settle(|| f.cancelled.load(Ordering::SeqCst) == 1).await;
        settle(|| pf.stats().in_flight == 1).await;
        assert_eq!(f.started.lock().unwrap().last(), Some(&key(3)));

        pf.enqueue([key(4), key(5)]);
        pf.cancel_all();
        settle(|| f.cancelled.load(Ordering::SeqCst) == 2).await;
        assert_eq!(pf.stats().queued, 0);
        assert_eq!(pf.stats().in_flight, 0);
        idle().await;
        f.gate.add_permits(10);
        idle().await;
        assert_eq!(pf.stats().completed, 0);
        assert_eq!(
            f.started.lock().unwrap().len(),
            2,
            "cancelled items never start"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn pauses_while_tab_inactive_and_resumes() {
        let (f, pf) = setup(2);
        pf.enqueue((1..=3).map(key));
        settle(|| pf.stats().in_flight == 2).await;

        pf.set_tab_active(false);
        settle(|| f.cancelled.load(Ordering::SeqCst) == 2).await;
        let stats = pf.stats();
        assert_eq!(stats.in_flight, 0);
        assert_eq!(stats.queued, 3, "interrupted items are re-queued");

        // Nothing starts while paused, even with new work and free permits.
        pf.enqueue([key(4)]);
        f.gate.add_permits(10);
        idle().await;
        assert_eq!(f.started.lock().unwrap().len(), 2);
        assert_eq!(pf.stats().completed, 0);

        pf.set_tab_active(true);
        settle(|| pf.stats().completed == 4).await;
        let started = f.started.lock().unwrap().clone();
        // Re-queued items resume first, in their original order.
        assert_eq!(&started[2..4], &[key(1), key(2)]);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn disabling_cancels_and_ignores_enqueues_and_drop_stops_work() {
        let (f, pf) = setup(2);
        pf.enqueue([key(1), key(2), key(3)]);
        settle(|| pf.stats().in_flight == 2).await;
        pf.set_enabled(false);
        settle(|| f.cancelled.load(Ordering::SeqCst) == 2).await;
        assert_eq!(pf.stats(), PrefetchStats::default());
        assert_eq!(pf.enqueue([key(9)]), 0);

        pf.set_enabled(true);
        pf.enqueue([key(1)]);
        settle(|| pf.stats().in_flight == 1).await;
        drop(pf);
        settle(|| f.cancelled.load(Ordering::SeqCst) == 3).await;
    }
}
