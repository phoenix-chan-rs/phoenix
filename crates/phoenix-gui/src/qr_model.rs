//! Quick Reply logic without GPUI (Step 5.4): quoting, tag wrapping, sage, the character
//! counter, per-board cooldowns, file names, the form → `SubmitPostRequest` mapping, error
//! classification, the post-target guard and the submit pipeline. Ported from the Tauri
//! app's `src/qr.ts`; the view is [`crate::quick_reply`].
//!
//! ## Where posts go ([`PostTarget`])
//!
//! * `PHOENIX_POST_ENDPOINT=http://127.0.0.1:<port>`: dev/test only. Captcha requests and
//!   posts go to that `sys.4chan.org` stand-in (e.g. `cargo run -p phoenix-gui --example
//!   mock_sys`). Only loopback `http://` URLs are accepted, and the mock always wins.
//! * Otherwise the real `sys.4chan.org`, while Settings → Posting and Captchas →
//!   "Enable posting to 4chan" (`AppSettings::posting_enabled`, on by default) is on.
//! * Switched off: the Post and Get Captcha buttons say so and send nothing.

use std::sync::Arc;

use chan_api::{BoardCooldowns, BoardInfo, ChanClient, PostError, PostSuccess, SubmitPostRequest};
use storage::AppSettings;

use crate::widgets::TextBuffer;

/// Dev/test override of the `sys.4chan.org` base for captcha + posting.
pub const POST_ENDPOINT_ENV: &str = "PHOENIX_POST_ENDPOINT";

const DEFAULT_MAX_COMMENT_CHARS: u32 = 2000;
const DEFAULT_MAX_FILESIZE: u64 = 4_194_304;

// ---------------------------------------------------------------- target --

/// Where the Quick Reply sends captcha requests and posts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostTarget {
    /// Nothing is sent; the string explains why / how to enable posting.
    Disabled(String),
    /// A local stand-in for `sys.4chan.org` (dev/tests).
    Mock(String),
    /// The real `sys.4chan.org`.
    Real,
}

impl PostTarget {
    /// The mock from [`POST_ENDPOINT_ENV`], else 4chan if the settings allow posting.
    pub fn from_settings(settings: &AppSettings) -> Self {
        resolve_post_target(
            std::env::var(POST_ENDPOINT_ENV).ok().as_deref(),
            settings.posting_enabled,
        )
    }

    pub fn allows_network(&self) -> bool {
        !matches!(self, Self::Disabled(_))
    }

    /// The client to use: a copy pointed at the mock, or the engine's own.
    pub fn client(&self, base: &ChanClient) -> Option<ChanClient> {
        match self {
            Self::Disabled(_) => None,
            Self::Mock(url) => Some(base.clone().with_sys_base(url)),
            Self::Real => Some(base.clone()),
        }
    }

    /// Short label shown in the QR footer.
    pub fn label(&self) -> String {
        match self {
            Self::Disabled(_) => "posting is off (Settings)".into(),
            Self::Mock(url) => format!("mock endpoint {url}"),
            Self::Real => String::new(),
        }
    }
}

/// [`PostTarget`] from the mock endpoint and the posting setting (pure, for tests).
pub fn resolve_post_target(endpoint: Option<&str>, posting_enabled: bool) -> PostTarget {
    if let Some(raw) = endpoint.map(str::trim).filter(|s| !s.is_empty()) {
        return if is_loopback_http(raw) {
            PostTarget::Mock(raw.trim_end_matches('/').to_owned())
        } else {
            PostTarget::Disabled(format!(
                "{POST_ENDPOINT_ENV} must be a loopback http:// URL (got {raw}); nothing was sent."
            ))
        };
    }
    if posting_enabled {
        return PostTarget::Real;
    }
    PostTarget::Disabled(
        "Posting is switched off. Turn on Settings → Posting and Captchas → \
         Enable posting to 4chan."
            .into(),
    )
}

// ----------------------------------------------------------- comment text --

