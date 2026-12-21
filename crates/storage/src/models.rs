use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Default favorite boards shown in the navigation bar.
pub const DEFAULT_FAVORITE_BOARDS: &[&str] = &["g", "a", "v", "vg", "mu", "fit", "diy", "lit"];

fn default_true() -> bool {
    true
}

fn default_watcher_refresh_secs() -> u32 {
    300
}

fn default_watcher_sort() -> String {
    "updated".to_string()
}

fn default_backlink_format() -> String {
    ">>%id".to_string()
}

fn default_video_volume() -> u32 {
    100
}

fn default_slide_delay_ms() -> u32 {
    6000
}

/// Persisted user application settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub theme: String,
    pub favorite_boards: Vec<String>,
    pub auto_update_secs: u32,
    pub image_hover: bool,
    pub inline_quotes: bool,
    // Keybinds, quote and image options (4chan XT parity). Keep this block together.
    /// Keybind overrides of 4chan XT's defaults, keyed by XT action name (`""` = unbound).
    #[serde(default)]
    pub hotkeys: BTreeMap<String, String>,
    /// XT "Thread Quotes": nest replies under the post they quote.
    #[serde(default)]
    pub quote_threading: bool,
    /// XT "backlink" format; `%id` is replaced by the post number.
    #[serde(default = "default_backlink_format")]
    pub backlink_format: String,
    #[serde(default = "default_true")]
    pub mark_op_quotes: bool,
    #[serde(default = "default_true")]
    pub mark_cross_thread_quotes: bool,
    #[serde(default)]
    pub quote_hash_navigation: bool,
    #[serde(default = "default_true")]
    pub expand_fit_width: bool,
    #[serde(default)]
    pub expand_fit_height: bool,
    #[serde(default = "default_true")]
    pub expand_spoilers: bool,
    #[serde(default)]
    pub expand_from_here: bool,
    #[serde(default)]
    pub advance_on_contract: bool,
    #[serde(default = "default_true")]
    pub video_autoplay: bool,
    #[serde(default = "default_true")]
    pub video_loop: bool,
    #[serde(default = "default_true")]
    pub video_allow_sound: bool,
    /// Video volume, 0-100.
    #[serde(default = "default_video_volume")]
    pub video_volume: u32,
    #[serde(default = "default_true")]
    pub video_controls: bool,
    #[serde(default = "default_true")]
    pub image_hover_catalog: bool,
    #[serde(default = "default_true")]
    pub image_hover_videos: bool,
    #[serde(default)]
    pub reveal_spoilers: bool,
    #[serde(default)]
    pub replace_thumbnails: bool,
    #[serde(default = "default_true")]
    pub gallery_fit_width: bool,
    #[serde(default = "default_true")]
    pub gallery_fit_height: bool,
    #[serde(default)]
    pub gallery_hide_thumbnails: bool,
    /// Gallery slideshow delay in milliseconds (XT "Slide Delay", 6 s).
    #[serde(default = "default_slide_delay_ms")]
    pub gallery_slide_delay_ms: u32,
    // End of keybind/quote/image block.
    pub catalog_sort: String,
    pub show_nsfw_boards: bool,
    #[serde(default)]
    pub use_media_proxy: bool,
    #[serde(default)]
    pub enable_custom_css: bool,
    #[serde(default)]
    pub custom_css: String,
    #[serde(default)]
    pub boardnav: String,
    /// The header shows the full 4chan board list instead of the favorites / custom nav
    /// (`[ + ]` / Ctrl+B). Off by default: the compact list is the start view.
    #[serde(default)]
    pub header_full_board_list: bool,
    /// Quick Reply, new threads and Delete send to 4chan (Settings → Posting and Captchas).
    #[serde(default = "default_true")]
    pub posting_enabled: bool,
    #[serde(default = "default_true")]
    pub auto_watch_reply: bool,
    #[serde(default = "default_true")]
    pub auto_watch_thread: bool,
    #[serde(default = "default_true")]
    pub recursive_hiding: bool,
    #[serde(default = "default_true")]
    pub filter_stubs: bool,
    #[serde(default)]
    pub filter_reason: bool,
    #[serde(default)]
    pub qr_name: String,
    #[serde(default)]
    pub qr_pwd: String,
    #[serde(default)]
    pub captcha_ticket: String,
    // Monitoring (4chan XT section 1.6): unread tracking, thread watcher, notifications.
    #[serde(default = "default_true")]
    pub unread_count: bool,
    #[serde(default = "default_true")]
    pub quoted_title: bool,
    #[serde(default)]
    pub hide_unread_count_at_zero: bool,
    #[serde(default = "default_true")]
    pub unread_line: bool,
    #[serde(default = "default_true")]
    pub remember_last_read: bool,
    #[serde(default = "default_true")]
    pub scroll_to_last_read: bool,
    #[serde(default = "default_true")]
    pub watcher_auto_refresh: bool,
    #[serde(default = "default_watcher_refresh_secs")]
    pub watcher_refresh_secs: u32,
    #[serde(default = "default_watcher_sort")]
    pub watcher_sort: String,
    #[serde(default)]
    pub watcher_current_board: bool,
    #[serde(default)]
    pub watcher_auto_prune: bool,
    #[serde(default = "default_true")]
    pub desktop_notifications: bool,

    /// Board index mode (XT `Index Mode`): `"catalog"` or `"paged"`.
    #[serde(default = "default_index_mode")]
    pub index_mode: String,
    /// Load 404'd threads from a FoolFuuka archive automatically (XT `404 Redirect`).
    #[serde(default = "default_true")]
    pub archive_redirect: bool,
    /// Link and preview dead quotes from archives (XT `Resurrect Quotes`).
    #[serde(default = "default_true")]
    pub resurrect_quotes: bool,
    /// Relative post dates ("29 minutes ago"), absolute time as tooltip (XT `Relative Post Dates`).
    #[serde(default = "default_true")]
    pub relative_dates: bool,
    /// strftime-style format of absolute post dates (XT `time`).
    #[serde(default = "default_time_format")]
    pub time_format: String,
    /// Format of a post's file line (XT `fileInfo`).
    #[serde(default = "default_file_info_format")]
    pub file_info_format: String,
    // Images and Videos (4chan XT): gallery, sauce, video and expansion options.
    /// XT `Fullscreen Gallery`.
    #[serde(default)]
    pub gallery_fullscreen: bool,
    /// XT `PDF in Gallery`.
    #[serde(default)]
    pub gallery_pdf: bool,
    /// XT `Stretch to Fit` (gallery menu).
    #[serde(default)]
    pub gallery_stretch_to_fit: bool,
    /// XT `Scroll to Post` (gallery menu).
    #[serde(default = "default_true")]
    pub gallery_scroll_to_post: bool,
    /// XT `Sauce`: links after the file info.
    #[serde(default = "default_true")]
    pub sauce: bool,
    /// XT `sauces`: the Sauce tab's list.
    #[serde(default = "default_sauces")]
    pub sauces: String,
    /// XT `fourchanImageHost`: host of the file URLs given to sauce links.
    #[serde(default = "default_image_host")]
    pub image_host: String,
    /// XT `WEBM Metadata`.
    #[serde(default = "default_true")]
    pub webm_metadata: bool,
    /// XT `Replace WEBM`.
    #[serde(default)]
    pub replace_webm: bool,
    /// XT `Image Prefetching`.
    #[serde(default = "default_true")]
    pub image_prefetching: bool,
    /// XT `Restart when Opened`.
    #[serde(default)]
    pub restart_when_opened: bool,
    /// XT `Click Passthrough`.
    #[serde(default)]
    pub click_passthrough: bool,
    /// XT `Mouse Wheel Volume`.
    #[serde(default = "default_true")]
    pub mouse_wheel_volume: bool,
    /// XT `Enable sound posts`.
    #[serde(default = "default_true")]
    pub sound_posts: bool,
    /// XT `Scroll into view` (Image Expansion menu).
    #[serde(default = "default_true")]
    pub expand_scroll_into_view: bool,
    /// XT `Expand videos` (Image Expansion menu).
    #[serde(default = "default_true")]
    pub expand_videos: bool,
    /// XT `Expand thread only` (Image Expansion menu).
    #[serde(default)]
    pub expand_thread_only: bool,

    // Linkification (4chan XT section 1.2).
    /// Turn URLs in comments into links (XT `Linkify`).
    #[serde(default = "default_true")]
    pub linkify: bool,
    /// Replace links to supported services with their title (XT `Link Title`).
    #[serde(default = "default_true")]
    pub link_title: bool,
    /// Link titles in the catalog too (XT `Link Title in the catalog`).
    #[serde(default)]
    pub link_title_catalog: bool,
    /// Preview supported links on hover (XT `Cover Preview`).
    #[serde(default = "default_true")]
    pub cover_preview: bool,
    /// `(embed)` toggles after supported links (XT `Embedding`).
    #[serde(default = "default_true")]
    pub embedding: bool,
    /// Open embeds when the post is shown (XT `Auto-embed`).
    #[serde(default)]
    pub auto_embed: bool,
    /// Embeds go in one floating frame (XT `Floating Embeds`).
    #[serde(default)]
    pub floating_embeds: bool,
    /// X post embeds: `"fxt"` (FxTwitter) or `"tf"` (Twitframe) (XT `XEmbedder`).
    #[serde(default = "default_x_embedder")]
    pub x_embedder: String,
    /// FxTwitter translation language, empty for none (XT `fxtLang`).
    #[serde(default)]
    pub fxt_lang: String,
    /// FxTwitter API endpoint (XT `fxtUrl`).
    #[serde(default = "default_fxt_url")]
    pub fxt_url: String,
    /// Posts of the reply chain shown above an FxTwitter embed (XT `fxtMaxReplies`).
    #[serde(default = "default_fxt_max_replies")]
    pub fxt_max_replies: u32,
    // 4chan XT Monitoring, watcher, updater and navigation options; defaults are XT's.
    #[serde(default = "default_true")]
    pub unread_favicon: bool,
    #[serde(default)]
    pub unread_line_index: bool,
    #[serde(default)]
    pub remove_thread_excerpt: bool,
    #[serde(default = "default_true")]
    pub stats_ip_count: bool,
    #[serde(default = "default_true")]
    pub stats_page_count: bool,
    #[serde(default)]
    pub purge_position: bool,
    #[serde(default)]
    pub persistent_watcher: bool,
    #[serde(default)]
    pub mark_new_ips: bool,
    #[serde(default = "default_true")]
    pub reply_pruning: bool,
    #[serde(default)]
    pub prune_all_threads: bool,
    /// Replies left visible by Reply Pruning (XT `Max Replies`).
    #[serde(default = "default_max_replies")]
    pub max_replies: u32,
    #[serde(default = "default_true")]
    pub watcher_show_page: bool,
    /// Watcher counts replies to a thread you started as quoting you only when they link
    /// the OP (XT `Require OP Quote Link`).
    #[serde(default)]
    pub watcher_require_op_quote: bool,
    #[serde(default)]
    pub pin_watched_threads: bool,
    #[serde(default = "default_true")]
    pub anchor_hidden_threads: bool,
    #[serde(default)]
    pub index_refresh_notifications: bool,
    #[serde(default)]
    pub refreshed_navigation: bool,
    #[serde(default)]
    pub updater_beep: bool,
    #[serde(default)]
    pub updater_beep_quoting_you: bool,
    #[serde(default)]
    pub updater_auto_scroll: bool,
    #[serde(default)]
    pub updater_bottom_scroll: bool,
    #[serde(default)]
    pub updater_optional_increase: bool,
    /// Beep volume, 0-100 (XT `beepVolume` 0-1).
    #[serde(default = "default_beep_volume")]
    pub beep_volume: u32,
    /// Beep sound URL, empty for the built-in beep (XT `beepSource`).
    #[serde(default)]
    pub beep_source: String,
    #[serde(default)]
    pub index_navigation: bool,
    #[serde(default)]
    pub reply_navigation: bool,
    #[serde(default)]
    pub id_capcode_navigation: bool,
    #[serde(default = "default_true")]
    pub scroll_markers: bool,
    /// The 4chan XT export includes last-read posts and your posts (XT `Export History`).
    #[serde(default = "default_true")]
    pub export_history: bool,
    #[serde(default = "default_true")]
    pub ask_export_history: bool,
    // Posting, menu, quote-link, filtering and misc options (4chan XT parity). Keep together.
    /// XT `Persistent QR`.
    #[serde(default)]
    pub qr_persistent: bool,
    /// XT `Auto Hide QR`.
    #[serde(default = "default_true")]
    pub qr_auto_hide: bool,
    /// XT `Remember QR Size`.
    #[serde(default)]
    pub qr_remember_size: bool,
    /// Saved Quick Reply comment box size (XT `QR Size`).
    #[serde(default)]
    pub qr_size: String,
    /// XT `Remember Spoiler`.
    #[serde(default)]
    pub qr_remember_spoiler: bool,
    /// XT `Randomize Filename`.
    #[serde(default)]
    pub qr_randomize_filename: bool,
    /// XT `Show New Thread Option in Threads`.
    #[serde(default = "default_true")]
    pub qr_new_thread_option: bool,
    /// XT `Show Upload Progress`.
    #[serde(default = "default_true")]
    pub qr_upload_progress: bool,
    /// XT `Post on Captcha Completion` (after the user solves it).
    #[serde(default)]
    pub qr_post_on_captcha: bool,
    /// XT `QR.personas`.
    #[serde(default = "default_qr_personas")]
    pub qr_personas: String,
    /// XT `pastedname`.
    #[serde(default = "default_pasted_name")]
    pub qr_pasted_name: String,
    /// XT `customCooldown`, seconds.
    #[serde(default)]
    pub qr_custom_cooldown: u32,
    /// XT `customCooldownEnabled`.
    #[serde(default = "default_true")]
    pub qr_custom_cooldown_enabled: bool,
    /// XT `Report Link`.
    #[serde(default = "default_true")]
    pub menu_report_link: bool,
    /// XT `Delete Link`.
    #[serde(default = "default_true")]
    pub menu_delete_link: bool,
    /// XT `Edit Link`.
    #[serde(default = "default_true")]
    pub menu_edit_link: bool,
    /// XT `Archive Report`.
    #[serde(default = "default_true")]
    pub archive_report: bool,
    /// XT `Bottom Backlinks`.
    #[serde(default)]
    pub bottom_backlinks: bool,
    /// XT `Inline Cross-thread Quotes Only`.
    #[serde(default)]
    pub inline_cross_thread_only: bool,
    /// XT `Forward Hiding`.
    #[serde(default = "default_true")]
    pub forward_hiding: bool,
    /// XT `Quote Highlighting`.
    #[serde(default = "default_true")]
    pub quote_highlighting: bool,
    /// XT `Anonymize`.
    #[serde(default)]
    pub anonymize: bool,
    /// XT `Filtered Backlinks`.
    #[serde(default)]
    pub filtered_backlinks: bool,
    /// XT `Remove Spoilers`.
    #[serde(default)]
    pub remove_spoilers: bool,
    /// XT `Reveal Spoilers` (text).
    #[serde(default)]
    pub reveal_text_spoilers: bool,
    /// XT `Custom Board Titles`.
    #[serde(default = "default_true")]
    pub custom_board_titles: bool,
    /// XT `Persistent Custom Board Titles`.
    #[serde(default)]
    pub persistent_board_titles: bool,
    /// Custom board titles by board (XT `customTitles`).
    #[serde(default)]
    pub board_titles: BTreeMap<String, BoardTitle>,
    /// XT `Count Posts by ID`.
    #[serde(default = "default_true")]
    pub count_posts_by_id: bool,
    /// XT `Catalog Hover Expand`.
    #[serde(default)]
    pub catalog_hover_expand: bool,
    /// XT `Catalog Hover Toggle`.
    #[serde(default = "default_true")]
    pub catalog_hover_toggle: bool,
    /// XT `Catalog Links`.
    #[serde(default)]
    pub catalog_links: bool,
    /// XT `Header catalog links`.
    #[serde(default)]
    pub header_catalog_links: bool,
    /// XT `Fappe Tyme`: show only posts with files.
    #[serde(default)]
    pub fappe_tyme: bool,
    /// XT `Werk Tyme`: hide all post images.
    #[serde(default)]
    pub werk_tyme: bool,
    // Tabs.
    /// Reopen the tabs of the last session on startup.
    #[serde(default = "default_true")]
    pub restore_tabs: bool,
    /// Hash route of each open tab (`#/g/thread/123`), saved for `restore_tabs`.
    #[serde(default)]
    pub saved_tabs: Vec<String>,
    /// Index of the active tab in `saved_tabs`.
    #[serde(default)]
    pub saved_tab_active: u32,
    /// XT "Open Threads in New Tab": thread links in the index and catalog open a tab.
    #[serde(default)]
    pub open_threads_in_new_tab: bool,
    /// XT "Open Post in New Tab": a new thread, or a reply elsewhere, opens in a tab.
    #[serde(default = "default_true")]
    pub open_post_in_new_tab: bool,
}

