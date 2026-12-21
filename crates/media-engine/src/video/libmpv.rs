//! Runtime loader for the `libmpv` shared library and the small slice of its C API we use.
//!
//! `libmpv-2.dll` is loaded with [`libloading`] at first use instead of being linked at build
//! time. The vendored package ships only a MinGW import library (`libmpv.dll.a`), which MSVC
//! `link.exe` cannot reliably consume; loading at runtime needs no import library, keeps the
//! workspace building (and every non-video test running) on machines without the DLL, and lets the
//! GUI degrade to "video unavailable" instead of failing to start.
//!
//! The declarations below are hand-written from the vendored `include/mpv/client.h` (client API
//! 2.x) and `render.h`. Only plain C types cross the boundary.
//!
//! ## Where the DLL is looked up (first hit wins)
//!
//! 1. `PHOENIX_LIBMPV_DIR` — if set, **only** `<dir>/libmpv-2.dll` is tried.
//! 2. Next to the running executable (how release packages ship it).
//! 3. `vendor/libmpv/` in any ancestor of the running executable or current working directory
//!    (covers `target/debug`, `target/release`, tests, and git worktrees without baking any
//!    compile-time source path into the binary). The folder is gitignored and provided by
//!    `scripts/fetch-libmpv.ps1`.
//! 4. The bare file name, resolved by the OS loader's normal search path.

use std::ffi::{CStr, c_char, c_int, c_ulong, c_void};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use crate::MediaError;

/// Environment variable naming the directory that contains the libmpv shared library.
pub const LIBMPV_DIR_ENV: &str = "PHOENIX_LIBMPV_DIR";

/// File name of the libmpv shared library on this platform.
#[cfg(windows)]
pub const LIBMPV_FILE_NAME: &str = "libmpv-2.dll";
#[cfg(target_os = "macos")]
pub const LIBMPV_FILE_NAME: &str = "libmpv.2.dylib";
#[cfg(all(unix, not(target_os = "macos")))]
pub const LIBMPV_FILE_NAME: &str = "libmpv.so.2";

/// Opaque `mpv_handle`.
pub(crate) type MpvHandle = c_void;
/// Opaque `mpv_render_context`.
pub(crate) type MpvRenderContext = c_void;

// mpv_format
pub(crate) const FORMAT_NONE: c_int = 0;
pub(crate) const FORMAT_STRING: c_int = 1;
pub(crate) const FORMAT_FLAG: c_int = 3;
pub(crate) const FORMAT_INT64: c_int = 4;
pub(crate) const FORMAT_DOUBLE: c_int = 5;

// mpv_event_id
pub(crate) const EVENT_NONE: c_int = 0;
pub(crate) const EVENT_SHUTDOWN: c_int = 1;
pub(crate) const EVENT_SET_PROPERTY_REPLY: c_int = 4;
pub(crate) const EVENT_COMMAND_REPLY: c_int = 5;
pub(crate) const EVENT_START_FILE: c_int = 6;
pub(crate) const EVENT_END_FILE: c_int = 7;
pub(crate) const EVENT_FILE_LOADED: c_int = 8;
pub(crate) const EVENT_PLAYBACK_RESTART: c_int = 21;
pub(crate) const EVENT_PROPERTY_CHANGE: c_int = 22;

// mpv_end_file_reason
pub(crate) const END_FILE_REASON_ERROR: c_int = 4;

// mpv_render_param_type
pub(crate) const RENDER_PARAM_INVALID: c_int = 0;
pub(crate) const RENDER_PARAM_API_TYPE: c_int = 1;
pub(crate) const RENDER_PARAM_BLOCK_FOR_TARGET_TIME: c_int = 12;
pub(crate) const RENDER_PARAM_SW_SIZE: c_int = 17;
pub(crate) const RENDER_PARAM_SW_FORMAT: c_int = 18;
pub(crate) const RENDER_PARAM_SW_STRIDE: c_int = 19;
pub(crate) const RENDER_PARAM_SW_POINTER: c_int = 20;

