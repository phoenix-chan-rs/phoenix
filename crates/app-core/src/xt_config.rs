//! 4chan XT configuration metadata table, bidirectional `Conf <-> AppSettings` mapping,
//! thread monitoring/updater/index ordering logic, and Quick Reply persona/cooldown/title helpers.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

use chan_api::CatalogPage;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use storage::AppSettings;

use crate::hotkeys::{HOTKEY_ACTIONS, effective_bindings, import_xt_keybinds, is_xt_action};
use crate::sauce::XT_DEFAULT_SAUCES;

// ---------------------------------------------------------------------------
// XT Options Metadata Table (`xt_options.ts`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum XtStatus {
    Live,
    On,
    Todo,
    Na,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XtOption {
    pub key: &'static str,
    pub def: bool,
    pub desc: &'static str,
    pub depth: u8,
    pub status: XtStatus,
    pub note: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XtSection {
    pub title: &'static str,
    pub where_shown: Option<&'static str>,
    pub options: &'static [XtOption],
}

const fn opt(
    key: &'static str,
    def: bool,
    desc: &'static str,
    depth: u8,
    status: XtStatus,
    note: Option<&'static str>,
) -> XtOption {
    XtOption {
        key,
        def,
        desc,
        depth,
        status,
        note,
    }
}

const NA_BROWSER: Option<&str> = Some("Browser-only: nothing to do in a desktop app.");

/// The Main Settings tab sections, in 4chan XT's exact order and nesting.
pub const XT_MAIN: &[XtSection] = &[
    XtSection {
        title: "Miscellaneous",
        where_shown: None,
        options: &[
            opt(
                "JSON Index",
                true,
                "Replace the original board index with one supporting searching, sorting, infinite scrolling, and a catalog mode.",
                0,
                XtStatus::On,
                Some("Phoenix's board index and catalog are built from 4chan's JSON API."),
            ),
            opt(
                "Use 4chan XT Catalog",
                true,
                "Link to 4chan XT's catalog instead of the native 4chan one.",
                1,
                XtStatus::On,
                Some("Phoenix has its own catalog."),
            ),
            opt(
                "Index Refresh Notifications",
                false,
                "Show a notice at the top of the page when the index is refreshed.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Show Replies",
                true,
                "Show replies in the index, and also in the catalog if \"Catalog hover expand\" is checked.",
                1,
                XtStatus::On,
                None,
            ),
            opt(
                "Catalog Hover Expand",
                false,
                "Expand the comment and show more details when you hover over a thread in the catalog.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Catalog Hover Toggle",
                true,
                "Turn \"Catalog hover expand\" on and off by clicking in the catalog.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Pin Watched Threads",
                false,
                "Move watched threads to the start of the index.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Anchor Hidden Threads",
                true,
                "Move hidden threads to the end of the index.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Refreshed Navigation",
                false,
                "Refresh index when navigating through pages.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Follow Cursor",
                true,
                "Image Hover and Quote Preview move with the mouse cursor.",
                0,
                XtStatus::On,
                None,
            ),
            opt(
                "Open Threads in New Tab",
                false,
                "Make links to threads in the index / 4chan XT catalog open in a new tab.",
                0,
                XtStatus::Live,
                Some(
                    "Phoenix's own tabs: Ctrl+click or middle-click opens any thread in a background tab.",
                ),
            ),
            opt(
                "External Catalog",
                false,
                "Link to external catalog instead of the internal one.",
                0,
                XtStatus::Na,
                Some("Phoenix always uses its own catalog."),
            ),
            opt(
                "Catalog Links",
                false,
                "Add toggle link in header menu to turn Navigation links into links to each board's catalog.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Announcement Hiding",
                true,
                "Add button to hide 4chan announcements.",
                0,
                XtStatus::Na,
                Some("Phoenix does not show 4chan's announcements."),
            ),
            opt(
                "Desktop Notifications",
                true,
                "Enables desktop notifications across various 4chan XT features.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "404 Redirect",
                true,
                "Redirect dead threads and images to the archives.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Archive Report",
                true,
                "Enable reporting posts to supported archives.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Exempt Archives from Encryption",
                false,
                "Permit loading content from, and warningless redirects to, HTTP-only archives from HTTPS pages.",
                0,
                XtStatus::Na,
                Some("Mixed-content rules of web pages do not apply."),
            ),
            opt(
                "Keybinds",
                true,
                "Bind actions to keyboard shortcuts.",
                0,
                XtStatus::On,
                Some("Keybinds are always on; edit them on the Keybinds tab."),
            ),
            opt(
                "Time Formatting",
                true,
                "Localize and format timestamps. Has more options on the \"Advanced\" tab.",
                0,
                XtStatus::On,
                Some("Phoenix always formats dates; the format is on the Advanced tab."),
            ),
            opt(
                "Comment Expansion",
                true,
                "Expand comments that are too long to display on the index. Not applicable with JSON Index.",
                0,
                XtStatus::Na,
                Some("Phoenix's index always has the full comments."),
            ),
            opt(
                "File Info Formatting",
                true,
                "Reformat the file information.",
                0,
                XtStatus::On,
                Some("Phoenix always formats the file line; the format is on the Advanced tab."),
            ),
            opt(
                "Thread Expansion",
                true,
                "Add buttons to expand threads.",
                0,
                XtStatus::On,
                None,
            ),
            opt(
                "Index Navigation",
                false,
                "Add buttons to navigate between threads.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Reply Navigation",
                false,
                "Add buttons to navigate to top / bottom of thread.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Unique ID and Capcode Navigation",
                false,
                "Add buttons to navigate to posts having the same unique ID or capcode.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Custom Board Titles",
                true,
                "Allow editing of the board title and subtitle by ctrl/\u{2318}+clicking them.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Persistent Custom Board Titles",
                false,
                "Force custom board titles to be persistent, even if the board titles are updated.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Show Updated Notifications",
                true,
                "Show notifications when 4chan XT is successfully updated.",
                0,
                XtStatus::Na,
                Some("Phoenix updates as an app, not a userscript."),
            ),
            opt(
                "Color User IDs",
                true,
                "Assign unique colors to user IDs on boards that use them",
                0,
                XtStatus::On,
                None,
            ),
            opt(
                "Count Posts by ID",
                true,
                "Display number of posts in the thread when hovering over an ID.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Remove Spoilers",
                false,
                "Remove all spoilers in text.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Reveal Spoilers",
                false,
                "Indicate spoilers if Remove Spoilers is enabled, or make the text appear hovered if Remove Spoiler is disabled.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Normalize URL",
                true,
                "Rewrite the URL of the current page, removing slugs and excess slashes, and changing /res/ to /thread/.",
                0,
                XtStatus::Na,
                NA_BROWSER,
            ),
            opt(
                "Disable Autoplaying Sounds",
                false,
                "Prevent sounds on the page from autoplaying.",
                0,
                XtStatus::Na,
                Some("Phoenix does not run 4chan's page scripts or embeds that autoplay."),
            ),
            opt(
                "Disable Native Extension",
                true,
                "4chan XT is NOT designed to work with the native extension.",
                0,
                XtStatus::Na,
                Some("4chan's own extension never runs in Phoenix."),
            ),
            opt(
                "Enable Native Flash Embedding",
                true,
                "Activate the native extension's Flash embedding if the native extension is disabled.",
                0,
                XtStatus::Na,
                NA_BROWSER,
            ),
            opt(
                "Export History",
                true,
                "Export last read, your posts, etc. when exporting the setting",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Ask to Export History",
                true,
                "Ask if history should be exported when settings are exported.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Scroll Markers",
                true,
                "Mark your posts and replies to them on the scroll bar. Relies on the \"Highlight Posts Quoting You\" and \"Highlight Own Posts\" settings",
                0,
                XtStatus::Live,
                None,
            ),
        ],
    },
    XtSection {
        title: "Linkification",
        where_shown: None,
        options: &[
            opt(
                "Linkify",
                true,
                "Convert text into links where applicable.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Link Title",
                true,
                "Replace the link of a supported site with its actual title.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Link Title in the catalog",
                false,
                "Replace the link of a supported site with its actual title in the catalog too. Speed up performance for boards that have many embeds (e.g /vt/) if turned off",
                2,
                XtStatus::Live,
                None,
            ),
            opt(
                "Cover Preview",
                true,
                "Show preview of supported links on hover.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Embedding",
                true,
                "Embed supported services. Note: Some services don't work on HTTPS.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Auto-embed",
                false,
                "Auto-embed Linkify Embeds.",
                2,
                XtStatus::Live,
                None,
            ),
            opt(
                "Floating Embeds",
                false,
                "Embed content in a frame that remains in place when the page is scrolled.",
                2,
                XtStatus::Live,
                None,
            ),
        ],
    },
    XtSection {
        title: "Filtering",
        where_shown: None,
        options: &[
            opt(
                "Anonymize",
                false,
                "Make everyone Anonymous.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Filter",
                true,
                "Self-moderation placebo.",
                0,
                XtStatus::On,
                Some("Filters are always applied; edit them on the Filter tab."),
            ),
            opt(
                "Filtered Backlinks",
                false,
                "When enabled, shows backlinks to filtered posts with a line-through decoration. Otherwise, hides the backlinks.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Filter in Native Catalog",
                true,
                "Apply 4chan X filters in native catalog.",
                1,
                XtStatus::On,
                Some("Phoenix's catalog is always filtered."),
            ),
            opt(
                "MD5 Quick Filter Notifications",
                true,
                "Show notification when quick filtering MD5s using the button or keybind.",
                1,
                XtStatus::On,
                None,
            ),
            opt(
                "MD5 Quick Filter in the Catalog",
                true,
                "Quick filter by MD5 when clicking a thumbnail in the catalog and holding Shift. Disabling falls back on just hiding the thread.",
                1,
                XtStatus::On,
                None,
            ),
            opt(
                "MD5 Quick Filter in Threads",
                true,
                "Quick filter by MD5 when clicking a thumbnail in a thread while holding shift.",
                1,
                XtStatus::On,
                None,
            ),
            opt(
                "Recursive Hiding",
                true,
                "Hide replies of hidden posts, recursively.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Thread Hiding Buttons",
                true,
                "Add buttons to hide entire threads.",
                0,
                XtStatus::On,
                None,
            ),
            opt(
                "Reply Hiding Buttons",
                true,
                "Add buttons to hide single replies.",
                0,
                XtStatus::On,
                None,
            ),
            opt(
                "Stubs",
                true,
                "Show stubs of hidden threads / replies.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Filter Reason",
                false,
                "Show the reason the post was hidden in the stub. If disabled, you can hover over the stub to see the reason.",
                0,
                XtStatus::Live,
                None,
            ),
        ],
    },
    XtSection {
        title: "Images and Videos",
        where_shown: None,
        options: &[
            opt(
                "Image Expansion",
                true,
                "Expand images / videos.",
                0,
                XtStatus::On,
                None,
            ),
            opt(
                "Image Hover",
                true,
                "Show full image / video on mouseover.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Image Hover in Catalog",
                true,
                "Show full image / video on mouseover in 4chan XT catalog.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Gallery",
                true,
                "Adds a simple and cute image gallery. Has more options in the gallery menu.",
                0,
                XtStatus::On,
                None,
            ),
            opt(
                "Fullscreen Gallery",
                false,
                "Open gallery in fullscreen mode.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "PDF in Gallery",
                false,
                "Show PDF files in gallery.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Sauce",
                true,
                "Add sauce links to images.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "WEBM Metadata",
                true,
                "Add link to fetch title metadata from webm videos.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Reveal Spoiler Thumbnails",
                false,
                "Replace spoiler thumbnails with the original image.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Replace GIF",
                false,
                "Replace gif thumbnails with the actual image.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Replace JPG",
                false,
                "Replace jpg thumbnails with the actual image.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Replace PNG",
                false,
                "Replace png thumbnails with the actual image.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Replace WEBM",
                false,
                "Replace webm, mp4, and ogv thumbnails with the actual video. Probably will degrade browser performance ;)",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Image Prefetching",
                true,
                "Add a shortcut icon to the header to turn on image preloading.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Fappe Tyme",
                true,
                "Hide posts without images when header menu item is checked. *hint* *hint*",
                0,
                XtStatus::On,
                Some("Toggled with its keybind."),
            ),
            opt(
                "Werk Tyme",
                true,
                "Hide all post images when header menu item is checked.",
                0,
                XtStatus::On,
                Some("Toggled with its keybind."),
            ),
            opt(
                "Autoplay",
                true,
                "Videos begin playing immediately when opened.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Restart when Opened",
                false,
                "Restart GIFs and WebMs when you hover over or expand them.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Show Controls",
                true,
                "Show controls on videos expanded inline.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Click Passthrough",
                false,
                "Clicks on videos trigger your browser's default behavior. Videos can be contracted with button / dragging to the left.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Allow Sound",
                true,
                "Open videos with the sound unmuted.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Mouse Wheel Volume",
                true,
                "Adjust volume of videos with the mouse wheel over the thumbnail/filename/gallery.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Loop in New Tab",
                true,
                "Loop videos opened in their own tabs.",
                0,
                XtStatus::Na,
                Some("Phoenix has no browser tabs; see Loop videos in the Phoenix group."),
            ),
            opt(
                "Volume in New Tab",
                true,
                "Apply 4chan XT mute and volume settings to videos opened in their own tabs.",
                0,
                XtStatus::Na,
                Some("Phoenix has no browser tabs."),
            ),
            opt(
                "Enable sound posts",
                true,
                "Enable loading audio from [sound=] file names. This audio is fetched from third parties.",
                0,
                XtStatus::Live,
                None,
            ),
        ],
    },
    XtSection {
        title: "Menu",
        where_shown: None,
        options: &[
            opt(
                "Menu",
                true,
                "Add a drop-down menu to posts.",
                0,
                XtStatus::On,
                None,
            ),
            opt(
                "Report Link",
                true,
                "Add a report link to the menu.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Copy Text Link",
                true,
                "Add a link to copy the post's text.",
                1,
                XtStatus::On,
                None,
            ),
            opt(
                "Thread Hiding Link",
                true,
                "Add a link to hide entire threads.",
                1,
                XtStatus::On,
                None,
            ),
            opt(
                "Reply Hiding Link",
                true,
                "Add a link to hide single replies.",
                1,
                XtStatus::On,
                None,
            ),
            opt(
                "Delete Link",
                true,
                "Add post and image deletion links to the menu.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Archive Link",
                true,
                "Add an archive link to the menu.",
                1,
                XtStatus::On,
                None,
            ),
            opt(
                "Edit Link",
                true,
                "Add a link to edit the image in Tegaki, /i/'s painting program. Requires Quick Reply.",
                1,
                XtStatus::Live,
                Some(
                    "Phoenix opens the image in its own drawing editor (Tegaki is 4chan's page script).",
                ),
            ),
            opt(
                "Download Link",
                false,
                "Add a download with original filename link to the menu.",
                1,
                XtStatus::On,
                Some("Phoenix's menu always has Download file."),
            ),
        ],
    },
    XtSection {
        title: "Monitoring",
        where_shown: None,
        options: &[
            opt(
                "Thread Updater",
                true,
                "Fetch and insert new replies. Has more options in the header menu and the \"Advanced\" tab.",
                0,
                XtStatus::On,
                None,
            ),
            opt(
                "Unread Count",
                true,
                "Show the unread posts count in the tab title.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Quoted Title",
                false,
                "Change the page title to reflect you've been quoted.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Hide Unread Count at (0)",
                false,
                "Hide the unread posts count in the tab title when it reaches 0.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Unread Favicon",
                true,
                "Show a different favicon when there are unread posts.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Unread Line",
                true,
                "Show a line to distinguish read posts from unread ones.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Remember Last Read Post",
                true,
                "Remember how far you've read after you close the thread.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Scroll to Last Read Post",
                true,
                "Scroll back to the last read post when reopening a thread.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Unread Line in Index",
                false,
                "Show a line between read and unread posts in threads in the index.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Remove Thread Excerpt",
                false,
                "Replace the excerpt of the thread in the tab title with the board title.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Thread Stats",
                true,
                "Display reply and image count.",
                0,
                XtStatus::On,
                None,
            ),
            opt(
                "IP Count in Stats",
                true,
                "Display the unique IP count in the thread stats.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Page Count in Stats",
                true,
                "Display the page count in the thread stats.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Purge Position",
                false,
                "Update stats more often and add purge position when a thread is close to getting purged, for anons who manage general threads.",
                2,
                XtStatus::Live,
                None,
            ),
            opt(
                "Updater and Stats in Header",
                true,
                "Places the thread updater and thread stats in the header instead of floating them.",
                0,
                XtStatus::On,
                None,
            ),
            opt(
                "Thread Watcher",
                true,
                "Bookmark threads. Has more options in the thread watcher menu.",
                0,
                XtStatus::On,
                None,
            ),
            opt(
                "Fixed Thread Watcher",
                true,
                "Makes the thread watcher scroll with the page.",
                1,
                XtStatus::Na,
                Some("Phoenix's watcher is a side panel."),
            ),
            opt(
                "Persistent Thread Watcher",
                false,
                "The thread watcher will be visible when the page is loaded.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Mark New IPs",
                false,
                "Label each post from a new IP with the thread's current IP count.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Reply Pruning",
                true,
                "Add option in header menu to hide old replies in long threads. Activated by default in stickies.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Prune All Threads",
                false,
                "Activate Reply Pruning by default in all threads.",
                1,
                XtStatus::Live,
                None,
            ),
        ],
    },
    XtSection {
        title: "Posting and Captchas",
        where_shown: None,
        options: &[
            opt(
                "Enable posting to 4chan",
                true,
                "Let Quick Reply, new threads and Delete send to 4chan. Off: nothing is posted.",
                0,
                XtStatus::Live,
                Some("Phoenix's own switch; 4chan XT has no such option."),
            ),
            opt(
                "Quick Reply",
                true,
                "All-in-one form to reply, create threads, automate dumping and more.",
                0,
                XtStatus::On,
                None,
            ),
            opt(
                "Persistent QR",
                false,
                "The Quick reply won't disappear after posting.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Auto Hide QR",
                true,
                "Automatically hide the quick reply when posting.",
                2,
                XtStatus::Live,
                None,
            ),
            opt(
                "Open Post in New Tab",
                true,
                "Open new threads in a new tab, and open replies in a new tab if you're not already in the thread.",
                1,
                XtStatus::Live,
                Some("Opens a Phoenix tab."),
            ),
            opt(
                "Remember QR Size",
                false,
                "Remember the size of the Quick reply.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Remember Spoiler",
                false,
                "Remember the spoiler state, instead of resetting after posting.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Randomize Filename",
                false,
                "Set the filename to a random timestamp within the past year. Disabled on /f/.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Show New Thread Option in Threads",
                true,
                "Show the option to post a new / different thread from inside a thread.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Show Upload Progress",
                true,
                "Track progress of file uploads as percentage in submit button.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Cooldown",
                true,
                "Indicate the remaining time before posting again.",
                1,
                XtStatus::On,
                None,
            ),
            opt(
                "Posting Success Notifications",
                true,
                "Show notifications on successful post creation or file uploading.",
                1,
                XtStatus::On,
                None,
            ),
            opt(
                "Auto-load captcha",
                false,
                "Automatically load the captcha in the QR even if your post is empty.",
                1,
                XtStatus::Na,
                Some("Phoenix opens 4chan's captcha in its own window when you post."),
            ),
            opt(
                "Post on Captcha Completion",
                false,
                "Submit the post immediately when the captcha is completed.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Avoid OffscreenCanvas",
                false,
                "Do not use OffscreenCanvas when converting images, workaround for this LibreWolf bug",
                1,
                XtStatus::Na,
                Some("A workaround for a browser bug."),
            ),
            opt(
                "Force Noscript Captcha",
                false,
                "Use the non-Javascript fallback captcha even if Javascript is enabled.",
                0,
                XtStatus::Na,
                Some("Phoenix opens 4chan's captcha in its own window when you post."),
            ),
            opt(
                "Pass Link",
                false,
                "Add a 4chan Pass login link to the bottom of the page.",
                0,
                XtStatus::Na,
                Some("There is no 4chan page bottom in Phoenix."),
            ),
        ],
    },
    XtSection {
        title: "Quote Links",
        where_shown: None,
        options: &[
            opt(
                "Quote Backlinks",
                true,
                "Add quote backlinks.",
                0,
                XtStatus::On,
                None,
            ),
            opt(
                "OP Backlinks",
                true,
                "Add backlinks to the OP.",
                1,
                XtStatus::On,
                None,
            ),
            opt(
                "Bottom Backlinks",
                false,
                "Place backlinks at the bottom of posts.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Quote Inlining",
                true,
                "Inline quoted post on click.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Inline Cross-thread Quotes Only",
                false,
                "Don't inline quote links when the posts are visible in the thread.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Quote Hash Navigation",
                false,
                "Include an extra link after quotes for autoscrolling to quoted posts.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Forward Hiding",
                true,
                "Hide original posts of inlined backlinks.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Quote Previewing",
                true,
                "Show quoted post on hover.",
                0,
                XtStatus::On,
                None,
            ),
            opt(
                "Quote Highlighting",
                true,
                "Highlight the previewed post.",
                1,
                XtStatus::Live,
                None,
            ),
            opt(
                "Resurrect Quotes",
                true,
                "Link dead quotes to the archives, and support inlining/previewing of archive links like quote links.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Remember Your Posts",
                true,
                "Remember your posting history.",
                0,
                XtStatus::On,
                None,
            ),
            opt(
                "Mark Quotes of You",
                true,
                "Add '(You)' to quotes linking to your posts.",
                1,
                XtStatus::On,
                None,
            ),
            opt(
                "Highlight Posts Quoting You",
                true,
                "Highlights any posts that contain a quote to your post.",
                1,
                XtStatus::On,
                None,
            ),
            opt(
                "Highlight Own Posts",
                true,
                "Highlights own posts.",
                1,
                XtStatus::On,
                None,
            ),
            opt(
                "Mark OP Quotes",
                true,
                "Add '(OP)' to OP quotes.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Mark Cross-thread Quotes",
                true,
                "Add '(Cross-thread)' to cross-threads quotes.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Quote Threading",
                true,
                "Add option in header menu to thread conversations.",
                0,
                XtStatus::On,
                Some("Toggle threading with the header button or its keybind."),
            ),
        ],
    },
];

/// XT options kept in menus outside the Main tab.
pub const XT_MENUS: &[XtSection] = &[
    XtSection {
        title: "Image Expansion",
        where_shown: Some("header menu"),
        options: &[
            opt("Fit width", true, "", 0, XtStatus::Live, None),
            opt("Fit height", false, "", 0, XtStatus::Live, None),
            opt(
                "Scroll into view",
                true,
                "Scroll down when expanding images to bring the full image into view.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Expand spoilers",
                true,
                "Expand all images along with spoilers.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Expand videos",
                true,
                "Expand all images also expands videos.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Expand from here",
                false,
                "Expand all images only from current position to thread end.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Expand thread only",
                false,
                "In index, expand all images only within the current thread.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Advance on contract",
                false,
                "Advance to next post when contracting an expanded image.",
                0,
                XtStatus::Live,
                None,
            ),
        ],
    },
    XtSection {
        title: "Gallery",
        where_shown: Some("gallery menu"),
        options: &[
            opt("Hide Thumbnails", false, "", 0, XtStatus::Live, None),
            opt("Fit Width", true, "", 0, XtStatus::Live, None),
            opt("Fit Height", true, "", 0, XtStatus::Live, None),
            opt("Stretch to Fit", false, "", 0, XtStatus::Live, None),
            opt("Scroll to Post", true, "", 0, XtStatus::Live, None),
        ],
    },
    XtSection {
        title: "Thread Watcher",
        where_shown: Some("thread watcher menu"),
        options: &[
            opt(
                "Current Board",
                false,
                "Only show watched threads from the current board.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Auto Update Thread Watcher",
                true,
                "Periodically check status of watched threads.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Auto Watch",
                true,
                "Automatically watch threads you start.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Auto Watch Reply",
                true,
                "Automatically watch threads you reply to.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Auto Prune",
                false,
                "Automatically remove dead threads.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Show Page",
                true,
                "Show what page watched threads are on.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Show Unread Count",
                true,
                "Show number of unread posts in watched threads.",
                0,
                XtStatus::On,
                None,
            ),
            opt(
                "Show Site Prefix",
                true,
                "When multiple sites are shown in the thread watcher, add a prefix to board names to distinguish them.",
                0,
                XtStatus::Na,
                Some("Phoenix only shows 4chan."),
            ),
            opt(
                "Require OP Quote Link",
                false,
                "For purposes of thread watcher highlighting, only consider posts with a quote link to the OP as replies to the OP.",
                0,
                XtStatus::Live,
                None,
            ),
        ],
    },
    XtSection {
        title: "Thread Updater",
        where_shown: Some("updater menu"),
        options: &[
            opt(
                "Beep",
                false,
                "Beep on new post to completely read thread.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Beep Quoting You",
                false,
                "Beep on new post quoting you.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Auto Scroll",
                false,
                "Scroll updated posts into view. Only enabled at bottom of page.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Bottom Scroll",
                false,
                "Always scroll to the bottom, not the first new post. Useful for event threads.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Scroll BG",
                false,
                "Auto-scroll background tabs.",
                0,
                XtStatus::Na,
                Some("Phoenix has no background tabs."),
            ),
            opt(
                "Auto Update",
                true,
                "Automatically fetch new posts.",
                0,
                XtStatus::Live,
                None,
            ),
            opt(
                "Optional Increase",
                false,
                "Increase the intervals between updates on threads without new posts.",
                0,
                XtStatus::Live,
                None,
            ),
        ],
    },
];

pub const XT_FILTER_TYPES: &[(&str, &str)] = &[
    ("general", "General"),
    ("postID", "Post number"),
    ("name", "Name"),
    ("uniqueID", "Unique ID"),
    ("tripcode", "Tripcode"),
    ("capcode", "Capcode"),
    ("pass", "Pass Date"),
    ("email", "Email"),
    ("subject", "Subject"),
    ("comment", "Comment"),
    ("flag", "Flag"),
    ("filename", "Filename"),
    ("dimensions", "Image dimensions"),
    ("filesize", "Filesize"),
    ("MD5", "Image MD5"),
];

pub const XT_DEFAULT_BOARDNAV: &str = "[ toggle-all ]\n[current-index-text:\"Index\"\ncurrent-catalog-text:\"Catalog\"\ncurrent-expired-text:\"Expired\"\ncurrent-archive-text:\"Archive\"]\n[external-text:\"FAQ\",\"https://github.com/TuxedoTako/4chan-xt/wiki/Frequently-Asked-Questions\"]";

/// Iterates over every boolean option in [`XT_MAIN`] and [`XT_MENUS`].
pub fn xt_bool_options() -> Vec<XtOption> {
    XT_MAIN
        .iter()
        .chain(XT_MENUS.iter())
        .flat_map(|s| s.options.iter().copied())
        .collect()
}

/// Counts of boolean options by [`XtStatus`].
pub fn status_counts() -> BTreeMap<XtStatus, usize> {
    let mut out = BTreeMap::new();
    for s in [XtStatus::Live, XtStatus::On, XtStatus::Todo, XtStatus::Na] {
        out.insert(s, 0);
    }
    for o in xt_bool_options() {
        *out.entry(o.status).or_insert(0) += 1;
    }
    out
}

/// XT's default `Conf` object for all options shown in the Settings dialog.
pub fn xt_defaults() -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("sauces".into(), json!(XT_DEFAULT_SAUCES));
    out.insert(
        "archiveLists".into(),
        json!("https://4chenz.github.io/archives.json/archives.json"),
    );
    out.insert("archiveAutoUpdate".into(), json!(true));
    out.insert("externalCatalogURLs".into(), json!("//catalog.neet.tv/%board/;boards:4chan.org:3,a,adv,an,asp,biz,c,cgl,ck,cm,co,diy,f,fa,fit,g,gd,his,i,int,jp,k,lgbt,lit,m,mlp,mu,n,news,o,out,p,po,pol,s4s,sci,sp,tg,toy,trv,tv,v,vg,vip,vp,vr,w,wg,wsg,wsr,x"));
    out.insert("fourchanImageHost".into(), json!("i.4cdn.org"));
    out.insert("captchaLanguage".into(), json!(""));
    out.insert("boardnav".into(), json!(XT_DEFAULT_BOARDNAV));
    out.insert("time".into(), json!("%m/%d/%y(%a)%H:%M:%S"));
    out.insert("timeLocale".into(), json!(""));
    out.insert("RelativeTime".into(), json!("Hover"));
    out.insert("backlink".into(), json!(">>%id"));
    out.insert("pastedname".into(), json!("file"));
    out.insert("fileInfo".into(), json!("%l %d (%p%s, %r%g)"));
    out.insert(
        "QR.personas".into(),
        json!("#options:\"sage\";boards:jp;always"),
    );
    out.insert("favicon".into(), json!("ferongr"));
    out.insert("Interval".into(), json!(5));
    out.insert("customCooldown".into(), json!(0));
    out.insert("Custom CSS".into(), json!(true));
    out.insert("usercss".into(), json!(""));
    out.insert("jsWhitelist".into(), json!(""));
    out.insert("knownBanners".into(), json!(""));
    out.insert("XEmbedder".into(), json!("fxt"));
    out.insert("fxtLang".into(), json!(""));
    out.insert("fxtUrl".into(), json!("https://api.fxtwitter.com"));
    out.insert("fxtMaxReplies".into(), json!(5));
    out.insert("beepVolume".into(), json!(1));
    out.insert("beepSource".into(), json!(""));
    out.insert("Default Volume".into(), json!(1));
    out.insert("Slide Delay".into(), json!(6));
    out.insert("Index Mode".into(), json!("paged"));
    for o in xt_bool_options() {
        out.insert(o.key.into(), json!(o.def));
    }
    out.insert("Thread Quotes".into(), json!(false));
    out.insert("customCooldownEnabled".into(), json!(true));
    out.insert("Header catalog links".into(), json!(false));
    out
}

