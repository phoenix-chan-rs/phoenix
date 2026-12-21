//! [`MpvPlayer`]: one libmpv instance plus a worker thread that drains its events and renders
//! frames with the software render API into a [`FrameMailbox`].

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::ptr::{self, NonNull};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use super::libmpv::{self as ffi, LibMpv, MpvEvent, MpvHandle, MpvRenderContext, MpvRenderParam};
use super::{
    FrameMailbox, PlaybackState, PlayerCallback, PlayerOptions, SeekMode, VideoFrame,
    VideoPlayerBackend, clamp_volume, fit_frame_size, force_opaque,
};
use crate::MediaError;

/// Callback fired on the worker thread after the player's state changed.
pub type StateListener = Arc<dyn Fn(&PlaybackState) + Send + Sync>;

/// `mpv_handle*`; the mpv client API is thread-safe, so the pointer may be shared across threads.
#[derive(Clone, Copy)]
struct Handle(NonNull<MpvHandle>);
// SAFETY: every mpv client API function may be called concurrently from any thread.
unsafe impl Send for Handle {}
// SAFETY: as above.
unsafe impl Sync for Handle {}

/// `mpv_render_context*`, only ever touched by the worker thread that created it.
struct RenderCtx(NonNull<MpvRenderContext>);
// SAFETY: moved once into the worker thread, which is its only user.
unsafe impl Send for RenderCtx {}

#[derive(Default)]
struct Signals {
    events: bool,
    render: bool,
    quit: bool,
}

struct Shared {
    signals: Mutex<Signals>,
    cond: Condvar,
    state: Mutex<PlaybackState>,
    mailbox: FrameMailbox,
    frame_listener: Mutex<Option<PlayerCallback>>,
    state_listener: Mutex<Option<StateListener>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    fn signal(&self, f: impl FnOnce(&mut Signals)) {
        f(&mut lock(&self.signals));
        self.cond.notify_one();
    }
}

/// mpv wakeup callback (any mpv thread): only flags the worker, never calls into mpv.
unsafe extern "C" fn on_mpv_wakeup(data: *mut c_void) {
    // SAFETY: `data` is `Arc::as_ptr(&shared)`; the worker keeps that Arc alive until after the
    // callback is unregistered and the handle destroyed.
    let shared = unsafe { &*(data as *const Shared) };
    shared.signal(|s| s.events = true);
}

/// mpv render update callback (any mpv thread): only flags the worker.
unsafe extern "C" fn on_render_update(data: *mut c_void) {
    // SAFETY: as in `on_mpv_wakeup`.
    let shared = unsafe { &*(data as *const Shared) };
    shared.signal(|s| s.render = true);
}

// Observed property ids (reply_userdata).
const P_TIME_POS: u64 = 1;
const P_DURATION: u64 = 2;
const P_PAUSE: u64 = 3;
const P_CACHE_PAUSE: u64 = 4;
const P_SEEKING: u64 = 5;
const P_MUTE: u64 = 6;
const P_VOLUME: u64 = 7;
const P_DWIDTH: u64 = 8;
const P_DHEIGHT: u64 = 9;
const P_HWDEC: u64 = 10;

const OBSERVED: [(u64, &CStr, c_int); 10] = [
    (P_TIME_POS, c"time-pos", ffi::FORMAT_DOUBLE),
    (P_DURATION, c"duration", ffi::FORMAT_DOUBLE),
    (P_PAUSE, c"pause", ffi::FORMAT_FLAG),
    (P_CACHE_PAUSE, c"paused-for-cache", ffi::FORMAT_FLAG),
    (P_SEEKING, c"seeking", ffi::FORMAT_FLAG),
    (P_MUTE, c"mute", ffi::FORMAT_FLAG),
    (P_VOLUME, c"volume", ffi::FORMAT_DOUBLE),
    (P_DWIDTH, c"dwidth", ffi::FORMAT_INT64),
    (P_DHEIGHT, c"dheight", ffi::FORMAT_INT64),
    (P_HWDEC, c"hwdec-current", ffi::FORMAT_STRING),
];

/// A libmpv player. Control methods queue asynchronous mpv requests and return immediately;
/// a dedicated worker thread processes mpv events and renders frames, so nothing here blocks the
/// caller on decoding, I/O or presentation timing.
///
/// Dropping the player asks the worker to tear mpv down in the background (the GUI thread does not
/// wait); use [`MpvPlayer::shutdown`] to wait for teardown deterministically.
pub struct MpvPlayer {
    lib: &'static LibMpv,
    handle: Handle,
    shared: Arc<Shared>,
    options: PlayerOptions,
    worker: Option<JoinHandle<()>>,
}