fn default_x_embedder() -> String {
    "fxt".to_string()
}

fn default_fxt_url() -> String {
    "https://api.fxtwitter.com".to_string()
}

fn default_fxt_max_replies() -> u32 {
    5
}

fn default_max_replies() -> u32 {
    1000
}

fn default_beep_volume() -> u32 {
    100
}

/// A custom board title (XT `customTitles`): the text and the 4chan title it replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct BoardTitle {
    pub title: String,
    pub orig: String,
}

fn default_qr_personas() -> String {
    "#options:\"sage\";boards:jp;always".to_string()
}

fn default_pasted_name() -> String {
    "file".to_string()
}

fn default_index_mode() -> String {
    "catalog".to_string()
}

fn default_time_format() -> String {
    "%m/%d/%y(%a)%H:%M:%S".to_string()
}

fn default_file_info_format() -> String {
    "%l %d (%p%s, %r%g)".to_string()
}

/// 4chan XT's default Sauce list (the same text as `src/sauce_defaults.ts`).
pub const DEFAULT_SAUCES: &str = r#"# Known filename formats:
https://www.pixiv.net/member_illust.php?mode=medium&illust_id=%$1;regexp:/^(\d+)_p\d+/
javascript:void(open("https://www.deviantart.com/"+%$1.replace(/_/g,"-")+"/art/"+parseInt(%$2,36)));regexp:/^\w+_by_(\w+)[_-]d([\da-z]{6})\b/
https://imgur.com/%$1;regexp:/^(?![a-zA-Z][a-z]{6})(?![A-Z]{7})(?!\d{7})([\da-zA-Z]{7})(?: \(\d+\))?\.\w+$/
https://flickr.com/photo.gne?id=%$1;regexp:/^(\d+)_[\da-f]{10}(?:_\w)*\b/
https://www.facebook.com/photo.php?fbid=%$1;regexp:/^\d+_(\d+)_\d+_[no]\b/

