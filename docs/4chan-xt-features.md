# 4chan XT: feature inventory (reference for the Phoenix desktop app)

Source: TuxedoTako/4chan-xt, branch `project-XT`, last commit `ee5a638` (v2.24.2, 2025-12-23). XT has been discontinued
since that release. It is a TypeScript fork of ccd0's 4chan X. All paths below are relative to that repo.

Secondary sources, used where XT hands the work to 4chan's own code (the captcha) or where XT does not parse a
response itself:
- 4chan's live `https://s.4cdn.org/js/tcaptcha.min.js`, fetched 2026-12-17. XT calls this `TCaptcha` object through
  `src/PageContext/pageContext.ts`.
- 4chan's `https://s.4cdn.org/js/core.min.js` (the native post form).
- `https://a.4cdn.org/boards.json` (per-board limits and cooldowns).
- Kuroba-Experimental (`Chan4ReplyCall.kt`, `LoadChan4CaptchaUseCase.kt`), a native client. It shows how to do the
  same captcha and posting flow outside a browser.

Settings conventions:
- Every boolean setting is `[default, description, indentLevel]` in `src/config/Config.js` under `Config.main.<Section>`.
- `indentLevel` 1 or 2 means the option is a sub-option of the option above it and only matters when its parent is on.
- Non-boolean settings (`boardnav`, `QR.personas`, filters, hotkeys and so on) are top-level keys of the same object.

---

## 1. Feature inventory by area

Column key: **Def** = default (on/off). **Parent** = the option it hangs under (indent).

### 1.1 Miscellaneous (`Config.main.Miscellaneous`), 34 options

| Feature | Conf key | Def | Behaviour | Source |
|---|---|---|---|---|
| JSON index | `JSON Index` | on | Replaces the board index with an XT-built one with search, sorting, infinite scroll and a catalog mode. Index modes: `paged`, `infinite`, `all pages`, `catalog`. Sorts: `bump`, `lastreply`, `lastlong`, `birth`, `replycount`, `filecount`, `activity` (posts per minute). | src/General/Index.js |
| XT catalog | `Use 4chan XT Catalog` | on (parent: JSON Index) | Catalog links go to XT's catalog mode instead of the native catalog. | src/Miscellaneous/CatalogLinks.js |
| Index refresh notice | `Index Refresh Notifications` | off (parent: JSON Index) | Shows a notice when the index refreshes. | Index.js |
| Follow cursor | `Follow Cursor` | on | Image hover and quote previews follow the mouse. | src/General/UI.js |
| Threads in new tab | `Open Threads in New Tab` | off | Index and catalog thread links open in a new tab. | Index.js |
| External catalog | `External Catalog` | off | Links to an external catalog (`externalCatalogURLs`, `%board`; `boards:`/`exclude:` syntax). | CatalogLinks.js |
| Catalog links toggle | `Catalog Links` | off | Header-menu toggle that turns the nav links into catalog links. | CatalogLinks.js |
| Announcement hiding | `Announcement Hiding` | on | Button to hide 4chan announcements (PSA). Stored in `hiddenPSAList`. | src/Miscellaneous/PSAHiding.js, PSA.js |
| Desktop notifications | `Desktop Notifications` | on | Master switch for OS notifications (QR errors, notify filters, replies to you). | src/General/Header.ts |
| 404 redirect | `404 Redirect` | on | Redirects dead threads and images to third-party archives (archive list from `archives.archiveLists`). | src/Archive/Redirect.ts |
| Archive report | `Archive Report` | on | Report posts to supported archives. | src/Miscellaneous/Report.js |
| HTTP archives | `Exempt Archives from Encryption` | off | Allows HTTP-only archives from HTTPS pages. | Redirect.ts |
| Keybinds | `Keybinds` | on | Enables keyboard shortcuts (section 5). | src/Miscellaneous/Keybinds.js |
| Time formatting | `Time Formatting` | on | Localised, strftime-style timestamps (`time` = `%m/%d/%y(%a)%H:%M:%S`). Relative time via `RelativeTime` (`Hover`, etc.). | src/Miscellaneous/Time.ts, RelativeDates.ts |
| Comment expansion | `Comment Expansion` | on | Expands truncated comments on the paged index (not used with JSON Index). | ExpandComment.js |
| File info formatting | `File Info Formatting` | on | Rewrites the file-info line from `fileInfo` = `%l %d (%p%s, %r%g)`. Tokens: `%l %L %T %n %N %t %d %f %p %B %K %M %s %r %g %%`. | src/Miscellaneous/FileInfo.tsx |
| Thread expansion | `Thread Expansion` | on | Expand/collapse buttons for omitted replies on the index. | ExpandThread.js |
| Index navigation | `Index Navigation` | off | Prev/next-thread buttons. | src/Miscellaneous/Nav.js |
| Reply navigation | `Reply Navigation` | off | Top/bottom-of-thread buttons. | Nav.js |
| ID/capcode navigation | `Unique ID and Capcode Navigation` | off | Jump to the previous/next post with the same ID or capcode. | PostJumper.js |
| Custom board titles | `Custom Board Titles` | on | Ctrl/Cmd-click the board title or subtitle to edit it. | Banner.js |
| Persistent titles | `Persistent Custom Board Titles` | off (parent) | Keeps custom titles even when 4chan changes the real ones. | Banner.js |
| Update notices | `Show Updated Notifications` | on | Notice after XT updates. | src/main/Main.js |
| Colour IDs | `Color User IDs` | on | Gives each poster ID a stable colour. | IDColor.js |
| Posts per ID | `Count Posts by ID` | on | Hovering an ID shows how many posts it has in the thread (replaces the removed IP counter). | IDPostCount.js |
| Remove spoilers | `Remove Spoilers` | off | Removes `[spoiler]` styling from text. | RemoveSpoilers.js |
| Reveal spoilers | `Reveal Spoilers` | off | Marks spoilers, or shows them as if hovered. | RemoveSpoilers.js |
| Normalize URL | `Normalize URL` | on | Rewrites `/res/` to `/thread/` and strips slugs and extra slashes. | NormalizeURL.js |
| No autoplay sound | `Disable Autoplaying Sounds` | off | Stops page audio from autoplaying. | AntiAutoplay.js |
| Disable native extension | `Disable Native Extension` | on | Turns off 4chan's own JS extension. | src/Miscellaneous/Fourchan.js |
| Native Flash embed | `Enable Native Flash Embedding` | on | Keeps native Flash embedding on /f/. | Flash.js |
| Export history | `Export History` | on | Settings export includes last-read positions, your posts, etc. | src/General/Settings.tsx |
| Ask before exporting history | `Ask to Export History` | on | Asks before including history in an export. | Settings.tsx |
| Scroll markers | `Scroll Markers` | on | Marks your posts and replies to you on the scrollbar. | src/Miscellaneous/ScrollMarkers.ts |

### 1.2 Linkification, 7 options

| Feature | Conf key | Def | Behaviour | Source |
|---|---|---|---|---|
| Linkify | `Linkify` | on | Turns URLs in text into links. | src/Linkification/Linkify.js |
| Link title | `Link Title` | on (parent) | Replaces links to supported sites (YouTube etc.) with the page title. | Embedding.tsx |
| Link title in catalog | `Link Title in the catalog` | off (indent 2) | Same, in the catalog. | Embedding.tsx |
| Cover preview | `Cover Preview` | on (parent) | Previews supported links on hover. | Embedding.tsx |
| Embedding | `Embedding` | on (parent) | Inline `[Embed]` for supported services. X/Twitter goes through FxTwitter (`XEmbedder`=`fxt`, `fxtUrl`, `fxtLang`, `fxtMaxReplies`=5) or Twitframe. | Embedding.tsx, Embedding/FxTwitter.tsx |
| Auto-embed | `Auto-embed` | off (indent 2) | Embeds automatically. | Embedding.tsx |
| Floating embeds | `Floating Embeds` | off (indent 2) | Embeds go in a fixed floating frame (`embedding.position`). | Embedding.tsx |