/// `MPV_RENDER_API_TYPE_SW`.
pub(crate) const RENDER_API_TYPE_SW: &CStr = c"sw";
/// `MPV_RENDER_UPDATE_FRAME`.
pub(crate) const RENDER_UPDATE_FRAME: u64 = 1;

#[repr(C)]
pub(crate) struct MpvEvent {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

#[repr(C)]
pub(crate) struct MpvEventProperty {
    pub name: *const c_char,
    pub format: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub(crate) struct MpvEventEndFile {
    pub reason: c_int,
    pub error: c_int,
    pub playlist_entry_id: i64,
    pub playlist_insert_id: i64,
    pub playlist_insert_num_entries: c_int,
}

#[repr(C)]
pub(crate) struct MpvRenderParam {
    pub kind: c_int,
    pub data: *mut c_void,
}

type WakeupCallback = unsafe extern "C" fn(*mut c_void);

/// Function table resolved from the loaded library. The `Library` is kept alive for the life of
/// the process (it is stored in a `static`), so the copied function pointers never dangle.
pub(crate) struct LibMpv {
    _lib: libloading::Library,
    pub path: PathBuf,
    pub api_version: c_ulong,
    pub error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    pub create: unsafe extern "C" fn() -> *mut MpvHandle,
    pub initialize: unsafe extern "C" fn(*mut MpvHandle) -> c_int,
    pub terminate_destroy: unsafe extern "C" fn(*mut MpvHandle),
    pub set_option_string:
        unsafe extern "C" fn(*mut MpvHandle, *const c_char, *const c_char) -> c_int,
    pub command_async: unsafe extern "C" fn(*mut MpvHandle, u64, *mut *const c_char) -> c_int,
    pub set_property_async:
        unsafe extern "C" fn(*mut MpvHandle, u64, *const c_char, c_int, *mut c_void) -> c_int,
    pub observe_property: unsafe extern "C" fn(*mut MpvHandle, u64, *const c_char, c_int) -> c_int,
    pub wait_event: unsafe extern "C" fn(*mut MpvHandle, f64) -> *mut MpvEvent,
    pub set_wakeup_callback:
        unsafe extern "C" fn(*mut MpvHandle, Option<WakeupCallback>, *mut c_void),
    pub render_context_create: unsafe extern "C" fn(
        *mut *mut MpvRenderContext,
        *mut MpvHandle,
        *mut MpvRenderParam,
    ) -> c_int,
    pub render_context_set_update_callback:
        unsafe extern "C" fn(*mut MpvRenderContext, Option<WakeupCallback>, *mut c_void),
    pub render_context_update: unsafe extern "C" fn(*mut MpvRenderContext) -> u64,
    pub render_context_render:
        unsafe extern "C" fn(*mut MpvRenderContext, *mut MpvRenderParam) -> c_int,
    pub render_context_report_swap: unsafe extern "C" fn(*mut MpvRenderContext),
    pub render_context_free: unsafe extern "C" fn(*mut MpvRenderContext),
}

impl LibMpv {
    fn open(path: &Path) -> Result<Self, String> {
        // SAFETY: loading libmpv runs its DLL initializers, which have no preconditions.
        let lib = unsafe { libloading::Library::new(path) }
            .map_err(|e| format!("{}: {e}", path.display()))?;

        macro_rules! sym {
            ($name:literal) => {{
                // SAFETY: the symbol's type matches the C prototype in the vendored mpv headers.
                let s = unsafe { lib.get(concat!($name, "\0").as_bytes()) }
                    .map_err(|e| format!("{}: missing `{}`: {e}", path.display(), $name))?;
                *s
            }};
        }

        let client_api_version: unsafe extern "C" fn() -> c_ulong = sym!("mpv_client_api_version");
        // SAFETY: no preconditions.
        let api_version = unsafe { client_api_version() };
        if api_version >> 16 != 2 {
            return Err(format!(
                "{}: unsupported mpv client API {}.{} (need 2.x)",
                path.display(),
                api_version >> 16,
                api_version & 0xffff
            ));
        }

        Ok(Self {
            path: path.to_path_buf(),
            api_version,
            error_string: sym!("mpv_error_string"),
            create: sym!("mpv_create"),
            initialize: sym!("mpv_initialize"),
            terminate_destroy: sym!("mpv_terminate_destroy"),
            set_option_string: sym!("mpv_set_option_string"),
            command_async: sym!("mpv_command_async"),
            set_property_async: sym!("mpv_set_property_async"),
            observe_property: sym!("mpv_observe_property"),
            wait_event: sym!("mpv_wait_event"),
            set_wakeup_callback: sym!("mpv_set_wakeup_callback"),
            render_context_create: sym!("mpv_render_context_create"),
            render_context_set_update_callback: sym!("mpv_render_context_set_update_callback"),
            render_context_update: sym!("mpv_render_context_update"),
            render_context_render: sym!("mpv_render_context_render"),
            render_context_report_swap: sym!("mpv_render_context_report_swap"),
            render_context_free: sym!("mpv_render_context_free"),
            _lib: lib,
        })
    }