# Reverse image search:
https://www.google.com/searchbyimage?sbisrc=4chanx&image_url=%IMG&safe=off
https://yandex.com/images/search?rpt=imageview&url=%IMG
#//tineye.com/search?url=%IMG
#//www.bing.com/images/search?q=imgurl:%IMG&view=detailv2&iss=sbi#enterInsights
#https://lens.google.com/uploadbyurl?url=%IMG;text:lens

# Specialized reverse image search:
//iqdb.org/?url=%IMG
https://trace.moe/?auto&url=%IMG;text:wait
#//3d.iqdb.org/?url=%IMG
#//saucenao.com/search.php?url=%IMG

# "View Same" in archives:
http://eye.swfchan.com/search/?q=%name;types:swf
#https://desuarchive.org/_/search/image/%sMD5/
#https://archive.4plebs.org/_/search/image/%sMD5/
#https://boards.fireden.net/_/search/image/%sMD5/
#https://foolz.fireden.net/_/search/image/%sMD5/

# Other tools:
#http://exif.regex.info/exif.cgi?imgurl=%URL
#//imgops.com/start?url=%URL;types:gif,jpg,png
#//www.gif-explode.com/%URL;types:gif"#;

fn default_sauces() -> String {
    DEFAULT_SAUCES.to_string()
}