impl MpvPlayer {
    /// Creates a player. Fails if libmpv cannot be loaded or rejects an option.
    pub fn new(options: PlayerOptions) -> Result<Self, MediaError> {
        let lib = ffi::libmpv()?;
        // SAFETY: no preconditions.
        let raw = unsafe { (lib.create)() };
        let handle =
            Handle(NonNull::new(raw).ok_or_else(|| MediaError::Video("mpv_create failed".into()))?);
        let destroy = |e: MediaError| {
            // SAFETY: the handle is valid and not used afterwards.
            unsafe { (lib.terminate_destroy)(handle.0.as_ptr()) };
            e
        };

        for (name, value) in options.mpv_options() {
            let (n, v) = (
                cstring(name).map_err(destroy)?,
                cstring(&value).map_err(destroy)?,
            );
            // SAFETY: valid handle and NUL-terminated strings.
            let rc = unsafe { (lib.set_option_string)(handle.0.as_ptr(), n.as_ptr(), v.as_ptr()) };
            if rc < 0 {
                return Err(destroy(MediaError::Video(format!(
                    "mpv option {name}={value}: {}",
                    lib.error_text(rc)
                ))));
            }
        }
        // SAFETY: valid, not yet initialized handle.
        let rc = unsafe { (lib.initialize)(handle.0.as_ptr()) };
        if rc < 0 {
            return Err(destroy(MediaError::Video(format!(
                "mpv_initialize: {}",
                lib.error_text(rc)
            ))));
        }
        for (id, name, format) in OBSERVED {
            // SAFETY: valid handle, static C string.
            unsafe { (lib.observe_property)(handle.0.as_ptr(), id, name.as_ptr(), format) };
        }

        let shared = Arc::new(Shared {
            signals: Mutex::new(Signals {
                events: true,
                ..Signals::default()
            }),
            cond: Condvar::new(),
            state: Mutex::new(PlaybackState {
                muted: options.muted,
                volume: clamp_volume(options.volume),
                paused: options.paused,
                ..PlaybackState::default()
            }),
            mailbox: FrameMailbox::new(),
            frame_listener: Mutex::new(None),
            state_listener: Mutex::new(None),
        });

        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<Result<(), MediaError>>(1);
        let worker = {
            let shared = Arc::clone(&shared);
            let options = options.clone();
            std::thread::Builder::new()
                .name("mpv-player".into())
                .spawn(move || worker_main(lib, handle, shared, options, ready_tx))
                .map_err(|e| destroy(MediaError::Video(format!("spawn mpv worker: {e}"))))?
        };
        match ready_rx.recv() {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                let _ = worker.join();
                return Err(e);
            }
            Err(_) => {
                let _ = worker.join();
                return Err(MediaError::Video("mpv worker exited during setup".into()));
            }
        }

        Ok(Self {
            lib,
            handle,
            shared,
            options,
            worker: Some(worker),
        })
    }

    pub fn options(&self) -> &PlayerOptions {
        &self.options
    }

    /// Registers a callback fired on the worker thread whenever [`Self::state`] changes.
    pub fn set_state_listener(&self, listener: Option<StateListener>) {
        *lock(&self.shared.state_listener) = listener;
    }

    /// The newest rendered frame even if already taken.
    pub fn latest_frame(&self) -> Option<VideoFrame> {
        self.shared.mailbox.latest()
    }

    /// Staging buffers retained by this player (always `<= 2`).
    pub fn retained_frame_buffers(&self) -> usize {
        self.shared.mailbox.retained_buffers()
    }

    /// Tears mpv down and waits for the worker to finish.
    pub fn shutdown(mut self) {
        self.shared.signal(|s| s.quit = true);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }

    fn check(&self, what: &str, rc: c_int) -> Result<(), MediaError> {
        if rc < 0 {
            Err(MediaError::Video(format!(
                "{what}: {}",
                self.lib.error_text(rc)
            )))
        } else {
            Ok(())
        }
    }

    fn command(&self, args: &[&str]) -> Result<(), MediaError> {
        let owned = args
            .iter()
            .map(|a| cstring(a))
            .collect::<Result<Vec<_>, _>>()?;
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(ptr::null());
        // SAFETY: valid handle; NULL-terminated array of C strings copied by mpv during the call.
        let rc = unsafe { (self.lib.command_async)(self.handle.0.as_ptr(), 0, ptrs.as_mut_ptr()) };
        self.check(args.first().copied().unwrap_or("command"), rc)
    }

    fn set_property<T>(&self, name: &CStr, format: c_int, mut value: T) -> Result<(), MediaError> {
        // SAFETY: valid handle; `value` has the C type `format` names and is copied during the call.
        let rc = unsafe {
            (self.lib.set_property_async)(
                self.handle.0.as_ptr(),
                0,
                name.as_ptr(),
                format,
                (&raw mut value).cast::<c_void>(),
            )
        };
        self.check(&name.to_string_lossy(), rc)
    }

    fn set_flag(&self, name: &CStr, value: bool) -> Result<(), MediaError> {
        self.set_property(name, ffi::FORMAT_FLAG, c_int::from(value))
    }
}

