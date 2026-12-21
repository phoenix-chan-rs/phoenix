//! Client for FoolFuuka-based 4chan archives.
//!
//! Third-party archives such as desuarchive, 4plebs, b4k, thebarchive, and
//! archived.moe run FoolFuuka, which offers a JSON API under `/_/api/chan/`.
//! This crate maps each board to the archives that cover it (matching 4chan XT's
//! archive catalog), builds post/thread/search links, and fetches dead threads
//! into [`chan_api::Post`] models so the UI renders archived and live threads alike.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// Static catalog entry for a built-in FoolFuuka 4chan archive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArchiveSpec {
    /// Display name, e.g. `"desuarchive"`.
    pub name: &'static str,
    /// Base URL without a trailing slash, e.g. `"https://desuarchive.org"`.
    pub base_url: &'static str,
    /// Boards explicitly covered by this archive. Empty means catch-all fallback.
    pub boards: &'static [&'static str],
}

impl ArchiveSpec {
    /// Converts this static specification into an owned [`Archive`].
    pub fn to_archive(&self) -> Archive {
        Archive {
            name: self.name.to_owned(),
            base_url: self.base_url.to_owned(),
        }
    }
}

/// Built-in 4chan XT FoolFuuka archive catalog covering major boards plus a
/// catch-all fallback (`archived.moe`).
pub const DEFAULT_ARCHIVES: &[ArchiveSpec] = &[
    ArchiveSpec {
        name: "desuarchive",
        base_url: "https://desuarchive.org",
        boards: &[
            "a", "aco", "an", "c", "cgl", "co", "d", "fit", "g", "his", "int", "k", "m", "mlp",
            "mu", "q", "qa", "r9k", "tg", "trash", "vr", "wsg",
        ],
    },
    ArchiveSpec {
        name: "4plebs",
        base_url: "https://archive.4plebs.org",
        boards: &[
            "adv", "f", "hr", "o", "pol", "s4s", "sp", "tg", "trv", "tv", "x",
        ],
    },
    ArchiveSpec {
        name: "b4k",
        base_url: "https://arch.b4k.co",
        boards: &[
            "v", "vg", "vm", "vmg", "vp", "vrpg", "vst", "g", "jp", "a", "co", "m",
        ],
    },
    ArchiveSpec {
        name: "thebarchive",
        base_url: "https://thebarchive.com",
        boards: &["b"],
    },
    ArchiveSpec {
        name: "palanq.win",
        base_url: "https://archive.palanq.win",
        boards: &[
            "bant", "c", "con", "e", "i", "n", "news", "out", "p", "pw", "qst", "toy", "vip", "vp",
            "vt", "w", "wg", "wsr",
        ],
    },
    ArchiveSpec {
        name: "archived.moe",
        base_url: "https://archived.moe",
        boards: &[],
    },
];

/// A FoolFuuka archive, identified by its base URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Archive {
    /// Display name, e.g. `"desuarchive"`.
    pub name: String,
    /// Base URL without a trailing slash, e.g. `https://desuarchive.org`.
    pub base_url: String,
}

/// A labelled external link to a third-party archive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveLink {
    pub name: String,
    pub url: String,
}

/// Errors returned by [`fetch_archived_thread`].
#[derive(Debug, Error)]
pub enum ArchiveError {
    /// Board slug failed `[a-z0-9]+` validation.
    #[error("invalid board slug: {0:?}")]
    InvalidBoard(String),

    /// Caller passed an empty archive list.
    #[error("no archives configured for board /{0}/")]
    NoArchives(String),

    /// None of the tried archives had the requested thread.
    #[error("thread /{board}/{thread_no} not found in any archive")]
    NotFound { board: String, thread_no: u64 },

    /// HTTP client or transport error.
    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),

    /// FoolFuuka JSON payload was malformed or unexpected.
    #[error("failed to parse archive response: {0}")]
    Parse(String),

    /// Every tried archive failed or returned an unusable search response.
    #[error("archive search failed on /{board}/: {message}")]
    SearchFailed { board: String, message: String },
}

impl Archive {
    /// FoolFuuka API URL of one thread.
    pub fn thread_api_url(&self, board: &str, thread_no: u64) -> String {
        format!(
            "{}/_/api/chan/thread/?board={board}&num={thread_no}",
            self.base_url.trim_end_matches('/')
        )
    }

    /// FoolFuuka web URL of a thread.
    pub fn thread_url(&self, board: &str, thread_no: u64) -> String {
        format!(
            "{}/{board}/thread/{thread_no}/",
            self.base_url.trim_end_matches('/')
        )
    }

    /// FoolFuuka web URL of a post (links inside the thread when `thread_no` is
    /// known, or uses FoolFuuka's `/post/{post_no}/` redirect otherwise).
    pub fn post_url(&self, board: &str, thread_no: Option<u64>, post_no: u64) -> String {
        let base = self.base_url.trim_end_matches('/');
        match thread_no {
            Some(t) if t > 0 => format!("{base}/{board}/thread/{t}/#{post_no}"),
            _ => format!("{base}/{board}/post/{post_no}/"),
        }
    }

    /// Maps a user/UI search field name to FoolFuuka's parameter name and encoded value.
    fn search_field_param(field: &str, value: &str) -> (String, String) {
        let field_lower = field.trim().to_ascii_lowercase();
        match field_lower.as_str() {
            "name" | "username" => ("username".to_owned(), encode_path_segment(value)),
            "trip" | "tripcode" => ("tripcode".to_owned(), encode_path_segment(value)),
            "capcode" => ("capcode".to_owned(), encode_path_segment(value)),
            "sub" | "subject" => ("subject".to_owned(), encode_path_segment(value)),
            "flag" | "country" => ("country".to_owned(), encode_path_segment(value)),
            "filename" => ("filename".to_owned(), encode_path_segment(value)),
            "md5" | "image" => ("image".to_owned(), to_url_safe_base64(value)),
            "email" => ("email".to_owned(), encode_path_segment(value)),
            "uid" | "id" | "poster_hash" => ("uid".to_owned(), encode_path_segment(value)),
            "text" | "comment" | "com" => ("text".to_owned(), encode_path_segment(value)),
            other => (encode_path_segment(other), encode_path_segment(value)),
        }
    }

    /// FoolFuuka web search URL for a post field and value.
    pub fn search_url(&self, board: &str, field: &str, value: &str) -> String {
        let base = self.base_url.trim_end_matches('/');
        let (path_field, encoded_val) = Self::search_field_param(field, value);
        format!("{base}/{board}/search/{path_field}/{encoded_val}/")
    }