fn default_image_host() -> String {
    "i.4cdn.org".to_string()
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            theme: "tomorrow".to_string(),
            favorite_boards: DEFAULT_FAVORITE_BOARDS
                .iter()
                .map(|board| (*board).to_string())
                .collect(),
            auto_update_secs: 30,
            image_hover: true,
            inline_quotes: true,
            hotkeys: BTreeMap::new(),
            quote_threading: false,
            backlink_format: default_backlink_format(),
            mark_op_quotes: true,
            mark_cross_thread_quotes: true,
            quote_hash_navigation: false,
            expand_fit_width: true,
            expand_fit_height: false,
            expand_spoilers: true,
            expand_from_here: false,
            advance_on_contract: false,
            video_autoplay: true,
            video_loop: true,
            video_allow_sound: true,
            video_volume: default_video_volume(),
            video_controls: true,
            image_hover_catalog: true,
            image_hover_videos: true,
            reveal_spoilers: false,
            replace_thumbnails: false,
            gallery_fit_width: true,
            gallery_fit_height: true,
            gallery_hide_thumbnails: false,
            gallery_slide_delay_ms: default_slide_delay_ms(),
            catalog_sort: "bump".to_string(),
            show_nsfw_boards: false,
            use_media_proxy: false,
            enable_custom_css: false,
            custom_css: String::new(),
            boardnav: String::new(),
            header_full_board_list: false,
            posting_enabled: true,
            auto_watch_reply: true,
            auto_watch_thread: true,
            recursive_hiding: true,
            filter_stubs: true,
            filter_reason: false,
            qr_name: String::new(),
            qr_pwd: String::new(),
            captcha_ticket: String::new(),
            unread_count: true,
            quoted_title: true,
            hide_unread_count_at_zero: false,
            unread_line: true,
            remember_last_read: true,
            scroll_to_last_read: true,
            watcher_auto_refresh: true,
            watcher_refresh_secs: default_watcher_refresh_secs(),
            watcher_sort: default_watcher_sort(),
            watcher_current_board: false,
            watcher_auto_prune: false,
            desktop_notifications: true,
            index_mode: default_index_mode(),
            archive_redirect: true,
            resurrect_quotes: true,
            relative_dates: true,
            time_format: default_time_format(),
            file_info_format: default_file_info_format(),
            gallery_fullscreen: false,
            gallery_pdf: false,
            gallery_stretch_to_fit: false,
            gallery_scroll_to_post: true,
            sauce: true,
            sauces: default_sauces(),
            image_host: default_image_host(),
            webm_metadata: true,
            replace_webm: false,
            image_prefetching: true,
            restart_when_opened: false,
            click_passthrough: false,
            mouse_wheel_volume: true,
            sound_posts: true,
            expand_scroll_into_view: true,
            expand_videos: true,
            expand_thread_only: false,
            linkify: true,
            link_title: true,
            link_title_catalog: false,
            cover_preview: true,
            embedding: true,
            auto_embed: false,
            floating_embeds: false,
            x_embedder: default_x_embedder(),
            fxt_lang: String::new(),
            fxt_url: default_fxt_url(),
            fxt_max_replies: default_fxt_max_replies(),
            unread_favicon: true,
            unread_line_index: false,
            remove_thread_excerpt: false,
            stats_ip_count: true,
            stats_page_count: true,
            purge_position: false,
            persistent_watcher: false,
            mark_new_ips: false,
            reply_pruning: true,
            prune_all_threads: false,
            max_replies: default_max_replies(),
            watcher_show_page: true,
            watcher_require_op_quote: false,
            pin_watched_threads: false,
            anchor_hidden_threads: true,
            index_refresh_notifications: false,
            refreshed_navigation: false,
            updater_beep: false,
            updater_beep_quoting_you: false,
            updater_auto_scroll: false,
            updater_bottom_scroll: false,
            updater_optional_increase: false,
            beep_volume: default_beep_volume(),
            beep_source: String::new(),
            index_navigation: false,
            reply_navigation: false,
            id_capcode_navigation: false,
            scroll_markers: true,
            export_history: true,
            ask_export_history: true,
            qr_persistent: false,
            qr_auto_hide: true,
            qr_remember_size: false,
            qr_size: String::new(),
            qr_remember_spoiler: false,
            qr_randomize_filename: false,
            qr_new_thread_option: true,
            qr_upload_progress: true,
            qr_post_on_captcha: false,
            qr_personas: default_qr_personas(),
            qr_pasted_name: default_pasted_name(),
            qr_custom_cooldown: 0,
            qr_custom_cooldown_enabled: true,
            menu_report_link: true,
            menu_delete_link: true,
            menu_edit_link: true,
            archive_report: true,
            fappe_tyme: false,
            werk_tyme: false,
            bottom_backlinks: false,
            inline_cross_thread_only: false,
            forward_hiding: true,
            quote_highlighting: true,
            anonymize: false,
            filtered_backlinks: false,
            remove_spoilers: false,
            reveal_text_spoilers: false,
            custom_board_titles: true,
            persistent_board_titles: false,
            board_titles: BTreeMap::new(),
            count_posts_by_id: true,
            catalog_hover_expand: false,
            catalog_hover_toggle: true,
            catalog_links: false,
            header_catalog_links: false,
            restore_tabs: true,
            saved_tabs: Vec::new(),
            saved_tab_active: 0,
            open_threads_in_new_tab: false,
            open_post_in_new_tab: true,
        }
    }
}

