//! Tokio background runtime bridged to the GPUI event loop.
//!
//! GPUI owns the main thread (the Win32 message loop and the frame scheduler) and runs
//! `!Send` UI futures on its foreground executor. All network, SQLite and decode work runs
//! on a separate multi-threaded Tokio runtime owned by [`BackgroundRuntime`], so none of it
//! can block a frame.
//!
//! The bridge in each direction:
//!
//! * **UI → background:** [`BackgroundRuntime::spawn`] starts a future on Tokio and returns
//!   a [`BridgeTask`], a plain `Future` backed by a `tokio::sync::oneshot` channel. Tokio's
//!   sync primitives are executor-agnostic, so the GPUI foreground executor can `.await`
//!   it inside `cx.spawn(...)`. When the Tokio task completes, sending on the channel wakes
//!   the GPUI task's waker, which posts a wake-up to the main thread's dispatcher; the
//!   continuation then runs on the UI thread and can update entities and `cx.notify()`.
//! * **Background → UI (streams):** [`UiChannel`] wraps a Tokio unbounded mpsc. Background
//!   tasks push events with a non-blocking `send`; one GPUI foreground task drains the
//!   receiver and applies events to views. Sending never blocks, so a slow frame never
//!   back-pressures network or decode work.
//!
//! Dropping a [`BridgeTask`] does not cancel the Tokio task (fire-and-forget is fine for
//! idempotent loads); call [`BridgeTask::abort`] to cancel explicitly.

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::runtime::{Handle, Runtime};
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;

/// Error returned by a [`BridgeTask`] whose background task panicked or was aborted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskCanceled;

impl std::fmt::Display for TaskCanceled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("background task was canceled or panicked")
    }
}

impl std::error::Error for TaskCanceled {}

/// Owns the Tokio runtime that does all blocking or slow work off the UI thread.
pub struct BackgroundRuntime {
    runtime: Runtime,
}

impl BackgroundRuntime {
    /// Starts a multi-threaded runtime with `worker_threads` async workers (the blocking
    /// pool used by `spawn_blocking`, e.g. for SQLite, grows separately on demand).
    pub fn new(worker_threads: usize) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(worker_threads.max(1))
            .thread_name("phoenix-rt")
            // IO: chan-api (reqwest/hyper) needs the reactor for catalog and thumbnail fetches.
            .enable_io()
            .enable_time()
            .build()?;
        Ok(Self { runtime })
    }

    /// Worker count used by the app: half the cores, between 2 and 4.
    pub fn default_worker_threads() -> usize {
        std::thread::available_parallelism()
            .map(|n| (n.get() / 2).clamp(2, 4))
            .unwrap_or(2)
    }

    /// A cloneable handle for code that needs to spawn from inside the runtime.
    pub fn handle(&self) -> Handle {
        self.runtime.handle().clone()
    }

    /// Runs `future` on the background runtime and returns an awaitable bridge to its output.
    pub fn spawn<F>(&self, future: F) -> BridgeTask<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        spawn_on(&self.runtime.handle().clone(), future)
    }

    /// Runs blocking work (SQLite, file IO, CPU decode) on Tokio's blocking pool.
    pub fn spawn_blocking<F, T>(&self, f: F) -> BridgeTask<T>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        let join = self.runtime.spawn_blocking(move || {
            let _ = tx.send(f());
        });
        BridgeTask {
            rx,
            abort: join.abort_handle(),
        }
    }
}

/// Spawns `future` on `handle` and bridges its output back through a oneshot channel.
pub fn spawn_on<F>(handle: &Handle, future: F) -> BridgeTask<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let (tx, rx) = oneshot::channel();
    let join = handle.spawn(async move {
        let _ = tx.send(future.await);
    });
    BridgeTask {
        rx,
        abort: join.abort_handle(),
    }
}

/// The UI-side end of a background task: await it from any executor (GPUI included).
pub struct BridgeTask<T> {
    rx: oneshot::Receiver<T>,
    abort: AbortHandle,
}

impl<T> BridgeTask<T> {
    /// Cancels the background task; awaiting afterwards yields [`TaskCanceled`].
    pub fn abort(&self) {
        self.abort.abort();
    }
}

impl<T> Future for BridgeTask<T> {
    type Output = Result<T, TaskCanceled>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        Pin::new(&mut self.rx)
            .poll(cx)
            .map(|r| r.map_err(|_| TaskCanceled))
    }
}

/// Non-blocking event stream from background tasks to the UI thread.
pub struct UiChannel<E> {
    tx: mpsc::UnboundedSender<E>,
}

impl<E> Clone for UiChannel<E> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
        }
    }
}

/// Receiving end of a [`UiChannel`], drained by one GPUI foreground task.
pub type UiReceiver<E> = mpsc::UnboundedReceiver<E>;

impl<E> UiChannel<E> {
    pub fn new() -> (Self, UiReceiver<E>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Self { tx }, rx)
    }

    /// Queues an event for the UI; returns `false` once the UI side has shut down.
    pub fn send(&self, event: E) -> bool {
        self.tx.send(event).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    /// Polls a future to completion on the current thread without any Tokio context,
    /// standing in for GPUI's foreground executor.
    fn block_on_foreign<F: Future>(future: F) -> F::Output {
        use std::task::{RawWaker, RawWakerVTable, Waker};
        fn noop_raw() -> RawWaker {
            fn clone(_: *const ()) -> RawWaker {
                noop_raw()
            }
            fn noop(_: *const ()) {}
            static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, noop, noop, noop);
            RawWaker::new(std::ptr::null(), &VTABLE)
        }
        let waker = unsafe { Waker::from_raw(noop_raw()) };
        let mut cx = Context::from_waker(&waker);
        let mut future = std::pin::pin!(future);
        loop {
            if let Poll::Ready(v) = future.as_mut().poll(&mut cx) {
                return v;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn bridge_task_resolves_outside_tokio() {
        let rt = BackgroundRuntime::new(2).unwrap();
        let task = rt.spawn(async {
            tokio::time::sleep(Duration::from_millis(5)).await;
            std::thread::current().name().map(str::to_owned)
        });
        let name = block_on_foreign(task).unwrap();
        assert_eq!(name.as_deref(), Some("phoenix-rt"));
    }

    #[test]
    fn blocking_work_runs_off_the_calling_thread() {
        let rt = BackgroundRuntime::new(1).unwrap();
        let caller = std::thread::current().id();
        let task = rt.spawn_blocking(move || std::thread::current().id() != caller);
        assert_eq!(block_on_foreign(task), Ok(true));
    }

    #[test]
    fn abort_yields_canceled() {
        let rt = BackgroundRuntime::new(1).unwrap();
        let finished = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&finished);
        let task = rt.spawn(async move {
            tokio::time::sleep(Duration::from_secs(30)).await;
            flag.store(true, Ordering::SeqCst);
        });
        task.abort();
        assert_eq!(block_on_foreign(task), Err(TaskCanceled));
        assert!(!finished.load(Ordering::SeqCst));
    }

    #[test]
    fn ui_channel_delivers_in_order_without_blocking() {
        let rt = BackgroundRuntime::new(2).unwrap();
        let (chan, mut rx) = UiChannel::new();
        let producer = rt.spawn(async move {
            for i in 0..100u32 {
                assert!(chan.send(i));
            }
        });
        block_on_foreign(producer).unwrap();
        let received: Vec<u32> = block_on_foreign(async {
            let mut out = Vec::new();
            while let Some(v) = rx.recv().await {
                out.push(v);
            }
            out
        });
        assert_eq!(received, (0..100).collect::<Vec<_>>());
    }
}