### 1.3 Filtering, 12 options

| Feature | Conf key | Def | Behaviour | Source |
|---|---|---|---|---|
| Anonymize | `Anonymize` | off | Shows everyone as Anonymous. | src/Filtering/Anonymize.js |
| Filter | `Filter` | on | The regex filter engine (section 3). | src/Filtering/Filter.ts |
| Filtered backlinks | `Filtered Backlinks` | off (parent) | Backlinks to filtered posts are struck through instead of removed (`hide-backlinks` class otherwise). | Filter.ts |
| Filter native catalog | `Filter in Native Catalog` | on (parent) | Applies filters in 4chan's own catalog, using `catalog.json`. | Filter.ts (`catalog`, `catalogNode`) |
| MD5 notice | `MD5 Quick Filter Notifications` | on (parent) | Notice with "show" and "undo" links after a quick MD5 filter. | Filter.ts `quickFilterMD5` |
| MD5 quick filter (catalog) | `MD5 Quick Filter in the Catalog` | on (parent) | Shift+click a catalog thumbnail to filter its MD5. When off, it just hides the thread. | Filter.ts, Index.js |
| MD5 quick filter (thread) | `MD5 Quick Filter in Threads` | on (parent) | Shift+click a thumbnail in a thread to filter its MD5. | Filter.ts `node` |
| Recursive hiding | `Recursive Hiding` | on | Hiding a post also hides its replies, recursively. | src/Filtering/Recursive.ts |
| Thread hide buttons | `Thread Hiding Buttons` | on | [-] button on OPs. | src/Filtering/ThreadHiding.js |
| Reply hide buttons | `Reply Hiding Buttons` | on | [-] button on replies. | src/Filtering/PostHiding.ts |
| Stubs | `Stubs` | on | Hidden items leave a clickable stub. | PostHiding.ts, ThreadHiding.js |
| Filter reason | `Filter Reason` | on | The stub shows why the post was hidden. When off, the reason is the stub's hover title. | PostHiding.ts |

### 1.4 Images and Videos, 25 options

| Feature | Conf key | Def | Behaviour | Source |
|---|---|---|---|---|
| Image expansion | `Image Expansion` | on | Click a thumbnail to expand it inline. Sub-options are in `Config.imageExpansion`: `Fit width` (on), `Fit height` (off), `Scroll into view` (on), `Expand spoilers` (on), `Expand videos` (on), `Expand from here` (off), `Expand thread only` (off), `Advance on contract` (off). | src/Images/ImageExpand.ts |
| Image hover | `Image Hover` | on | Full image or video on mouseover. | ImageHover.js |
| Hover in catalog | `Image Hover in Catalog` | on | Same, in XT's catalog. | ImageHover.js |
| Gallery | `Gallery` | on | Lightbox gallery. Options in `Config.gallery`: `Hide Thumbnails`, `Fit Width`, `Fit Height`, `Stretch to Fit`, `Scroll to Post`, `Slide Delay`=6.0 s. | src/Images/Gallery.js |
| Fullscreen gallery | `Fullscreen Gallery` | off (parent) | Opens the gallery fullscreen. | Gallery.js |
| PDF in gallery | `PDF in Gallery` | off (parent) | Includes PDFs in the gallery. | Gallery.js |
| Sauce | `Sauce` | on | Per-file reverse-search and source links built from the `sauces` text (see 1.4.1). | src/Images/Sauce.js |
| WebM metadata | `WEBM Metadata` | on | Link that reads the title from WebM metadata. | Metadata.js |
| Reveal spoiler thumbs | `Reveal Spoiler Thumbnails` | off | Shows the real thumbnail instead of the spoiler image. | RevealSpoilers.js |
| Replace GIF/JPG/PNG/WEBM | `Replace GIF`, `Replace JPG`, `Replace PNG`, `Replace WEBM` | off ×4 | Swaps thumbnails for the full file. | ImageLoader.js |
| Prefetch | `Image Prefetching` | on | Header icon that toggles preloading of every image. | ImageLoader.js |
| Fappe Tyme | `Fappe Tyme` | on | Header toggle that hides posts without files. | FappeTyme.js |
| Werk Tyme | `Werk Tyme` | on | Header toggle that hides all images (`FappeT.werk`). | FappeTyme.js |
| Autoplay | `Autoplay` | on | Videos start playing when opened. | ImageCommon.js |
| Restart when opened | `Restart when Opened` | off | GIFs and WebMs restart on hover or expand. | ImageCommon.js |
| Show controls | `Show Controls` | on | Native controls on inline videos. | ImageExpand.ts |
| Click passthrough | `Click Passthrough` | off (parent) | Clicks on a video go to the browser. Contract with the button or by dragging left. | ImageExpand.ts |
| Allow sound | `Allow Sound` | on | Videos open unmuted. | Volume.js |
| Wheel volume | `Mouse Wheel Volume` | on | Mouse wheel over a video adjusts volume (`Default Volume`=1.0). | Volume.js |
| Loop in new tab | `Loop in New Tab` | on | Videos opened alone loop. | Volume.js |
| Volume in new tab | `Volume in New Tab` | on | Applies the mute and volume settings there too. | Volume.js |
| Sound posts | `Enable sound posts` | on | Plays the audio named in `[sound=URL]` filenames (fetched from third parties). | src/Images/Audio.ts |

#### 1.4.1 Sauce syntax (`sauces`)

- One link per line; `#` starts a comment.
- Options follow `;` and are `text:`, `boards:`, `types:` (extensions), `regexp:` (matched against the filename) and
  `sandbox`.
- Placeholders: `%URL`, `%TURL` (thumbnail), `%IMG` (full URL for gif/jpg/png, otherwise the thumbnail), `%MD5`,
  `%sMD5` (URL-safe base64), `%hMD5` (hex), `%board`, `%name`, `%$1`… (regexp captures), `%%`, `%semi`.
- Defaults: pixiv, deviantart, imgur, flickr and facebook (matched by filename); google and yandex reverse search;
  iqdb; trace.moe; swfchan. Several other entries ship commented out.

### 1.5 Post menu (`Config.main.Menu`), 9 options, plus entries added by other modules

`Menu` (on) adds the ▼ drop-down to every post. Entries are listed in `order` (lower numbers appear first). Each has an
`open(post)` predicate that decides whether it shows for that post.