const REPLACE_KEYS: [&str; 3] = ["Replace GIF", "Replace JPG", "Replace PNG"];

fn num_val(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                t.parse::<f64>().ok().filter(|f| f.is_finite())
            }
        }
        _ => None,
    }
}

/// Returns true if `key` is linked bidirectionally to a field on [`AppSettings`].
pub fn is_linked(key: &str) -> bool {
    if is_xt_action(key) && HOTKEY_ACTIONS.iter().any(|a| a.id == key && a.supported) {
        return true;
    }
    matches!(
        key,
        "Desktop Notifications"
            | "404 Redirect"
            | "Recursive Hiding"
            | "Enable posting to 4chan"
            | "Stubs"
            | "Filter Reason"
            | "Image Hover"
            | "Image Hover in Catalog"
            | "Reveal Spoiler Thumbnails"
            | "Autoplay"
            | "Show Controls"
            | "Allow Sound"
            | "Unread Count"
            | "Quoted Title"
            | "Hide Unread Count at (0)"
            | "Unread Line"
            | "Remember Last Read Post"
            | "Scroll to Last Read Post"
            | "Quote Inlining"
            | "Quote Hash Navigation"
            | "Resurrect Quotes"
            | "Mark OP Quotes"
            | "Mark Cross-thread Quotes"
            | "Thread Quotes"
            | "Fit width"
            | "Fit height"
            | "Expand spoilers"
            | "Expand from here"
            | "Advance on contract"
            | "Hide Thumbnails"
            | "Fit Width"
            | "Fit Height"
            | "Current Board"
            | "Auto Update Thread Watcher"
            | "Auto Watch"
            | "Auto Watch Reply"
            | "Auto Prune"
            | "Unread Favicon"
            | "Unread Line in Index"
            | "Remove Thread Excerpt"
            | "IP Count in Stats"
            | "Page Count in Stats"
            | "Purge Position"
            | "Persistent Thread Watcher"
            | "Mark New IPs"
            | "Reply Pruning"
            | "Prune All Threads"
            | "Show Page"
            | "Require OP Quote Link"
            | "Pin Watched Threads"
            | "Anchor Hidden Threads"
            | "Index Refresh Notifications"
            | "Refreshed Navigation"
            | "Beep"
            | "Beep Quoting You"
            | "Auto Scroll"
            | "Bottom Scroll"
            | "Optional Increase"
            | "Index Navigation"
            | "Reply Navigation"
            | "Unique ID and Capcode Navigation"
            | "Scroll Markers"
            | "Export History"
            | "Ask to Export History"
            | "Max Replies"
            | "beepVolume"
            | "beepSource"
            | "Custom CSS"
            | "Fullscreen Gallery"
            | "PDF in Gallery"
            | "Sauce"
            | "WEBM Metadata"
            | "Replace WEBM"
            | "Image Prefetching"
            | "Restart when Opened"
            | "Click Passthrough"
            | "Mouse Wheel Volume"
            | "Enable sound posts"
            | "Scroll into view"
            | "Expand videos"
            | "Expand thread only"
            | "Stretch to Fit"
            | "Scroll to Post"
            | "sauces"
            | "fourchanImageHost"
            | "Linkify"
            | "Link Title"
            | "Link Title in the catalog"
            | "Cover Preview"
            | "Embedding"
            | "Auto-embed"
            | "Floating Embeds"
            | "XEmbedder"
            | "fxtLang"
            | "fxtUrl"
            | "fxtMaxReplies"
            | "Catalog Hover Expand"
            | "Catalog Hover Toggle"
            | "Catalog Links"
            | "Archive Report"
            | "Custom Board Titles"
            | "Persistent Custom Board Titles"
            | "Count Posts by ID"
            | "Remove Spoilers"
            | "Reveal Spoilers"
            | "Anonymize"
            | "Filtered Backlinks"
            | "Report Link"
            | "Delete Link"
            | "Edit Link"
            | "Persistent QR"
            | "Auto Hide QR"
            | "Remember QR Size"
            | "Remember Spoiler"
            | "Randomize Filename"
            | "Show New Thread Option in Threads"
            | "Show Upload Progress"
            | "Post on Captcha Completion"
            | "Bottom Backlinks"
            | "Inline Cross-thread Quotes Only"
            | "Forward Hiding"
            | "Quote Highlighting"
            | "customCooldownEnabled"
            | "Header catalog links"
            | "QR.personas"
            | "pastedname"
            | "customCooldown"
            | "Open Threads in New Tab"
            | "Open Post in New Tab"
            | "Replace GIF"
            | "Replace JPG"
            | "Replace PNG"
            | "time"
            | "fileInfo"
            | "RelativeTime"
            | "Relative Post Dates"
            | "backlink"
            | "Default Volume"
            | "Slide Delay"
            | "Auto Update"
            | "Interval"
            | "usercss"
            | "Index Mode"
            | "boardnav"
    )
}