/// Full Phoenix settings, filters, and watched threads export bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportBundle {
    pub phoenix_version: String,
    pub exported_at: i64,
    pub settings: AppSettings,
    pub filters: BTreeMap<String, String>,
    pub watched_threads: Vec<WatchedThread>,
    /// Last imported 4chan X / XT document (`{"version", "date", "Conf"}`), kept verbatim so
    /// settings Phoenix does not use survive a Phoenix backup and restore.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fourchan_x: Option<serde_json::Value>,
}

/// A thread tracked in the thread watcher.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchedThread {
    pub board: String,
    pub thread_no: u64,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub teaser: String,
    #[serde(default)]
    pub thumb_tim: Option<u64>,
    #[serde(default)]
    pub total_replies: u32,
    #[serde(default)]
    pub unread_count: u32,
    #[serde(default)]
    pub last_seen_no: u64,
    #[serde(default)]
    pub dead: bool,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub updated_at: i64,
}

/// Persisted reading position for a thread.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReadState {
    pub board: String,
    pub thread_no: u64,
    #[serde(default)]
    pub last_seen_no: u64,
    #[serde(default)]
    pub scroll_y: f64,
    #[serde(default)]
    pub updated_at: i64,
}

/// A manually hidden post inside a thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenPost {
    pub board: String,
    pub thread_no: u64,
    pub post_no: u64,
    #[serde(default = "default_true")]
    pub make_stub: bool,
    #[serde(default = "default_true")]
    pub hide_recursively: bool,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub created_at: i64,
}