    /// FoolFuuka JSON search API URL (`/_/api/chan/search/`).
    pub fn search_api_url(&self, board: &str, field: &str, value: &str, page: u32) -> String {
        let base = self.base_url.trim_end_matches('/');
        let (param, encoded_val) = Self::search_field_param(field, value);
        let page = page.max(1);
        format!("{base}/_/api/chan/search/?boards={board}&{param}={encoded_val}&page={page}")
    }
}

/// FoolFuuka archives that take reports of illegal content (`reports: true`, HTTPS) in
/// 4chan XT's `archives.json`, with the boards they cover.
pub const REPORT_ARCHIVES: &[ArchiveSpec] = &[
    ArchiveSpec {
        name: "4plebs",
        base_url: "https://archive.4plebs.org",
        boards: &[
            "adv", "f", "hr", "mlpol", "mo", "o", "pol", "s4s", "sp", "tg", "trv", "tv", "x",
        ],
    },
    ArchiveSpec {
        name: "Desuarchive",
        base_url: "https://desuarchive.org",
        boards: &[
            "a", "aco", "an", "c", "cgl", "co", "d", "fit", "g", "his", "int", "k", "m", "mlp",
            "mu", "q", "qa", "r9k", "tg", "trash", "vr", "wsg",
        ],
    },
    ArchiveSpec {
        name: "Archived.Moe",
        base_url: "https://archived.moe",
        boards: &[
            "3", "a", "aco", "adv", "an", "asp", "b", "bant", "biz", "c", "can", "cgl", "ck", "cm",
            "co", "cock", "con", "d", "diy", "e", "f", "fa", "fap", "fit", "fitlit", "g", "gd",
            "gif", "h", "hc", "his", "hm", "hr", "i", "ic", "int", "jp", "k", "lgbt", "lit", "m",
            "mlp", "mlpol", "mo", "mtv", "mu", "n", "news", "o", "out", "outsoc", "p", "po", "pol",
            "pw", "q", "qa", "qb", "qst", "r", "r9k", "s", "s4s", "sci", "soc", "sp", "spa", "t",
            "tg", "toy", "trash", "trv", "tv", "u", "v", "vg", "vint", "vip", "vm", "vmg", "vp",
            "vr", "vrpg", "vst", "vt", "w", "wg", "wsg", "wsr", "x", "xs", "y",
        ],
    },
    ArchiveSpec {
        name: "TheBArchive.com",
        base_url: "https://thebarchive.com",
        boards: &["b", "bant"],
    },
    ArchiveSpec {
        name: "Archive Of Sins",
        base_url: "https://archiveofsins.com",
        boards: &["h", "hc", "hm", "i", "lgbt", "r", "s", "soc", "t", "u"],
    },
    ArchiveSpec {
        name: "palanq.win",
        base_url: "https://archive.palanq.win",
        boards: &[
            "bant", "c", "con", "e", "i", "n", "news", "out", "p", "pw", "qst", "toy", "vip", "vp",
            "vt", "w", "wg", "wsr",
        ],
    },
];

/// The archives that take reports for `board`, as XT's `Redirect.report`.
pub fn report_archives_for_board(board: &str) -> Vec<Archive> {
    let board = board.trim().to_ascii_lowercase();
    REPORT_ARCHIVES
        .iter()
        .filter(|spec| spec.boards.contains(&board.as_str()))
        .map(ArchiveSpec::to_archive)
        .collect()
}

impl Archive {
    /// FoolFuuka's offsite report endpoint (`/_/api/chan/offsite_report/`).
    pub fn report_url(&self) -> String {
        format!(
            "{}/_/api/chan/offsite_report/",
            self.base_url.trim_end_matches('/')
        )
    }
}

/// One archive's answer to an offsite report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveReportResult {
    pub name: String,
    pub ok: bool,
    pub message: String,
}

/// Reads FoolFuuka's `{"success": "..."}` / `{"error": "..."}` answer.
pub fn parse_report_response(name: &str, body: &str) -> ArchiveReportResult {
    let value: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    if let Some(msg) = value.get("success") {
        return ArchiveReportResult {
            name: name.to_owned(),
            ok: true,
            message: msg.as_str().unwrap_or("Report submitted.").to_owned(),
        };
    }
    let err = value
        .get("error")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("Error reporting post.");
    ArchiveReportResult {
        name: name.to_owned(),
        ok: false,
        message: err.to_owned(),
    }
}