/// Copies `conf` and updates every linked key from Phoenix's [`AppSettings`].
pub fn settings_to_conf(s: &AppSettings, conf: &Map<String, Value>) -> Map<String, Value> {
    let mut out = conf.clone();
    let mut set_b = |k: &str, v: bool| {
        out.insert(k.into(), Value::Bool(v));
    };

    set_b("Desktop Notifications", s.desktop_notifications);
    set_b("404 Redirect", s.archive_redirect);
    set_b("Recursive Hiding", s.recursive_hiding);
    set_b("Enable posting to 4chan", s.posting_enabled);
    set_b("Stubs", s.filter_stubs);
    set_b("Filter Reason", s.filter_reason);
    set_b("Image Hover", s.image_hover);
    set_b("Image Hover in Catalog", s.image_hover_catalog);
    set_b("Reveal Spoiler Thumbnails", s.reveal_spoilers);
    set_b("Autoplay", s.video_autoplay);
    set_b("Show Controls", s.video_controls);
    set_b("Allow Sound", s.video_allow_sound);
    set_b("Unread Count", s.unread_count);
    set_b("Quoted Title", s.quoted_title);
    set_b("Hide Unread Count at (0)", s.hide_unread_count_at_zero);
    set_b("Unread Line", s.unread_line);
    set_b("Remember Last Read Post", s.remember_last_read);
    set_b("Scroll to Last Read Post", s.scroll_to_last_read);
    set_b("Quote Inlining", s.inline_quotes);
    set_b("Quote Hash Navigation", s.quote_hash_navigation);
    set_b("Resurrect Quotes", s.resurrect_quotes);
    set_b("Mark OP Quotes", s.mark_op_quotes);
    set_b("Mark Cross-thread Quotes", s.mark_cross_thread_quotes);
    set_b("Thread Quotes", s.quote_threading);
    set_b("Fit width", s.expand_fit_width);
    set_b("Fit height", s.expand_fit_height);
    set_b("Expand spoilers", s.expand_spoilers);
    set_b("Expand from here", s.expand_from_here);
    set_b("Advance on contract", s.advance_on_contract);
    set_b("Hide Thumbnails", s.gallery_hide_thumbnails);
    set_b("Fit Width", s.gallery_fit_width);
    set_b("Fit Height", s.gallery_fit_height);
    set_b("Current Board", s.watcher_current_board);
    set_b("Auto Update Thread Watcher", s.watcher_auto_refresh);
    set_b("Auto Watch", s.auto_watch_thread);
    set_b("Auto Watch Reply", s.auto_watch_reply);
    set_b("Auto Prune", s.watcher_auto_prune);
    set_b("Unread Favicon", s.unread_favicon);
    set_b("Unread Line in Index", s.unread_line_index);
    set_b("Remove Thread Excerpt", s.remove_thread_excerpt);
    set_b("IP Count in Stats", s.stats_ip_count);
    set_b("Page Count in Stats", s.stats_page_count);
    set_b("Purge Position", s.purge_position);
    set_b("Persistent Thread Watcher", s.persistent_watcher);
    set_b("Mark New IPs", s.mark_new_ips);
    set_b("Reply Pruning", s.reply_pruning);
    set_b("Prune All Threads", s.prune_all_threads);
    set_b("Show Page", s.watcher_show_page);
    set_b("Require OP Quote Link", s.watcher_require_op_quote);
    set_b("Pin Watched Threads", s.pin_watched_threads);
    set_b("Anchor Hidden Threads", s.anchor_hidden_threads);
    set_b("Index Refresh Notifications", s.index_refresh_notifications);
    set_b("Refreshed Navigation", s.refreshed_navigation);
    set_b("Beep", s.updater_beep);
    set_b("Beep Quoting You", s.updater_beep_quoting_you);
    set_b("Auto Scroll", s.updater_auto_scroll);
    set_b("Bottom Scroll", s.updater_bottom_scroll);
    set_b("Optional Increase", s.updater_optional_increase);
    set_b("Index Navigation", s.index_navigation);
    set_b("Reply Navigation", s.reply_navigation);
    set_b("Unique ID and Capcode Navigation", s.id_capcode_navigation);
    set_b("Scroll Markers", s.scroll_markers);
    set_b("Export History", s.export_history);
    set_b("Ask to Export History", s.ask_export_history);
    set_b("Custom CSS", s.enable_custom_css);
    set_b("Fullscreen Gallery", s.gallery_fullscreen);
    set_b("PDF in Gallery", s.gallery_pdf);
    set_b("Sauce", s.sauce);
    set_b("WEBM Metadata", s.webm_metadata);
    set_b("Replace WEBM", s.replace_webm);
    set_b("Image Prefetching", s.image_prefetching);
    set_b("Restart when Opened", s.restart_when_opened);
    set_b("Click Passthrough", s.click_passthrough);
    set_b("Mouse Wheel Volume", s.mouse_wheel_volume);
    set_b("Enable sound posts", s.sound_posts);
    set_b("Scroll into view", s.expand_scroll_into_view);
    set_b("Expand videos", s.expand_videos);
    set_b("Expand thread only", s.expand_thread_only);
    set_b("Stretch to Fit", s.gallery_stretch_to_fit);
    set_b("Scroll to Post", s.gallery_scroll_to_post);
    set_b("Linkify", s.linkify);
    set_b("Link Title", s.link_title);
    set_b("Link Title in the catalog", s.link_title_catalog);
    set_b("Cover Preview", s.cover_preview);
    set_b("Embedding", s.embedding);
    set_b("Auto-embed", s.auto_embed);
    set_b("Floating Embeds", s.floating_embeds);
    set_b("Catalog Hover Expand", s.catalog_hover_expand);
    set_b("Catalog Hover Toggle", s.catalog_hover_toggle);
    set_b("Catalog Links", s.catalog_links);
    set_b("Archive Report", s.archive_report);
    set_b("Custom Board Titles", s.custom_board_titles);
    set_b("Persistent Custom Board Titles", s.persistent_board_titles);
    set_b("Count Posts by ID", s.count_posts_by_id);
    set_b("Remove Spoilers", s.remove_spoilers);
    set_b("Reveal Spoilers", s.reveal_text_spoilers);
    set_b("Anonymize", s.anonymize);
    set_b("Filtered Backlinks", s.filtered_backlinks);
    set_b("Report Link", s.menu_report_link);
    set_b("Delete Link", s.menu_delete_link);
    set_b("Edit Link", s.menu_edit_link);
    set_b("Persistent QR", s.qr_persistent);
    set_b("Auto Hide QR", s.qr_auto_hide);
    set_b("Remember QR Size", s.qr_remember_size);
    set_b("Remember Spoiler", s.qr_remember_spoiler);
    set_b("Randomize Filename", s.qr_randomize_filename);
    set_b("Show New Thread Option in Threads", s.qr_new_thread_option);
    set_b("Show Upload Progress", s.qr_upload_progress);
    set_b("Post on Captcha Completion", s.qr_post_on_captcha);
    set_b("Bottom Backlinks", s.bottom_backlinks);
    set_b(
        "Inline Cross-thread Quotes Only",
        s.inline_cross_thread_only,
    );
    set_b("Forward Hiding", s.forward_hiding);
    set_b("Quote Highlighting", s.quote_highlighting);
    set_b("customCooldownEnabled", s.qr_custom_cooldown_enabled);
    set_b("Header catalog links", s.header_catalog_links);
    set_b("Open Threads in New Tab", s.open_threads_in_new_tab);
    set_b("Open Post in New Tab", s.open_post_in_new_tab);

    // Numeric / string / composite links
    out.insert("Max Replies".into(), json!(s.max_replies));
    out.insert("beepVolume".into(), json!(f64::from(s.beep_volume) / 100.0));
    out.insert("beepSource".into(), json!(s.beep_source));
    out.insert("sauces".into(), json!(s.sauces));
    if !(s.image_host == "i.4cdn.org"
        && conf
            .get("fourchanImageHost")
            .and_then(Value::as_str)
            .is_some_and(|v| v.trim().is_empty()))
    {
        out.insert("fourchanImageHost".into(), json!(s.image_host));
    }
    out.insert("XEmbedder".into(), json!(s.x_embedder));
    out.insert("fxtLang".into(), json!(s.fxt_lang));
    out.insert("fxtUrl".into(), json!(s.fxt_url));
    if out.get("fxtMaxReplies").is_some_and(Value::is_string) {
        out.insert("fxtMaxReplies".into(), json!(s.fxt_max_replies.to_string()));
    } else {
        out.insert("fxtMaxReplies".into(), json!(s.fxt_max_replies));
    }
    out.insert("QR.personas".into(), json!(s.qr_personas));
    out.insert("pastedname".into(), json!(s.qr_pasted_name));
    if out.get("customCooldown").is_some_and(Value::is_string) {
        out.insert(
            "customCooldown".into(),
            json!(s.qr_custom_cooldown.to_string()),
        );
    } else {
        out.insert("customCooldown".into(), json!(s.qr_custom_cooldown));
    }

    let any_replace = REPLACE_KEYS
        .iter()
        .any(|k| out.get(*k) == Some(&Value::Bool(true)));
    if any_replace != s.replace_thumbnails {
        for k in REPLACE_KEYS {
            out.insert(k.into(), Value::Bool(s.replace_thumbnails));
        }
    }

    out.insert("time".into(), json!(s.time_format));
    out.insert("fileInfo".into(), json!(s.file_info_format));

    let cur_rel = out.get("RelativeTime").and_then(Value::as_str);
    let rel_is_show = matches!(cur_rel, Some("Show" | "Both" | "BothRelativeFirst"));
    if s.relative_dates != rel_is_show {
        out.insert(
            "RelativeTime".into(),
            json!(if s.relative_dates { "Show" } else { "Hover" }),
        );
    }
    if out
        .get("Relative Post Dates")
        .is_some_and(Value::is_boolean)
    {
        out.insert("Relative Post Dates".into(), Value::Bool(s.relative_dates));
    }

    out.insert("backlink".into(), json!(s.backlink_format));
    out.insert(
        "Default Volume".into(),
        json!(f64::from(s.video_volume) / 100.0),
    );
    out.insert(
        "Slide Delay".into(),
        json!(f64::from(s.gallery_slide_delay_ms) / 1000.0),
    );

    out.insert("Auto Update".into(), Value::Bool(s.auto_update_secs > 0));
    if s.auto_update_secs > 0 {
        if out.get("Interval").is_some_and(Value::is_string) {
            out.insert("Interval".into(), json!(s.auto_update_secs.to_string()));
        } else {
            out.insert("Interval".into(), json!(s.auto_update_secs));
        }
    }

    out.insert("usercss".into(), json!(s.custom_css));
    if s.index_mode == "catalog" {
        out.insert("Index Mode".into(), json!("catalog"));
    } else if out.get("Index Mode").and_then(Value::as_str) == Some("catalog")
        || !out.get("Index Mode").is_some_and(Value::is_string)
    {
        out.insert("Index Mode".into(), json!("paged"));
    }
    if !s.boardnav.trim().is_empty() {
        out.insert("boardnav".into(), json!(s.boardnav));
    }

    let bindings = effective_bindings(&s.hotkeys);
    for a in HOTKEY_ACTIONS {
        if !is_xt_action(a.id) || !a.supported {
            continue;
        }
        let val = bindings
            .get(a.id)
            .filter(|k| !k.is_empty())
            .map_or("none", String::as_str);
        out.insert(a.id.into(), json!(val));
    }

    out
}