/// A manually hidden poster ID scoped to a thread.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenPosterId {
    pub board: String,
    pub thread_no: u64,
    pub poster_id: String,
    #[serde(default = "default_true")]
    pub make_stub: bool,
    #[serde(default = "default_true")]
    pub hide_recursively: bool,
    #[serde(default)]
    pub created_at: i64,
}

/// A manually hidden thread on a board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenThread {
    pub board: String,
    pub thread_no: u64,
    #[serde(default = "default_true")]
    pub make_stub: bool,
    #[serde(default)]
    pub reason: String,
    #[serde(default)]
    pub created_at: i64,
}

#[cfg(test)]
mod keybind_quote_image_settings_tests {
    use super::*;

    #[test]
    fn keybind_quote_and_image_defaults_match_4chan_xt() {
        let d = AppSettings::default();
        assert!(d.hotkeys.is_empty());
        assert!(!d.quote_threading);
        assert_eq!(d.backlink_format, ">>%id");
        assert!(d.mark_op_quotes);
        assert!(d.mark_cross_thread_quotes);
        assert!(!d.quote_hash_navigation);
        assert!(d.expand_fit_width);
        assert!(!d.expand_fit_height);
        assert!(d.expand_spoilers);
        assert!(!d.expand_from_here);
        assert!(!d.advance_on_contract);
        assert!(d.video_autoplay);
        assert!(d.video_loop);
        assert!(d.video_allow_sound);
        assert_eq!(d.video_volume, 100);
        assert!(d.video_controls);
        assert!(d.image_hover_catalog);
        assert!(d.image_hover_videos);
        assert!(!d.reveal_spoilers);
        assert!(!d.replace_thumbnails);
        assert!(d.gallery_fit_width);
        assert!(d.gallery_fit_height);
        assert!(!d.gallery_hide_thumbnails);
        assert_eq!(d.gallery_slide_delay_ms, 6000);
    }