/// `http://127.0.0.1[:port][/...]`, `http://localhost…` or `http://[::1]…`.
fn is_loopback_http(raw: &str) -> bool {
    let Some(rest) = raw.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return false;
    }
    let host = if authority.starts_with('[') {
        authority.split(']').next().map(|h| format!("{h}]"))
    } else {
        authority.split(':').next().map(str::to_owned)
    };
    matches!(
        host.as_deref().map(str::to_ascii_lowercase).as_deref(),
        Some("127.0.0.1") | Some("localhost") | Some("[::1]")
    )
}

/// `quotePost`: inserts `>>N\n` (plus `>`-quoted selected lines) at the caret, on a new line.
pub fn insert_quote(buf: &mut TextBuffer, post_no: u64, selection: Option<&str>) {
    let mut insertion = format!(">>{post_no}\n");
    if let Some(sel) = selection.map(str::trim).filter(|s| !s.is_empty()) {
        for line in sel.lines() {
            insertion.push('>');
            insertion.push_str(line);
            insertion.push('\n');
        }
    }
    let start = buf.selected.start.min(buf.text.len());
    let prefix = if start > 0 && !buf.text[..start].ends_with('\n') {
        "\n"
    } else {
        ""
    };
    let range = buf.selected.clone();
    buf.replace_multiline(Some(range), &format!("{prefix}{insertion}"));
}

/// Keybind "Spoiler tags" etc.: wraps the selection, keeping it selected inside the tags.
pub fn wrap_selection(buf: &mut TextBuffer, open: &str, close: &str) {
    let sel = buf.selected.clone();
    let inner = buf.text[sel.clone()].to_owned();
    buf.replace_multiline(Some(sel.clone()), &format!("{open}{inner}{close}"));
    let start = sel.start + open.len();
    buf.selected = start..start + inner.len();
    buf.reversed = false;
}

/// `\bsage\b`, case-insensitive.
pub fn is_sage(email: &str) -> bool {
    email
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|w| w.eq_ignore_ascii_case("sage"))
}

/// `toggleSage`: adds or removes the word `sage` in the options field.
pub fn toggle_sage(email: &str) -> String {
    let cur = email.trim();
    if is_sage(cur) {
        cur.split_whitespace()
            .filter(|w| !w.eq_ignore_ascii_case("sage"))
            .collect::<Vec<_>>()
            .join(" ")
    } else if cur.is_empty() {
        "sage".into()
    } else {
        format!("{cur} sage")
    }
}

/// The counter under the comment (`updateCharCount`): code points, like `Array.from`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CharCount {
    pub count: usize,
    pub limit: usize,
    pub warn: bool,
    pub over: bool,
}

pub fn char_count(text: &str, info: Option<&BoardInfo>) -> CharCount {
    let limit = info
        .map(|i| i.max_comment_chars)
        .filter(|n| *n > 0)
        .unwrap_or(DEFAULT_MAX_COMMENT_CHARS) as usize;
    let count = text.chars().count();
    CharCount {
        count,
        limit,
        warn: count * 100 >= limit * 85 && count <= limit,
        over: count > limit,
    }
}

// --------------------------------------------------------------- cooldowns --

/// Last post times on a board (`CooldownRecord` in `qr.ts`), in ms.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CooldownRecord {
    pub thread_at: u64,
    pub reply_at: u64,
    pub image_at: u64,
    /// A server-given wait ("You must wait 30 seconds").
    pub explicit_until: u64,
}

impl CooldownRecord {
    pub fn record_post(&mut self, is_reply: bool, had_file: bool, now_ms: u64) {
        if is_reply {
            self.reply_at = now_ms;
        } else {
            self.thread_at = now_ms;
        }
        if had_file {
            self.image_at = now_ms;
        }
    }

    pub fn record_server_wait(&mut self, wait_secs: u32, now_ms: u64) {
        self.explicit_until = now_ms + u64::from(wait_secs) * 1000;
    }
}