/// Applies linked keys from `conf` onto a copy of `base`, returning the updated [`AppSettings`].
pub fn conf_to_settings(
    conf: &Map<String, Value>,
    base: &AppSettings,
    for_import: bool,
) -> AppSettings {
    static HOST_RE: OnceLock<Regex> = OnceLock::new();
    static HTTP_URL_RE: OnceLock<Regex> = OnceLock::new();
    let host_re = HOST_RE.get_or_init(|| Regex::new(r"(?i)^[a-z0-9.-]+(?::\d+)?$").unwrap());
    let http_url_re = HTTP_URL_RE.get_or_init(|| Regex::new(r"(?i)^https?://[^\s/?#]+").unwrap());

    let mut s = base.clone();
    let get_b = |k: &str| conf.get(k).and_then(Value::as_bool);

    if let Some(v) = get_b("Desktop Notifications") {
        s.desktop_notifications = v;
    }
    if let Some(v) = get_b("404 Redirect") {
        s.archive_redirect = v;
    }
    if let Some(v) = get_b("Recursive Hiding") {
        s.recursive_hiding = v;
    }
    if let Some(v) = get_b("Enable posting to 4chan") {
        s.posting_enabled = v;
    }
    if let Some(v) = get_b("Stubs") {
        s.filter_stubs = v;
    }
    if let Some(v) = get_b("Filter Reason") {
        s.filter_reason = v;
    }
    if !for_import && let Some(v) = get_b("Image Hover") {
        s.image_hover = v;
    }
    if let Some(v) = get_b("Image Hover in Catalog") {
        s.image_hover_catalog = v;
    }
    if let Some(v) = get_b("Reveal Spoiler Thumbnails") {
        s.reveal_spoilers = v;
    }
    if let Some(v) = get_b("Autoplay") {
        s.video_autoplay = v;
    }
    if let Some(v) = get_b("Show Controls") {
        s.video_controls = v;
    }
    if let Some(v) = get_b("Allow Sound") {
        s.video_allow_sound = v;
    }
    if let Some(v) = get_b("Unread Count") {
        s.unread_count = v;
    }
    if let Some(v) = get_b("Quoted Title") {
        s.quoted_title = v;
    }
    if let Some(v) = get_b("Hide Unread Count at (0)") {
        s.hide_unread_count_at_zero = v;
    }
    if let Some(v) = get_b("Unread Line") {
        s.unread_line = v;
    }
    if let Some(v) = get_b("Remember Last Read Post") {
        s.remember_last_read = v;
    }
    if let Some(v) = get_b("Scroll to Last Read Post") {
        s.scroll_to_last_read = v;
    }
    if !for_import && let Some(v) = get_b("Quote Inlining") {
        s.inline_quotes = v;
    }
    if let Some(v) = get_b("Quote Hash Navigation") {
        s.quote_hash_navigation = v;
    }
    if let Some(v) = get_b("Resurrect Quotes") {
        s.resurrect_quotes = v;
    }
    if let Some(v) = get_b("Mark OP Quotes") {
        s.mark_op_quotes = v;
    }
    if let Some(v) = get_b("Mark Cross-thread Quotes") {
        s.mark_cross_thread_quotes = v;
    }
    if let Some(v) = get_b("Thread Quotes") {
        s.quote_threading = v;
    }
    if let Some(v) = get_b("Fit width") {
        s.expand_fit_width = v;
    }
    if let Some(v) = get_b("Fit height") {
        s.expand_fit_height = v;
    }
    if let Some(v) = get_b("Expand spoilers") {
        s.expand_spoilers = v;
    }
    if let Some(v) = get_b("Expand from here") {
        s.expand_from_here = v;
    }
    if let Some(v) = get_b("Advance on contract") {
        s.advance_on_contract = v;
    }
    if let Some(v) = get_b("Hide Thumbnails") {
        s.gallery_hide_thumbnails = v;
    }
    if let Some(v) = get_b("Fit Width") {
        s.gallery_fit_width = v;
    }
    if let Some(v) = get_b("Fit Height") {
        s.gallery_fit_height = v;
    }
    if let Some(v) = get_b("Current Board") {
        s.watcher_current_board = v;
    }
    if let Some(v) = get_b("Auto Update Thread Watcher") {
        s.watcher_auto_refresh = v;
    }
    if let Some(v) = get_b("Auto Watch") {
        s.auto_watch_thread = v;
    }
    if let Some(v) = get_b("Auto Watch Reply") {
        s.auto_watch_reply = v;
    }
    if let Some(v) = get_b("Auto Prune") {
        s.watcher_auto_prune = v;
    }
    if let Some(v) = get_b("Unread Favicon") {
        s.unread_favicon = v;
    }
    if let Some(v) = get_b("Unread Line in Index") {
        s.unread_line_index = v;
    }
    if let Some(v) = get_b("Remove Thread Excerpt") {
        s.remove_thread_excerpt = v;
    }
    if let Some(v) = get_b("IP Count in Stats") {
        s.stats_ip_count = v;
    }
    if let Some(v) = get_b("Page Count in Stats") {
        s.stats_page_count = v;
    }
    if let Some(v) = get_b("Purge Position") {
        s.purge_position = v;
    }
    if let Some(v) = get_b("Persistent Thread Watcher") {
        s.persistent_watcher = v;
    }
    if let Some(v) = get_b("Mark New IPs") {
        s.mark_new_ips = v;
    }
    if let Some(v) = get_b("Reply Pruning") {
        s.reply_pruning = v;
    }
    if let Some(v) = get_b("Prune All Threads") {
        s.prune_all_threads = v;
    }
    if let Some(v) = get_b("Show Page") {
        s.watcher_show_page = v;
    }
    if let Some(v) = get_b("Require OP Quote Link") {
        s.watcher_require_op_quote = v;
    }
    if let Some(v) = get_b("Pin Watched Threads") {
        s.pin_watched_threads = v;
    }
    if let Some(v) = get_b("Anchor Hidden Threads") {
        s.anchor_hidden_threads = v;
    }
    if let Some(v) = get_b("Index Refresh Notifications") {
        s.index_refresh_notifications = v;
    }
    if let Some(v) = get_b("Refreshed Navigation") {
        s.refreshed_navigation = v;
    }
    if let Some(v) = get_b("Beep") {
        s.updater_beep = v;
    }
    if let Some(v) = get_b("Beep Quoting You") {
        s.updater_beep_quoting_you = v;
    }
    if let Some(v) = get_b("Auto Scroll") {
        s.updater_auto_scroll = v;
    }
    if let Some(v) = get_b("Bottom Scroll") {
        s.updater_bottom_scroll = v;
    }
    if let Some(v) = get_b("Optional Increase") {
        s.updater_optional_increase = v;
    }
    if let Some(v) = get_b("Index Navigation") {
        s.index_navigation = v;
    }
    if let Some(v) = get_b("Reply Navigation") {
        s.reply_navigation = v;
    }
    if let Some(v) = get_b("Unique ID and Capcode Navigation") {
        s.id_capcode_navigation = v;
    }
    if let Some(v) = get_b("Scroll Markers") {
        s.scroll_markers = v;
    }
    if let Some(v) = get_b("Export History") {
        s.export_history = v;
    }
    if let Some(v) = get_b("Ask to Export History") {
        s.ask_export_history = v;
    }
    if !for_import && let Some(v) = get_b("Custom CSS") {
        s.enable_custom_css = v;
    }
    if let Some(v) = get_b("Fullscreen Gallery") {
        s.gallery_fullscreen = v;
    }
    if let Some(v) = get_b("PDF in Gallery") {
        s.gallery_pdf = v;
    }
    if let Some(v) = get_b("Sauce") {
        s.sauce = v;
    }
    if let Some(v) = get_b("WEBM Metadata") {
        s.webm_metadata = v;
    }
    if let Some(v) = get_b("Replace WEBM") {
        s.replace_webm = v;
    }
    if let Some(v) = get_b("Image Prefetching") {
        s.image_prefetching = v;
    }
    if let Some(v) = get_b("Restart when Opened") {
        s.restart_when_opened = v;
    }
    if let Some(v) = get_b("Click Passthrough") {
        s.click_passthrough = v;
    }
    if let Some(v) = get_b("Mouse Wheel Volume") {
        s.mouse_wheel_volume = v;
    }
    if let Some(v) = get_b("Enable sound posts") {
        s.sound_posts = v;
    }
    if let Some(v) = get_b("Scroll into view") {
        s.expand_scroll_into_view = v;
    }
    if let Some(v) = get_b("Expand videos") {
        s.expand_videos = v;
    }
    if let Some(v) = get_b("Expand thread only") {
        s.expand_thread_only = v;
    }
    if let Some(v) = get_b("Stretch to Fit") {
        s.gallery_stretch_to_fit = v;
    }
    if let Some(v) = get_b("Scroll to Post") {
        s.gallery_scroll_to_post = v;
    }
    if let Some(v) = get_b("Linkify") {
        s.linkify = v;
    }
    if let Some(v) = get_b("Link Title") {
        s.link_title = v;
    }
    if let Some(v) = get_b("Link Title in the catalog") {
        s.link_title_catalog = v;
    }
    if let Some(v) = get_b("Cover Preview") {
        s.cover_preview = v;
    }
    if let Some(v) = get_b("Embedding") {
        s.embedding = v;
    }
    if let Some(v) = get_b("Auto-embed") {
        s.auto_embed = v;
    }
    if let Some(v) = get_b("Floating Embeds") {
        s.floating_embeds = v;
    }
    if let Some(v) = get_b("Catalog Hover Expand") {
        s.catalog_hover_expand = v;
    }
    if let Some(v) = get_b("Catalog Hover Toggle") {
        s.catalog_hover_toggle = v;
    }
    if let Some(v) = get_b("Catalog Links") {
        s.catalog_links = v;
    }
    if let Some(v) = get_b("Archive Report") {
        s.archive_report = v;
    }
    if let Some(v) = get_b("Custom Board Titles") {
        s.custom_board_titles = v;
    }
    if let Some(v) = get_b("Persistent Custom Board Titles") {
        s.persistent_board_titles = v;
    }
    if let Some(v) = get_b("Count Posts by ID") {
        s.count_posts_by_id = v;
    }
    if let Some(v) = get_b("Remove Spoilers") {
        s.remove_spoilers = v;
    }
    if let Some(v) = get_b("Reveal Spoilers") {
        s.reveal_text_spoilers = v;
    }
    if let Some(v) = get_b("Anonymize") {
        s.anonymize = v;
    }
    if let Some(v) = get_b("Filtered Backlinks") {
        s.filtered_backlinks = v;
    }
    if let Some(v) = get_b("Report Link") {
        s.menu_report_link = v;
    }
    if let Some(v) = get_b("Delete Link") {
        s.menu_delete_link = v;
    }
    if let Some(v) = get_b("Edit Link") {
        s.menu_edit_link = v;
    }
    if let Some(v) = get_b("Persistent QR") {
        s.qr_persistent = v;
    }
    if let Some(v) = get_b("Auto Hide QR") {
        s.qr_auto_hide = v;
    }
    if let Some(v) = get_b("Remember QR Size") {
        s.qr_remember_size = v;
    }
    if let Some(v) = get_b("Remember Spoiler") {
        s.qr_remember_spoiler = v;
    }
    if let Some(v) = get_b("Randomize Filename") {
        s.qr_randomize_filename = v;
    }
    if let Some(v) = get_b("Show New Thread Option in Threads") {
        s.qr_new_thread_option = v;
    }
    if let Some(v) = get_b("Show Upload Progress") {
        s.qr_upload_progress = v;
    }
    if let Some(v) = get_b("Post on Captcha Completion") {
        s.qr_post_on_captcha = v;
    }
    if let Some(v) = get_b("Bottom Backlinks") {
        s.bottom_backlinks = v;
    }
    if let Some(v) = get_b("Inline Cross-thread Quotes Only") {
        s.inline_cross_thread_only = v;
    }
    if let Some(v) = get_b("Forward Hiding") {
        s.forward_hiding = v;
    }
    if let Some(v) = get_b("Quote Highlighting") {
        s.quote_highlighting = v;
    }
    if let Some(v) = get_b("customCooldownEnabled") {
        s.qr_custom_cooldown_enabled = v;
    }
    if let Some(v) = get_b("Header catalog links") {
        s.header_catalog_links = v;
    }
    if let Some(v) = get_b("Open Threads in New Tab") {
        s.open_threads_in_new_tab = v;
    }
    if let Some(v) = get_b("Open Post in New Tab") {
        s.open_post_in_new_tab = v;
    }

    if let Some(v) = num_val(conf.get("Max Replies"))
        && v >= 0.0
    {
        s.max_replies = v.min(100_000.0).round() as u32;
    }
    if let Some(v) = num_val(conf.get("beepVolume")) {
        s.beep_volume = (v.clamp(0.01, 1.0) * 100.0).round() as u32;
    }
    if let Some(v) = conf.get("beepSource").and_then(Value::as_str) {
        s.beep_source = v.trim().to_owned();
    }
    if let Some(v) = conf.get("sauces").and_then(Value::as_str) {
        s.sauces = v.to_owned();
    }
    if let Some(v) = conf.get("fourchanImageHost").and_then(Value::as_str) {
        let trimmed = v.trim();
        let without_scheme = match trimmed.find("://") {
            Some(pos) if trimmed[..pos].bytes().all(|b| b.is_ascii_alphabetic()) => {
                &trimmed[pos + 3..]
            }
            _ => trimmed,
        };
        let host = without_scheme.trim_end_matches('/');
        if host.is_empty() {
            s.image_host = "i.4cdn.org".to_owned();
        } else if host_re.is_match(host) {
            s.image_host = host.to_owned();
        }
    }
    if let Some(v) = conf.get("XEmbedder").and_then(Value::as_str)
        && matches!(v, "fxt" | "tf")
    {
        s.x_embedder = v.to_owned();
    }
    if let Some(v) = conf.get("fxtLang").and_then(Value::as_str) {
        s.fxt_lang = v.trim().to_owned();
    }
    if let Some(v) = conf.get("fxtUrl").and_then(Value::as_str) {
        let t = v.trim();
        if http_url_re.is_match(t) {
            s.fxt_url = t.to_owned();
        }
    }
    if let Some(v) = num_val(conf.get("fxtMaxReplies"))
        && v >= 0.0
    {
        s.fxt_max_replies = v.min(100.0).round() as u32;
    }
    if let Some(v) = conf.get("QR.personas").and_then(Value::as_str) {
        s.qr_personas = v.to_owned();
    }
    if let Some(v) = conf.get("pastedname").and_then(Value::as_str) {
        let t = v.trim();
        if !t.is_empty() {
            s.qr_pasted_name = t.to_owned();
        }
    }
    if let Some(v) = num_val(conf.get("customCooldown")) {
        s.qr_custom_cooldown = v.clamp(0.0, 3600.0).round() as u32;
    }
    let replace_present = REPLACE_KEYS
        .iter()
        .any(|k| conf.get(*k).is_some_and(Value::is_boolean));
    if replace_present {
        s.replace_thumbnails = REPLACE_KEYS
            .iter()
            .any(|k| conf.get(*k) == Some(&Value::Bool(true)));
    }
    if let Some(v) = conf.get("time").and_then(Value::as_str)
        && !v.trim().is_empty()
    {
        s.time_format = v.to_owned();
    }
    if let Some(v) = conf.get("fileInfo").and_then(Value::as_str)
        && !v.trim().is_empty()
    {
        s.file_info_format = v.to_owned();
    }
    if let Some(v) = conf.get("RelativeTime").and_then(Value::as_str)
        && !v.is_empty()
    {
        s.relative_dates = matches!(v, "Show" | "Both" | "BothRelativeFirst");
    } else if let Some(b) = get_b("Relative Post Dates") {
        s.relative_dates = b;
    }
    if let Some(v) = conf.get("backlink").and_then(Value::as_str)
        && v.contains("%id")
    {
        s.backlink_format = v.to_owned();
    }
    if let Some(v) = num_val(conf.get("Default Volume")) {
        s.video_volume = (v.clamp(0.0, 1.0) * 100.0).round() as u32;
    }
    if let Some(v) = num_val(conf.get("Slide Delay"))
        && v > 0.0
    {
        s.gallery_slide_delay_ms = (v.min(600.0) * 1000.0).round() as u32;
    }
    if !for_import {
        if get_b("Auto Update") == Some(false) {
            s.auto_update_secs = 0;
        } else if let Some(v) = num_val(conf.get("Interval"))
            && v >= 1.0
        {
            s.auto_update_secs = v.min(3600.0).round() as u32;
        } else if get_b("Auto Update") == Some(true) && s.auto_update_secs == 0 {
            s.auto_update_secs = AppSettings::default().auto_update_secs;
        }
        if let Some(v) = conf.get("usercss").and_then(Value::as_str) {
            s.custom_css = v.to_owned();
        }
        if let Some(v) = conf.get("boardnav").and_then(Value::as_str) {
            s.boardnav = v.to_owned();
        }
    }
    if let Some(v) = conf.get("Index Mode").and_then(Value::as_str) {
        s.index_mode = if v == "catalog" {
            "catalog".to_owned()
        } else {
            "paged".to_owned()
        };
    }

    let kb = import_xt_keybinds(conf, &s.hotkeys);
    if !kb.imported.is_empty() {
        s.hotkeys = kb.overrides;
    }

    s
}