| Order | Entry | Conf key | Def | Behaviour | Source |
|---|---|---|---|---|---|
| 6 | Watch / Unwatch (catalog mode only) | `Thread Watcher` | on | Toggles the thread in the watcher. | src/Monitoring/ThreadWatcher.js |
| 10 | Report | `Report Link` | on | Opens a popup at `//sys.4chan.org/<board>/imgboard.php?mode=report&no=<post>` (400×550, or 350×275 with a Pass). | src/Menu/ReportLink.js |
| 12 | Copy Text | `Copy Text Link` | on | Copies the post's original comment text. | src/Menu/CopyTextLink.js |
| 15 | Hide stub | `Reply Hiding Link`/`Thread Hiding Link` | on | Turns a stubbed hidden item into a stubless one. | PostHiding.ts, ThreadHiding.js |
| 20 | Hide ▸ (Apply / This post / Hide replies / Make stub / By poster id) | `Reply Hiding Link` | on | Hides a reply with options (section 4). "By poster id" appears only on boards with `user_ids`. | PostHiding.ts |
| 20 | Show ▸ (Apply / This post / Show replies / By poster id) | `Reply Hiding Link` | on | Unhides a reply. | PostHiding.ts |
| 20 | Hide / Show thread (Make stub) | `Thread Hiding Link` | on | Hides or shows a thread from the index. | ThreadHiding.js |
| 40 | Delete ▸ Post / File | `Delete Link` | on | POSTs `mode=usrdel`, `onlyimgdel`, `pwd`, `<postNo>=delete` to the board's `imgboard.php` (the `#delform` action). Counts down the 60 s deletion cooldown, then auto-deletes if you queued it. | src/Menu/DeleteLink.js |
| 50 | Filter ▸ Name, Unique ID, Tripcode, Capcode, Pass Date, Email, Subject, Comment, Flag, Filename, Image dimensions, Filesize, Image MD5 | `Filter` | on | Adds a filter line (section 3.6). | Filter.ts `menu` |
| 60 | Archive ▸ Post, Name, Tripcode, Capcode, Subject, Flag, Filename, Image MD5 | `Archive Link` | on | Opens the post in a third-party archive, or searches the archive by that field. | src/Menu/ArchiveLink.js |
| 90 | Edit image | `Edit Link` | on | Loads the image, or the current video frame, into the QR and opens 4chan's Tegaki painter. Needs Quick Reply. | src/Posting/QR.ts `oekaki.menu` |
| 100 | Download file | `Download Link` | off | Downloads the file under its original filename. | src/Menu/DownloadLink.js |

### 1.6 Monitoring, 21 options, plus thread watcher and updater sub-configs

| Feature | Conf key | Def | Behaviour | Source |
|---|---|---|---|---|
| Thread updater | `Thread Updater` | on | Polls for new replies and inserts them. `updater.Interval`=5 s. Sub-checkboxes in `updater.checkbox`: `Beep` (off), `Beep Quoting You` (off), `Auto Scroll` (off), `Bottom Scroll` (off), `Scroll BG` (off), `Auto Update` (on), `Optional Increase` (off, backs off on quiet threads). Custom beep: `beepSource`, `beepVolume`. | src/Monitoring/ThreadUpdater.ts |
| Unread count | `Unread Count` | on | `(N)` unread count in the tab title. | src/Monitoring/Unread.js |
| Quoted title | `Quoted Title` | off (parent) | Title shows that you were quoted. | Unread.js |
| Hide (0) | `Hide Unread Count at (0)` | off (parent) | Drops the count at zero. | Unread.js |
| Unread favicon | `Unread Favicon` | on | Changes the favicon when there are unread posts (`favicon` set: ferongr, xat-, 4chanJS, Mayhem, Original, Metro). | src/Monitoring/Favicon.js |
| Unread line | `Unread Line` | on | Line between read and unread posts. | Unread.js |
| Remember last read | `Remember Last Read Post` | on | Saves the read position per thread. | Unread.js |
| Scroll to last read | `Scroll to Last Read Post` | on (parent) | Scrolls back to that position on reopen. | Unread.js |
| Unread line in index | `Unread Line in Index` | off (parent) | Unread line inside index threads. | UnreadIndex.js |
| Remove excerpt | `Remove Thread Excerpt` | off | Tab title uses the board title instead of the thread excerpt. | Unread.js |
| Thread stats | `Thread Stats` | on | Reply, image, ID and page counts. | ThreadStats.js |
| IP count | `IP Count in Stats` | on (parent) | Unique posters in the stats. | ThreadStats.js |
| Page count | `Page Count in Stats` | on (parent) | Current index page in the stats. | ThreadStats.js |
| Purge position | `Purge Position` | off (indent 2) | Shows the thread's place in the purge queue, refreshed more often. | ThreadStats.js |
| Updater in header | `Updater and Stats in Header` | on | Updater and stats sit in the header instead of floating. | ThreadUpdater.ts |
| Thread watcher | `Thread Watcher` | on | Bookmarked-threads panel. Options in `threadWatcher`: `Current Board` (off), `Auto Update Thread Watcher` (on), `Auto Watch` (on, threads you start), `Auto Watch Reply` (on, threads you reply to), `Auto Prune` (off, removes dead threads), `Show Page` (on), `Show Unread Count` (on), `Show Site Prefix` (on), `Require OP Quote Link` (off). Panel menu: Open all threads, Open unread threads, Open unread dead threads, Prune all dead threads, Prune read dead threads, Clear all threads, Dismiss posts quoting you. | src/Monitoring/ThreadWatcher.js |
| Fixed watcher | `Fixed Thread Watcher` | on (parent) | The watcher scrolls with the page. | ThreadWatcher.js |
| Persistent watcher | `Persistent Thread Watcher` | off (parent) | The watcher is open on page load. | ThreadWatcher.js |
| Mark new IPs | `Mark New IPs` | off | Labels each post from a new poster with the running count. | MarkNewIPs.js |
| Reply pruning | `Reply Pruning` | on | Header option that hides old replies in long threads (`Max Replies`=1000). On by default in stickies. | ReplyPruning.js |
| Prune all threads | `Prune All Threads` | off (parent) | Pruning is on by default in every thread. | ReplyPruning.js |

### 1.7 Posting and Captchas, 16 options (details in section 2)

| Feature | Conf key | Def | Behaviour | Source |
|---|---|---|---|---|
| Quick Reply | `Quick Reply` | on | Floating, draggable reply/new-thread form with a dump list. | src/Posting/QR.ts, QR/QuickReply.html |
| Persistent QR | `Persistent QR` | off (parent) | The QR stays open after posting and opens on load. | QR.ts |
| Auto-hide QR | `Auto Hide QR` | on (indent 2) | A persistent QR collapses after posting. | QR.ts `hide` |
| Post in new tab | `Open Post in New Tab` | on (parent) | New threads, and replies posted from another page, open in a new tab. | QR.ts `response` |
| Remember size | `Remember QR Size` | off (parent) | Saves the comment box size (`QR Size`). | QR.ts |
| Remember spoiler | `Remember Spoiler` | off (parent) | The spoiler checkbox carries over to the next post. | QR.ts `post` constructor |
| Randomize filename | `Randomize Filename` | off (parent) | The filename becomes a random millisecond timestamp from the past year (not on /f/ or `[sound=]` files). | QR.ts `randomizeName` |
| New-thread option in threads | `Show New Thread Option in Threads` | on (parent) | The thread selector offers "New thread" inside a thread. | QR.ts |
| Upload progress | `Show Upload Progress` | on (parent) | The submit button shows the upload percentage. | QR.ts `submit` |
| Cooldown | `Cooldown` | on (parent) | Shows the seconds left before you can post, and auto-submits when it reaches zero. | QR.ts `cooldown` |
| Success notice | `Posting Success Notifications` | on (parent) | "Post successful!" notice for 5 s. | QR.ts |
| Auto-load captcha | `Auto-load captcha` | off (parent) | Requests a captcha as soon as the QR opens. | src/Posting/Captcha.t.js |
| Post on captcha done | `Post on Captcha Completion` | off (parent) | Submits as soon as the captcha is solved. | Captcha.js |
| Avoid OffscreenCanvas | `Avoid OffscreenCanvas` | off (parent) | LibreWolf workaround for image conversion. | QR.ts `convert` |
| Noscript captcha | `Force Noscript Captcha` | off | Uses the non-JS reCAPTCHA fallback (legacy v2). | src/Posting/Captcha.js |
| Pass link | `Pass Link` | off | 4chan Pass login link at the bottom of the page. | src/Posting/PassLink.js |