/// Seconds left before posting is allowed (`getRemainingCooldownSecs`).
pub fn remaining_cooldown_secs(
    rec: Option<&CooldownRecord>,
    cooldowns: Option<&BoardCooldowns>,
    new_thread: bool,
    has_file: bool,
    custom_left_secs: u64,
    now_ms: u64,
) -> u64 {
    let Some(rec) = rec else {
        return custom_left_secs;
    };
    let threads = cooldowns.map_or(600, |c| c.threads) as u64 * 1000;
    let replies = cooldowns.map_or(60, |c| c.replies) as u64 * 1000;
    let images = cooldowns.map_or(60, |c| c.images) as u64 * 1000;
    let mut until = rec.explicit_until;
    if new_thread {
        if rec.thread_at > 0 {
            until = until.max(rec.thread_at + threads);
        }
    } else {
        if has_file && rec.image_at > 0 {
            until = until.max(rec.image_at + images);
        }
        if rec.reply_at > 0 {
            until = until.max(rec.reply_at + replies);
        }
    }
    until
        .saturating_sub(now_ms)
        .div_ceil(1000)
        .max(custom_left_secs)
}

// ------------------------------------------------------------------- files --

/// A file attached to the post.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    /// The name sent to 4chan (editable, randomizable).
    pub name: String,
    pub original_name: String,
    pub mime: String,
    pub bytes: Arc<Vec<u8>>,
}

impl Attachment {
    pub fn new(name: &str, bytes: Vec<u8>, settings: &AppSettings, board: &str) -> Self {
        let mime = guess_mime(name, &bytes).to_owned();
        let mut sent = sanitize_upload_filename(name, &mime);
        if app_core::xt_config::should_randomize_filename(settings, board, &sent) {
            sent = random_filename(&sent);
        }
        Self {
            name: sent,
            original_name: name.to_owned(),
            mime,
            bytes: Arc::new(bytes),
        }
    }

    pub fn is_video(&self) -> bool {
        self.mime.starts_with("video/")
    }

    pub fn is_image(&self) -> bool {
        self.mime.starts_with("image/")
    }

    /// Board size limit for this file (`max_webm_filesize` for videos).
    pub fn max_bytes(&self, info: Option<&BoardInfo>) -> u64 {
        let img = info
            .map(|i| i.max_filesize)
            .filter(|n| *n > 0)
            .unwrap_or(DEFAULT_MAX_FILESIZE);
        if self.is_video() {
            info.map(|i| i.max_webm_filesize)
                .filter(|n| *n > 0)
                .unwrap_or(img)
        } else {
            img
        }
    }
}

/// XT random file name (microsecond timestamp within the past year).
pub fn random_filename(name: &str) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let rand01 = f64::from(now.subsec_nanos() % 1_000_000) / 1_000_000.0;
    app_core::xt_config::xt_random_filename(name, now.as_millis() as u64, rand01)
}

/// MIME type from magic bytes, then the extension.
pub fn guess_mime(name: &str, bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG") {
        return "image/png";
    }
    if bytes.starts_with(b"\xff\xd8\xff") {
        return "image/jpeg";
    }
    if bytes.starts_with(b"GIF8") {
        return "image/gif";
    }
    if bytes.starts_with(b"\x1a\x45\xdf\xa3") {
        return "video/webm";
    }
    if bytes.len() > 8 && &bytes[4..8] == b"ftyp" {
        return "video/mp4";
    }
    if bytes.starts_with(b"%PDF") {
        return "application/pdf";
    }
    let lower = name.to_ascii_lowercase();
    match lower.rsplit('.').next() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("webm") => "video/webm",
        Some("mp4") => "video/mp4",
        Some("pdf") => "application/pdf",
        Some("txt") => "text/plain",
        _ => "application/octet-stream",
    }
}