/// Dialog view of Conf: XT defaults, then stored Conf, then Phoenix's settings.
pub fn effective_conf(stored: Option<&Map<String, Value>>, s: &AppSettings) -> Map<String, Value> {
    let mut base = xt_defaults();
    if let Some(st) = stored {
        for (k, v) in st {
            base.insert(k.clone(), v.clone());
        }
    }
    settings_to_conf(s, &base)
}

/// Resets all XT options to defaults while keeping non-option Conf data (e.g. `watchedThreads`)
/// and unlinked Phoenix settings (e.g. `favorite_boards`).
pub fn reset_conf(
    stored: Option<&Map<String, Value>>,
    s: &AppSettings,
) -> (Map<String, Value>, AppSettings) {
    let defaults = xt_defaults();
    let hotkey_ids: HashSet<&str> = HOTKEY_ACTIONS.iter().map(|a| a.id).collect();
    let mut kept = Map::new();
    if let Some(st) = stored {
        for (k, v) in st {
            if !defaults.contains_key(k) && !hotkey_ids.contains(k.as_str()) {
                kept.insert(k.clone(), v.clone());
            }
        }
    }
    for (k, v) in &defaults {
        kept.insert(k.clone(), v.clone());
    }
    // Reset all linked fields to Phoenix's defaults while preserving unlinked fields like favorite_boards.
    let phoenix_def = AppSettings::default();
    let mut reset_settings = conf_to_settings(&defaults, s, false);
    reset_settings.filter_reason = phoenix_def.filter_reason;
    reset_settings.relative_dates = phoenix_def.relative_dates;
    reset_settings.quoted_title = phoenix_def.quoted_title;
    reset_settings.auto_update_secs = phoenix_def.auto_update_secs;
    reset_settings.index_mode = phoenix_def.index_mode;
    reset_settings.boardnav = phoenix_def.boardnav;
    reset_settings.enable_custom_css = phoenix_def.enable_custom_css;
    reset_settings.hotkeys = phoenix_def.hotkeys;

    let conf = settings_to_conf(&reset_settings, &kept);
    (conf, reset_settings)
}