    /// Human-readable text for an mpv error code.
    pub fn error_text(&self, code: c_int) -> String {
        // SAFETY: mpv_error_string returns a static NUL-terminated string for any code.
        let p = unsafe { (self.error_string)(code) };
        if p.is_null() {
            return format!("mpv error {code}");
        }
        // SAFETY: non-null static C string.
        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
    }
}

/// Candidate library paths in lookup order (see the module docs).
pub fn libmpv_search_paths() -> Vec<PathBuf> {
    if let Some(dir) = std::env::var_os(LIBMPV_DIR_ENV).filter(|d| !d.is_empty()) {
        return vec![PathBuf::from(dir).join(LIBMPV_FILE_NAME)];
    }
    let mut out = Vec::new();
    let vendor = Path::new("vendor").join("libmpv").join(LIBMPV_FILE_NAME);
    if let Some(dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        out.push(dir.join(LIBMPV_FILE_NAME));
        for ancestor in dir.ancestors() {
            let candidate = ancestor.join(&vendor);
            if candidate.is_file() && !out.contains(&candidate) {
                out.push(candidate);
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors() {
            let candidate = ancestor.join(&vendor);
            if candidate.is_file() && !out.contains(&candidate) {
                out.push(candidate);
            }
        }
    }
    out.push(PathBuf::from(LIBMPV_FILE_NAME));
    out
}

static LIBMPV: OnceLock<Result<LibMpv, String>> = OnceLock::new();

/// The process-wide libmpv function table, loading the library on first use.
pub(crate) fn libmpv() -> Result<&'static LibMpv, MediaError> {
    LIBMPV
        .get_or_init(|| {
            let mut errors = Vec::new();
            for path in libmpv_search_paths() {
                // Skip absolute candidates that don't exist; the bare file name goes to the loader.
                if path.is_absolute() && !path.is_file() {
                    errors.push(format!("{}: not found", path.display()));
                    continue;
                }
                match LibMpv::open(&path) {
                    Ok(lib) => return Ok(lib),
                    Err(e) => errors.push(e),
                }
            }
            Err(format!(
                "libmpv not available (set {LIBMPV_DIR_ENV} or run scripts/fetch-libmpv.ps1): {}",
                errors.join("; ")
            ))
        })
        .as_ref()
        .map_err(|e| MediaError::Video(e.clone()))
}

/// Whether libmpv can be loaded on this machine (callers use this to hide video features or
/// skip DLL-dependent tests).
pub fn libmpv_available() -> bool {
    libmpv().is_ok()
}

/// Path and client API version (`major << 16 | minor`) of the loaded libmpv.
pub fn libmpv_info() -> Result<(PathBuf, u32), MediaError> {
    let lib = libmpv()?;
    // `c_ulong` is `u32` on Windows but `u64` on other platforms.
    #[allow(clippy::unnecessary_cast)]
    let api = lib.api_version as u32;
    Ok((lib.path.clone(), api))
}