    #[test]
    fn settings_saved_before_these_options_load_with_defaults() {
        // A settings row written by an older Phoenix has none of the new keys.
        let old: AppSettings =
            serde_json::from_str(r#"{"theme":"yotsuba","image_hover":false}"#).unwrap();
        assert_eq!(old.theme, "yotsuba");
        assert!(!old.image_hover);
        assert_eq!(old.backlink_format, ">>%id");
        assert_eq!(old.video_volume, 100);
        assert_eq!(old.gallery_slide_delay_ms, 6000);
        assert!(old.mark_op_quotes);
        assert!(old.hotkeys.is_empty());

        // Overrides round-trip.
        let mut s = AppSettings::default();
        s.hotkeys.insert("Open QR".into(), "Shift+r".into());
        s.hotkeys.insert("Hide".into(), String::new());
        s.quote_threading = true;
        s.video_volume = 40;
        let back: AppSettings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }
}

#[cfg(test)]
mod index_archive_settings_tests {
    use super::AppSettings;

    #[test]
    fn index_and_archive_settings_default_for_old_json() {
        let old: AppSettings = serde_json::from_str(r#"{"theme":"yotsuba"}"#).unwrap();
        assert_eq!(old.index_mode, "catalog");
        assert!(old.archive_redirect);
        assert!(old.resurrect_quotes);

        let set: AppSettings = serde_json::from_str(
            r#"{"index_mode":"paged","archive_redirect":false,"resurrect_quotes":false}"#,
        )
        .unwrap();
        assert_eq!(set.index_mode, "paged");
        assert!(!set.archive_redirect);
        assert!(!set.resurrect_quotes);
    }
}

#[cfg(test)]
mod post_info_format_tests {
    use super::AppSettings;

