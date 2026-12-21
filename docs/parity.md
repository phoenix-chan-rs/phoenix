# Phoenix vs 4chan XT: feature parity

Reference: [4chan-xt-features.md](4chan-xt-features.md) (4chan XT v2.24.2).
Applies to the pure-Rust native desktop client (`crates/phoenix-gui`, `crates/app-core`, `crates/media-engine`).

| # | Feature group | Phoenix status | Crate / module |
|---|---|---|---|
| 1 | Quick Reply: reply, new thread, quote on post-number click, file attach (pick / drag / clipboard paste), spoiler, name / options / subject, sage, cooldowns, error handling | Done (enabled by default; toggleable in Settings → Posting and Captchas → *Enable posting to 4chan*; mock-testable via `PHOENIX_POST_ENDPOINT`) | `chan-api`, `phoenix-gui/src/quick_reply.rs`, `phoenix-gui/src/qr_model.rs` |
| 2 | 4chan Captcha & Sign-in (solved by the user in the app) | Done (in-app slider / task captcha and interactive `sys.4chan.org` verification / Cloudflare check via a child Edge WebView2 on Windows, with cookies stored in `<data dir>\webview`) | `phoenix-gui/src/captcha.rs`, `phoenix-gui/src/captcha_web.rs` |
| 3 | `(You)` tracking: remember own posts, mark `(You)` quotes, `quotesYou` highlight | Done | `storage`, `phoenix-gui/src/thread_view.rs` |
| 4 | Filters: all 15 XT fields including `email` and `pass`, `boards:` / `exclude:` / `sfw` / `stub` / `highlight` / `top` / `notify` | Done (Rust `regex` with `fancy-regex` fallback for look-around / back-references) | `filters`, `chan-api` |
| 5 | Filter editor (list, quick add, enable/disable, inline edit, search, live test box, raw editor) | Done | `phoenix-gui/src/settings_modal.rs`, `app-core/src/filter_ui.rs` |
| 6 | Post & thread `▼` menu: Filter submenu, Hide post/thread/poster ID, Copy link, Archive links, Download, Report, Delete, Edit image | Done (Report opens 4chan's report page; Delete uses the QR's 4chan WebView2 session with deletion cooldown) | `phoenix-gui/src/post_menu.rs`, `phoenix-gui/src/shell/post_menu_host.rs` |
| 7 | Reply & thread hiding (stubs, recursive hiding, hide by poster ID, XT hidden import) | Done | `storage`, `phoenix-gui/src/thread_view.rs`, `phoenix-gui/src/catalog_view.rs` |
| 8 | Boards: `/boards.json` list, search/NSFW filter, favorites, custom XT `boardnav` syntax | Done (no drag reorder in favorites modal yet) | `phoenix-gui/src/boards_modal.rs`, `phoenix-gui/src/boardnav.rs` |
| 9 | Deleted post and closed/archived thread detection on update | Done | `app-core`, `phoenix-gui/src/thread_update.rs` |
| 10 | Paged board index view with thread expansion, filters, and hiding | Done (paged mode + Index/Catalog switch remembered as `Index Mode`; infinite / all-pages modes and index sorts not yet implemented) | `phoenix-gui/src/index_view.rs` |
| 11 | Unread line, unread count in window title & Windows taskbar badge, scroll to last read | Done | `app-core/src/unread.rs`, `phoenix-gui/src/thread_unread.rs`, `phoenix-gui/src/win_os.rs` |
| 12 | Keybinds (57 XT actions + 4 Phoenix actions, press-to-record editor, XT import) | Done (46 XT + 4 Phoenix actions active, including `fappeTyme`, `werkTyme`, and quick search; 11 browser-only / unsupported actions listed clearly in Settings) | `app-core/src/hotkeys.rs`, `phoenix-gui/src/shortcuts.rs` |
| 13 | Thread Watcher: background polling, per-thread unread & `(You)` counts, 404/archived tracking, sort, auto-prune, catalog page indicator | Done | `app-core/src/watcher_poll.rs`, `phoenix-gui/src/watcher_view.rs` |
| 14 | Desktop notifications & audio chime for replies to `(You)` and `notify` filters | Done (native WinRT Toast notifications + in-memory WAV chime on Windows) | `phoenix-gui/src/win_os.rs`, `phoenix-gui/src/shell/watcher_glue.rs` |
| 15 | Archives: 4chan `/archive` list, automatic 404 Redirect to FoolFuuka archives, dead-quote resurrection & hover previews, native FoolFuuka search tab | Done (`selectedArchives` per-board override not yet read; uses built-in per-board archive table) | `archive`, `phoenix-gui/src/archive_view.rs`, `phoenix-gui/src/archive_search_view.rs` |
| 16 | Quote features: quote threading, backlink formatting, `(OP)` / `(Cross-thread)` / `(Dead)` markers, hover previews, inline quotes | Done | `app-core/src/quotes.rs`, `phoenix-gui/src/quote_model.rs`, `phoenix-gui/src/post_view.rs` |
| 17 | Media: inline expansion, fit width/height, hover preview, spoilers, hardware-decoded WebM/MP4 via `libmpv`, sound posts (`[sound=URL]`), prefetching, fullscreen gallery (zoom, pan, rotate, slideshow, download) | Done | `media-engine`, `phoenix-gui/src/media_view.rs`, `phoenix-gui/src/gallery.rs` |
| 18 | Linkification, link titles (YouTube, Vimeo, SoundCloud, Streamable, Dailymotion, Gist, etc.), cover previews | Done (links open in the system browser; titles cached in SQLite with per-host rate limiting) | `linkinfo`, `app-core/src/links.rs` |
| 19 | Custom time formatting (`strftime` tokens), relative dates, file info formatting | Done | `app-core/src/format.rs` |
| 20 | Sauce / reverse image search links (file info + gallery, customizable XT `sauces` rules) | Done (`javascript:` sauce lines are ignored) | `app-core/src/sauce.rs` |
| 21 | Thread stats (replies, images, posters, page number, bump/image limit badges, last-page warning) | Done | `phoenix-gui/src/header.rs`, `phoenix-gui/src/thread_view.rs` |
| 22 | Personas (`QR.personas`), pasted filename, built-in Oekaki drawing editor & post-menu "Edit image" | Done (multi-file dump list and long-post splitting not implemented) | `phoenix-gui/src/quick_reply.rs`, `phoenix-gui/src/oekaki.rs` |
| 23 | Settings import/export (full 4chan X / 4chan XT JSON round-trip) | Done (all 176 XT boolean options preserved on round-trip; 18 browser-only options marked `n/a in desktop`) | `filters`, `app-core/src/xt_config.rs`, `phoenix-gui/src/settings_modal.rs` |
| 24 | Themes: Tomorrow (default dark), Yotsuba B, Yotsuba | Done | `phoenix-gui/src/theme.rs` |
| 25 | Multi-tab browsing: tab strip, drag reorder, middle-click open/close, per-tab history with scroll restoration, session restore on startup | Done | `app-core/src/tabs.rs`, `phoenix-gui/src/tab_strip.rs`, `phoenix-gui/src/scroll_restore.rs` |