/// `sanitizeUploadFilename`: no path separators; a 4chan extension is added from the MIME.
pub fn sanitize_upload_filename(name: &str, mime: &str) -> String {
    let mut clean: String = name
        .trim()
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if clean.is_empty() {
        clean = "file".into();
    }
    let lower = clean.to_ascii_lowercase();
    let known = [
        ".jpg", ".jpeg", ".png", ".gif", ".pdf", ".swf", ".webm", ".mp4",
    ];
    if !known.iter().any(|e| lower.ends_with(e)) {
        clean.push_str(match mime.to_ascii_lowercase().as_str() {
            "image/jpeg" => ".jpg",
            "image/gif" => ".gif",
            "video/webm" => ".webm",
            "video/mp4" => ".mp4",
            "application/pdf" => ".pdf",
            _ => ".png",
        });
    }
    clean
}

/// Human file size (`formatFileSize`).
pub fn format_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", bytes.div_ceil(1024))
    } else {
        format!("{bytes} B")
    }
}

/// RGBA pixels (clipboard image, Oekaki canvas) → PNG bytes.
pub fn encode_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    use image::ImageEncoder;
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

// -------------------------------------------------------------------- form --

/// The Quick Reply fields at submit time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct QrDraft {
    pub board: String,
    /// `None` = new thread.
    pub thread_no: Option<u64>,
    pub name: String,
    pub email: String,
    pub subject: String,
    pub comment: String,
    pub spoiler: bool,
    /// Board flag code (`None` / `"0"` = none).
    pub flag: Option<String>,
    pub attachment: Option<Attachment>,
}

/// Checks before submitting (`handleSubmit` without `force`).
pub fn validate(
    draft: &QrDraft,
    info: Option<&BoardInfo>,
    captcha_ready: bool,
    cooldown_left: u64,
) -> Result<(), String> {
    if cooldown_left > 0 {
        return Err(format!(
            "Cooldown active: wait {cooldown_left}s before posting (Shift+Click Post to override)."
        ));
    }
    if draft.comment.trim().is_empty() && draft.attachment.is_none() {
        return Err("Enter a comment or attach a file before posting.".into());
    }
    let new_thread = draft.thread_no.is_none();
    if new_thread
        && info.and_then(|i| i.require_subject) == Some(1)
        && draft.subject.trim().is_empty()
    {
        return Err("New threads on this board require a subject.".into());
    }
    if new_thread && info.and_then(|i| i.text_only) != Some(1) && draft.attachment.is_none() {
        return Err("New threads on this board require an image or file.".into());
    }
    let cc = char_count(&draft.comment, info);
    if cc.over {
        return Err(format!("Comment exceeds board limit ({} chars).", cc.limit));
    }
    if !captcha_ready {
        return Err("Click \"Get Captcha\" and solve the verification challenge first.".into());
    }
    Ok(())
}

/// The multipart request for a draft (`SubmitPostRequest` in `handleSubmit`).
pub fn build_request(
    draft: &QrDraft,
    info: Option<&BoardInfo>,
    settings: &AppSettings,
    t_challenge: Option<String>,
    t_response: Option<String>,
) -> SubmitPostRequest {
    let forced_anon = info.and_then(|i| i.forced_anon) == Some(1);
    let name = (!forced_anon)
        .then(|| draft.name.trim().to_owned())
        .filter(|s| !s.is_empty());
    let email = Some(draft.email.trim().to_owned()).filter(|s| !s.is_empty());
    let subject = (draft.thread_no.is_none() && !forced_anon)
        .then(|| draft.subject.trim().to_owned())
        .filter(|s| !s.is_empty());
    let flag = draft.flag.clone().filter(|f| !f.is_empty() && f != "0");
    let pwd = Some(app_core::xt_config::deletion_password(
        settings,
        &draft.board,
    ))
    .filter(|s| !s.is_empty());
    let (file_name, file_mime, file_bytes) = match draft.attachment.as_ref() {
        Some(a) => (
            Some(sanitize_upload_filename(&a.name, &a.mime)),
            Some(a.mime.clone()),
            Some(a.bytes.as_ref().clone()),
        ),
        None => (None, None, None),
    };
    SubmitPostRequest {
        board: draft.board.clone(),
        thread_no: draft.thread_no,
        name,
        email,
        subject,
        comment: draft.comment.clone(),
        spoiler: draft.spoiler && draft.attachment.is_some(),
        flag,
        pwd,
        file_name,
        file_mime,
        file_bytes,
        max_file_size: Some(
            info.map(|i| i.max_filesize)
                .filter(|n| *n > 0)
                .unwrap_or(DEFAULT_MAX_FILESIZE),
        ),
        t_challenge,
        t_response,
    }
}