### 1.8 Quote Links, 17 options

| Feature | Conf key | Def | Behaviour | Source |
|---|---|---|---|---|
| Backlinks | `Quote Backlinks` | on | `>>N` backlinks on quoted posts (`backlink` format `>>%id`). | src/Quotelinks/QuoteBacklink.js |
| OP backlinks | `OP Backlinks` | on (parent) | Backlinks on the OP too. | QuoteBacklink.js |
| Bottom backlinks | `Bottom Backlinks` | off (parent) | Backlinks go under the post. | QuoteBacklink.js |
| Quote inlining | `Quote Inlining` | on | Clicking a quote inlines the quoted post. | QuoteInline.js |
| Cross-thread only | `Inline Cross-thread Quotes Only` | off (parent) | Inlines only posts not visible on the page. | QuoteInline.js |
| Hash navigation | `Quote Hash Navigation` | off (parent) | Extra link that scrolls to the quoted post. | QuoteInline.js |
| Forward hiding | `Forward Hiding` | on (parent) | Hides the original of an inlined backlink. | QuoteInline.js |
| Quote previews | `Quote Previewing` | on | Hover preview of the quoted post. | QuotePreview.js |
| Preview highlight | `Quote Highlighting` | on (parent) | Highlights the previewed post. | QuotePreview.js |
| Resurrect quotes | `Resurrect Quotes` | on | Dead quotes link to archives and can be previewed or inlined. | Quotify.js |
| Remember your posts | `Remember Your Posts` | on | Stores your posts (`yourPosts` DataBoard). | QuoteYou.js, src/Posting/PostSuccessful.js |
| (You) | `Mark Quotes of You` | on (parent) | Adds `(You)` to quotes of your posts. | QuoteYou.js |
| Highlight replies to you | `Highlight Posts Quoting You` | on (parent) | Highlights posts that quote you. | QuoteYou.js |
| Highlight own | `Highlight Own Posts` | on (parent) | Highlights your posts. | QuoteYou.js |
| (OP) | `Mark OP Quotes` | on | Adds `(OP)` to quotes of the OP. | QuoteOP.js |
| (Cross-thread) | `Mark Cross-thread Quotes` | on | Adds `(Cross-thread)`. | QuoteCT.js |
| Quote threading | `Quote Threading` | on | Header option that arranges replies as a conversation tree. | QuoteThreading.ts |
| (strike-through) | — | — | Quotes of hidden or filtered posts get the `filtered` class (always on). | QuoteStrikeThrough.js |

### 1.9 Header and other non-boolean settings, 9 header toggles plus 9 index settings

- `Header`: `Fixed Header` (on), `Header auto-hide` (off), `Header auto-hide on scroll` (off), `Bottom Header` (off),
  `Centered links` (off), `Header catalog links` (off), `Bottom Board List` (on), `Shortcut Icons` (on),
  `Custom Board Navigation` (on). These are header-menu checkboxes in src/General/Header.ts, which also has "Edit custom
  board navigation".
- `Index`: `Index Mode`=`paged`, `Index Size`=`small`, `Show Replies` (on), `Catalog Hover Expand` (off),
  `Catalog Hover Toggle` (on), `Pin Watched Threads` (off), `Anchor Hidden Threads` (on, moves hidden threads to the
  end), `Refreshed Navigation` (off).
- Other settings: `Custom CSS`/`usercss`; `jsWhitelist` (CSP sources); `captchaLanguage`; `fourchanImageHost`
  (`i.4cdn.org`); `pastedname` (`file`, the name given to pasted images); `knownBanners`; floating-panel positions
  (`position.*`); `Autohiding Scrollbar`.
- Settings import/export as JSON (4chan X and XT format) is in src/General/Settings.tsx.

---

## 2. Posting, Quick Reply, captcha and submission protocol

### 2.1 Board limits (read at QR init from `boards.json` → `g.BOARD.config`)

| QR field | boards.json key | Fallback |
|---|---|---|
| `max_size` | `max_filesize` | 4194304 |
| `max_size_video` | `max_webm_filesize` | = `max_size` |
| `max_comment` | `max_comment_chars` | 2000 |
| `max_duration_video` | `max_webm_duration` | 120 s |
| `min_width/height` | `min_image_width/height` | 1 |
| max image w/h | — | 10000 × 10000 (hard-coded) |
| max video w/h | — | 2048 × 2048 (hard-coded) |
| `forcedAnon` | `forced_anon` | Hides the name field; name and sub are not sent. |
| `spoiler` | `spoilers` | Shows the spoiler checkbox. |
| board flags | `board_flags` (`{code: label}`) | Adds a `flag` select; value `0` = "Geographic Location" if `country_flags`, else "None". |
| other | `require_subject`, `text_only`, `sjis_tags`, `math_tags`, `user_ids`, `cooldowns` | |

Allowed MIME types: jpeg, png, gif, pdf, swf, webm, mp4 (`/\.(jpe?g|png|gif|pdf|swf|webm|mp4)$/i`).

### 2.2 QR UI features (src/Posting/QR.ts, QR/QuickReply.html)

- **Fields**: thread select (`new` or a thread number), name, options/email, subject, comment, file, filename (editable),
  spoiler, flag. On /f/ there is also a `filetag` select: 0 Hentai, 6 Porn, 1 Japanese, 2 Anime, 3 Game, 5 Loop,
  4 Other.
- **Autocomplete lists** (`list-name`, `list-email`, `list-sub`) come from personas (2.6).
- **Character counter**: appears once the comment passes half of `max_comment` and turns into a warning above the limit.
  Astral (surrogate-pair) characters count as 1.
- **Split post** (scissors button, shown when the comment is over the limit): splits on newlines into several queued
  posts.
- **Dump list**: a queue of posts with thumbnails. You can add a post (+), remove one (x), set a per-item spoiler
  checkbox, and drag to reorder (locked items cannot move). Selecting an item loads its fields. Toggle the list with the
  dump button. Posting several files at once (picker, drop or paste) creates one queue item per file.
- **File input sources**: the file picker; drag and drop from the desktop (document-level `dragover` and `drop`); paste
  (the best clipboard file wins: within size limit +2, PNG +1); "Post from URL" (prompts for a URL, fetched
  cross-origin, text responses rejected); Tegaki/oekaki drawing; "Edit image" from the post menu. A dropped or pasted
  *text* file is appended to the comment instead.
- **Validation and conversion** (`validateFile`):
  - Image types other than the allowed ones are converted to PNG.
  - Oversized images (above 10000 px) are scaled down, keeping their type when it is JPEG and using PNG otherwise.
  - Images above the size limit are re-encoded to JPEG, with quality going from 0.9 down in steps of 0.1.
  - Non-images above the limit are rejected with "File too large (file: X, max: Y)."
  - Images: too small or too large dimensions give an error.
  - Videos: dimensions over 2048, duration over the max, a missing duration ("Video lacks duration metadata (try
    remuxing)"), or "Audio not allowed" on boards without audio.