impl Drop for MpvPlayer {
    fn drop(&mut self) {
        // The worker frees the render context and destroys the handle; don't wait for it here.
        self.shared.signal(|s| s.quit = true);
    }
}

impl VideoPlayerBackend for MpvPlayer {
    fn load(&self, source: &str) -> Result<(), MediaError> {
        self.command(&["loadfile", source, "replace"])
    }

    fn stop(&self) -> Result<(), MediaError> {
        self.command(&["stop"])?;
        self.shared.mailbox.clear();
        Ok(())
    }

    fn set_paused(&self, paused: bool) -> Result<(), MediaError> {
        self.set_flag(c"pause", paused)
    }

    fn set_muted(&self, muted: bool) -> Result<(), MediaError> {
        self.set_flag(c"mute", muted)
    }

    fn set_volume(&self, volume: f64) -> Result<(), MediaError> {
        let v = clamp_volume(volume);
        // Reflect immediately so consecutive wheel steps compound before mpv echoes the change.
        lock(&self.shared.state).volume = v;
        self.set_property(c"volume", ffi::FORMAT_DOUBLE, v)
    }

    fn set_looping(&self, looping: bool) -> Result<(), MediaError> {
        let v = cstring(if looping { "inf" } else { "no" })?;
        self.set_property(c"loop-file", ffi::FORMAT_STRING, v.as_ptr())
    }

    fn seek(&self, secs: f64, mode: SeekMode) -> Result<(), MediaError> {
        if !secs.is_finite() {
            return Err(MediaError::Video(format!("invalid seek target {secs}")));
        }
        let target = if mode == SeekMode::Absolute {
            secs.max(0.0)
        } else {
            secs
        };
        self.command(&["seek", &format!("{target:.6}"), mode.mpv_flag()])
    }

    fn state(&self) -> PlaybackState {
        lock(&self.shared.state).clone()
    }

    fn take_frame(&self) -> Option<VideoFrame> {
        self.shared.mailbox.take()
    }

    fn set_frame_listener(&self, listener: Option<PlayerCallback>) {
        *lock(&self.shared.frame_listener) = listener;
    }
}

fn cstring(s: &str) -> Result<CString, MediaError> {
    CString::new(s).map_err(|_| MediaError::Video(format!("string contains NUL: {s:?}")))
}

