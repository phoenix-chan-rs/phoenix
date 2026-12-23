<p align="center">
  <img src="crates/phoenix-gui/assets/icon-256.png" alt="Phoenix icon" width="96" height="96">
</p>

<h1 align="center">Phoenix</h1>

<p align="center">
  A fast, native desktop 4chan client written in Rust with
  <a href="https://github.com/TuxedoTako/4chan-xt">4chan XT</a> feature parity —
  GPU-rendered with <a href="https://github.com/zed-industries/zed/tree/main/crates/gpui">GPUI</a>
  and hardware-accelerated video playback via <code>libmpv</code>.
</p>

---

## What Phoenix Does

Phoenix brings the full 4chan X / 4chan XT browsing workflow into a lightweight native Windows desktop application instead of a browser tab:

- **Fast GPU-rendered interface** — Built on Zed's GPUI (DirectX 11 + DirectWrite on Windows) with virtualized catalog and thread views, ~76 MB idle memory usage, and high-FPS scrolling even in media-heavy threads.
- **Multi-tab browsing & navigation** — Tab strip with drag-to-reorder, middle-click open/close, `Ctrl+Shift+T` tab restore, per-tab back/forward history with scroll restoration, session persistence across restarts, custom XT `boardnav` syntax, board switcher (`Ctrl+B`), and three built-in themes (**Tomorrow** dark default, **Yotsuba B**, and **Yotsuba**).
- **Rich thread reading & quotes** — Inline quote expansion, floating hover previews, quote threading (`Shift+T`), `(OP)` / `(Cross-thread)` / `(Dead)` / `(You)` markers, backlinks, unread divider line, read-position memory, auto-updating with adaptive backoff, and Windows taskbar unread badge.
- **Thread Watcher & desktop notifications** — Background polling across watched threads with per-thread unread and `(You)` counts, catalog page indicators, 404/archived status, auto-pruning, native Windows toast notifications, and an audio chime for replies to `(You)` or `notify` filter hits.
- **Native media pipeline & fullscreen gallery** — Async image/GIF decoding with a VRAM-budgeted LRU texture cache, background image prefetching, inline image/video expansion, hover previews in threads and catalogs, hardware-decoded WebM/MP4 playback via `libmpv` (`d3d11va`) including `[sound=URL]` audio sync, reverse image search ("Sauce") links, and a fullscreen gallery lightbox with zoom, pan, rotation, slideshow, and downloads.
- **4chan XT filtering, hiding & settings round-trip** — All 15 XT filter fields (`regex` engine with `fancy-regex` fallback for look-around/back-references), `▼` post & thread context menus, recursive reply hiding, poster-ID hiding, collapsible stubs, a live filter rule tester, 50+ customizable keyboard shortcuts, and 4chan X / 4chan XT JSON import & export.
- **Built-in archive support** — 4chan `/archive` browsing, automatic 404 Redirect to FoolFuuka archives (e.g. `desuarchive`, `archived.moe`, `palanq.win`), dead-quote resurrection & hover previews, and native in-app FoolFuuka search tabs.
- **Quick Reply, Oekaki & posting** — Floating Quick Reply with file pick, drag-and-drop, clipboard paste, a built-in Oekaki drawing canvas (plus *Edit image* from any post's `▼` menu), personas (`QR.personas`), per-board cooldown tracking, post deletion, and in-app 4chan captcha & sign-in support.

For a detailed feature-by-feature breakdown and measured benchmarks, see [docs/parity.md](docs/parity.md).

---

## Using the Release Candidate (v0.1.0 RC)

> **Platform:** The release candidate targets **Windows 10 / 11 (x64)** with a DirectX 11 GPU.
> **Optional runtime for posting:** Microsoft Edge WebView2 Runtime (pre-installed on Windows 11 and modern Windows 10) is used only when solving captchas, signing in, posting, or deleting posts; read-only browsing does not require it.

### Option 1: Portable ZIP (`phoenix-win64-portable.zip`)

1. Extract `phoenix-win64-portable.zip` to any folder (for example `C:\Tools\Phoenix\`).
2. Keep `phoenix.exe` and `libmpv-2.dll` together in the same directory.
3. Run `phoenix.exe`.

**Optional — Portable / isolated profile:**
By default Phoenix stores its SQLite database, media cache, and WebView2 cookies in `%APPDATA%\Phoenix`. The media cache is kept to about 1 GiB (the oldest files go first; files you save yourself are not touched). To test the release candidate without touching an existing profile (or to keep everything in the extracted folder), set `PHOENIX_DATA_DIR`:

```powershell
$env:PHOENIX_DATA_DIR = "C:\Tools\Phoenix\data"
.\phoenix.exe
```

**Optional — Desktop & Start Menu shortcuts (from a repo checkout):**

```powershell
./scripts/install-shortcuts.ps1 -Exe "C:\Tools\Phoenix\phoenix.exe"
```

Start Phoenix from the shortcut, then right-click its taskbar button and choose **Pin to taskbar** if desired.

### Option 2: Windows Installer (`phoenix-win64-setup.exe`)

If using the NSIS installer package, run `phoenix-win64-setup.exe`. It installs per-user into `%LOCALAPPDATA%\Programs\Phoenix` (no administrator privileges required), creates Start Menu and Desktop shortcuts, and registers a standard entry in Windows *Installed apps*.

### First Launch & Importing 4chan X / 4chan XT Settings

On first launch, Phoenix creates `%APPDATA%\Phoenix\phoenix.sqlite3`, loads the board list from 4chan's JSON API, and opens in the **Tomorrow** dark theme.

If you are coming from 4chan X or 4chan XT:

1. Press `Alt+O` (or click the gear icon in the header) to open **Settings**.
2. Go to **Import / Export** and import your 4chan X / XT `.json` backup.
3. Your filter rules, watched threads, hidden posts/threads, keybinds, custom `boardnav`, sauce links, and XT preferences will be applied immediately. You can also export back to XT-compatible JSON at any time.

### Posting, Captcha, and 4chan Sign-In

Posting is enabled by default and can be toggled at any time under **Settings → Posting and Captchas → Enable posting to 4chan**.

- **How it works:** `sys.4chan.org` rejects direct non-browser HTTP requests (`403 Forbidden` via Cloudflare). Phoenix does **not** bypass Cloudflare or auto-solve captchas. Instead, Quick Reply hosts a hidden Edge WebView2 child window on the active thread's `boards.4chan.org` page:
  - Clicking **Get Captcha** loads 4chan's official captcha frame and displays the challenge inside Quick Reply for you to solve manually (supports dragging the slider, clicking `◀` / `▶`, arrow keys, and scroll wheel).
  - If Cloudflare presents a verification check, or if 4chan asks you to sign in / verify your email or 4chan Pass (`sys.4chan.org/signin`), the check or sign-in page is displayed right inside Quick Reply for you to complete interactively.
  - Submitting a reply, creating a thread, or deleting a post sends the form through that same browser session. Cookies (such as Cloudflare clearance, email verification, or 4chan Pass) persist in `<data dir>\webview`.
- **Disable posting for read-only use:** Uncheck **Enable posting to 4chan** in Settings to prevent Phoenix from sending any captcha, post, or deletion requests.

### Essential Keyboard Shortcuts

All 50+ shortcuts can be viewed and rebound in **Settings → Keybinds** (press-to-record).

| Action | Default Key |
| --- | --- |
| New tab / Close tab / Reopen closed tab | `Ctrl+T` / `Ctrl+W` / `Ctrl+Shift+T` |
| Switch tabs / Jump to tab 1–9 | `Ctrl+Tab` / `Ctrl+1`–`9` |
| Back / Forward in tab history | `Alt+Left` / `Alt+Right` (or mouse Back/Forward) |
| Top / Bottom of page | `Home` / `End` |
| Toggle full board list | `Ctrl+B` |
| Open Settings | `Alt+O` |
| Open Quick Reply (empty / quoting selected post) | `Q` / `Shift+Q` |
| Submit Quick Reply | `Ctrl+Enter` |
| Refresh catalog or update thread | `R` |
| Watch / unwatch thread | `W` |
| Toggle Thread Watcher panel | `T` |
| Expand selected image / Expand all images | `Shift+E` / `E` |
| Open / close fullscreen Gallery | `G` (`Left`/`Right` to navigate, `Esc` to close) |
| Toggle quote threading | `Shift+T` |
| Close topmost dialog / overlay | `Esc` |

### Release Candidate Notes

- **Feedback & testing safety:** To test without modifying your main database, launch with `PHOENIX_DATA_DIR` pointing at a temporary folder.
- **Known gaps:** Multi-file Quick Reply dump lists, automatic long-post splitting, infinite/all-pages board index modes, per-board `selectedArchives` overrides, and updater audio beeps are not yet implemented (see [docs/parity.md](docs/parity.md)).
- **Video fallback:** If `libmpv-2.dll` is missing next to `phoenix.exe`, Phoenix still starts and browses normally, displaying a message on video posts instead of crashing.

---

## Codebase & Architecture

Phoenix is organized as an 8-crate Rust workspace (Edition 2024) separating UI-agnostic core logic, media decoding, network clients, and the GPU frontend:

```text
phoenix/
├── crates/
│   ├── phoenix-gui/   Native desktop app (builds phoenix.exe): GPUI views, tabs,
│   │                  catalog, index, threads, gallery, Quick Reply, Oekaki,
│   │                  settings modal, watcher panel, Windows OS integration,
│   │                  and optional Edge WebView2 posting bridge
│   ├── app-core/      UI-agnostic services: 4chan API orchestration, SQLite
│   │                  persistence, comment HTML AST parser, quote graph,
│   │                  4chan XT config/hotkeys/sauce/linkify, watcher poller
│   ├── media-engine/  Async HTTP fetch & disk cache, rayon image/GIF decoder
│   │                  pool, VRAM-budgeted LRU texture cache, viewport-aware
│   │                  animation scheduler, prefetcher, runtime libmpv loader
│   ├── chan-api/      4chan JSON API client (a.4cdn.org) with conditional
│   │                  If-Modified-Since caching, models, and posting/captcha forms
│   ├── archive/       FoolFuuka archive client (thread fetch, post lookup,
│   │                  dead-quote resurrection, full-text search, failover)
│   ├── filters/       4chan X / XT 15-field filter engine (regex + fancy-regex
│   │                  fallback) and XT JSON settings importer
│   ├── storage/       WAL-mode SQLite store (settings, watched threads, filters,
│   │                  read state, own posts, hidden posts/threads/IDs, cache)
│   └── linkinfo/      Rate-limited metadata/title fetcher for linkified URLs
├── scripts/           Check, libmpv fetch, Windows packaging, installer, shortcuts
└── docs/              4chan XT feature reference and parity status
```

### Runtime Data & Environment Variables

| Variable | Purpose |
| --- | --- |
| `PHOENIX_DATA_DIR` | Override the data directory (default: `%APPDATA%\Phoenix`). |
| `PHOENIX_LIBMPV_DIR` | Explicit directory containing `libmpv-2.dll` (otherwise searched beside `phoenix.exe`, then `vendor/libmpv/`, then system `PATH`). |
| `PHOENIX_POST_ENDPOINT` | Development only: loopback `http://127.0.0.1:<port>` mock endpoint for `sys.4chan.org` (overrides real posting). |
| `PHOENIX_MOCK_CLOUDFLARE` | Set to `1` alongside `mock_sys` to simulate a Cloudflare interstitial in front of the mock captcha. |
| `PHOENIX_FRAME_LOG` | Set to `1` to log frame timing and media stats to stderr (debug builds). |

---

## Building from Source (Windows)

### Prerequisites

- **Rust stable `1.100` or newer** (`x86_64-pc-windows-msvc` toolchain; required by `gpui = "=0.3.0"` and Rust 2024 edition)
- **Visual Studio 2022 Build Tools** (Desktop development with C++ workload — `cl.exe` & Windows SDK)
- **libmpv** (for video playback): fetched automatically via script below
- **NSIS (`makensis`)** *(optional)*: only needed if building the `.exe` installer via `-Installer`

### Setup & Build Commands

```powershell
# 1. Fetch pinned, SHA-256-verified libmpv into vendor/libmpv/ (gitignored)
powershell -ExecutionPolicy Bypass -File scripts/fetch-libmpv.ps1

# 2. Run in debug mode (with console logging)
cargo run -p phoenix-gui

# 3. Build optimized release binary (target\release\phoenix.exe, no console window)
cargo build --release -p phoenix-gui

# 4. Run formatting, clippy (-D warnings), and the full workspace test suite
./scripts/check.ps1

# 5. Package release candidate (dist\phoenix-win64\ + dist\phoenix-win64-portable.zip)
./scripts/package.ps1
#    Add -Installer to also build dist\phoenix-win64-setup.exe with NSIS

# 6. Create Desktop & Start Menu shortcuts (defaults to target\release\phoenix.exe)
./scripts/install-shortcuts.ps1

# 7. Clean Cargo build output (add -Dist to also remove dist/)
./scripts/clean.ps1
```

### Testing Posting Locally Without Touching 4chan

Run the bundled mock `sys.4chan.org` server in one terminal:

```powershell
cargo run -p phoenix-gui --example mock_sys
```

Then start Phoenix pointed at the loopback mock in another terminal:

```powershell
$env:PHOENIX_POST_ENDPOINT = "http://127.0.0.1:8787"
cargo run -p phoenix-gui
```

Comment markers such as `[mock:ban]`, `[mock:cooldown]`, `[mock:error]`, and `[mock:cloudflare]` exercise error states locally, and `PHOENIX_MOCK_CLOUDFLARE=1` puts a simulated Cloudflare check in front of the mock captcha.

---

## License

Phoenix is licensed under the **MIT License** — see [LICENSE](LICENSE).

For third-party attributions and licensing (including **4chan XT**, **GPUI**, and the **libmpv / FFmpeg** DLL bundled in Windows release packages), see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