/// Reports a post to each archive (XT `Report.archiveSubmit`): a multipart POST with
/// `board`, `num` and `reason`. Every archive gets an answer line, errors included.
pub async fn report_to_archives(
    board: &str,
    post_no: u64,
    reason: &str,
    archives: &[Archive],
) -> Result<Vec<ArchiveReportResult>, ArchiveError> {
    chan_api::validate_board(board).map_err(|_| ArchiveError::InvalidBoard(board.to_owned()))?;
    if archives.is_empty() {
        return Err(ArchiveError::NoArchives(board.to_owned()));
    }
    let mut builder = reqwest::Client::builder()
        .user_agent(concat!("phoenix/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20));
    if archives.iter().any(|a| is_loopback_base(&a.base_url)) {
        builder = builder.no_proxy();
    }
    let http = builder.build()?;
    let boundary = format!("----PhoenixArchiveReport{post_no:x}");
    let mut body = String::new();
    for (k, v) in [
        ("board", board.to_owned()),
        ("num", post_no.to_string()),
        ("reason", reason.to_owned()),
    ] {
        body.push_str(&format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n"
        ));
    }
    body.push_str(&format!("--{boundary}--\r\n"));

    let mut out = Vec::with_capacity(archives.len());
    for archive in archives {
        let res = http
            .post(archive.report_url())
            .header(
                reqwest::header::CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body.clone())
            .send()
            .await;
        let line = match res {
            Ok(resp) => match resp.text().await {
                Ok(text) => parse_report_response(&archive.name, &text),
                Err(e) => ArchiveReportResult {
                    name: archive.name.clone(),
                    ok: false,
                    message: e.to_string(),
                },
            },
            Err(e) => ArchiveReportResult {
                name: archive.name.clone(),
                ok: false,
                message: e.to_string(),
            },
        };
        out.push(line);
    }
    Ok(out)
}

/// Returns matching FoolFuuka archives for `board` (board-specific archives
/// first, followed by catch-all fallbacks such as `archived.moe`).
pub fn archives_for_board(board: &str) -> Vec<Archive> {
    let board_lower = board.trim().to_ascii_lowercase();
    let mut specific = Vec::new();
    let mut fallback = Vec::new();

    for spec in DEFAULT_ARCHIVES {
        if spec.boards.is_empty() {
            fallback.push(spec.to_archive());
        } else if spec.boards.contains(&board_lower.as_str()) {
            specific.push(spec.to_archive());
        }
    }

    specific.extend(fallback);
    specific
}

/// Builds external archive links for a board, thread, post, or field search.
pub fn archive_links_for(
    board: &str,
    thread_no: Option<u64>,
    post_no: Option<u64>,
    field: Option<&str>,
    value: Option<&str>,
) -> Vec<ArchiveLink> {
    let archives = archives_for_board(board);
    archives
        .into_iter()
        .map(|archive| {
            let url = match (field, value) {
                (Some(f), Some(v)) if !f.trim().is_empty() && !v.trim().is_empty() => {
                    archive.search_url(board, f, v)
                }
                _ => match (thread_no, post_no) {
                    (t, Some(p)) => archive.post_url(board, t, p),
                    (Some(t), None) => archive.thread_url(board, t),
                    (None, None) => format!("{}/{board}/", archive.base_url.trim_end_matches('/')),
                },
            };
            ArchiveLink {
                name: archive.name,
                url,
            }
        })
        .collect()
}

/// Fetches a dead/archived thread by trying each archive in `archives` in order
/// via `GET {base}/_/api/chan/thread/?board={board}&num={thread_no}`.
///
/// Returns `(archive_name, posts)` where `posts` are converted into
/// [`chan_api::Post`] sorted by `no` ascending (OP first). Pass
/// `&archives_for_board(board)` to use the built-in catalog.
pub async fn fetch_archived_thread(
    board: &str,
    thread_no: u64,
    archives: &[Archive],
) -> Result<(String, Vec<chan_api::Post>), ArchiveError> {
    chan_api::validate_board(board).map_err(|_| ArchiveError::InvalidBoard(board.to_owned()))?;
    if archives.is_empty() {
        return Err(ArchiveError::NoArchives(board.to_owned()));
    }

    let mut builder = reqwest::Client::builder()
        .user_agent(concat!("phoenix/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .gzip(true)
        .brotli(true)
        .deflate(true);
    if archives.iter().any(|a| is_loopback_base(&a.base_url)) {
        builder = builder.no_proxy();
    }
    let http = builder.build()?;

    let mut last_transport_err: Option<reqwest::Error> = None;
    let mut saw_not_found = false;

    for archive in archives {
        let url = archive.thread_api_url(board, thread_no);
        let resp = match http.get(&url).send().await {
            Ok(resp) => resp,
            Err(err) => {
                last_transport_err = Some(err);
                continue;
            }
        };

        if !resp.status().is_success() {
            saw_not_found = true;
            continue;
        }

        let bytes = match resp.bytes().await {
            Ok(b) => b,
            Err(err) => {
                last_transport_err = Some(err);
                continue;
            }
        };

        let parsed: Value = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(_) => {
                saw_not_found = true;
                continue;
            }
        };

        if parsed.get("error").is_some() {
            saw_not_found = true;
            continue;
        }

        match parse_foolfuuka_thread(&parsed, thread_no) {
            Ok(posts) if !posts.is_empty() => return Ok((archive.name.clone(), posts)),
            _ => {
                saw_not_found = true;
            }
        }
    }

    if !saw_not_found && let Some(err) = last_transport_err {
        return Err(ArchiveError::Http(err));
    }

    Err(ArchiveError::NotFound {
        board: board.to_owned(),
        thread_no,
    })
}

/// A single post fetched from a FoolFuuka archive (used for dead-quote previews).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchivedPost {
    /// Display name of the archive the post came from.
    pub archive_name: String,
    /// Web URL of the post on that archive.
    pub url: String,
    /// The post, converted to the 4chan API model (`resto` = its thread, 0 for an OP).
    pub post: chan_api::Post,
}

impl Archive {
    /// FoolFuuka API URL of one post.
    pub fn post_api_url(&self, board: &str, post_no: u64) -> String {
        format!(
            "{}/_/api/chan/post/?board={board}&num={post_no}",
            self.base_url.trim_end_matches('/')
        )
    }
}

/// Fetches one post (for example the target of a dead `>>quote`) by trying each
/// archive in order via `GET {base}/_/api/chan/post/?board={board}&num={post_no}`.
pub async fn fetch_archived_post(
    board: &str,
    post_no: u64,
    archives: &[Archive],
) -> Result<ArchivedPost, ArchiveError> {
    chan_api::validate_board(board).map_err(|_| ArchiveError::InvalidBoard(board.to_owned()))?;
    if archives.is_empty() {
        return Err(ArchiveError::NoArchives(board.to_owned()));
    }
    let http = archive_http_client(archives)?;

    let mut last_transport_err: Option<reqwest::Error> = None;
    let mut saw_not_found = false;
    for archive in archives {
        let resp = match http.get(archive.post_api_url(board, post_no)).send().await {
            Ok(resp) => resp,
            Err(err) => {
                last_transport_err = Some(err);
                continue;
            }
        };
        if !resp.status().is_success() {
            saw_not_found = true;
            continue;
        }
        let bytes = match resp.bytes().await {
            Ok(b) => b,
            Err(err) => {
                last_transport_err = Some(err);
                continue;
            }
        };
        match serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|v| parse_foolfuuka_post(&v))
        {
            Some(post) => {
                let thread_no = if post.resto == 0 { post.no } else { post.resto };
                return Ok(ArchivedPost {
                    archive_name: archive.name.clone(),
                    url: archive.post_url(board, Some(thread_no), post.no),
                    post,
                });
            }
            None => saw_not_found = true,
        }
    }

    if !saw_not_found && let Some(err) = last_transport_err {
        return Err(ArchiveError::Http(err));
    }
    Err(ArchiveError::NotFound {
        board: board.to_owned(),
        thread_no: post_no,
    })
}

/// Query parameters for searching a FoolFuuka archive (`/_/api/chan/search/`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveSearchQuery {
    pub board: String,
    pub field: String,
    pub value: String,
    pub page: u32,
}

/// Paginated results returned by [`search_archive`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveSearchResult {
    pub archive_name: String,
    pub posts: Vec<chan_api::Post>,
    pub total_found: Option<u64>,
    pub page: u32,
    pub web_url: String,
    /// The archive's own thumbnail URL (`media.thumb_link`) per post number, for posts whose
    /// thumbnail is no longer on 4chan's CDN.
    #[serde(default)]
    pub thumb_links: std::collections::BTreeMap<u64, String>,
}