// ---------------------------------------------------------------------------
// Monitoring, Updater, Pruning & Index Order (`xt_monitor_logic.ts`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum FaviconState {
    Default,
    Unread,
    UnreadY,
    Dead,
    UnreadDead,
    UnreadDeadY,
}

pub fn favicon_state(unread: usize, quoting_you: usize, dead: bool) -> FaviconState {
    if quoting_you > 0 {
        if dead {
            FaviconState::UnreadDeadY
        } else {
            FaviconState::UnreadY
        }
    } else if unread > 0 {
        if dead {
            FaviconState::UnreadDead
        } else {
            FaviconState::Unread
        }
    } else if dead {
        FaviconState::Dead
    } else {
        FaviconState::Default
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadPageInfo {
    pub page: u32,
    pub last_page: bool,
    pub below: usize,
}

pub fn thread_page_info(pages: &[CatalogPage], thread_no: u64) -> Option<ThreadPageInfo> {
    let total: usize = pages.iter().map(|p| p.threads.len()).sum();
    let last_page_size = pages.last().map_or(0, |p| p.threads.len());
    let mut i = 0usize;
    for (p_idx, page) in pages.iter().enumerate() {
        for t in &page.threads {
            if t.no == thread_no {
                let page_num = if page.page > 0 {
                    page.page
                } else {
                    (p_idx + 1) as u32
                };
                return Some(ThreadPageInfo {
                    page: page_num,
                    last_page: pages.len() > 1 && i >= total.saturating_sub(last_page_size),
                    below: total.saturating_sub(i + 1),
                });
            }
            i += 1;
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadPageStatus {
    Unknown,
    Live(ThreadPageInfo),
    Dead,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatsInput {
    pub replies: Option<u32>,
    pub images: u32,
    pub ips: Option<u32>,
    pub page: ThreadPageStatus,
    pub show_ips: bool,
    pub show_page: bool,
    pub purge_position: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatsDisplay {
    pub text: String,
    pub title: String,
    pub warning: bool,
}

pub fn format_thread_stats(s: StatsInput) -> StatsDisplay {
    let mut parts = vec![
        s.replies.map_or_else(|| "?".to_owned(), |r| r.to_string()),
        s.images.to_string(),
    ];
    let mut labels = vec!["Replies", "Images"];
    if s.show_ips {
        parts.push(s.ips.map_or_else(|| "?".to_owned(), |n| n.to_string()));
        labels.push("Posters");
    }
    let mut warning = false;
    if s.show_page {
        let page_str = match s.page {
            ThreadPageStatus::Dead => {
                warning = true;
                "Dead".to_owned()
            }
            ThreadPageStatus::Live(info) => {
                let mut p = info.page.to_string();
                if info.last_page {
                    warning = true;
                    if s.purge_position {
                        p.push_str(&format!(" ({})", info.below));
                    }
                }
                p
            }
            ThreadPageStatus::Unknown => "?".to_owned(),
        };
        parts.push(page_str);
        labels.push(if s.purge_position {
            "Page (threads below on the last page)"
        } else {
            "Page"
        });
    }
    StatsDisplay {
        text: parts.join(" / "),
        title: labels.join(" / "),
        warning,
    }
}

pub fn page_refresh_ms(info: Option<ThreadPageInfo>, purge_position: bool) -> u64 {
    if purge_position && info.is_some_and(|i| i.last_page) {
        15_000
    } else {
        120_000
    }
}

pub fn ordinal(n: u32) -> String {
    let teen = (n / 10) % 10 == 1;
    let suffix = if teen {
        "th"
    } else {
        match n % 10 {
            1 => "st",
            2 => "nd",
            3 => "rd",
            _ => "th",
        }
    };
    format!("{n}{suffix}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpMark {
    New(u32),
    Old,
}

pub fn mark_new_ips(
    prev: Option<(u32, usize)>,
    cur: (u32, usize),
    new_nos: &[u64],
    deleted: usize,
) -> HashMap<u64, IpMark> {
    let mut out = HashMap::new();
    let Some((prev_ips, prev_posts)) = prev else {
        return out;
    };
    let ip_delta = i64::from(cur.0) - i64::from(prev_ips);
    let expected_new = (cur.1 as i64) - (prev_posts as i64) + (deleted as i64);
    if ip_delta == expected_new && ip_delta > 0 {
        let mut i = prev_ips;
        for &no in new_nos {
            i += 1;
            out.insert(no, IpMark::New(i));
        }
    } else if ip_delta == -(deleted as i64) {
        for &no in new_nos {
            out.insert(no, IpMark::Old);
        }
    }
    out
}

pub fn pruning_default(sticky: bool, prune_all: bool) -> bool {
    sticky || prune_all
}

pub fn pruned_replies(reply_nos: &[u64], max: usize) -> Vec<u64> {
    if reply_nos.len() > max {
        reply_nos[..reply_nos.len() - max].to_vec()
    } else {
        Vec::new()
    }
}

pub fn updater_delay(
    interval: u32,
    outdate_count: u32,
    hidden: bool,
    optional_increase: bool,
) -> u32 {
    if !optional_increase {
        return interval;
    }
    let j = outdate_count.min(if hidden { 10 } else { 5 });
    let step = (interval / 10).max(1);
    let cur = step.saturating_mul(j).saturating_mul(j);
    cur.min(300).max(interval)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BeepInput {
    pub beep: bool,
    pub beep_quoting_you: bool,
    pub window_in_front: bool,
    pub new_quoting_you: usize,
    pub unread_before: usize,
    pub unread_after: usize,
}

pub fn beep_count(opts: BeepInput) -> u8 {
    if opts.window_in_front {
        return 0;
    }
    if opts.beep_quoting_you && opts.new_quoting_you > 0 {
        return if opts.beep { 2 } else { 1 };
    }
    if opts.beep && opts.unread_after > 0 && opts.unread_before == 0 {
        return 1;
    }
    0
}

pub fn near_bottom(thread_bottom: f64, viewport_height: f64) -> bool {
    thread_bottom - viewport_height < 25.0
}

pub fn order_index_threads<T: Clone>(
    items: &[T],
    is_watched: impl Fn(&T) -> bool,
    is_hidden: impl Fn(&T) -> bool,
    pin: bool,
    anchor: bool,
) -> Vec<T> {
    let mut indexed: Vec<(u8, usize, T)> = items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let rank = if anchor && is_hidden(item) {
                2
            } else if pin && is_watched(item) {
                0
            } else {
                1
            };
            (rank, i, item.clone())
        })
        .collect();
    indexed.sort_by_key(|(rank, idx, _)| (*rank, *idx));
    indexed.into_iter().map(|(_, _, item)| item).collect()
}

const EXCERPT_CHARS: usize = 70;

pub fn thread_title(
    board: &str,
    board_title: Option<&str>,
    subject: &str,
    comment: &str,
    thread_no: u64,
    remove_excerpt: bool,
) -> String {
    if remove_excerpt {
        let fallback = format!("/{board}/");
        let label = board_title.filter(|t| !t.is_empty()).unwrap_or(&fallback);
        return format!("/{board}/ - {label}");
    }
    let text = if !subject.trim().is_empty() {
        subject.trim().to_owned()
    } else {
        comment.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    if text.is_empty() {
        return format!("/{board}/ - No.{thread_no}");
    }
    if text.chars().count() > EXCERPT_CHARS {
        let cut: String = text.chars().take(EXCERPT_CHARS - 3).collect();
        format!("/{board}/ - {cut}...")
    } else {
        format!("/{board}/ - {text}")
    }
}

// ---------------------------------------------------------------------------
// Quick Reply Personas, Cooldowns, Random Filenames & Board Titles (`xt_extras.ts`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Personas {
    pub always_name: Option<String>,
    pub always_email: Option<String>,
    pub always_sub: Option<String>,
    pub names: Vec<String>,
    pub emails: Vec<String>,
    pub subs: Vec<String>,
    pub pwd: Option<String>,
}

/// Parses XT's `QR.personas` lines for `board`.
pub fn parse_personas(text: &str, board: &str) -> Personas {
    static FIELD_RE: OnceLock<Regex> = OnceLock::new();
    static BOARDS_RE: OnceLock<Regex> = OnceLock::new();
    let field_re = FIELD_RE
        .get_or_init(|| Regex::new(r#"(?i)(name|options|email|subject|password):"(.*)""#).unwrap());
    let boards_re = BOARDS_RE.get_or_init(|| Regex::new(r"(?i)boards:([^;]+)").unwrap());

    let mut out = Personas::default();
    let board_lower = board.to_ascii_lowercase();

    for raw in text.lines() {
        let item = raw.trim();
        if item.is_empty() || item.starts_with('#') {
            continue;
        }
        let Some(caps) = field_re.captures(item) else {
            continue;
        };
        let whole = caps.get(0).unwrap();
        let raw_type = caps[1].to_ascii_lowercase();
        let val = caps[2].to_owned();
        let remainder = format!("{}{}", &item[..whole.start()], &item[whole.end()..]);

        let boards_str = boards_re
            .captures(&remainder)
            .map_or("global".to_owned(), |c| c[1].to_ascii_lowercase());
        if boards_str != "global"
            && !boards_str
                .split(',')
                .map(str::trim)
                .any(|b| b == board_lower)
        {
            continue;
        }

        if raw_type == "password" {
            out.pwd = Some(val);
            continue;
        }

        let is_always = remainder.to_ascii_lowercase().contains("always");
        match raw_type.as_str() {
            "name" => {
                if is_always {
                    out.always_name = Some(val.clone());
                }
                if !out.names.contains(&val) {
                    out.names.push(val);
                }
            }
            "options" | "email" => {
                if is_always {
                    out.always_email = Some(val.clone());
                }
                if !out.emails.contains(&val) {
                    out.emails.push(val);
                }
            }
            "subject" => {
                if is_always {
                    out.always_sub = Some(val.clone());
                }
                if !out.subs.contains(&val) {
                    out.subs.push(val);
                }
            }
            _ => {}
        }
    }
    out
}

/// Deletion password: persona `password:"..."` first, else QR `qr_pwd`.
pub fn deletion_password(s: &AppSettings, board: &str) -> String {
    parse_personas(&s.qr_personas, board)
        .pwd
        .unwrap_or_else(|| s.qr_pwd.clone())
}

/// XT `randomizeName`: a microsecond timestamp within the past year, preserving 4chan extensions.
pub fn xt_random_filename(name: &str, now_ms: u64, rand_01: f64) -> String {
    static EXT_RE: OnceLock<Regex> = OnceLock::new();
    let ext_re =
        EXT_RE.get_or_init(|| Regex::new(r"(?i)\.(jpe?g|png|gif|pdf|swf|webm|mp4)$").unwrap());
    const YEAR_US: f64 = 365.0 * 24.0 * 60.0 * 60.0 * 1_000_000.0;
    let offset = (rand_01.clamp(0.0, 0.999_999_999) * YEAR_US).floor() as u64;
    let base = now_ms.saturating_mul(1000).saturating_sub(offset);
    let ext = ext_re.find(name).map_or("", |m| m.as_str());
    format!("{base}{ext}")
}

/// XT skips "Randomize Filename" on `/f/` and for `[sound=...]` files.
pub fn should_randomize_filename(s: &AppSettings, board: &str, name: &str) -> bool {
    s.qr_randomize_filename && board != "f" && !name.to_ascii_lowercase().contains("[sound=")
}

/// XT `pastedname`: builds pasted image filename with extension inferred from MIME type.
pub fn pasted_file_name(base: &str, mime: &str) -> String {
    let ext = match mime.to_ascii_lowercase().as_str() {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "video/webm" => "webm",
        "video/mp4" => "mp4",
        "application/pdf" => "pdf",
        _ => "jpg",
    };
    let stem = base.trim();
    let stem = if stem.is_empty() { "file" } else { stem };
    format!("{stem}.{ext}")
}

/// 4chan's 60-second deletion cooldown after posting.
pub fn delete_cooldown_secs(post_time: Option<u64>, now_secs: f64) -> u64 {
    let Some(t) = post_time.filter(|&v| v > 0) else {
        return 0;
    };
    let rem = (t as f64) + 60.0 - now_secs;
    if rem <= 0.0 { 0 } else { rem.ceil() as u64 }
}

/// Remaining seconds of XT's custom posting cooldown.
pub fn custom_cooldown_left(s: &AppSettings, last_post_ms: u64, now_ms: u64) -> u64 {
    if !s.qr_custom_cooldown_enabled || s.qr_custom_cooldown == 0 || last_post_ms == 0 {
        return 0;
    }
    let target_ms = last_post_ms.saturating_add(u64::from(s.qr_custom_cooldown) * 1000);
    if now_ms >= target_ms {
        0
    } else {
        (target_ms - now_ms).div_ceil(1000)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardTitleDisplay {
    pub title: String,
    pub custom: bool,
    pub stale: bool,
}

pub fn board_title_for(s: &AppSettings, board: &str, orig: &str) -> BoardTitleDisplay {
    let Some(data) = s
        .custom_board_titles
        .then(|| s.board_titles.get(board))
        .flatten()
    else {
        return BoardTitleDisplay {
            title: orig.to_owned(),
            custom: false,
            stale: false,
        };
    };
    if s.persistent_board_titles || data.orig == orig {
        BoardTitleDisplay {
            title: data.title.clone(),
            custom: true,
            stale: false,
        }
    } else {
        BoardTitleDisplay {
            title: orig.to_owned(),
            custom: false,
            stale: true,
        }
    }
}

pub fn id_post_count_text(n: usize) -> String {
    format!("{n} post{} by this ID", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use chan_api::Post;
    use storage::BoardTitle;

    use super::*;

    #[test]
    fn xt_option_table_structure_nesting_and_live_links() {
        let titles: Vec<&str> = XT_MAIN.iter().map(|s| s.title).collect();
        assert_eq!(
            titles,
            vec![
                "Miscellaneous",
                "Linkification",
                "Filtering",
                "Images and Videos",
                "Menu",
                "Monitoring",
                "Posting and Captchas",
                "Quote Links",
            ]
        );
        let counts: Vec<usize> = XT_MAIN.iter().map(|s| s.options.len()).collect();
        // Posting and Captchas has 16 XT options plus Phoenix's "Enable posting to 4chan".
        assert_eq!(counts, vec![40, 7, 12, 25, 9, 21, 17, 17]);

        let all = xt_bool_options();
        let unique: HashSet<&str> = all.iter().map(|o| o.key).collect();
        assert_eq!(unique.len(), all.len());

        // Filter Reason defaults to false (Phoenix UI invariant).
        let fr = all.iter().find(|o| o.key == "Filter Reason").unwrap();
        assert!(!fr.def);

        // Live status matches is_linked() for every boolean option.
        for o in &all {
            assert_eq!(o.status == XtStatus::Live, is_linked(o.key), "{}", o.key);
        }
        let sc = status_counts();
        assert_eq!(sc.values().sum::<usize>(), all.len());
    }

    #[test]
    fn settings_conf_round_trip_and_reset() {
        let custom = AppSettings {
            filter_reason: true,
            unread_count: false,
            replace_thumbnails: true,
            video_volume: 35,
            gallery_slide_delay_ms: 2500,
            auto_update_secs: 45,
            quote_threading: true,
            backlink_format: "%id <".into(),
            relative_dates: false,
            time_format: "%Y-%m-%d %H:%M".into(),
            file_info_format: "%L (%s)".into(),
            qr_persistent: true,
            qr_custom_cooldown: 20,
            hotkeys: BTreeMap::from([
                ("Open QR".into(), "Shift+r".into()),
                ("Open Gallery".into(), String::new()),
            ]),
            ..AppSettings::default()
        };
        let conf = settings_to_conf(&custom, &xt_defaults());
        assert_eq!(conf["Filter Reason"], json!(true));
        assert_eq!(conf["Unread Count"], json!(false));
        assert_eq!(conf["Replace JPG"], json!(true));
        assert_eq!(conf["Default Volume"], json!(0.35));
        assert_eq!(conf["Slide Delay"], json!(2.5));
        assert_eq!(conf["Auto Update"], json!(true));
        assert_eq!(conf["Interval"], json!(45));
        assert_eq!(conf["Open QR"], json!("Shift+r"));
        assert_eq!(conf["Open Gallery"], json!("none"));
        assert_eq!(conf["RelativeTime"], json!("Hover"));

        let back = conf_to_settings(&conf, &AppSettings::default(), false);
        assert!(back.filter_reason);
        assert!(!back.unread_count);
        assert!(back.replace_thumbnails);
        assert_eq!(back.video_volume, 35);
        assert_eq!(back.gallery_slide_delay_ms, 2500);
        assert_eq!(back.auto_update_secs, 45);
        assert!(back.quote_threading);
        assert_eq!(back.backlink_format, "%id <");
        assert!(!back.relative_dates);
        assert_eq!(back.hotkeys, custom.hotkeys);

        // Reset restores defaults while preserving non-option Conf entries and favorite_boards.
        let mut stored = xt_defaults();
        stored.insert("watchedThreads".into(), json!({"g": {"1": {}}}));
        stored.insert("Linkify".into(), json!(false));
        let with_favs = AppSettings {
            favorite_boards: vec!["g".into()],
            unread_line: false,
            ..AppSettings::default()
        };
        let (out_conf, out_settings) = reset_conf(Some(&stored), &with_favs);
        assert_eq!(out_conf["Linkify"], json!(true));
        assert_eq!(out_conf["watchedThreads"], stored["watchedThreads"]);
        assert!(out_settings.unread_line);
        assert_eq!(out_settings.favorite_boards, vec!["g"]);
        assert!(!out_settings.filter_reason);
    }

    #[test]
    fn monitor_logic_matches_xt_monitor_tests() {
        assert_eq!(favicon_state(0, 0, false), FaviconState::Default);
        assert_eq!(favicon_state(3, 0, false), FaviconState::Unread);
        assert_eq!(favicon_state(3, 1, false), FaviconState::UnreadY);
        assert_eq!(favicon_state(0, 0, true), FaviconState::Dead);
        assert_eq!(favicon_state(2, 0, true), FaviconState::UnreadDead);
        assert_eq!(favicon_state(2, 2, true), FaviconState::UnreadDeadY);

        let mk = |no: u64| Post {
            no,
            ..Post::default()
        };
        let pages = vec![
            CatalogPage {
                page: 1,
                threads: vec![mk(1), mk(2), mk(3)],
            },
            CatalogPage {
                page: 2,
                threads: vec![mk(4), mk(5), mk(6)],
            },
            CatalogPage {
                page: 3,
                threads: vec![mk(7), mk(8), mk(9)],
            },
        ];
        assert_eq!(
            thread_page_info(&pages, 2),
            Some(ThreadPageInfo {
                page: 1,
                last_page: false,
                below: 7,
            })
        );
        let p8 = thread_page_info(&pages, 8).unwrap();
        assert_eq!(
            p8,
            ThreadPageInfo {
                page: 3,
                last_page: true,
                below: 1,
            }
        );
        assert_eq!(page_refresh_ms(Some(p8), true), 15_000);
        assert_eq!(page_refresh_ms(Some(p8), false), 120_000);

        let stats = format_thread_stats(StatsInput {
            replies: Some(120),
            images: 30,
            ips: Some(45),
            page: ThreadPageStatus::Live(p8),
            show_ips: true,
            show_page: true,
            purge_position: true,
        });
        assert_eq!(stats.text, "120 / 30 / 45 / 3 (1)");
        assert!(stats.warning);

        assert_eq!(ordinal(1), "1st");
        assert_eq!(ordinal(12), "12th");
        assert_eq!(ordinal(22), "22nd");
        assert_eq!(ordinal(103), "103rd");

        let marks = mark_new_ips(Some((10, 20)), (12, 22), &[21, 22], 0);
        assert_eq!(marks.get(&21), Some(&IpMark::New(11)));
        assert_eq!(marks.get(&22), Some(&IpMark::New(12)));
        let old = mark_new_ips(Some((10, 20)), (10, 22), &[21, 22], 0);
        assert_eq!(old.get(&21), Some(&IpMark::Old));

        assert_eq!(pruned_replies(&[1, 2, 3, 4, 5], 2), vec![1, 2, 3]);
        assert!(pruning_default(true, false));

        assert_eq!(updater_delay(30, 4, false, true), 48);
        assert_eq!(updater_delay(30, 9, false, true), 75);
        assert_eq!(updater_delay(30, 10, true, true), 300);
        assert_eq!(updater_delay(5, 3, false, true), 9);

        assert_eq!(
            beep_count(BeepInput {
                beep: true,
                beep_quoting_you: true,
                window_in_front: false,
                new_quoting_you: 1,
                unread_before: 3,
                unread_after: 4,
            }),
            2
        );
        assert!(near_bottom(820.0, 800.0));
        assert!(!near_bottom(900.0, 800.0));

        assert_eq!(
            order_index_threads(&[1, 2, 3, 4, 5], |&n| n == 4, |&n| n == 2, true, true),
            vec![4, 1, 3, 5, 2]
        );
        assert_eq!(
            thread_title("g", Some("Technology"), "Desktop thread", "", 1, false),
            "/g/ - Desktop thread"
        );
        assert_eq!(
            thread_title("g", Some("Technology"), "Desktop thread", "", 1, true),
            "/g/ - Technology"
        );
    }

    #[test]
    fn xt_extras_personas_cooldowns_filenames_and_board_titles() {
        let text = concat!(
            "# a comment\n",
            "options:\"sage\";boards:jp;always\n",
            "name:\"Tester\";always\n",
            "name:\"Other\"\n",
            "subject:\"Hello\";boards:g,a\n",
            "password:\"secret\"\n",
            "junk line"
        );
        let g = parse_personas(text, "g");
        assert_eq!(g.always_name.as_deref(), Some("Tester"));
        assert_eq!(g.names, vec!["Tester", "Other"]);
        assert_eq!(g.subs, vec!["Hello"]);
        assert_eq!(g.pwd.as_deref(), Some("secret"));

        let jp = parse_personas(text, "jp");
        assert_eq!(jp.always_email.as_deref(), Some("sage"));
        assert!(jp.subs.is_empty());

        let s = AppSettings {
            qr_pwd: "qr".into(),
            qr_personas: "password:\"p\"".into(),
            qr_randomize_filename: true,
            qr_custom_cooldown: 30,
            board_titles: BTreeMap::from([(
                "g".into(),
                BoardTitle {
                    title: "Tech".into(),
                    orig: "Technology".into(),
                },
            )]),
            ..AppSettings::default()
        };
        assert_eq!(deletion_password(&s, "g"), "p");
        assert_eq!(
            xt_random_filename("cat.PNG", 1_700_000_000_000, 0.0),
            "1700000000000000.PNG"
        );
        assert!(should_randomize_filename(&s, "g", "x.png"));
        assert!(!should_randomize_filename(&s, "f", "x.swf"));
        assert!(!should_randomize_filename(&s, "g", "a[sound=x].png"));
        assert_eq!(pasted_file_name("file", "image/png"), "file.png");
        assert_eq!(pasted_file_name("", "image/webp"), "file.jpg");
        assert_eq!(delete_cooldown_secs(Some(1000), 1030.0), 30);
        assert_eq!(custom_cooldown_left(&s, 10_000, 20_000), 20);
        assert_eq!(
            board_title_for(&s, "g", "Technology"),
            BoardTitleDisplay {
                title: "Tech".into(),
                custom: true,
                stale: false,
            }
        );
        assert!(board_title_for(&s, "g", "Changed").stale);
        assert_eq!(id_post_count_text(1), "1 post by this ID");
        assert_eq!(id_post_count_text(3), "3 posts by this ID");
    }
}