    #[test]
    fn post_info_formats_default_to_4chan_xt_for_old_json() {
        let old: AppSettings = serde_json::from_str(r#"{"theme":"tomorrow"}"#).unwrap();
        assert!(old.relative_dates);
        assert_eq!(old.time_format, "%m/%d/%y(%a)%H:%M:%S");
        assert_eq!(old.file_info_format, "%l %d (%p%s, %r%g)");
        assert_eq!(AppSettings::default().time_format, old.time_format);

        let set: AppSettings =
            serde_json::from_str(r#"{"relative_dates":false,"time_format":"%H:%M"}"#).unwrap();
        assert!(!set.relative_dates);
        assert_eq!(set.time_format, "%H:%M");
    }
}

#[cfg(test)]
mod media_settings_tests {
    use super::{AppSettings, DEFAULT_SAUCES};

    #[test]
    fn media_settings_default_to_4chan_xt_for_old_json() {
        let old: AppSettings = serde_json::from_str(r#"{"theme":"tomorrow"}"#).unwrap();
        assert_eq!(
            old,
            AppSettings {
                theme: "tomorrow".into(),
                ..AppSettings::default()
            }
        );
        assert!(!old.gallery_fullscreen);
        assert!(!old.gallery_pdf);
        assert!(!old.gallery_stretch_to_fit);
        assert!(old.gallery_scroll_to_post);
        assert!(old.sauce);
        assert_eq!(old.sauces, DEFAULT_SAUCES);
        assert_eq!(old.image_host, "i.4cdn.org");
        assert!(old.webm_metadata);
        assert!(!old.replace_webm);
        assert!(old.image_prefetching);
        assert!(!old.restart_when_opened);
        assert!(!old.click_passthrough);
        assert!(old.mouse_wheel_volume);
        assert!(old.sound_posts);
        assert!(old.expand_scroll_into_view);
        assert!(old.expand_videos);
        assert!(!old.expand_thread_only);

        let set: AppSettings =
            serde_json::from_str(r#"{"sauce":false,"sauces":"","expand_videos":false}"#).unwrap();
        assert!(!set.sauce);
        assert_eq!(set.sauces, "");
        assert!(!set.expand_videos);
    }
}

#[cfg(test)]
mod xt_monitoring_settings_tests {
    use super::AppSettings;

    #[test]
    fn monitoring_options_default_to_4chan_xt_for_old_json() {
        let old: AppSettings = serde_json::from_str(r#"{"theme":"tomorrow"}"#).unwrap();
        assert_eq!(old, AppSettings::default());
        assert!(old.unread_favicon);
        assert!(!old.unread_line_index);
        assert!(old.stats_ip_count && old.stats_page_count);
        assert!(!old.purge_position);
        assert!(old.reply_pruning && !old.prune_all_threads);
        assert_eq!(old.max_replies, 1000);
        assert!(old.watcher_show_page && !old.watcher_require_op_quote);
        assert!(!old.pin_watched_threads && old.anchor_hidden_threads);
        assert!(!old.updater_beep && !old.updater_optional_increase);
        assert_eq!(old.beep_volume, 100);
        assert!(old.beep_source.is_empty());
        assert!(!old.index_navigation && !old.reply_navigation && !old.id_capcode_navigation);
        assert!(old.scroll_markers && old.export_history && old.ask_export_history);

        let set: AppSettings =
            serde_json::from_str(r#"{"max_replies":50,"updater_beep":true,"beep_volume":20}"#)
                .unwrap();
        assert_eq!(set.max_replies, 50);
        assert!(set.updater_beep);
        assert_eq!(set.beep_volume, 20);
    }
}

#[cfg(test)]
mod tab_settings_tests {
    use super::AppSettings;

    #[test]
    fn tab_settings_default_for_old_json_and_round_trip() {
        let old: AppSettings = serde_json::from_str(r#"{"theme":"yotsuba"}"#).unwrap();
        assert!(old.restore_tabs);
        assert!(old.saved_tabs.is_empty());
        assert_eq!(old.saved_tab_active, 0);
        assert!(!old.open_threads_in_new_tab);
        assert!(old.open_post_in_new_tab);

        let s = AppSettings {
            saved_tabs: vec!["#/g/".into(), "#/g/thread/123".into()],
            saved_tab_active: 1,
            restore_tabs: false,
            ..AppSettings::default()
        };
        let back: AppSettings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
    }
}