/// FoolFuuka returns this many posts per search page.
pub const SEARCH_PAGE_SIZE: u64 = 25;

/// Largest media file [`fetch_archive_media`] downloads (archive thumbnails are a few KiB).
pub const MAX_ARCHIVE_MEDIA_BYTES: usize = 4 * 1024 * 1024;

enum SearchParseOutcome {
    Results {
        posts: Vec<chan_api::Post>,
        total_found: Option<u64>,
        thumb_links: std::collections::BTreeMap<u64, String>,
    },
    Empty,
    Error(String),
}

fn parse_foolfuuka_search(root: &Value) -> SearchParseOutcome {
    if let Some(err) = root.get("error").and_then(Value::as_str) {
        if err.to_ascii_lowercase().contains("no results") {
            return SearchParseOutcome::Empty;
        }
        return SearchParseOutcome::Error(err.to_owned());
    }

    let Some(obj) = root.as_object() else {
        return SearchParseOutcome::Error("expected JSON object".to_owned());
    };

    let total_found = obj
        .get("meta")
        .and_then(Value::as_object)
        .and_then(|m| m.get("total_found"))
        .and_then(json_u64);

    let posts_val = obj
        .get("0")
        .and_then(Value::as_object)
        .and_then(|g| g.get("posts"))
        .or_else(|| obj.get("posts"))
        .or_else(|| {
            obj.values()
                .filter_map(Value::as_object)
                .find_map(|g| g.get("posts"))
        });

    let Some(posts_val) = posts_val else {
        return SearchParseOutcome::Error("missing posts field".to_owned());
    };

    let mut posts = Vec::new();
    let mut thumb_links = std::collections::BTreeMap::new();
    let mut take = |item: &Value| {
        if let Some(post) = convert_foolfuuka_post(item, false, 0) {
            if let Some(link) = item
                .get("media")
                .and_then(|m| json_nonempty_str(m.get("thumb_link")))
                .filter(|l| l.starts_with("https://") || l.starts_with("http://"))
            {
                thumb_links.insert(post.no, link);
            }
            posts.push(post);
        }
    };
    match posts_val {
        Value::Array(arr) => arr.iter().for_each(&mut take),
        Value::Object(map) => map.values().for_each(&mut take),
        _ => return SearchParseOutcome::Error("invalid posts container".to_owned()),
    }

    SearchParseOutcome::Results {
        posts,
        total_found,
        thumb_links,
    }
}

/// Downloads one archive media file (a search-result thumbnail from `thumb_links`), capped at
/// [`MAX_ARCHIVE_MEDIA_BYTES`]. Only `http(s)` URLs are fetched; an HTML answer (for example a
/// Cloudflare challenge page) is reported as an error, never worked around.
pub async fn fetch_archive_media(url: &str) -> Result<Vec<u8>, ArchiveError> {
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(ArchiveError::Parse(format!("not an http(s) URL: {url}")));
    }
    let target = Archive {
        name: String::new(),
        base_url: url.to_owned(),
    };
    let http = archive_http_client(std::slice::from_ref(&target))?;
    let resp = http.get(url).send().await?;
    let status = resp.status();
    if !status.is_success() {
        return Err(ArchiveError::Parse(format!("HTTP {}", status.as_u16())));
    }
    let is_html = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("text/html"));
    if is_html {
        return Err(ArchiveError::Parse(
            "archive answered with an HTML page".into(),
        ));
    }
    if resp
        .content_length()
        .is_some_and(|n| n > MAX_ARCHIVE_MEDIA_BYTES as u64)
    {
        return Err(ArchiveError::Parse("media file too large".into()));
    }
    let bytes = resp.bytes().await?;
    if bytes.len() > MAX_ARCHIVE_MEDIA_BYTES {
        return Err(ArchiveError::Parse("media file too large".into()));
    }
    Ok(bytes.to_vec())
}

/// Searches FoolFuuka archives in order via `GET {base}/_/api/chan/search/`.
///
/// Returns the first archive that answers with valid results or an explicit "No results found"
/// response. Fails over to the next archive on HTTP errors, Cloudflare HTML interstitials,
/// or transport failures.
pub async fn search_archive(
    query: &ArchiveSearchQuery,
    archives: &[Archive],
) -> Result<ArchiveSearchResult, ArchiveError> {
    chan_api::validate_board(&query.board)
        .map_err(|_| ArchiveError::InvalidBoard(query.board.clone()))?;
    if archives.is_empty() {
        return Err(ArchiveError::NoArchives(query.board.clone()));
    }
    let page = query.page.max(1);
    let http = archive_http_client(archives)?;

    let mut last_transport_err: Option<reqwest::Error> = None;
    let mut last_error_msg: Option<String> = None;

    for archive in archives {
        let api_url = archive.search_api_url(&query.board, &query.field, &query.value, page);
        let web_url = archive.search_url(&query.board, &query.field, &query.value);
        let resp = match http.get(&api_url).send().await {
            Ok(resp) => resp,
            Err(err) => {
                last_transport_err = Some(err);
                continue;
            }
        };

        let status = resp.status();
        let bytes = match resp.bytes().await {
            Ok(b) => b,
            Err(err) => {
                last_transport_err = Some(err);
                continue;
            }
        };

        // FoolFuuka sometimes returns HTTP 404 with `{"error":"No results found."}`.
        let parsed: Value = match serde_json::from_slice(&bytes) {
            Ok(v) => v,
            Err(_) => {
                last_error_msg = Some(format!(
                    "{} returned HTTP {} (non-JSON)",
                    archive.name,
                    status.as_u16()
                ));
                continue;
            }
        };

        match parse_foolfuuka_search(&parsed) {
            SearchParseOutcome::Results {
                posts,
                total_found,
                thumb_links,
            } => {
                return Ok(ArchiveSearchResult {
                    archive_name: archive.name.clone(),
                    posts,
                    total_found,
                    page,
                    web_url,
                    thumb_links,
                });
            }
            SearchParseOutcome::Empty => {
                return Ok(ArchiveSearchResult {
                    archive_name: archive.name.clone(),
                    posts: Vec::new(),
                    total_found: Some(0),
                    page,
                    web_url,
                    thumb_links: Default::default(),
                });
            }
            SearchParseOutcome::Error(msg) => {
                if !status.is_success() {
                    last_error_msg = Some(format!(
                        "{}: HTTP {} ({msg})",
                        archive.name,
                        status.as_u16()
                    ));
                } else {
                    last_error_msg = Some(format!("{}: {msg}", archive.name));
                }
            }
        }
    }

    if let Some(msg) = last_error_msg {
        return Err(ArchiveError::SearchFailed {
            board: query.board.clone(),
            message: msg,
        });
    }
    if let Some(err) = last_transport_err {
        return Err(ArchiveError::Http(err));
    }
    Err(ArchiveError::SearchFailed {
        board: query.board.clone(),
        message: "no archive responded".to_owned(),
    })
}