- **File buttons**: compress to JPG, preview (full overlay), randomize filename, restore original filename, remove file,
  edit in Tegaki.
- **Filename** saved as `newName`: `/` and `\` become `-`. If there is no valid extension, the extension for the MIME
  type is appended (4chan truncates names without one).
- **Quoting**: clicking a post number opens the QR, inserts `>>N` (`>>>/board/N` for other boards) and quotes the
  selected text as `>` lines. Selections inside spoiler or code are wrapped in `[spoiler]` or `[code]`. If the comment
  was empty, the thread select is set to that post's thread.
- **Tag keybinds**: spoiler, code, eqn, math and sjis tags; toggle sage. **SJIS preview** toggle (Mona font) and a
  **TeX preview** hold button on boards with math tags.
- **Thread select** lists every thread loaded on the page. It falls back to the current thread (in a thread) or `new`.
- **Auto-hide** checkbox, close button, and a draggable position (`qr.position`).
- **Lock while posting**: the fields of the post being sent are disabled. Submitting again while a request is running
  aborts it ("QR upload aborted."), unless the upload has finished.
- **Pre-submit errors** (shown as warnings; Shift+submit forces sending anyway):
  - `New threads require a subject.` (boards with `require_subject`)
  - `No file selected.` (new thread on a board that is not text-only)
  - `You can't reply to this thread anymore.` (closed thread)
  - `No comment or file.`
  - `Max limit of image replies has been reached.` (thread `fileLimit`)
  - `Original comment required.` (/r9k/, the comment has no letter)
  - `No valid captcha.`
- **Dead thread**: the status button shows "Dead" and is disabled, and auto-posting stops.

### 2.3 Captcha ("TCaptcha", 4chan's native widget)

XT does not draw the captcha itself. `Captcha.t.js` creates `.captcha-container` in the QR and, through page context,
calls `TCaptcha.init(container, boardID, threadID)`, `TCaptcha.setErrorCb(...)` and, if `Auto-load captcha` is on,
`TCaptcha.load(board, thread)`. It reads the hidden inputs `t-challenge` and `t-response` back out of the container. A
desktop app has to implement the widget itself. This is the protocol, taken from tcaptcha.min.js (2026-12) and checked
against Kuroba-Experimental:

**Skipping the captcha**
- With a Pass (`pass_enabled=1` cookie) XT disables the captcha.
- `getOne()` also returns no captcha when the widget shows "Verification not required" and `t-response` is empty.
  2.24.2 fixed submission in that case: send `t-challenge` (value `noop`) with an empty `t-response`.

**Request**
- `GET https://sys.4chan.org/captcha?board=<b>[&thread_id=<n>][&ticket=<t>][&ticket_resp=<hcaptcha token>]`
  - Omit `thread_id` (or use 0) for a new thread.
  - The current web script also prepends `ext=1`.
  - Send cookies (`withCredentials`) and a 4chan Referer/Origin. A bare request is refused with 403 Cloudflare/anti-bot.
- The response is an HTML page that runs `window.parent.postMessage({"twister": {...}}, ...)`. The widget loads it in a
  hidden `<iframe id="t-frame">` and listens for `message` events from origin `https://sys.4chan.org`.
- A native client fetches the HTML and extracts the JSON object after `.postMessage(` and inside `{"twister": ... }`.
- If the HTML contains `https://mcl.spur.us`, an anti-bot page must be passed first (Kuroba loads it in a webview,
  then POSTs the form field `mcl`).

**JSON fields (`twister` object)**

| Field | Meaning |
|---|---|
| `challenge` | Challenge ID. Echoed back as `t-challenge`. The value `noop` means no verification is needed. |
| `ttl` | Seconds until the challenge expires. The widget expires it at `ttl*1000 - 3000` ms ("Captcha expired."). Kuroba defaults to 120. |
| `cd` | Cooldown in seconds before "Get Captcha" can be pressed again. The button shows "Get Captcha (N)". It is skipped if the cookie `_ev1=` is present. |
| `cd_until` | Absolute cooldown end (epoch). Seen by Kuroba. |
| `pcd`, `pcd_msg` | Posting cooldown or ticket wait: show `pcd_msg` (default "Please wait a while."), count down `pcd` seconds, then show "You can now request a captcha." |
| `mpcd`, `sitekey` | An hCaptcha "ticket captcha" is required first. Render hCaptcha (`js.hcaptcha.com/1/api.js`) with `sitekey`, then request again with `ticket_resp=<token>`. Error text: "Couldn't load the captcha. Please make sure *.hcaptcha.com is not blocked." |
| `ticket` | Store it in localStorage `4chan-tc-ticket` and send it as `&ticket=` on the next request. `false` means delete the stored ticket. |
| `error` | Error string to show (sent to the error callback). |
| `tasks` | Array of tasks. Each task is `{ str?: string, img?: base64 PNG, items: [base64 PNG, ...] }`. If `tasks` is missing, show "Verification not required." (noop). |
| `extTask` | Alternative "ext" challenge (shown in a modal dialog). `mode: 1` = text answer with an optional `img: [file, w, h]`. `mode: 2` = a grid of `imgs` (`[file, w, h]`) or `labels` to click; `single` means one choice. Image URLs are `https://s.4cdn.org/image/temp/<...>/<imgRoot>/<file>`. Answer: mode 1 is the text lowercased with non-`[a-z0-9]` removed; mode 2 is a string of `0`/`1`, one per cell. |

**Current solving UI (task/slider model)**
- For each task, show the prompt (`str` as text, or `img` as a background image).
- A range slider from 0 to `items.length` shows `items[value-1]` (a base64 PNG). Value 0 shows the prompt.
- "Next (i/n)" (shortcut: Space on the slider) appends `value-1` as one decimal digit to `t-response` and moves to the
  next task. After the last task: "Done.".
- **`t-response` is the concatenation of the chosen item indices**, for example `"0312"`. Kuroba builds the same string
  from the selected item per task.

**Legacy slider format (pre-2024, not in the current script; for reference only)**
- The older challenge returned `img` (a transparent foreground PNG), `bg` (a wider background PNG), `img_width`,
  `bg_width` (and heights), and `ttl`/`cd`/`error`.
- The user dragged a slider that shifted the background horizontally by up to `bg_width - img_width` px until the
  characters lined up, then typed the characters into `t-response`.
- This description comes from 4chan X-era clients, not from XT's current source. Do not build against it unless 4chan
  brings it back.

**After a post**: XT calls `TCaptcha.clearChallenge()` (`setUsed`). Each challenge is single-use. The widget is
destroyed and re-initialised when the QR's target thread changes (`updateThread`), because challenges are tied to
`board` and `thread_id`.

### 2.4 Submission

- `POST https://sys.4chan.org/<board>/post` as `multipart/form-data`, with credentials (cookies).
  - XT derives the domain from the hostname. Kuroba also sends `Origin: https://boards.4chan.org`, a `Referer` set to
    the board or thread URL, and cookies including `cf_clearance` and `4chan_pass`.
- Form fields, in XT's order (`QR.submit`):