// ------------------------------------------------------------------ errors --

/// How the QR shows a failed post.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PostFailure {
    /// Mistyped / expired captcha: a new one is needed.
    Captcha(String),
    /// Cooldown or mute, with the server's wait when given.
    Cooldown {
        message: String,
        wait_secs: Option<u32>,
    },
    Banned(String),
    /// Cloudflare / anti-bot page: offer the external browser.
    Blocked(String),
    Other(String),
}

impl PostFailure {
    pub fn message(&self) -> &str {
        match self {
            Self::Captcha(m) | Self::Banned(m) | Self::Blocked(m) | Self::Other(m) => m,
            Self::Cooldown { message, .. } => message,
        }
    }

    /// The single-use captcha must be requested again.
    pub fn resets_captcha(&self) -> bool {
        !matches!(self, Self::Cooldown { .. })
    }
}

fn looks_like_cloudflare(msg: &str) -> bool {
    let l = msg.to_ascii_lowercase();
    l.contains("just a moment")
        || l.contains("cloudflare")
        || l.contains("enable javascript and cookies")
        || l.contains("attention required")
        || l.contains("(403)")
}

pub fn classify_post_error(err: &PostError) -> PostFailure {
    let msg = err.to_string();
    let msg = msg.trim_start_matches("Error: ").to_owned();
    match err {
        PostError::CaptchaFailed(_) => PostFailure::Captcha(msg),
        PostError::Cooldown { wait_secs, .. } => PostFailure::Cooldown {
            message: msg,
            wait_secs: *wait_secs,
        },
        PostError::Banned(_) => PostFailure::Banned(msg),
        PostError::ServerError(_) | PostError::InvalidResponse(_) if looks_like_cloudflare(&msg) => {
            PostFailure::Blocked(
                "4chan answered with a browser check (Cloudflare). Open the thread in your browser to post."
                    .into(),
            )
        }
        _ => PostFailure::Other(msg),
    }
}

// ---------------------------------------------------------------- pipeline --