fn worker_main(
    lib: &'static LibMpv,
    handle: Handle,
    shared: Arc<Shared>,
    options: PlayerOptions,
    ready: std::sync::mpsc::SyncSender<Result<(), MediaError>>,
) {
    let h = handle.0.as_ptr();
    let shared_ptr = Arc::as_ptr(&shared) as *mut c_void;

    // The render context must be created, used and freed on this one thread.
    let render = if options.video {
        let mut ctx: *mut MpvRenderContext = ptr::null_mut();
        let mut params = [
            MpvRenderParam {
                kind: ffi::RENDER_PARAM_API_TYPE,
                data: ffi::RENDER_API_TYPE_SW.as_ptr() as *mut c_void,
            },
            MpvRenderParam {
                kind: ffi::RENDER_PARAM_INVALID,
                data: ptr::null_mut(),
            },
        ];
        // SAFETY: valid handle; params array is terminated and outlives the call.
        let rc = unsafe { (lib.render_context_create)(&mut ctx, h, params.as_mut_ptr()) };
        match NonNull::new(ctx) {
            Some(ctx) if rc >= 0 => {
                // SAFETY: valid context; `shared` outlives it (freed below before we return).
                unsafe {
                    (lib.render_context_set_update_callback)(
                        ctx.as_ptr(),
                        Some(on_render_update),
                        shared_ptr,
                    )
                };
                Some(RenderCtx(ctx))
            }
            _ => {
                let _ = ready.send(Err(MediaError::Video(format!(
                    "mpv_render_context_create(sw): {}",
                    lib.error_text(rc)
                ))));
                // SAFETY: the handle is unused by anyone else after a failed setup.
                unsafe { (lib.terminate_destroy)(h) };
                return;
            }
        }
    } else {
        None
    };
    // SAFETY: valid handle; `shared` outlives the registration (cleared before destroy).
    unsafe { (lib.set_wakeup_callback)(h, Some(on_mpv_wakeup), shared_ptr) };
    let _ = ready.send(Ok(()));

    let mut core_alive = true;
    loop {
        let signals = {
            let mut s = lock(&shared.signals);
            while !(s.events || s.render || s.quit) {
                s = shared.cond.wait(s).unwrap_or_else(PoisonError::into_inner);
            }
            std::mem::take(&mut *s)
        };
        if signals.quit {
            break;
        }
        if core_alive && signals.events {
            core_alive = drain_events(lib, h, &shared);
        }
        if let Some(ctx) = &render
            && signals.render
        {
            // SAFETY: valid context, used only on this thread.
            let flags = unsafe { (lib.render_context_update)(ctx.0.as_ptr()) };
            if flags & ffi::RENDER_UPDATE_FRAME != 0 {
                // Size changes are announced as property events right before the first frame.
                if core_alive {
                    core_alive = drain_events(lib, h, &shared);
                }
                render_frame(lib, ctx, &shared, &options);
            }
        }
    }

    // SAFETY: teardown order required by mpv: unregister callbacks, free the render context,
    // then destroy the core. Nothing else uses these pointers any more.
    unsafe {
        if let Some(ctx) = render {
            (lib.render_context_set_update_callback)(ctx.0.as_ptr(), None, ptr::null_mut());
            (lib.render_context_free)(ctx.0.as_ptr());
        }
        (lib.set_wakeup_callback)(h, None, ptr::null_mut());
        (lib.terminate_destroy)(h);
    }
}

/// Processes all queued mpv events. Returns `false` once the core has shut down.
fn drain_events(lib: &LibMpv, h: *mut MpvHandle, shared: &Shared) -> bool {
    let mut changed = false;
    let mut alive = true;
    loop {
        // SAFETY: valid handle; a zero timeout never blocks. The event stays valid until the
        // next mpv_wait_event call on this handle, which only this thread makes.
        let ev: &MpvEvent = unsafe { &*(lib.wait_event)(h, 0.0) };
        match ev.event_id {
            ffi::EVENT_NONE => break,
            ffi::EVENT_SHUTDOWN => {
                lock(&shared.state).error = Some("mpv core shut down".into());
                changed = true;
                alive = false;
                break;
            }
            id => changed |= apply_event(lib, id, ev, &mut lock(&shared.state)),
        }
    }
    if changed {
        let listener = lock(&shared.state_listener).clone();
        if let Some(listener) = listener {
            let snapshot = lock(&shared.state).clone();
            listener(&snapshot);
        }
    }
    alive
}

fn apply_event(lib: &LibMpv, id: c_int, ev: &MpvEvent, st: &mut PlaybackState) -> bool {
    match id {
        ffi::EVENT_PROPERTY_CHANGE => {
            // SAFETY: PROPERTY_CHANGE events carry an `mpv_event_property`.
            let prop = unsafe { &*(ev.data as *const ffi::MpvEventProperty) };
            apply_property(ev.reply_userdata, prop, st);
        }
        ffi::EVENT_FILE_LOADED => {
            st.loaded = true;
            st.loads += 1;
            st.error = None;
        }
        ffi::EVENT_START_FILE => {
            st.loaded = false;
        }
        ffi::EVENT_END_FILE => {
            st.loaded = false;
            // SAFETY: END_FILE events carry an `mpv_event_end_file`.
            let end = unsafe { &*(ev.data as *const ffi::MpvEventEndFile) };
            if end.reason == ffi::END_FILE_REASON_ERROR {
                st.error = Some(format!("playback failed: {}", lib.error_text(end.error)));
            }
        }
        ffi::EVENT_PLAYBACK_RESTART => st.restarts += 1,
        ffi::EVENT_COMMAND_REPLY | ffi::EVENT_SET_PROPERTY_REPLY if ev.error < 0 => {
            st.error = Some(lib.error_text(ev.error));
        }
        _ => return false,
    }
    true
}