| Field | Value |
|---|---|
| `MAX_FILE_SIZE` | Board `max_filesize` |
| `mode` | `regist` |
| `pwd` | Deletion password. Taken from a `password:"…"` persona, else the `4chan_pass` cookie, else empty. |
| `resto` | Thread number. **Omitted for a new thread.** |
| `name` | Name (omitted on forced-anon boards) |
| `email` | The "Options" field (`sage`, `noko` and so on) |
| `sub` | Subject. Only sent for new threads, and never on forced-anon boards. |
| `com` | Comment |
| `upfile` | The file, sent with the edited `newName` as its filename |
| `filetag` | /f/ new threads only |
| `spoiler` | Sent if checked (Kuroba sends `on`) |
| `flag` | Board flag code |
| `t-challenge`, `t-response` | From the captcha. XT appends every key the captcha returned. |
| (legacy v2) | `g-recaptcha-response`, or `recaptcha_challenge_field` + `recaptcha_response_field` |

- Upload progress comes from `xhr.upload.onprogress`. While uploading, the button shows a percentage; once the upload is
  done but there is no response yet, it shows `...`.

### 2.5 Response parsing

The response is parsed as an HTML document.

1. **Error**: the page has an element `#errmsg` (`<span id="errmsg">`). Its text is the error. A link inside it (for
   example to a duplicate image) opens in a new tab.
2. **Connection error**: no document, or `document.title !== "Post successful!"`. XT reports "Connection error while
   posting."
3. **Bad status**: a status other than 200 gives `Error <statusText> (<status>)`.
4. **Success**: the title is `Post successful!`. The text node right after the `<h1>` holds the HTML comment
   `<!-- thread:T,no:P -->`; match it with `/thread:(\d+),no:(\d+)/`.
   - `threadID = +T || P`; `thread:0` means you created a new thread whose number is P.
   - `isReply = threadID !== postID`.
   - Kuroba also handles `no:0` on some boards for new threads (use T). It treats both values being 0 as "server thinks
     you are a spammer".
   - Store `{board, threadID, postID}` in "your posts". XT's `PostSuccessful.js` does this even for posts made with the
     native form.
5. **Server error strings and XT's reaction**:
   - Containing `captcha` or `verification`: text with "mistyped" is rewritten to "You mistyped the CAPTCHA, or the
     CAPTCHA malfunctioned."; text with "expired" becomes "This CAPTCHA is no longer valid because it has expired."
     Auto-posting stops. Raw forms seen by Kuroba: `Error: You forgot to solve the CAPTCHA` and
     `Error: You seem to have mistyped the CAPTCHA`.
   - Containing `N minute(s)` / `N second(s)` (and neither "duplicate" nor "hour"): XT sums them into seconds.
     - If the text contains "muted", it stores a mute cooldown and does not auto-post.
     - Otherwise it adds a delay for this post type and thread, and auto-posting continues.
     - Example: `Error: You must wait 1 minute 17 seconds before posting a duplicate reply.` Kuroba's regex is
       `must wait (?:(\d+)\s+minutes?)?.*?(?:(\d+)\s+seconds?)`.
   - Connection errors: retried automatically with a 2 s delay. After 5 consecutive errors auto-posting stops (too many
     errors can get you banned).
   - Anything else stops auto-posting.
   - Other server texts worth detecting: "banned", "warned", "Posting from your IP range has been blocked due to abuse".
     A delete-response page titled `4chan - Banned` means you are banned.
6. **After success**:
   - The posted item is removed from the dump list. If more items are queued and this was a reply, auto-posting
     continues (the cooldown counts down, then it submits by itself).
   - Otherwise the QR closes, or with Persistent QR it hides or blurs.
   - New thread: open `/<board>/thread/<T>`. XT first polls with HEAD up to 6 times, waiting 1 s, 2 s, 3 s… between
     tries, until it gets 200, because 4chan can answer before the thread exists.
   - Reply from another page: open `/<board>/thread/<T>#p<P>` (in a new tab if `Open Post in New Tab` is on).
   - Event `QRPostSuccessful {boardID, threadID, postID}` (used by the auto-watch and (You) features).

### 2.6 Personas (`QR.personas`, default `#options:"sage";boards:jp;always`)

- One item per line; `#` comments.
- Syntax: `type:"value"` with `type` one of `name`, `options` (= email), `email`, `subject`, `password`.
- Options after `;`: `boards:a,b` limits the item to those boards; `always` forces the value as the default.
- Values fill the autocomplete lists.
- `password` is always used as `pwd`.
- The last manually typed name and flag are remembered (`QR.persona` store) and pre-filled.

### 2.7 Cooldowns (`QR.cooldown`)

- Per-board seconds come from `boards.json` `cooldowns`: `threads`, `replies`, `images`.
  - XT maps them to `thread`, `reply` and `image`, and adds `thread_global`=300 s (the cross-board thread cooldown).
  - Pass users (`pass_enabled=1`) get reply and image cooldowns halved (rounded up).
  - Deletion cooldown is 60 s.
- Observed boards.json values (2026-12): most boards `{threads:600, replies:60, images:60}` (/g/ included); others
  `600/60/30`, `300/60/30`, `90/30/30`, `60/15/15`, `3600/60/60`, `600/90/120`.
- Storage: `cooldowns[scope][startMs] = {threadID, postID}` for successful posts, `{type, threadID?, delay}` for delays
  taken from error messages, and `{type:'mute', delay}` for mutes. `scope` is a board ID or `global`. The data is shared
  across tabs.
- Calculation, once per second:
  - Post types are `thread`, `reply` (no file) and `image` (with file).
  - A cooldown only counts for the matching type: a reply entry for a reply, a thread entry for a thread.
  - A global thread cooldown only applies on boards other than the one you posted on.
  - The seconds left are `delays[type(+_global)] - elapsed`. An explicit delay applies only to the same type and
    thread; a mute applies to everything.
- **Custom cooldown** (`customCooldown` seconds, toggled by `customCooldownEnabled` or the clock button): adds an extra
  minimum wait.
- **Auto-post**: pressing submit while a cooldown is running toggles "Auto N". When it reaches 0, the QR submits by
  itself. Shift+submit clears the cooldown and forces the post. Editing the first queued post in the last 5 s cancels
  auto-posting.

### 2.8 Other posting pieces

- Tegaki oekaki: 4chan's `s.4cdn.org/js/tegaki.min.js`, with width, height and background colour inputs.
- The 4chan Pass link (`PassLink.js`).
- `PostRedirect.js` (redirect handling after posting).

---

## 3. Filters

### 3.1 Storage

There is one multiline text setting per filter type (the keys of `Config.filter`):