/// Submits through `client` and, on success, records the post as yours in `store` (the same
/// `your_posts` table the Tauri app's `add_your_post` writes).
pub async fn submit_and_record(
    client: ChanClient,
    store: Option<Arc<storage::Store>>,
    req: SubmitPostRequest,
) -> Result<PostSuccess, PostError> {
    let ok = client.submit_post(&req).await?;
    if let Some(store) = store {
        let (b, t, p) = (ok.board.clone(), ok.thread_no, ok.post_no);
        let saved = tokio::task::spawn_blocking(move || store.add_your_post(&b, t, p)).await;
        if let Ok(Err(e)) = saved {
            eprintln!("[phoenix-gui] could not record (You) post: {e}");
        }
    }
    Ok(ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_target_guard() {
        assert!(matches!(
            resolve_post_target(None, false),
            PostTarget::Disabled(_)
        ));
        assert!(matches!(
            resolve_post_target(Some(""), false),
            PostTarget::Disabled(_)
        ));
        assert_eq!(resolve_post_target(None, true), PostTarget::Real);
        assert_eq!(resolve_post_target(Some("  "), true), PostTarget::Real);
        assert!(
            AppSettings::default().posting_enabled,
            "posting is on by default"
        );
        assert_eq!(
            resolve_post_target(Some("http://127.0.0.1:8787/"), true),
            PostTarget::Mock("http://127.0.0.1:8787".into()),
            "the mock wins over real posting"
        );
        assert_eq!(
            resolve_post_target(Some("http://localhost:9"), false),
            PostTarget::Mock("http://localhost:9".into())
        );
        for bad in [
            "https://sys.4chan.org",
            "http://sys.4chan.org",
            "http://10.0.0.2:80",
            "ftp://127.0.0.1",
            "http://127.0.0.1@evil.example",
            "http://127.0.0.1.evil.example",
        ] {
            assert!(
                matches!(
                    resolve_post_target(Some(bad), true),
                    PostTarget::Disabled(_)
                ),
                "{bad} must not be accepted"
            );
        }
        let base = ChanClient::new().unwrap();
        assert!(PostTarget::Disabled("x".into()).client(&base).is_none());
        assert_eq!(
            PostTarget::Mock("http://127.0.0.1:1".into())
                .client(&base)
                .unwrap()
                .sys_base(),
            "http://127.0.0.1:1"
        );
    }

    #[test]
    fn quote_insertion() {
        let mut b = TextBuffer::default();
        insert_quote(&mut b, 123, None);
        assert_eq!(b.text, ">>123\n");
        assert_eq!(b.cursor(), b.text.len());
        insert_quote(&mut b, 456, Some("  line one\nline two  "));
        assert_eq!(b.text, ">>123\n>>456\n>line one\n>line two\n");
        // Caret mid-line: the quote starts on a new line.
        let mut c = TextBuffer::new("hello");
        insert_quote(&mut c, 7, Some(""));
        assert_eq!(c.text, "hello\n>>7\n");
        // A selection is replaced.
        let mut d = TextBuffer::new("abc\nxyz");
        d.selected = 4..7;
        insert_quote(&mut d, 9, None);
        assert_eq!(d.text, "abc\n>>9\n");
    }

    #[test]
    fn tags_sage_and_counter() {
        let mut b = TextBuffer::new("see this");
        b.selected = 4..8;
        wrap_selection(&mut b, "[spoiler]", "[/spoiler]");
        assert_eq!(b.text, "see [spoiler]this[/spoiler]");
        assert_eq!(b.selected_text(), "this");
        let mut e = TextBuffer::new("");
        wrap_selection(&mut e, "[code]", "[/code]");
        assert_eq!((e.text.as_str(), e.cursor()), ("[code][/code]", 6));

        assert_eq!(toggle_sage(""), "sage");
        assert_eq!(toggle_sage("noko"), "noko sage");
        assert_eq!(toggle_sage("noko SAGE"), "noko");
        assert!(is_sage("Sage"));
        assert!(!is_sage("sages"));

        let info = BoardInfo {
            max_comment_chars: 10,
            ..Default::default()
        };
        assert_eq!(
            char_count("😀😀abc", Some(&info)),
            CharCount {
                count: 5,
                limit: 10,
                warn: false,
                over: false
            }
        );
        assert!(char_count("123456789", Some(&info)).warn);
        assert!(char_count("12345678901", Some(&info)).over);
        assert_eq!(char_count("", None).limit, 2000);
    }

    #[test]
    fn cooldown_math() {
        let cds = BoardCooldowns {
            threads: 600,
            replies: 60,
            images: 120,
        };
        let now = 1_000_000;
        assert_eq!(
            remaining_cooldown_secs(None, Some(&cds), false, false, 0, now),
            0
        );
        assert_eq!(
            remaining_cooldown_secs(None, Some(&cds), false, false, 7, now),
            7
        );
        let mut rec = CooldownRecord::default();
        rec.record_post(true, true, now);
        assert_eq!(
            remaining_cooldown_secs(Some(&rec), Some(&cds), false, false, 0, now),
            60
        );
        assert_eq!(
            remaining_cooldown_secs(Some(&rec), Some(&cds), false, true, 0, now),
            120,
            "with a file the image cooldown applies too"
        );
        assert_eq!(
            remaining_cooldown_secs(Some(&rec), Some(&cds), false, false, 0, now + 59_001),
            1,
            "rounds up"
        );
        assert_eq!(
            remaining_cooldown_secs(Some(&rec), Some(&cds), true, true, 0, now),
            0,
            "no thread posted yet"
        );
        rec.record_post(false, false, now);
        assert_eq!(
            remaining_cooldown_secs(Some(&rec), Some(&cds), true, false, 0, now),
            600
        );
        assert_eq!(
            remaining_cooldown_secs(Some(&rec), None, true, false, 0, now + 1000),
            599,
            "defaults when the board has no cooldown info"
        );
        let mut srv = CooldownRecord::default();
        srv.record_server_wait(77, now);
        assert_eq!(
            remaining_cooldown_secs(Some(&srv), Some(&cds), true, false, 0, now),
            77
        );
        assert_eq!(
            remaining_cooldown_secs(Some(&srv), Some(&cds), true, false, 90, now),
            90,
            "custom cooldown wins when longer"
        );
    }

    #[test]
    fn filenames_and_mime() {
        assert_eq!(
            sanitize_upload_filename("dir/sub\\pic", "image/png"),
            "dir-sub-pic.png"
        );
        assert_eq!(sanitize_upload_filename("  ", "image/jpeg"), "file.jpg");
        assert_eq!(
            sanitize_upload_filename("clip.WEBM", "video/webm"),
            "clip.WEBM"
        );
        assert_eq!(
            sanitize_upload_filename("x.webp", "image/webp"),
            "x.webp.png"
        );
        assert_eq!(guess_mime("a.bin", b"\x89PNG\r\n"), "image/png");
        assert_eq!(guess_mime("a.bin", b"\xff\xd8\xff\xe0"), "image/jpeg");
        assert_eq!(guess_mime("a.mp4", b"\0\0\0\x18ftypmp42"), "video/mp4");
        assert_eq!(guess_mime("notes.TXT", b"hi"), "text/plain");
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(2048), "2 KB");
        assert_eq!(format_size(3 * 1024 * 1024), "3.00 MB");
        let png = encode_png(2, 1, &[255, 0, 0, 255, 0, 0, 255, 128]).unwrap();
        assert!(png.starts_with(b"\x89PNG"));
        let s = AppSettings {
            qr_randomize_filename: true,
            ..AppSettings::default()
        };
        let a = Attachment::new("cat.png", png.clone(), &s, "g");
        assert_ne!(a.name, "cat.png", "randomized");
        assert!(a.name.ends_with(".png"));
        let f = Attachment::new("cat.png", png, &s, "f");
        assert_eq!(f.name, "cat.png", "/f/ is never randomized");
        let info = BoardInfo {
            max_filesize: 100,
            max_webm_filesize: 200,
            ..Default::default()
        };
        assert_eq!(f.max_bytes(Some(&info)), 100);
    }

    fn draft() -> QrDraft {
        QrDraft {
            board: "g".into(),
            thread_no: Some(100),
            name: " Synthetic Tester ".into(),
            email: "sage".into(),
            subject: "ignored on replies".into(),
            comment: ">>100\nhello".into(),
            spoiler: true,
            flag: Some("0".into()),
            attachment: None,
        }
    }

    #[test]
    fn form_to_multipart_request() {
        let settings = AppSettings {
            qr_pwd: "synthetic-pwd".into(),
            ..AppSettings::default()
        };
        let req = build_request(
            &draft(),
            None,
            &settings,
            Some("ch".into()),
            Some("ANSWER".into()),
        );
        assert_eq!(req.board, "g");
        assert_eq!(req.thread_no, Some(100));
        assert_eq!(req.name.as_deref(), Some("Synthetic Tester"));
        assert_eq!(req.email.as_deref(), Some("sage"));
        assert_eq!(req.subject, None, "replies send no subject");
        assert!(!req.spoiler, "no file, no spoiler");
        assert_eq!(req.flag, None, "flag 0 = none");
        assert_eq!(req.pwd.as_deref(), Some("synthetic-pwd"));
        assert_eq!(req.max_file_size, Some(4_194_304));
        assert_eq!(req.t_challenge.as_deref(), Some("ch"));
        assert_eq!(req.t_response.as_deref(), Some("ANSWER"));

        let mut d = draft();
        d.thread_no = None;
        d.flag = Some("TR".into());
        d.attachment = Some(Attachment {
            name: "a/b.png".into(),
            original_name: "b.png".into(),
            mime: "image/png".into(),
            bytes: Arc::new(vec![1, 2, 3]),
        });
        let info = BoardInfo {
            forced_anon: Some(1),
            max_filesize: 1000,
            ..Default::default()
        };
        let personas = AppSettings {
            qr_personas: "password:\"persona-pwd\"".into(),
            ..settings
        };
        let req = build_request(&d, Some(&info), &personas, None, None);
        assert_eq!(req.name, None, "forced anon");
        assert_eq!(req.subject, None, "forced anon hides the subject too");
        assert!(req.spoiler);
        assert_eq!(req.flag.as_deref(), Some("TR"));
        assert_eq!(req.pwd.as_deref(), Some("persona-pwd"));
        assert_eq!(req.file_name.as_deref(), Some("a-b.png"));
        assert_eq!(req.file_bytes.as_deref(), Some(&[1u8, 2, 3][..]));
        assert_eq!(req.max_file_size, Some(1000));
        assert_eq!(req.t_challenge, None);
    }

    #[test]
    fn validation() {
        let d = draft();
        assert_eq!(validate(&d, None, true, 0), Ok(()));
        assert!(validate(&d, None, true, 5).unwrap_err().contains("wait 5s"));
        assert!(
            validate(&d, None, false, 0)
                .unwrap_err()
                .contains("Get Captcha")
        );
        let empty = QrDraft {
            comment: "  ".into(),
            ..draft()
        };
        assert!(
            validate(&empty, None, true, 0)
                .unwrap_err()
                .contains("comment")
        );
        let thread = QrDraft {
            thread_no: None,
            subject: String::new(),
            ..draft()
        };
        let info = BoardInfo {
            require_subject: Some(1),
            ..Default::default()
        };
        assert!(
            validate(&thread, Some(&info), true, 0)
                .unwrap_err()
                .contains("subject")
        );
        assert!(
            validate(&thread, None, true, 0)
                .unwrap_err()
                .contains("image")
        );
        let text_only = BoardInfo {
            text_only: Some(1),
            ..Default::default()
        };
        assert_eq!(validate(&thread, Some(&text_only), true, 0), Ok(()));
    }

    #[test]
    fn error_classification() {
        let c = classify_post_error(&PostError::CaptchaFailed("You mistyped the CAPTCHA".into()));
        assert!(matches!(c, PostFailure::Captcha(_)));
        assert!(c.resets_captcha());
        let cd = classify_post_error(&PostError::Cooldown {
            message: "Error: You must wait 30 seconds".into(),
            wait_secs: Some(30),
            muted: false,
        });
        assert_eq!(
            cd,
            PostFailure::Cooldown {
                message: "You must wait 30 seconds".into(),
                wait_secs: Some(30)
            }
        );
        assert!(!cd.resets_captcha());
        assert!(matches!(
            classify_post_error(&PostError::Banned("You are banned".into())),
            PostFailure::Banned(_)
        ));
        assert!(matches!(
            classify_post_error(&PostError::InvalidResponse("Just a moment...".into())),
            PostFailure::Blocked(_)
        ));
        assert!(matches!(
            classify_post_error(&PostError::ServerError("Error Forbidden (403)".into())),
            PostFailure::Blocked(_)
        ));
        assert_eq!(
            classify_post_error(&PostError::ServerError("Duplicate file".into())).message(),
            "Duplicate file"
        );
    }
}