/// Converts a FoolFuuka `/_/api/chan/post/` JSON document into a [`chan_api::Post`].
/// Returns `None` for `{"error": ...}` answers and ghost posts.
pub fn parse_foolfuuka_post(root: &Value) -> Option<chan_api::Post> {
    if root.get("error").is_some() {
        return None;
    }
    convert_foolfuuka_post(root, false, 0)
}

fn archive_http_client(archives: &[Archive]) -> Result<reqwest::Client, ArchiveError> {
    let mut builder = reqwest::Client::builder()
        .user_agent(concat!("phoenix/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(20))
        .gzip(true)
        .brotli(true)
        .deflate(true);
    if archives.iter().any(|a| is_loopback_base(&a.base_url)) {
        builder = builder.no_proxy();
    }
    Ok(builder.build()?)
}

/// Converts a FoolFuuka `/_/api/chan/thread/` JSON document into a sorted
/// `Vec<chan_api::Post>`.
pub fn parse_foolfuuka_thread(
    root: &Value,
    thread_no: u64,
) -> Result<Vec<chan_api::Post>, ArchiveError> {
    let obj = root
        .as_object()
        .ok_or_else(|| ArchiveError::Parse("expected JSON object".to_owned()))?;

    let key = thread_no.to_string();
    let thread_obj = obj
        .get(&key)
        .and_then(Value::as_object)
        .or_else(|| {
            obj.values()
                .filter_map(Value::as_object)
                .find(|m| m.contains_key("op"))
        })
        .ok_or_else(|| ArchiveError::Parse("missing thread entry".to_owned()))?;

    let mut posts = Vec::new();
    let mut op_no = thread_no;

    if let Some(op_val) = thread_obj.get("op")
        && let Some(mut op_post) = convert_foolfuuka_post(op_val, true, thread_no)
    {
        op_no = op_post.no;
        op_post.resto = 0;
        op_post.archived = Some(1);
        posts.push(op_post);
    }

    if let Some(replies_val) = thread_obj.get("posts") {
        match replies_val {
            Value::Object(map) => {
                for post_val in map.values() {
                    if let Some(post) = convert_foolfuuka_post(post_val, false, op_no) {
                        posts.push(post);
                    }
                }
            }
            Value::Array(arr) => {
                for post_val in arr {
                    if let Some(post) = convert_foolfuuka_post(post_val, false, op_no) {
                        posts.push(post);
                    }
                }
            }
            _ => {}
        }
    }

    posts.sort_by_key(|p| p.no);
    posts.dedup_by_key(|p| p.no);

    let reply_count = posts.len().saturating_sub(1) as u32;
    let image_count = posts.iter().skip(1).filter(|p| p.tim.is_some()).count() as u32;
    if let Some(op) = posts.first_mut() {
        if op.replies.is_none() {
            op.replies = Some(reply_count);
        }
        if op.images.is_none() {
            op.images = Some(image_count);
        }
    }

    Ok(posts)
}

fn convert_foolfuuka_post(
    val: &Value,
    is_op_hint: bool,
    fallback_thread_no: u64,
) -> Option<chan_api::Post> {
    let obj = val.as_object()?;

    // Skip FoolFuuka ghost posts (`subnum > 0`).
    if obj.get("subnum").and_then(json_u64).unwrap_or(0) > 0 {
        return None;
    }

    let no = obj.get("num").and_then(json_u64)?;
    let thread_num = obj
        .get("thread_num")
        .and_then(json_u64)
        .unwrap_or(fallback_thread_no);
    let is_op = is_op_hint
        || obj.get("op").and_then(json_u8) == Some(1)
        || (thread_num > 0 && no == thread_num);

    let resto = if is_op { 0 } else { thread_num };
    let time = obj.get("timestamp").and_then(json_u64).unwrap_or(0);
    let now = json_nonempty_str(obj.get("fourchan_date"));

    let name =
        json_nonempty_str(obj.get("name_processed")).or_else(|| json_nonempty_str(obj.get("name")));
    let email = json_nonempty_str(obj.get("email_processed"))
        .or_else(|| json_nonempty_str(obj.get("email")));
    let trip =
        json_nonempty_str(obj.get("trip_processed")).or_else(|| json_nonempty_str(obj.get("trip")));
    let id = json_nonempty_str(obj.get("poster_hash"));
    let capcode = map_foolfuuka_capcode(obj.get("capcode").and_then(Value::as_str));

    let country = json_nonempty_str(obj.get("poster_country"));
    let country_name = json_nonempty_str(obj.get("poster_country_name"));
    let sub = json_nonempty_str(obj.get("title_processed"))
        .or_else(|| json_nonempty_str(obj.get("title")));
    let com = json_nonempty_str(obj.get("comment_processed"))
        .or_else(|| json_nonempty_str(obj.get("comment_sanitized")))
        .or_else(|| json_nonempty_str(obj.get("comment")));

    let sticky = (obj.get("sticky").and_then(json_u8) == Some(1)).then_some(1);
    let closed = (obj.get("locked").and_then(json_u8) == Some(1)).then_some(1);

    let mut post = chan_api::Post {
        no,
        resto,
        sticky,
        closed,
        now,
        time,
        name,
        email,
        trip,
        id,
        capcode,
        country,
        country_name,
        sub,
        com,
        ..Default::default()
    };

    if let Some(media) = obj.get("media").and_then(Value::as_object) {
        let media_orig = json_nonempty_str(media.get("media_orig"))
            .or_else(|| json_nonempty_str(media.get("media")));
        if let Some(orig) = media_orig.as_deref()
            && let Some((stem, ext)) = split_filename_ext(orig)
        {
            post.tim = stem.parse::<u64>().ok();
            post.ext = Some(ext.to_owned());
        }

        if let Some(orig_name) = json_nonempty_str(media.get("media_filename")) {
            if let Some((stem, ext)) = split_filename_ext(&orig_name) {
                post.filename = Some(stem.to_owned());
                if post.ext.is_none() {
                    post.ext = Some(ext.to_owned());
                }
            } else {
                post.filename = Some(orig_name);
            }
        }

        post.fsize = media.get("media_size").and_then(json_u64);
        post.md5 = json_nonempty_str(media.get("media_hash"));
        post.w = media.get("media_w").and_then(json_u32);
        post.h = media.get("media_h").and_then(json_u32);
        post.tn_w = media.get("preview_w").and_then(json_u32);
        post.tn_h = media.get("preview_h").and_then(json_u32);
        post.spoiler = (media.get("spoiler").and_then(json_u8) == Some(1)).then_some(1);
    }

    Some(post)
}

fn map_foolfuuka_capcode(raw: Option<&str>) -> Option<String> {
    let code = raw?.trim();
    if code.is_empty() || code == "N" {
        return None;
    }
    let mapped = match code {
        "M" => "mod",
        "A" => "admin",
        "D" => "developer",
        "V" => "verified",
        "F" => "founder",
        "G" => "manager",
        other => other,
    };
    Some(mapped.to_owned())
}

fn split_filename_ext(name: &str) -> Option<(&str, &str)> {
    let dot = name.rfind('.')?;
    if dot == 0 || dot + 1 >= name.len() {
        return None;
    }
    Some((&name[..dot], &name[dot..]))
}

fn json_u64(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
}

fn json_u32(v: &Value) -> Option<u32> {
    json_u64(v).and_then(|n| u32::try_from(n).ok())
}

fn json_u8(v: &Value) -> Option<u8> {
    json_u64(v).and_then(|n| u8::try_from(n).ok())
}

fn json_nonempty_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn encode_path_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{byte:02X}");
        }
    }
    out
}