`general`, `postID`, `name`, `uniqueID`, `tripcode`, `capcode`, `pass` (Pass "since" date), `email`, `subject`,
`comment`, `flag`, `filename`, `dimensions` (e.g. `1920x1080`), `filesize` (4chan's size string), `MD5` (base64).

Defaults are commented-out examples, such as `#/^(?!Anonymous$)/` for name or `#/general/i;boards:v;op:only` for
subject.

### 3.2 Line syntax

`/regex/flags;option;option:value;...`

- Lines starting with `#` are ignored.
- The pattern is the first `/(.*)/(\w*)` match (greedy, so the last `/` followed by word characters ends it). JS
  `RegExp(source, flags)` builds it. An invalid regex shows a 60 s warning notice and the line is skipped.
- **`uniqueID` and `MD5` use exact string matching**, not regex: the text between the slashes must equal the value.
  They are stored in a Map keyed by that string for O(1) lookup.
- Options are whatever follows the pattern. Each option is matched as `(?:^|;)\s*name`.

| Option | Effect |
|---|---|
| `boards:a,b` | Apply only on those boards. `sfw`/`nsfw` mean all work-safe or all NSFW boards. A site prefix is allowed: `4:a,jp`, `sama:a`, or `4:*` for all boards on a site (`4chan.org` covers every 4chan domain). |
| `exclude:a,b` | Same syntax: boards to skip. |
| `op:only` / `op:no` | Only OPs (filtering the OP filters the thread) / only replies. |
| `file:only` / `file:no` | Only posts with a file / only posts without one. |
| `stub:yes` / `stub:no` | Overrides the global `Stubs` setting for this filter. |
| `highlight` / `highlight:cls` | Highlight instead of hiding. The class defaults to `filter-highlight`; custom classes are for CSS. |
| `top:yes` / `top:no` | With `highlight`: a highlighted OP's thread is pinned to the top of the index or catalog. Default `yes`. |
| `hide` | With `highlight`: hide as well. The class is applied to the stub. |
| `notify` | Desktop notification for new unread posts that match (not for your own). Does not hide unless `hide` is also given. |
| `reason:text` | Custom reason in the stub. Default: `Filtered <type> <regex>`. |
| `poster` | Also hide or highlight every post with the same poster ID (a temporary `uniqueID` filter is added). |
| `replies` | Also hide or highlight replies to matching posts, recursively. |
| `type:a,b` | **General section only**: the fields to test. Default `subject,name,filename,comment`. `a+b+c` tests those fields joined by `\n` as one string (e.g. `type:filename+filesize+dimensions`). |

- Hiding is the default when neither `highlight` nor `notify` is present: `hide = hide || !(hl || noti)`.
- Mask logic: a post's bits are reply=2 or OP=1, and has-file=4 or no-file=8. `op:no` is 1, `op:only` is 2, `file:no`
  is 4, `file:only` is 8. The filter is skipped when `filter.mask & postMask` is non-zero.

### 3.3 Field values tested (`Filter.valueF`)

- `postID`: the post number as a string.
- `name`, `tripcode`, `capcode`, `flag`, `email`, `pass`: from the post info.
- `uniqueID`: `''` when there is none.
- `subject`: `''` for an OP without a subject; skipped for replies without one.
- `comment`: plain text (quotes as `>>N`, line breaks as `\n`).
- `filename`, `dimensions`, `filesize`, `MD5`: one value per file.

### 3.4 Evaluation (`Filter.test`)

- All filters are tested.
  - `hide` turns on if any matching filter hides. The first hiding filter's `stub` value wins.
  - `hl` collects every highlight class.
  - `top`, `notify`, `poster` and `replies` are ORed together.
  - The result is cached per post (`post.filterResults`).
- Your own posts (QuoteYou) are never hidden, but can be highlighted.
- An OP is only hideable on the index; inside a thread the OP is never hidden.
- Applying the result: a hidden reply goes through PostHiding.hide; a hidden OP goes through ThreadHiding.hide.
- Native catalog: XT fetches `catalog.json`, hides matching threads, adds highlight classes, and moves `top` threads to
  the front.

### 3.5 Quick MD5 filter

- Triggered by the keybind `5`, Shift+clicking a thumbnail, or the `%f` file-info button.
- It appends `/<md5>/` lines to the `MD5` filter and hides the post or thread right away with the reason
  "Filtered MD5 …".
- The notice offers "show" (opens settings on the MD5 list) and "undo" (removes the lines and unhides the posts).
  Repeated quick filters update one notice: "N MD5s filtered."

### 3.6 Post-menu "Filter" submenu

- Entries: Name, Unique ID, Tripcode, Capcode, Pass Date, Email, Subject, Comment, Flag, Filename, Image dimensions,
  Filesize, Image MD5.
- An entry is only shown if the post has a value for that field.
- Clicking builds one line per value:
  - `uniqueID` and `MD5`: `/<value>/`.
  - Everything else: `/^<escaped value>$/`. `Filter.escape` backslash-escapes `/ \ ^ $ . ( ) { } [ ] ? * + |` and turns
    newlines into `\n`.
- The line is appended to that type's list, and the settings Filter tab opens with the matching list selected and the
  cursor at the end, so the user can add options such as `;boards:g;stub:no`.

---

## 4. Board navigation and hiding

### 4.1 Custom board navigation (`boardnav`, enabled by `Custom Board Navigation`)

Default:

```
[ toggle-all ]
[current-index-text:"Index"
current-catalog-text:"Catalog"
current-expired-text:"Expired"
current-archive-text:"Archive"]
[external-text:"FAQ","<faq url>"]
```

Parsing (`Header.generateBoardList` / `mapCustomNavigation`):

- Newlines become spaces.
- `{{` or `{{"cls"` … `}}` wraps the enclosed part in a `<span class="cls">`. These can nest.
- Tokens match `[\w@]+(-(all|title|replace|full|index|catalog|archive|expired|nt|(mode|sort|text):"…"(,"…")?))*`.
  Anything else (`[`, `/`, `]`, spaces) is kept as literal text.
- The token's base is a board ID, `current` (the board you are on), `@` (4chan's Twitter link), `toggle-all` or
  `external`.

| Suffix | Result |
|---|---|
| (none) `g` | Link to `/g/`; text `g`; tooltip is the board title. In catalog or archive view it links to that view of the board. The current board gets the class `current`. |
| `-title` | Text is the board title ("Technology"). |
| `-replace` | Title only when you are on that board; otherwise the board ID. |
| `-full` | Text `/g/ - Technology`. |
| `-text:"X"` | Custom text. |
| `-index` / `-catalog` | Index-only or catalog-only link (`data-only`). If unavailable, it is plain text. |
| `-archive` | Third-party archive for the board (via Redirect). If none exists, it is plain text. |
| `-expired` | 4chan's own `/<b>/archive` (only for archived boards). |
| `-mode:"infinite scrolling"` | Index mode added as a hash, e.g. `#infinite-scrolling`. Accepted modes: `paged`, `infinite`/`infinite-scrolling`, `all-pages`/`all-threads`, `catalog`. |
| `-sort:"creation date rev"` | Sort added as a hash. Accepted sorts: `bump-order`, `last-reply`, `last-long-reply`, `creation-date`, `reply-count`, `file-count`, `posts-per-minute`. |
| `-nt` | Opens in a new tab. |
| `toggle-all` (+`-text`) | Button (default `+`) that swaps between the custom list and the full 4chan board list. Keybind Ctrl+B. |
| `external-text:"Name","URL"` | Any external link. |

- Suffixes combine, e.g. `g-index-text:"Technology Index"`.
- Example: `[ toggle-all ] [current-title] [g-title / a-title / jp-title] [x / wsg / h] [t-text:"Piracy"]` renders as
  `[ + ] [Technology] [Technology / Anime & Manga / Otaku Culture] [x / wsg / h] [Piracy]` when you are on /g/.