## Known limitations / differences from browser userscripts

- **Browser-only XT options (18):** options tied to browser tabs/DOM/extensions (External Catalog, Announcement Hiding, Exempt Archives from Encryption, Comment Expansion, Show Updated Notifications, Normalize URL, Disable Autoplaying Sounds, Disable Native Extension, Enable Native Flash Embedding, Loop/Volume in New Tab, Fixed Thread Watcher, Auto-load captcha, Avoid OffscreenCanvas, Force Noscript Captcha, Pass Link, Show Site Prefix, Scroll BG) are marked `n/a in desktop` in Settings and preserved untouched on XT JSON export.
- **Not yet wired:** per-board `selectedArchives` overrides, infinite/all-pages index modes, QR dump list (multiple queued posts), automatic long-post splitting, and updater audio beep.
- **Platform focus:** the release candidate targets **Windows x64** (GPUI DirectX 11 + DirectWrite, Edge WebView2 for 4chan's posting origin, WinRT notifications, `libmpv-2.dll`). Core crates are platform-independent Rust.

## Measured performance (Windows x64 release build)

Measured on Windows with `cargo build --release -p phoenix-gui` using an isolated `PHOENIX_DATA_DIR`:

- **Startup to first frame:** ~440 ms (warm OS cache) / ~620–700 ms (cold)
- **Idle memory (working set):** ~76 MB idle; ~78–80 MB with a 151-thread `/g/` catalog loaded
- **Catalog scroll (`/g/`, 151 threads):** ~98 fps avg (`10.2 ms` avg, `13.3 ms` p95)
- **Thread scroll (375-post thread with 22 GIFs & 12 WebMs):** ~87–99 fps avg (`12.0–12.5 ms` p95)
- **Video hardware decoding:** `d3d11va-copy` for VP9 and H.264 with software fallback for AV1 via `libmpv`