fn apply_property(id: u64, prop: &ffi::MpvEventProperty, st: &mut PlaybackState) {
    let available = prop.format != ffi::FORMAT_NONE && !prop.data.is_null();
    // SAFETY (all reads below): mpv sets `data` to a value of the observed format when available.
    let double = || available.then(|| unsafe { *(prop.data as *const f64) });
    let flag = || available && unsafe { *(prop.data as *const c_int) } != 0;
    let int = || {
        if available {
            u32::try_from(unsafe { *(prop.data as *const i64) }).unwrap_or(0)
        } else {
            0
        }
    };
    match id {
        P_TIME_POS => st.position = double(),
        P_DURATION => st.duration = double(),
        P_PAUSE => st.paused = flag(),
        P_CACHE_PAUSE => st.buffering = flag(),
        P_SEEKING => st.seeking = flag(),
        P_MUTE => st.muted = flag(),
        P_VOLUME => {
            if let Some(v) = double() {
                st.volume = clamp_volume(v);
            }
        }
        P_DWIDTH => st.width = int(),
        P_DHEIGHT => st.height = int(),
        P_HWDEC => {
            st.hwdec_current = available.then(|| {
                let s = unsafe { *(prop.data as *const *const c_char) };
                if s.is_null() {
                    String::new()
                } else {
                    unsafe { CStr::from_ptr(s) }.to_string_lossy().into_owned()
                }
            });
        }
        _ => {}
    }
}

fn render_frame(lib: &LibMpv, ctx: &RenderCtx, shared: &Shared, options: &PlayerOptions) {
    let (w, h) = {
        let st = lock(&shared.state);
        fit_frame_size(st.width, st.height, options.max_frame_size)
    };
    let (Ok(cw), Ok(ch)) = (c_int::try_from(w), c_int::try_from(h)) else {
        return;
    };
    if w == 0 || h == 0 {
        return;
    }
    let stride = w as usize * 4;
    let mut buf = shared.mailbox.acquire(stride * h as usize);
    if !(buf.as_ptr() as usize).is_multiple_of(4) {
        // mpv requires 4-byte pixel alignment; system allocators always provide it.
        shared.mailbox.release(buf);
        return;
    }

    let mut size = [cw, ch];
    let mut stride_param = stride;
    let mut block: c_int = 0;
    let mut params = [
        MpvRenderParam {
            kind: ffi::RENDER_PARAM_SW_SIZE,
            data: size.as_mut_ptr().cast(),
        },
        MpvRenderParam {
            kind: ffi::RENDER_PARAM_SW_FORMAT,
            data: options.pixel_format.mpv_sw_format().as_ptr() as *mut c_void,
        },
        MpvRenderParam {
            kind: ffi::RENDER_PARAM_SW_STRIDE,
            data: (&raw mut stride_param).cast(),
        },
        MpvRenderParam {
            kind: ffi::RENDER_PARAM_SW_POINTER,
            data: buf.as_mut_ptr().cast(),
        },
        // Render immediately; frame timing comes from the update callback, not from blocking.
        MpvRenderParam {
            kind: ffi::RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
            data: (&raw mut block).cast(),
        },
        MpvRenderParam {
            kind: ffi::RENDER_PARAM_INVALID,
            data: ptr::null_mut(),
        },
    ];
    // SAFETY: valid context on its owning thread; every param points at live data sized as
    // documented (`buf` holds exactly `stride * h` bytes with no trailing padding needed).
    let rc = unsafe { (lib.render_context_render)(ctx.0.as_ptr(), params.as_mut_ptr()) };
    if rc < 0 {
        shared.mailbox.release(buf);
        lock(&shared.state).error = Some(format!("render: {}", lib.error_text(rc)));
        return;
    }
    // SAFETY: valid context on its owning thread.
    unsafe { (lib.render_context_report_swap)(ctx.0.as_ptr()) };

    force_opaque(&mut buf);
    shared.mailbox.publish(buf, w, h, options.pixel_format);
    lock(&shared.state).frames_rendered += 1;
    let listener = lock(&shared.frame_listener).clone();
    if let Some(listener) = listener {
        listener();
    }
}