- Related header toggles: `Bottom Board List` (hides 4chan's footer board list), `Header catalog links` / `Catalog
  Links` (nav links point to catalogs), `Centered links`, fixed, auto-hide and bottom header positions, and shortcut
  icons (QR, watcher, gallery, prefetch, Fappe/Werk Tyme, settings).

### 4.2 Thread hiding (src/Filtering/ThreadHiding.js)

- Index and catalog only. Uses a [-] button and the menu entry "Hide ▸ Make stub / Apply" (plus "Show" and "Hide stub").
- Stored per board in DataBoard `hiddenThreads` as `{makeStub}`. The set is mirrored to localStorage
  `4chan-hide-t-<board>` so 4chan's native catalog respects it, and hides made in the native catalog are read back.
- The stub shows the [+] icon, subject, name block, `(N replies)` and the reasons, plus the menu button.
- In the JSON index, hidden threads are removed from the catalog view (unless "show hidden" is on), and
  `Anchor Hidden Threads` moves them to the end.

### 4.3 Reply hiding (src/Filtering/PostHiding.ts)

- Stored in DataBoard `hiddenPosts` per board, thread and post as `{thisPost, makeStub, hideRecursively, byId}`.
- Poster-ID hides are stored in `hiddenPosterIds` per thread as `{[uniqueID]: {makeStub, hideRecursively}}`. They apply
  to future posts by that ID too.
- Hide options:
  - **This post**: hides the post (reason "Hidden manually").
  - **Hide replies**: adds a recursive hide (reason "Hidden recursively from N").
  - **Make stub**.
  - **By poster id**: hides every post with that ID ("Hidden because of poster ID X").
- Show options mirror these: this post, show replies, by poster id. **Hide stub** turns a stub into a fully hidden post.
- A hidden post gets `post.isHidden`, and every quotelink pointing to it gets the class `filtered` (struck through, or
  hidden unless `Filtered Backlinks` is on).
- Without a stub, the post root is `hidden`. With a stub, a `.stub` div is prepended containing the [+] button, the name
  block, `.stub-reasons` (when `Filter Reason` is on, otherwise a title tooltip) and the menu button.
- **Recursive** (src/Filtering/Recursive.ts) keeps a map from `post.fullID` to `{function, args}`:
  - `applyAndAdd` applies the function to every existing post whose `quotes` include that post.
  - It also registers the function so that each future post quoting the hidden post gets it, and so on down the chain.
  - It is used for hiding, highlighting (filter `replies`) and "Hidden recursively from N".
  - `Recursive.rm` unregisters it again when posts are shown.

---

## 5. Keybinds (`Config.hotkeys`), 57 actions

- Key format: modifiers prefixed in the order `Shift+`, `Meta+`, `Ctrl+`, `Alt+` (built as `Shift+Meta+Ctrl+Alt+key`).
- Keys: `a-z`, `0-9` (numpad maps to digits), `Enter`, `Esc`, `Space`, `Up/Down/Left/Right`, `Comma`, `Period`, `Slash`,
  `Semicolon`.
- In settings, Backspace unbinds a key.
- Inside inputs and textareas, only combos with Esc, Alt, Ctrl or Meta (or Shift + a named key) fire, except
  `Alt+digit` and `Alt+arrow`.

| Group | Action (Conf key) | Default | Description |
|---|---|---|---|
| QR & options | Toggle board list | Ctrl+b | Toggle full board list |
| | Toggle header | Shift+h | Toggle header auto-hide |
| | Open empty QR | q | Open QR without a quote |
| | Open QR | Shift+q | Open QR quoting the selected post |
| | Open settings | Alt+o | |
| | Close | Esc | Close dialogs and notifications |
| | Spoiler tags | Ctrl+s | Insert `[spoiler]` |
| | Code tags | Alt+c | Insert `[code]` |
| | Eqn tags | Alt+e | Insert `[eqn]` |
| | Math tags | Alt+m | Insert `[math]` |
| | SJIS tags | Alt+a | Insert `[sjis]` |
| | Toggle sage | Alt+s | Toggle sage in the options field |
| | Toggle Cooldown | Alt+Comma | Toggle the custom cooldown |
| | Post from URL | Alt+l | |
| | Add new post | Alt+n | Add a dump-list item |
| | Submit QR | Ctrl+Enter | |
| Thread | Watch | w | Watch thread |
| | Update | r | Update thread or refresh index |
| | Update thread watcher | Shift+r | |
| | Toggle thread watcher | t | |
| | Toggle threading | Shift+t | Quote threading |
| | Mark thread read | Ctrl+0 | From index (needs Unread Line in Index) |
| Images | Expand image | Shift+e | Selected post |
| | Expand images | e | All |
| | Open Gallery | g | |
| | Next Gallery Image | Right | |
| | Previous Gallery Image | Left | |
| | Advance Gallery | Enter | Next image, or play the video if Autoplay is off |
| | Pause | p | Video in the gallery |
| | Slideshow | Ctrl+Right | Gallery slideshow |
| | Rotate image clockwise | Shift+Right | |
| | Rotate image anticlockwise | Shift+Left | |
| | Download Gallery Image | Shift+j | |
| | fappeTyme | f | Toggle Fappe Tyme |
| | werkTyme | Shift+w | Toggle Werk Tyme |
| Board nav | Front page | 1 | |
| | Open front page | Shift+1 | In a new tab |
| | Next page | Ctrl+Right | |
| | Previous page | Ctrl+Left | |
| | Paged mode | Alt+1 | |
| | Infinite scrolling mode | Alt+2 | |
| | All pages mode | Alt+3 | |
| | Open catalog | Shift+c | |
| | Search form | Ctrl+Alt+s | Focus index search |
| | Cycle sort type | Alt+x | |
| Thread nav | Next thread | Ctrl+Down | |
| | Previous thread | Ctrl+Up | |
| | Expand thread | Ctrl+e | |
| | Open thread | o | Same tab |
| | Open thread tab | Shift+o | New tab |
| Reply nav | Next reply | j | Select the next reply |
| | Previous reply | k | |
| | Deselect reply | Shift+d | |
| | Hide | x | Hide thread (or the selected reply) |
| | Quick Filter MD5 | 5 | MD5-filter the selected post's file |
| | Previous Post Quoting You | Alt+Up | |
| | Next Post Quoting You | Alt+Down | |

`Ctrl+Right` is the default both for Slideshow (in the gallery) and for Next page (on the index). The context decides
which one runs.

---

## 6. Counts per area

| Area | Count |
|---|---|
| Miscellaneous options | 34 |
| Linkification options | 7 |
| Filtering options | 12 |
| Images and Videos options | 25 (plus 8 image-expansion and 6 gallery sub-options) |
| Post menu entries | 12 entries (9 Menu options; Filter submenu has 13 types; Archive submenu 8) |
| Monitoring options | 21 (plus 9 thread-watcher options, 7 updater checkboxes, and 7 watcher-panel actions) |
| Posting and Captchas options | 16 |
| Quote Links options | 17 |
| Header toggles / index settings | 9 / 9 (6 boolean, 3 string) |
| Filter types / filter options | 15 / 13 |
| Boardnav suffixes and keywords | 14 |
| Keybinds | 57 actions (Ctrl+Right is the default for both Slideshow and Next page) |

---

## 7. Phoenix Native (`phoenix-gui`) Parity Summary (2026-12-20)

- **XT Options (`app-core/src/xt_config.rs`):** All 176 boolean XT options are catalogued, persisted, and import/export round-tripped in `Settings -> XT Options` (`115` mapped to Phoenix settings, `43` always on in Phoenix, `18` browser-only / n/a in desktop, `0` unbuilt).
- **Keybinds (`app-core/src/hotkeys.rs`):** All 57 XT actions + 4 Phoenix actions are registered and configurable (`46` XT + `4` Phoenix active, including `fappeTyme`, `werkTyme`, and `phoenix:Quick search`; `11` index-only/browser-only actions marked unsupported).
- **Posting / Captcha / Menu:** Native QR, Oekaki editor (including post-menu `Edit image`), and native 4chan slider captcha are implemented; live 4chan posting (on by default; Settings → Enable posting to 4chan), live captcha solve, deletion (`usrdel`), and archive reports await live 4chan verification. See [parity.md](parity.md) for the full 27-group breakdown and release performance measurements.