fn to_url_safe_base64(input: &str) -> String {
    input
        .trim()
        .trim_end_matches('=')
        .replace('+', "-")
        .replace('/', "_")
}

fn is_loopback_base(base_url: &str) -> bool {
    let rest = base_url
        .strip_prefix("http://")
        .or_else(|| base_url.strip_prefix("https://"))
        .unwrap_or(base_url);
    let host_port = rest.split('/').next().unwrap_or("");
    let host = if host_port.starts_with('[') {
        host_port
            .split(']')
            .next()
            .unwrap_or("")
            .trim_start_matches('[')
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    host == "127.0.0.1" || host == "::1" || host.eq_ignore_ascii_case("localhost")
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    async fn spawn_mock_archive<F>(handler: F) -> String
    where
        F: Fn(&str) -> (String, Vec<u8>) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handler = Arc::new(handler);

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        let n = match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => n,
                        };
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }

                    let req_text = String::from_utf8_lossy(&buf);
                    let path = req_text
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/");

                    let (status, body) = handler(path);
                    let header = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(header.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        format!("http://{addr}")
    }

    #[test]
    fn report_archives_follow_xt_list() {
        let g: Vec<String> = report_archives_for_board("g")
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(g, vec!["Desuarchive", "Archived.Moe"]);
        assert!(
            report_archives_for_board("vg")
                .iter()
                .any(|a| a.name == "Archived.Moe")
        );
        assert!(report_archives_for_board("nope").is_empty());
        assert_eq!(
            report_archives_for_board("b")[0].report_url(),
            "https://archived.moe/_/api/chan/offsite_report/"
        );
        let ok = parse_report_response("X", r#"{"success":"Thanks"}"#);
        assert!(ok.ok);
        assert_eq!(ok.message, "Thanks");
        let err = parse_report_response("X", r#"{"error":"Nope"}"#);
        assert!(!err.ok);
        assert_eq!(err.message, "Nope");
        assert_eq!(
            parse_report_response("X", "<html>").message,
            "Error reporting post."
        );
    }

    #[tokio::test]
    async fn report_to_archives_posts_to_each_mock_archive() {
        let base = spawn_mock_archive(|path| {
            assert_eq!(path, "/_/api/chan/offsite_report/");
            ("200 OK".into(), br#"{"success":"Reported."}"#.to_vec())
        })
        .await;
        let archives = vec![
            Archive {
                name: "one".into(),
                base_url: base.clone(),
            },
            Archive {
                name: "two".into(),
                base_url: base,
            },
        ];
        let out = report_to_archives("g", 123, "Illegal content", &archives)
            .await
            .unwrap();
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|r| r.ok && r.message == "Reported."));
        assert!(report_to_archives("g", 1, "x", &[]).await.is_err());
    }

    #[test]
    fn builds_thread_api_post_and_search_urls() {
        let archive = Archive {
            name: "desuarchive".into(),
            base_url: "https://desuarchive.org".into(),
        };
        assert_eq!(
            archive.thread_api_url("a", 42),
            "https://desuarchive.org/_/api/chan/thread/?board=a&num=42"
        );
        assert_eq!(
            archive.thread_url("g", 100),
            "https://desuarchive.org/g/thread/100/"
        );
        assert_eq!(
            archive.post_url("g", Some(100), 105),
            "https://desuarchive.org/g/thread/100/#105"
        );
        assert_eq!(
            archive.post_url("g", None, 105),
            "https://desuarchive.org/g/post/105/"
        );
        assert_eq!(
            archive.search_url("g", "tripcode", "!Ep8pui8Vw2"),
            "https://desuarchive.org/g/search/tripcode/%21Ep8pui8Vw2/"
        );
        assert_eq!(
            archive.search_url("g", "md5", "ab+cd/ef=="),
            "https://desuarchive.org/g/search/image/ab-cd_ef/"
        );
        assert_eq!(
            archive.search_url("g", "name", "John Doe"),
            "https://desuarchive.org/g/search/username/John%20Doe/"
        );
    }

    #[test]
    fn maps_boards_to_default_archives_with_catch_all_fallback() {
        let g = archives_for_board("g");
        assert!(g.iter().any(|a| a.base_url.contains("desuarchive.org")));
        assert!(g.iter().any(|a| a.base_url.contains("b4k.co")));
        assert_eq!(g.last().unwrap().base_url, "https://archived.moe");

        let pol = archives_for_board("pol");
        assert_eq!(pol[0].base_url, "https://archive.4plebs.org");
        assert_eq!(pol.last().unwrap().base_url, "https://archived.moe");

        let b = archives_for_board("b");
        assert_eq!(b[0].base_url, "https://thebarchive.com");
        assert_eq!(b.last().unwrap().base_url, "https://archived.moe");

        let bant = archives_for_board("bant");
        assert_eq!(bant.len(), 2);
        assert_eq!(bant[0].base_url, "https://archive.palanq.win");
        assert_eq!(bant[1].base_url, "https://archived.moe");

        let other = archives_for_board("diy");
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].base_url, "https://archived.moe");
    }

    #[test]
    fn archive_links_for_builds_post_thread_and_search_links() {
        let post_links = archive_links_for("pol", Some(500), Some(505), None, None);
        assert_eq!(post_links.len(), 2);
        assert_eq!(post_links[0].name, "4plebs");
        assert_eq!(
            post_links[0].url,
            "https://archive.4plebs.org/pol/thread/500/#505"
        );

        let search_links =
            archive_links_for("pol", None, None, Some("filename"), Some("test pic.png"));
        assert_eq!(
            search_links[0].url,
            "https://archive.4plebs.org/pol/search/filename/test%20pic.png/"
        );

        let serialized = serde_json::to_value(&post_links[0]).unwrap();
        assert_eq!(serialized["name"], "4plebs");
    }

    #[tokio::test]
    async fn fetch_archived_thread_falls_back_across_archives_and_converts_posts() {
        let hits_first = Arc::new(AtomicUsize::new(0));
        let hits_first_bg = Arc::clone(&hits_first);
        let first_base = spawn_mock_archive(move |_| {
            hits_first_bg.fetch_add(1, Ordering::SeqCst);
            (
                "200 OK".to_owned(),
                br#"{"error":"Thread not found."}"#.to_vec(),
            )
        })
        .await;

        let second_base = spawn_mock_archive(move |path| {
            assert_eq!(path, "/_/api/chan/thread/?board=g&num=1000");
            let payload = br#"{
                "1000": {
                    "op": {
                        "num": "1000",
                        "subnum": "0",
                        "thread_num": "1000",
                        "op": "1",
                        "timestamp": 1700000000,
                        "fourchan_date": "11/14/23(Tue)17:13:20",
                        "name": "Anonymous",
                        "email": "sage",
                        "trip": "!trip123",
                        "capcode": "N",
                        "title": "Archived Thread",
                        "comment_processed": "OP <span class=\"quote\">&gt;hello</span>",
                        "poster_hash": "AbCd1234",
                        "poster_country": "US",
                        "poster_country_name": "United States",
                        "sticky": "0",
                        "locked": "1",
                        "media": {
                            "media_orig": "1700000000123.png",
                            "media_filename": "cool_pic.png",
                            "media_size": "204800",
                            "media_hash": "abc123==",
                            "media_w": "1280",
                            "media_h": "720",
                            "preview_w": "250",
                            "preview_h": "140",
                            "spoiler": "1"
                        }
                    },
                    "posts": {
                        "1002": {
                            "num": "1002",
                            "subnum": "0",
                            "thread_num": "1000",
                            "op": "0",
                            "timestamp": 1700000120,
                            "name": "ModGuy",
                            "capcode": "M",
                            "comment_processed": "Second reply"
                        },
                        "1001": {
                            "num": "1001",
                            "subnum": "0",
                            "thread_num": "1000",
                            "op": "0",
                            "timestamp": 1700000060,
                            "name": "Anonymous",
                            "capcode": "N",
                            "comment_processed": "First reply"
                        },
                        "1001_1": {
                            "num": "1001",
                            "subnum": "1",
                            "thread_num": "1000",
                            "op": "0",
                            "timestamp": 1700000090,
                            "name": "Ghost",
                            "comment_processed": "Ghost post should be skipped"
                        }
                    }
                }
            }"#;
            ("200 OK".to_owned(), payload.to_vec())
        })
        .await;

        let archives = vec![
            Archive {
                name: "miss-archive".into(),
                base_url: first_base,
            },
            Archive {
                name: "hit-archive".into(),
                base_url: second_base,
            },
        ];

        let (source, posts) = fetch_archived_thread("g", 1000, &archives).await.unwrap();
        assert_eq!(source, "hit-archive");
        assert_eq!(hits_first.load(Ordering::SeqCst), 1);
        assert_eq!(posts.len(), 3);

        // Sorted ascending by post number, ghost post excluded
        assert_eq!(posts[0].no, 1000);
        assert_eq!(posts[0].resto, 0);
        assert_eq!(posts[0].archived, Some(1));
        assert_eq!(posts[0].closed, Some(1));
        assert_eq!(posts[0].sub.as_deref(), Some("Archived Thread"));
        assert_eq!(posts[0].email.as_deref(), Some("sage"));
        assert_eq!(posts[0].trip.as_deref(), Some("!trip123"));
        assert_eq!(posts[0].capcode, None);
        assert_eq!(posts[0].id.as_deref(), Some("AbCd1234"));
        assert_eq!(posts[0].country.as_deref(), Some("US"));
        assert_eq!(posts[0].tim, Some(1700000000123));
        assert_eq!(posts[0].filename.as_deref(), Some("cool_pic"));
        assert_eq!(posts[0].ext.as_deref(), Some(".png"));
        assert_eq!(posts[0].fsize, Some(204800));
        assert_eq!(posts[0].md5.as_deref(), Some("abc123=="));
        assert_eq!(posts[0].w, Some(1280));
        assert_eq!(posts[0].h, Some(720));
        assert_eq!(posts[0].tn_w, Some(250));
        assert_eq!(posts[0].tn_h, Some(140));
        assert_eq!(posts[0].spoiler, Some(1));
        assert_eq!(posts[0].replies, Some(2));
        assert_eq!(posts[0].images, Some(0));

        assert_eq!(posts[1].no, 1001);
        assert_eq!(posts[1].resto, 1000);
        assert_eq!(posts[1].com.as_deref(), Some("First reply"));

        assert_eq!(posts[2].no, 1002);
        assert_eq!(posts[2].resto, 1000);
        assert_eq!(posts[2].capcode.as_deref(), Some("mod"));
    }

    #[tokio::test]
    async fn fetch_archived_thread_handles_invalid_board_empty_and_not_found() {
        assert!(matches!(
            fetch_archived_thread("../bad", 1, &[]).await,
            Err(ArchiveError::InvalidBoard(_))
        ));
        assert!(matches!(
            fetch_archived_thread("g", 1, &[]).await,
            Err(ArchiveError::NoArchives(_))
        ));

        let base = spawn_mock_archive(|_| ("404 Not Found".into(), b"{}".to_vec())).await;
        let err = fetch_archived_thread(
            "g",
            999999,
            &[Archive {
                name: "empty".into(),
                base_url: base,
            }],
        )
        .await
        .unwrap_err();
        assert!(matches!(
            err,
            ArchiveError::NotFound {
                thread_no: 999999,
                ..
            }
        ));
    }

    #[test]
    fn parses_single_foolfuuka_post_and_errors() {
        let v = serde_json::json!({
            "num": "2002", "subnum": "0", "thread_num": "2000", "op": "0",
            "timestamp": 1700000000, "name": "Anonymous",
            "comment_processed": "dead reply"
        });
        let post = parse_foolfuuka_post(&v).unwrap();
        assert_eq!(post.no, 2002);
        assert_eq!(post.resto, 2000);
        assert_eq!(post.com.as_deref(), Some("dead reply"));
        assert!(parse_foolfuuka_post(&serde_json::json!({"error": "Post not found."})).is_none());
        let ghost = serde_json::json!({"num": "2002", "subnum": "1", "thread_num": "2000"});
        assert!(parse_foolfuuka_post(&ghost).is_none());
    }

    #[tokio::test]
    async fn fetch_archived_post_tries_archives_in_order() {
        let miss = spawn_mock_archive(|_| {
            (
                "200 OK".to_owned(),
                br#"{"error":"Post not found."}"#.to_vec(),
            )
        })
        .await;
        let hit = spawn_mock_archive(|path| {
            assert_eq!(path, "/_/api/chan/post/?board=g&num=2002");
            (
                "200 OK".to_owned(),
                br#"{"num":"2002","subnum":"0","thread_num":"2000","op":"0","timestamp":1700000000,"comment_processed":"hi"}"#.to_vec(),
            )
        })
        .await;
        let archives = vec![
            Archive {
                name: "miss".into(),
                base_url: miss,
            },
            Archive {
                name: "hit".into(),
                base_url: hit.clone(),
            },
        ];
        let got = fetch_archived_post("g", 2002, &archives).await.unwrap();
        assert_eq!(got.archive_name, "hit");
        assert_eq!(got.post.no, 2002);
        assert_eq!(got.url, format!("{hit}/g/thread/2000/#2002"));

        let err = fetch_archived_post("g", 2002, &archives[..1])
            .await
            .unwrap_err();
        assert!(matches!(err, ArchiveError::NotFound { .. }));
        assert!(matches!(
            fetch_archived_post("g", 1, &[]).await,
            Err(ArchiveError::NoArchives(_))
        ));
    }

    #[tokio::test]
    async fn search_archive_parses_results_pagination_empty_and_failover() {
        let cf_blocked = spawn_mock_archive(|_| {
            (
                "403 Forbidden".to_owned(),
                b"<html><body>Just a moment...</body></html>".to_vec(),
            )
        })
        .await;
        let hit = spawn_mock_archive(|path| {
            if path == "/_/api/chan/search/?boards=g&text=rust%20gpu&page=2" {
                (
                    "200 OK".to_owned(),
                    br#"{
                        "0": {
                            "posts": [
                                {"num":"5001","subnum":"0","thread_num":"5000","op":"0","timestamp":1700000100,"comment_processed":"rust gpu fast","media":{"media_orig":"1700000000123.png","thumb_link":"https://img.example/g/thumb/1700000000123s.jpg"}},
                                {"num":"5002","subnum":"1","thread_num":"5000","op":"0","timestamp":1700000101,"comment_processed":"ghost skipped"}
                            ]
                        },
                        "meta": { "total_found": 42 }
                    }"#
                    .to_vec(),
                )
            } else if path == "/_/api/chan/search/?boards=g&text=nothing&page=1" {
                (
                    "404 Not Found".to_owned(),
                    br#"{"error":"No results found."}"#.to_vec(),
                )
            } else {
                ("500 Internal Server Error".to_owned(), b"{}".to_vec())
            }
        })
        .await;

        let archives = vec![
            Archive {
                name: "cf".into(),
                base_url: cf_blocked,
            },
            Archive {
                name: "hit".into(),
                base_url: hit.clone(),
            },
        ];

        assert_eq!(
            archives[1].search_api_url("g", "md5", "a+b/c==", 0),
            format!("{hit}/_/api/chan/search/?boards=g&image=a-b_c&page=1")
        );

        let res = search_archive(
            &ArchiveSearchQuery {
                board: "g".into(),
                field: "text".into(),
                value: "rust gpu".into(),
                page: 2,
            },
            &archives,
        )
        .await
        .unwrap();
        assert_eq!(res.archive_name, "hit");
        assert_eq!(res.page, 2);
        assert_eq!(res.total_found, Some(42));
        assert_eq!(res.posts.len(), 1);
        assert_eq!(res.posts[0].no, 5001);
        assert_eq!(res.posts[0].resto, 5000);
        assert_eq!(res.web_url, format!("{hit}/g/search/text/rust%20gpu/"));
        assert_eq!(
            res.thumb_links.get(&5001).map(String::as_str),
            Some("https://img.example/g/thumb/1700000000123s.jpg")
        );
        assert_eq!(res.posts[0].tim, Some(1700000000123));

        let empty = search_archive(
            &ArchiveSearchQuery {
                board: "g".into(),
                field: "text".into(),
                value: "nothing".into(),
                page: 1,
            },
            &archives[1..],
        )
        .await
        .unwrap();
        assert!(empty.posts.is_empty());
        assert_eq!(empty.total_found, Some(0));

        let err = search_archive(
            &ArchiveSearchQuery {
                board: "g".into(),
                field: "text".into(),
                value: "rust gpu".into(),
                page: 1,
            },
            &archives[..1],
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ArchiveError::SearchFailed { .. }));

        assert!(matches!(
            search_archive(
                &ArchiveSearchQuery {
                    board: "../bad".into(),
                    field: "text".into(),
                    value: "x".into(),
                    page: 1,
                },
                &archives,
            )
            .await,
            Err(ArchiveError::InvalidBoard(_))
        ));
    }

    #[tokio::test]
    async fn fetch_archive_media_gets_bytes_and_rejects_html_and_bad_urls() {
        let base = spawn_mock_archive(|path| match path {
            "/thumb/1s.jpg" => ("200 OK".to_owned(), vec![0xFF, 0xD8, 0xFF, 0xD9]),
            _ => ("404 Not Found".to_owned(), b"{}".to_vec()),
        })
        .await;
        let bytes = fetch_archive_media(&format!("{base}/thumb/1s.jpg"))
            .await
            .unwrap();
        assert_eq!(bytes, vec![0xFF, 0xD8, 0xFF, 0xD9]);
        assert!(
            fetch_archive_media(&format!("{base}/thumb/2s.jpg"))
                .await
                .is_err()
        );
        assert!(fetch_archive_media("file:///C:/x.jpg").await.is_err());
    }
}
