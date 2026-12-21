//! 4chan TCaptcha challenge fetching and multipart post submission (`sys.4chan.org`).
//!
//! This module fetches 4chan's TCaptcha challenge payload so a human user can
//! solve it interactively in the UI, and submits posts via `multipart/form-data`
//! matching 4chan XT's field order and HTML response parser. It never
//! auto-solves or bypasses captchas.

use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use reqwest::StatusCode;
use reqwest::header::{CONTENT_TYPE, COOKIE, ORIGIN, REFERER};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use url::Url;

use crate::{ChanClient, ChanError, validate_board};

const BOARDS_ORIGIN: &str = "https://boards.4chan.org";
const DEFAULT_MAX_FILE_SIZE: u64 = 4_194_304;

static BOUNDARY_SEQ: AtomicU64 = AtomicU64::new(1);

/// A single interactive task inside a 4chan TCaptcha challenge.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CaptchaTask {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub str: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub img: Option<String>,
    #[serde(default)]
    pub items: Vec<String>,
}

/// Parsed response from `https://sys.4chan.org/captcha`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CaptchaChallenge {
    #[serde(default)]
    pub challenge: String,
    #[serde(default)]
    pub ttl: u32,
    #[serde(default)]
    pub cd: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cd_until: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pcd: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pcd_msg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket: Option<String>,
    #[serde(default)]
    pub clear_ticket: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub tasks: Vec<CaptchaTask>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext_task: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub img: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub img_width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bg_width: Option<u32>,
    #[serde(default)]
    pub requires_webview: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub webview_reason: Option<String>,
}

/// Parameters for submitting a new thread or reply to `sys.4chan.org/{board}/post`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubmitPostRequest {
    pub board: String,
    #[serde(default)]
    pub thread_no: Option<u64>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub comment: String,
    #[serde(default)]
    pub spoiler: bool,
    #[serde(default)]
    pub flag: Option<String>,
    #[serde(default)]
    pub pwd: Option<String>,
    #[serde(default)]
    pub file_name: Option<String>,
    #[serde(default)]
    pub file_mime: Option<String>,
    #[serde(default)]
    pub file_bytes: Option<Vec<u8>>,
    #[serde(default)]
    pub max_file_size: Option<u64>,
    #[serde(default)]
    pub t_challenge: Option<String>,
    #[serde(default)]
    pub t_response: Option<String>,
}

/// Metadata returned when 4chan accepts a post (`Post successful!`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PostSuccess {
    pub board: String,
    pub thread_no: u64,
    pub post_no: u64,
    pub is_reply: bool,
}

/// Errors returned by [`ChanClient::submit_post`].
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum PostError {
    /// Board slug failed `[a-z0-9]+` validation.
    #[error("invalid board slug")]
    InvalidBoard,

    /// Server rejected the captcha challenge or user response.
    #[error("{0}")]
    CaptchaFailed(String),

    /// Posting cooldown or temporary mute is active.
    #[error("{message}")]
    Cooldown {
        message: String,
        wait_secs: Option<u32>,
        muted: bool,
    },

    /// User IP/range is banned, warned, or blocked.
    #[error("{0}")]
    Banned(String),

    /// Other server-side rejection (`#errmsg` or non-200 status).
    #[error("{0}")]
    ServerError(String),

    /// HTTP transport failure.
    #[error("network error: {0}")]
    Network(String),

    /// Response could not be recognized as a valid 4chan post response.
    #[error("invalid server response: {0}")]
    InvalidResponse(String),
}

impl ChanClient {
    /// Fetches a 4chan TCaptcha challenge from `{sys_base}/captcha` for human
    /// solving in the UI.
    ///
    /// Returns `requires_webview = true` (without failing) when 4chan gates the
    /// endpoint behind Cloudflare, `mcl.spur.us`, or an hCaptcha ticket
    /// verification (`mpcd`/`sitekey`).
    pub async fn fetch_captcha(
        &self,
        board: &str,
        thread_no: Option<u64>,
        ticket: Option<&str>,
    ) -> Result<CaptchaChallenge, ChanError> {
        validate_board(board)?;

        let base_url = format!("{}/captcha", self.sys_base());
        let mut url =
            Url::parse(&base_url).map_err(|e| ChanError::InvalidUrl(format!("{base_url}: {e}")))?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("ext", "1");
            pairs.append_pair("board", board);
            if let Some(no) = thread_no
                && no > 0
            {
                pairs.append_pair("thread_id", &no.to_string());
            }
            if let Some(t) = ticket
                && !t.is_empty()
            {
                pairs.append_pair("ticket", t);
            }
        }

        let referer = match thread_no {
            Some(no) if no > 0 => format!("{BOARDS_ORIGIN}/{board}/thread/{no}"),
            _ => format!("{BOARDS_ORIGIN}/{board}/"),
        };

        let mut req = self
            .http_client()
            .get(url.as_str())
            .header(ORIGIN, BOARDS_ORIGIN)
            .header(REFERER, referer);
        if let Some(cookie) = self.cookie_header() {
            req = req.header(COOKIE, cookie);
        }

        let resp = req.send().await?;
        self.capture_set_cookies(resp.headers());
        let status = resp.status();
        let body = resp.text().await?;

        if body.contains("mcl.spur.us") {
            return Ok(CaptchaChallenge {
                requires_webview: true,
                webview_reason: Some("Anti-bot verification (mcl.spur.us) required".to_owned()),
                ..Default::default()
            });
        }

        if status == StatusCode::FORBIDDEN || is_cloudflare_challenge(&body) {
            return Ok(CaptchaChallenge {
                requires_webview: true,
                webview_reason: Some("Cloudflare verification required".to_owned()),
                ..Default::default()
            });
        }

        if !status.is_success() {
            return Err(ChanError::UnexpectedStatus {
                status: status.as_u16(),
                url: url.into(),
            });
        }

        parse_captcha_body(&body)
    }

    /// The `multipart/form-data` body [`Self::submit_post`] would send, with its content type,
    /// for sending it from elsewhere (a browser page, when 4chan refuses this client).
    pub fn post_body(&self, req: &SubmitPostRequest) -> Result<(String, Vec<u8>), PostError> {
        if validate_board(&req.board).is_err() {
            return Err(PostError::InvalidBoard);
        }
        let boundary = next_boundary();
        let pwd = req
            .pwd
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| self.get_cookie("4chan_pass"))
            .unwrap_or_default();
        Ok((
            format!("multipart/form-data; boundary={boundary}"),
            build_post_multipart(req, &pwd, &boundary),
        ))
    }

    /// Submits a new thread or reply to `{sys_base}/{board}/post` as
    /// `multipart/form-data` in 4chan XT's exact field order.
    pub async fn submit_post(&self, req: &SubmitPostRequest) -> Result<PostSuccess, PostError> {
        if validate_board(&req.board).is_err() {
            return Err(PostError::InvalidBoard);
        }

        let boundary = next_boundary();
        let pwd = req
            .pwd
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| self.get_cookie("4chan_pass"))
            .unwrap_or_default();

        let body = build_post_multipart(req, &pwd, &boundary);

        let url = format!("{}/{}/post", self.sys_base(), req.board);
        let referer = match req.thread_no {
            Some(no) if no > 0 => format!("{BOARDS_ORIGIN}/{}/thread/{no}", req.board),
            _ => format!("{BOARDS_ORIGIN}/{}/", req.board),
        };

        let mut http_req = self
            .http_client()
            .post(&url)
            .header(
                CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .header(ORIGIN, BOARDS_ORIGIN)
            .header(REFERER, referer)
            .body(body);
        if let Some(cookie) = self.cookie_header() {
            http_req = http_req.header(COOKIE, cookie);
        }

        let resp = http_req
            .send()
            .await
            .map_err(|e| PostError::Network(e.to_string()))?;
        self.capture_set_cookies(resp.headers());

        let status = resp.status();
        let html = resp
            .text()
            .await
            .map_err(|e| PostError::Network(e.to_string()))?;

        parse_post_response(&req.board, status, &html)
    }
}

/// What 4chan answered to a user deletion (`mode=usrdel`, 4chan XT's `DeleteLink`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeleteOutcome {
    /// `true` when 4chan answered "Updating index...", which XT takes as certain.
    pub confirmed: bool,
}

impl ChanClient {
    /// Deletes your post, or only its file, with the deletion password: `POST
    /// {sys_base}/{board}/imgboard.php` with `mode=usrdel`, `onlyimgdel`, `pwd` and
    /// `<post_no>=delete`, as 4chan XT's Delete Link. An empty `pwd` falls back to the
    /// `4chan_pass` cookie, as XT does.
    pub async fn delete_post(
        &self,
        board: &str,
        post_no: u64,
        file_only: bool,
        pwd: &str,
    ) -> Result<DeleteOutcome, PostError> {
        if validate_board(board).is_err() {
            return Err(PostError::InvalidBoard);
        }
        let pwd = if pwd.is_empty() {
            self.get_cookie("4chan_pass").unwrap_or_default()
        } else {
            pwd.to_owned()
        };
        let boundary = next_boundary();
        let body = build_delete_multipart(post_no, file_only, &pwd, &boundary);
        let url = format!("{}/{board}/imgboard.php", self.sys_base());
        let mut http_req = self
            .http_client()
            .post(&url)
            .header(
                CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .header(ORIGIN, BOARDS_ORIGIN)
            .header(REFERER, format!("{BOARDS_ORIGIN}/{board}/"))
            .body(body);
        if let Some(cookie) = self.cookie_header() {
            http_req = http_req.header(COOKIE, cookie);
        }
        let resp = http_req
            .send()
            .await
            .map_err(|e| PostError::Network(e.to_string()))?;
        self.capture_set_cookies(resp.headers());
        let status = resp.status();
        let html = resp
            .text()
            .await
            .map_err(|e| PostError::Network(e.to_string()))?;
        parse_delete_response(status, &html)
    }
}

impl ChanClient {
    /// The `multipart/form-data` body [`Self::delete_post`] would send, with its content
    /// type, for sending it from a browser page.
    pub fn delete_body(&self, post_no: u64, file_only: bool, pwd: &str) -> (String, Vec<u8>) {
        let pwd = if pwd.is_empty() {
            self.get_cookie("4chan_pass").unwrap_or_default()
        } else {
            pwd.to_owned()
        };
        let boundary = next_boundary();
        (
            format!("multipart/form-data; boundary={boundary}"),
            build_delete_multipart(post_no, file_only, &pwd, &boundary),
        )
    }
}

/// [`parse_delete_response`] with a bare status code (`0` = the answer could not be read).
pub fn parse_delete_status(status: u16, html: &str) -> Result<DeleteOutcome, PostError> {
    match StatusCode::from_u16(status) {
        Ok(s) => parse_delete_response(s, html),
        Err(_) => Err(PostError::Network(
            "4chan's answer could not be read".into(),
        )),
    }
}

/// The multipart body of a user deletion, in 4chan XT's field order.
pub(crate) fn build_delete_multipart(
    post_no: u64,
    file_only: bool,
    pwd: &str,
    boundary: &str,
) -> Vec<u8> {
    let mut body = Vec::with_capacity(512);
    push_text_field(&mut body, boundary, "mode", "usrdel");
    if file_only {
        push_text_field(&mut body, boundary, "onlyimgdel", "on");
    }
    push_text_field(&mut body, boundary, "pwd", pwd);
    push_text_field(&mut body, boundary, &post_no.to_string(), "delete");
    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"--\r\n");
    body
}

/// Parses the answer to a user deletion like 4chan XT's `DeleteLink.load`: a ban page,
/// an `#errmsg` (wrong password, "You must wait longer before deleting this post", …), or
/// success ("Updating index..." means certain).
pub fn parse_delete_response(status: StatusCode, html: &str) -> Result<DeleteOutcome, PostError> {
    let title = extract_tag_text(html, "title").unwrap_or_default();
    let title = title.trim();
    if title.eq_ignore_ascii_case("4chan - banned") {
        return Err(PostError::Banned(
            "You can't delete posts because you are banned.".to_owned(),
        ));
    }
    if let Some(msg) = extract_errmsg(html) {
        let lower = msg.to_ascii_lowercase();
        if lower.contains("wait") {
            return Err(PostError::Cooldown {
                message: msg,
                wait_secs: Some(5),
                muted: false,
            });
        }
        return Err(PostError::ServerError(msg));
    }
    if !status.is_success() {
        let reason = status.canonical_reason().unwrap_or("HTTP Error");
        return Err(PostError::ServerError(format!(
            "Error {reason} ({})",
            status.as_u16()
        )));
    }
    Ok(DeleteOutcome {
        confirmed: title == "Updating index...",
    })
}

fn next_boundary() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let seq = BOUNDARY_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("----PhoenixBoundary{nanos:016x}{seq:08x}")
}

fn is_cloudflare_challenge(body: &str) -> bool {
    body.contains("cf-browser-verification")
        || body.contains("cf_chl_")
        || body.contains("cdn-cgi/challenge-platform")
        || body.contains("<title>Just a moment...</title>")
        || body.contains("Enable JavaScript and cookies to continue")
}

/// Parses either a raw JSON payload or the `window.parent.postMessage({"twister": ...})`
/// HTML wrapper returned by `sys.4chan.org/captcha`.
pub fn parse_captcha_body(body: &str) -> Result<CaptchaChallenge, ChanError> {
    let trimmed = body.trim();
    let root: Value = if trimmed.starts_with('{') {
        serde_json::from_str(trimmed)?
    } else if let Some(json_slice) = extract_post_message_json(body) {
        serde_json::from_str(json_slice)?
    } else {
        // Trigger a clean ChanError::Json by parsing the unexpected payload.
        serde_json::from_str::<Value>(trimmed)?
    };

    let twister = root
        .get("twister")
        .filter(|v| v.is_object())
        .unwrap_or(&root);

    Ok(value_to_captcha_challenge(twister))
}

fn extract_post_message_json(html: &str) -> Option<&str> {
    let mut search_from = 0;
    let mut first_obj: Option<&str> = None;

    while let Some(rel) = html[search_from..].find("postMessage") {
        let after_name = search_from + rel + "postMessage".len();
        let rest = &html[after_name..];
        let trimmed_ws = rest.trim_start();
        let ws_len = rest.len() - trimmed_ws.len();
        if !trimmed_ws.starts_with('(') {
            search_from = after_name;
            continue;
        }
        let after_paren = after_name + ws_len + 1;
        let arg_rest = &html[after_paren..];
        let arg_trimmed = arg_rest.trim_start();
        let arg_ws = arg_rest.len() - arg_trimmed.len();
        let obj_start = after_paren + arg_ws;

        if let Some(slice) = extract_balanced_json_object(&html[obj_start..]) {
            if slice.contains("\"twister\"") {
                return Some(slice);
            }
            if first_obj.is_none() {
                first_obj = Some(slice);
            }
            search_from = obj_start + slice.len();
        } else {
            search_from = after_paren;
        }
    }

    first_obj
}

fn extract_balanced_json_object(input: &str) -> Option<&str> {
    let bytes = input.as_bytes();
    if bytes.first().copied() != Some(b'{') {
        return None;
    }

    let mut depth: usize = 0;
    let mut in_string = false;
    let mut escaped = false;

    for (idx, &b) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }

        match b {
            b'"' => in_string = true,
            b'{' => depth += 1,
            b'}' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    return Some(&input[..=idx]);
                }
            }
            _ => {}
        }
    }

    None
}

fn value_to_captcha_challenge(v: &Value) -> CaptchaChallenge {
    let Some(obj) = v.as_object() else {
        return CaptchaChallenge::default();
    };

    let challenge = obj
        .get("challenge")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let ttl = obj.get("ttl").and_then(json_u32).unwrap_or(0);
    let cd = obj.get("cd").and_then(json_u32).unwrap_or(0);
    let cd_until = obj.get("cd_until").and_then(json_u64);
    let pcd = obj.get("pcd").and_then(json_u32);
    let pcd_msg = obj
        .get("pcd_msg")
        .and_then(Value::as_str)
        .map(str::to_owned);

    let (ticket, clear_ticket) = match obj.get("ticket") {
        Some(Value::Bool(false)) => (None, true),
        Some(Value::String(s)) if !s.is_empty() => (Some(s.clone()), false),
        _ => (None, false),
    };

    let error = obj.get("error").and_then(Value::as_str).map(str::to_owned);

    let tasks = obj
        .get("tasks")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| serde_json::from_value::<CaptchaTask>(item.clone()).ok())
                .collect()
        })
        .unwrap_or_default();

    let ext_task = obj
        .get("extTask")
        .or_else(|| obj.get("ext_task"))
        .filter(|val| !val.is_null())
        .cloned();

    let img = obj.get("img").and_then(Value::as_str).map(str::to_owned);
    let bg = obj.get("bg").and_then(Value::as_str).map(str::to_owned);
    let img_width = obj.get("img_width").and_then(json_u32);
    let bg_width = obj.get("bg_width").and_then(json_u32);

    let has_mpcd = obj.get("mpcd").is_some_and(|val| match val {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_u64().unwrap_or(0) > 0,
        Value::String(s) => !s.is_empty() && s != "0",
        _ => true,
    });
    let has_sitekey = obj
        .get("sitekey")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.is_empty());

    let (requires_webview, webview_reason) = if has_mpcd || has_sitekey {
        (
            true,
            Some("hCaptcha ticket verification required".to_owned()),
        )
    } else {
        (false, None)
    };

    CaptchaChallenge {
        challenge,
        ttl,
        cd,
        cd_until,
        pcd,
        pcd_msg,
        ticket,
        clear_ticket,
        error,
        tasks,
        ext_task,
        img,
        bg,
        img_width,
        bg_width,
        requires_webview,
        webview_reason,
    }
}

fn json_u64(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

fn json_u32(v: &Value) -> Option<u32> {
    json_u64(v).and_then(|n| u32::try_from(n).ok())
}

pub(crate) fn build_post_multipart(req: &SubmitPostRequest, pwd: &str, boundary: &str) -> Vec<u8> {
    let mut body =
        Vec::with_capacity(1024 + req.comment.len() + req.file_bytes.as_ref().map_or(0, Vec::len));

    let max_file_size = req.max_file_size.unwrap_or(DEFAULT_MAX_FILE_SIZE);
    push_text_field(
        &mut body,
        boundary,
        "MAX_FILE_SIZE",
        &max_file_size.to_string(),
    );
    push_text_field(&mut body, boundary, "mode", "regist");
    push_text_field(&mut body, boundary, "pwd", pwd);

    if let Some(thread_no) = req.thread_no {
        push_text_field(&mut body, boundary, "resto", &thread_no.to_string());
    }

    if let Some(name) = req.name.as_deref()
        && !name.is_empty()
    {
        push_text_field(&mut body, boundary, "name", name);
    }

    push_text_field(
        &mut body,
        boundary,
        "email",
        req.email.as_deref().unwrap_or(""),
    );

    if req.thread_no.is_none()
        && let Some(sub) = req.subject.as_deref()
        && !sub.is_empty()
    {
        push_text_field(&mut body, boundary, "sub", sub);
    }

    push_text_field(&mut body, boundary, "com", &req.comment);

    if let Some(bytes) = req.file_bytes.as_deref()
        && !bytes.is_empty()
    {
        let file_name = sanitize_filename(req.file_name.as_deref().unwrap_or("file"));
        let file_mime = sanitize_mime(
            req.file_mime
                .as_deref()
                .unwrap_or("application/octet-stream"),
        );
        push_file_field(&mut body, boundary, "upfile", &file_name, &file_mime, bytes);
    }

    if req.spoiler {
        push_text_field(&mut body, boundary, "spoiler", "on");
    }

    if let Some(flag) = req.flag.as_deref()
        && !flag.is_empty()
    {
        push_text_field(&mut body, boundary, "flag", flag);
    }

    if let Some(t_challenge) = req.t_challenge.as_deref() {
        push_text_field(&mut body, boundary, "t-challenge", t_challenge);
    }

    if let Some(t_response) = req.t_response.as_deref() {
        push_text_field(&mut body, boundary, "t-response", t_response);
    }

    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"--\r\n");
    body
}

fn push_text_field(body: &mut Vec<u8>, boundary: &str, name: &str, value: &str) {
    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
    body.extend_from_slice(name.as_bytes());
    body.extend_from_slice(b"\"\r\n\r\n");
    body.extend_from_slice(value.as_bytes());
    body.extend_from_slice(b"\r\n");
}

fn push_file_field(
    body: &mut Vec<u8>,
    boundary: &str,
    field_name: &str,
    file_name: &str,
    mime: &str,
    bytes: &[u8],
) {
    body.extend_from_slice(b"--");
    body.extend_from_slice(boundary.as_bytes());
    body.extend_from_slice(b"\r\nContent-Disposition: form-data; name=\"");
    body.extend_from_slice(field_name.as_bytes());
    body.extend_from_slice(b"\"; filename=\"");
    body.extend_from_slice(file_name.as_bytes());
    body.extend_from_slice(b"\"\r\nContent-Type: ");
    body.extend_from_slice(mime.as_bytes());
    body.extend_from_slice(b"\r\n\r\n");
    body.extend_from_slice(bytes);
    body.extend_from_slice(b"\r\n");
}

fn sanitize_filename(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|&c| c != '\r' && c != '\n' && c != '\0')
        .map(|c| match c {
            '/' | '\\' => '-',
            '"' => '_',
            other => other,
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "file".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn sanitize_mime(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|&c| c != '\r' && c != '\n' && c != '\0')
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "application/octet-stream".to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// [`parse_post_response`] with a bare status code (`0` = the response could not be read).
pub fn parse_post_status(board: &str, status: u16, html: &str) -> Result<PostSuccess, PostError> {
    match StatusCode::from_u16(status) {
        Ok(s) => parse_post_response(board, s, html),
        Err(_) => Err(PostError::Network(
            "4chan's answer could not be read; check the thread, the post may have gone through."
                .into(),
        )),
    }
}

/// Parses a 4chan `sys.4chan.org/<board>/post` HTML response into [`PostSuccess`]
/// or a typed [`PostError`].
pub fn parse_post_response(
    board: &str,
    status: StatusCode,
    html: &str,
) -> Result<PostSuccess, PostError> {
    if let Some(errmsg) = extract_errmsg(html) {
        return Err(classify_errmsg(&errmsg));
    }

    if let Some(title) = extract_tag_text(html, "title") {
        let title_trimmed = title.trim();
        let title_lower = title_trimmed.to_ascii_lowercase();
        if title_lower.contains("4chan - banned") || title_lower == "banned" {
            return Err(PostError::Banned(title_trimmed.to_owned()));
        }
        if title_lower == "post successful!" {
            if let Some((t, p)) = extract_thread_post_ids(html) {
                if t == 0 && p == 0 {
                    return Err(PostError::ServerError(
                        "Post rejected by server (thread:0,no:0)".to_owned(),
                    ));
                }
                let thread_no = if t == 0 { p } else { t };
                let post_no = if p == 0 { t } else { p };
                let is_reply = thread_no != post_no;
                return Ok(PostSuccess {
                    board: board.to_owned(),
                    thread_no,
                    post_no,
                    is_reply,
                });
            }
            return Err(PostError::InvalidResponse(
                "Post successful page missing thread/post ID comment".to_owned(),
            ));
        }
    }

    if !status.is_success() {
        let reason = status.canonical_reason().unwrap_or("HTTP Error");
        return Err(PostError::ServerError(format!(
            "Error {reason} ({})",
            status.as_u16()
        )));
    }

    let snippet: String = strip_html_tags(html).chars().take(160).collect();
    let snippet = snippet.trim();
    if snippet.is_empty() {
        Err(PostError::InvalidResponse("empty response body".to_owned()))
    } else {
        Err(PostError::InvalidResponse(snippet.to_owned()))
    }
}

fn classify_errmsg(raw_msg: &str) -> PostError {
    let msg = raw_msg.trim();
    let lower = msg.to_ascii_lowercase();

    if lower.contains("banned")
        || lower.contains("warned")
        || lower.contains("blocked due to abuse")
        || lower.contains("ip range has been blocked")
    {
        return PostError::Banned(msg.to_owned());
    }

    if lower.contains("captcha") || lower.contains("verification") {
        let rewritten = if lower.contains("mistyped") {
            "You mistyped the CAPTCHA, or the CAPTCHA malfunctioned.".to_owned()
        } else if lower.contains("expired") {
            "This CAPTCHA is no longer valid because it has expired.".to_owned()
        } else {
            msg.to_owned()
        };
        return PostError::CaptchaFailed(rewritten);
    }

    let muted = lower.contains("muted");
    let wait_secs = parse_wait_seconds(&lower);
    if muted
        || wait_secs.is_some()
        || lower.contains("must wait")
        || lower.contains("flood detected")
    {
        return PostError::Cooldown {
            message: msg.to_owned(),
            wait_secs,
            muted,
        };
    }

    PostError::ServerError(msg.to_owned())
}

fn parse_wait_seconds(lower: &str) -> Option<u32> {
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    let mut total: u32 = 0;
    let mut found = false;

    for pair in tokens.windows(2) {
        let num_str = pair[0].trim_matches(|c: char| !c.is_ascii_digit());
        let unit = pair[1].trim_matches(|c: char| !c.is_ascii_alphabetic());
        if let Ok(n) = num_str.parse::<u32>() {
            match unit {
                "minute" | "minutes" | "min" | "mins" => {
                    total = total.saturating_add(n.saturating_mul(60));
                    found = true;
                }
                "second" | "seconds" | "sec" | "secs" => {
                    total = total.saturating_add(n);
                    found = true;
                }
                _ => {}
            }
        }
    }

    found.then_some(total)
}

fn extract_errmsg(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut pos = 0;

    while let Some(rel) = lower[pos..].find("id=") {
        let attr_idx = pos + rel;
        let after_eq = &lower[attr_idx + 3..];
        let matched = after_eq.starts_with("\"errmsg\"")
            || after_eq.starts_with("'errmsg'")
            || (after_eq.starts_with("errmsg")
                && after_eq
                    .as_bytes()
                    .get(6)
                    .is_none_or(|b| b.is_ascii_whitespace() || *b == b'>'));
        if !matched {
            pos = attr_idx + 3;
            continue;
        }

        // Find the enclosing `<tag ...>` start and end.
        let open_lt = lower[..attr_idx].rfind('<')?;
        let tag_header = &lower[open_lt + 1..attr_idx];
        let tag_name = tag_header.split_whitespace().next()?;
        let open_gt = lower[attr_idx..].find('>')? + attr_idx;

        let inner_start = open_gt + 1;
        let open_pat = format!("<{tag_name}");
        let close_pat = format!("</{tag_name}");
        let mut depth: usize = 1;
        let mut cursor = inner_start;
        let mut inner_end = None;

        while cursor < lower.len() {
            let next_open = lower[cursor..].find(&open_pat).map(|i| cursor + i);
            let next_close = lower[cursor..].find(&close_pat).map(|i| cursor + i);

            match (next_open, next_close) {
                (Some(o), Some(c)) if o < c => {
                    let boundary = lower.as_bytes().get(o + open_pat.len());
                    if boundary.is_some_and(|b| b.is_ascii_whitespace() || *b == b'>') {
                        depth += 1;
                    }
                    cursor = o + open_pat.len();
                }
                (_, Some(c)) => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        inner_end = Some(c);
                        break;
                    }
                    cursor = c + close_pat.len();
                }
                _ => break,
            }
        }

        let raw_inner = match inner_end {
            Some(end) => &html[inner_start..end],
            None => &html[inner_start..],
        };
        let text = normalize_whitespace(&decode_html_entities(&strip_html_tags(raw_inner)));
        if !text.is_empty() {
            return Some(text);
        }
        pos = inner_start;
    }

    None
}

fn extract_tag_text(html: &str, tag: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let open_pat = format!("<{tag}");
    let close_pat = format!("</{tag}>");
    let start_tag = lower.find(&open_pat)?;
    let open_gt = lower[start_tag..].find('>')? + start_tag;
    let close = lower[open_gt + 1..].find(&close_pat)? + open_gt + 1;
    let raw = &html[open_gt + 1..close];
    Some(decode_html_entities(&strip_html_tags(raw)))
}

fn extract_thread_post_ids(html: &str) -> Option<(u64, u64)> {
    let mut cursor = 0;
    while let Some(rel) = html[cursor..].find("<!--") {
        let start = cursor + rel + 4;
        let end = html[start..].find("-->")? + start;
        let comment = &html[start..end];
        if let Some(t_pos) = comment.find("thread:") {
            let after_t = comment[t_pos + "thread:".len()..].trim_start();
            let t_digits_len = after_t.bytes().take_while(|b| b.is_ascii_digit()).count();
            if t_digits_len > 0
                && let Ok(t) = after_t[..t_digits_len].parse::<u64>()
            {
                let rest = &after_t[t_digits_len..];
                if let Some(n_pos) = rest.find("no:") {
                    let after_n = rest[n_pos + "no:".len()..].trim_start();
                    let n_digits_len = after_n.bytes().take_while(|b| b.is_ascii_digit()).count();
                    if n_digits_len > 0
                        && let Ok(p) = after_n[..n_digits_len].parse::<u64>()
                    {
                        return Some((t, p));
                    }
                }
            }
        }
        cursor = end + 3;
    }
    None
}

fn strip_html_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    let mut tag_buf = String::new();

    for ch in html.chars() {
        if in_tag {
            if ch == '>' {
                in_tag = false;
                let lower = tag_buf.trim().to_ascii_lowercase();
                if lower == "br" || lower.starts_with("br ") || lower.starts_with("br/") {
                    out.push(' ');
                }
                tag_buf.clear();
            } else {
                tag_buf.push(ch);
            }
        } else if ch == '<' {
            in_tag = true;
            tag_buf.clear();
        } else {
            out.push(ch);
        }
    }
    out
}

fn decode_html_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.char_indices().peekable();

    while let Some((idx, ch)) = chars.next() {
        if ch == '&'
            && let Some(semi_rel) = s[idx..].find(';')
            && semi_rel <= 12
        {
            let entity = &s[idx + 1..idx + semi_rel];
            let decoded = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "nbsp" => Some(' '),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => {
                    entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(d) = decoded {
                out.push(d);
                let target_end = idx + semi_rel;
                while let Some(&(next_i, _)) = chars.peek() {
                    chars.next();
                    if next_i == target_end {
                        break;
                    }
                }
                continue;
            }
        }
        out.push(ch);
    }

    out
}

fn normalize_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    use super::*;

    #[derive(Debug, Clone)]
    struct RecordedHttpRequest {
        method: String,
        path: String,
        headers: HashMap<String, String>,
        body: Vec<u8>,
    }

    #[derive(Debug, Clone)]
    struct MockHttpResponse {
        status_line: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    async fn spawn_sys_mock<F>(handler: F) -> (String, Arc<Mutex<Vec<RecordedHttpRequest>>>)
    where
        F: Fn(&RecordedHttpRequest) -> MockHttpResponse + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_bg = Arc::clone(&recorded);
        let handler = Arc::new(handler);

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let recorded = Arc::clone(&recorded_bg);
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let header_end = loop {
                        let n = match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => n,
                        };
                        buf.extend_from_slice(&chunk[..n]);
                        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos + 4;
                        }
                    };

                    let header_text = String::from_utf8_lossy(&buf[..header_end]);
                    let mut lines = header_text.split("\r\n");
                    let req_line = lines.next().unwrap_or_default();
                    let mut parts = req_line.split_whitespace();
                    let method = parts.next().unwrap_or("GET").to_owned();
                    let path = parts.next().unwrap_or("/").to_owned();

                    let mut headers = HashMap::new();
                    for line in lines {
                        if line.is_empty() {
                            break;
                        }
                        if let Some((k, v)) = line.split_once(':') {
                            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
                        }
                    }

                    let content_len: usize = headers
                        .get("content-length")
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0);
                    while buf.len() < header_end + content_len {
                        let n = match stream.read(&mut chunk).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => n,
                        };
                        buf.extend_from_slice(&chunk[..n]);
                    }

                    let body = buf[header_end..buf.len().min(header_end + content_len)].to_vec();
                    let req = RecordedHttpRequest {
                        method,
                        path,
                        headers,
                        body,
                    };
                    recorded.lock().await.push(req.clone());

                    let resp = handler(&req);
                    let mut wire = format!(
                        "HTTP/1.1 {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                        resp.status_line,
                        resp.body.len()
                    );
                    for (k, v) in resp.headers {
                        wire.push_str(&format!("{k}: {v}\r\n"));
                    }
                    wire.push_str("\r\n");

                    let _ = stream.write_all(wire.as_bytes()).await;
                    let _ = stream.write_all(&resp.body).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        (format!("http://{addr}"), recorded)
    }

    #[tokio::test]
    async fn fetch_captcha_parses_post_message_handles_cookies_and_ticket_encoding() {
        let (sys_base, recorded) = spawn_sys_mock(|req| {
            let html = r#"<!doctype html><html><body><script>
window.parent.postMessage({"twister":{"challenge":"ch_123","ttl":120,"cd":15,"cd_until":1700000120,"ticket":"tok+a/b=","tasks":[{"str":"Pick the {cat} not \"dog\"","items":["aW1nMQ==","aW1nMg=="]}],"extTask":{"mode":1,"prompt":"type"}}}, "*");
</script></body></html>"#;
            let mut headers = vec![("Content-Type".into(), "text/html".into())];
            if req.path.contains("thread_id=555") {
                headers.push((
                    "Set-Cookie".into(),
                    "_ev1=abc123; Path=/; HttpOnly".into(),
                ));
                headers.push((
                    "Set-Cookie".into(),
                    "pass_enabled=1; Path=/".into(),
                ));
            }
            MockHttpResponse {
                status_line: "200 OK".into(),
                headers,
                body: html.as_bytes().to_vec(),
            }
        })
        .await;

        let client = ChanClient::new().unwrap().with_sys_base(&sys_base);
        assert!(!client.has_pass());
        client.set_cookie("cf_clearance", "cf_tok");

        let ch = client
            .fetch_captcha("g", Some(555), Some("old+ticket/1="))
            .await
            .unwrap();

        assert_eq!(ch.challenge, "ch_123");
        assert_eq!(ch.ttl, 120);
        assert_eq!(ch.cd, 15);
        assert_eq!(ch.cd_until, Some(1700000120));
        assert_eq!(ch.ticket.as_deref(), Some("tok+a/b="));
        assert!(!ch.clear_ticket);
        assert!(!ch.requires_webview);
        assert_eq!(ch.tasks.len(), 1);
        assert_eq!(
            ch.tasks[0].str.as_deref(),
            Some("Pick the {cat} not \"dog\"")
        );
        assert_eq!(ch.tasks[0].items, vec!["aW1nMQ==", "aW1nMg=="]);
        assert!(ch.ext_task.is_some());
        assert!(client.has_pass());
        assert_eq!(client.get_cookie("_ev1").as_deref(), Some("abc123"));

        // Second request sends captured cookies + Origin/Referer
        let _ = client.fetch_captcha("g", None, None).await.unwrap();
        let reqs = recorded.lock().await;
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[0].method, "GET");
        assert_eq!(reqs[1].method, "GET");
        assert_eq!(
            reqs[0].path,
            "/captcha?ext=1&board=g&thread_id=555&ticket=old%2Bticket%2F1%3D"
        );
        assert_eq!(
            reqs[0].headers.get("origin").map(String::as_str),
            Some("https://boards.4chan.org")
        );
        assert_eq!(
            reqs[0].headers.get("referer").map(String::as_str),
            Some("https://boards.4chan.org/g/thread/555")
        );
        assert_eq!(
            reqs[0].headers.get("cookie").map(String::as_str),
            Some("cf_clearance=cf_tok")
        );
        assert_eq!(reqs[1].path, "/captcha?ext=1&board=g");
        assert_eq!(
            reqs[1].headers.get("referer").map(String::as_str),
            Some("https://boards.4chan.org/g/")
        );
        assert_eq!(
            reqs[1].headers.get("cookie").map(String::as_str),
            Some("_ev1=abc123; cf_clearance=cf_tok; pass_enabled=1")
        );
    }

    #[tokio::test]
    async fn fetch_captcha_detects_webview_triggers_and_raw_json_clear_ticket() {
        let (sys_base, _) = spawn_sys_mock(|req| {
            if req.path.contains("board=a") {
                MockHttpResponse {
                    status_line: "200 OK".into(),
                    headers: vec![("Content-Type".into(), "text/html".into())],
                    body: b"<html><script src=\"https://mcl.spur.us/d/mcl.js\"></script></html>"
                        .to_vec(),
                }
            } else if req.path.contains("board=b") {
                MockHttpResponse {
                    status_line: "403 Forbidden".into(),
                    headers: vec![("Content-Type".into(), "text/html".into())],
                    body: b"<html><title>Just a moment...</title></html>".to_vec(),
                }
            } else if req.path.contains("board=v") {
                MockHttpResponse {
                    status_line: "200 OK".into(),
                    headers: vec![("Content-Type".into(), "application/json".into())],
                    body: br#"{"challenge":"noop","ttl":120,"cd":0,"ticket":false,"mpcd":1,"sitekey":"hc_key"}"#
                        .to_vec(),
                }
            } else {
                MockHttpResponse {
                    status_line: "200 OK".into(),
                    headers: vec![("Content-Type".into(), "application/json".into())],
                    body: br#"{"challenge":"leg","ttl":90,"img":"fg","bg":"bg","img_width":200,"bg_width":350,"pcd":30,"pcd_msg":"Wait please"}"#
                        .to_vec(),
                }
            }
        })
        .await;

        let client = ChanClient::new().unwrap().with_sys_base(&sys_base);

        let mcl = client.fetch_captcha("a", None, None).await.unwrap();
        assert!(mcl.requires_webview);
        assert!(
            mcl.webview_reason
                .as_deref()
                .unwrap()
                .contains("mcl.spur.us")
        );

        let cf = client.fetch_captcha("b", None, None).await.unwrap();
        assert!(cf.requires_webview);
        assert!(cf.webview_reason.as_deref().unwrap().contains("Cloudflare"));

        let hc = client.fetch_captcha("v", None, None).await.unwrap();
        assert!(hc.requires_webview);
        assert_eq!(
            hc.webview_reason.as_deref(),
            Some("hCaptcha ticket verification required")
        );
        assert!(hc.clear_ticket);
        assert!(hc.ticket.is_none());

        let leg = client.fetch_captcha("g", None, None).await.unwrap();
        assert!(!leg.requires_webview);
        assert_eq!(leg.img.as_deref(), Some("fg"));
        assert_eq!(leg.bg.as_deref(), Some("bg"));
        assert_eq!(leg.img_width, Some(200));
        assert_eq!(leg.bg_width, Some(350));
        assert_eq!(leg.pcd, Some(30));
        assert_eq!(leg.pcd_msg.as_deref(), Some("Wait please"));

        assert!(matches!(
            client.fetch_captcha("../bad", None, None).await,
            Err(ChanError::InvalidBoard(_))
        ));
    }

    #[test]
    fn delete_response_parsing_matches_xt() {
        let ok = parse_delete_response(
            StatusCode::OK,
            "<html><head><title>Updating index...</title></head><body></body></html>",
        )
        .unwrap();
        assert!(ok.confirmed);
        let maybe = parse_delete_response(
            StatusCode::OK,
            "<html><head><title>4chan</title></head></html>",
        )
        .unwrap();
        assert!(!maybe.confirmed);
        assert_eq!(
            parse_delete_response(
                StatusCode::OK,
                r#"<html><body><span id="errmsg">Password incorrect.</span></body></html>"#
            ),
            Err(PostError::ServerError("Password incorrect.".into()))
        );
        assert!(matches!(
            parse_delete_response(
                StatusCode::OK,
                r#"<span id="errmsg">You must wait longer before deleting this post.</span>"#
            ),
            Err(PostError::Cooldown {
                wait_secs: Some(5),
                ..
            })
        ));
        assert!(matches!(
            parse_delete_response(
                StatusCode::OK,
                "<html><head><title>4chan - Banned</title></head></html>"
            ),
            Err(PostError::Banned(_))
        ));
    }

    #[tokio::test]
    async fn delete_post_sends_xt_fields_to_mock_server() {
        let (sys_base, recorded) = spawn_sys_mock(|_req| MockHttpResponse {
            status_line: "200 OK".into(),
            headers: vec![("Content-Type".into(), "text/html".into())],
            body: b"<html><head><title>Updating index...</title></head></html>".to_vec(),
        })
        .await;
        let client = ChanClient::new().unwrap().with_sys_base(&sys_base);
        client.set_cookie("4chan_pass", "cookiepw");

        let out = client.delete_post("g", 12345, true, "").await.unwrap();
        assert!(out.confirmed);
        let out2 = client.delete_post("g", 777, false, "mine").await.unwrap();
        assert!(out2.confirmed);
        assert_eq!(
            client.delete_post("../x", 1, false, "").await,
            Err(PostError::InvalidBoard)
        );

        let reqs = recorded.lock().await;
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[0].method, "POST");
        assert_eq!(reqs[0].path, "/g/imgboard.php");
        let body = String::from_utf8_lossy(&reqs[0].body);
        let mode = body.find("name=\"mode\"\r\n\r\nusrdel").unwrap();
        let only = body.find("name=\"onlyimgdel\"\r\n\r\non").unwrap();
        let pwd = body.find("name=\"pwd\"\r\n\r\ncookiepw").unwrap();
        let no = body.find("name=\"12345\"\r\n\r\ndelete").unwrap();
        assert!(mode < only && only < pwd && pwd < no);
        let body2 = String::from_utf8_lossy(&reqs[1].body);
        assert!(!body2.contains("onlyimgdel"));
        assert!(body2.contains("name=\"pwd\"\r\n\r\nmine"));
        assert!(body2.contains("name=\"777\"\r\n\r\ndelete"));
    }

    #[tokio::test]
    async fn submit_post_builds_exact_field_order_and_parses_success() {
        let (sys_base, recorded) = spawn_sys_mock(|req| {
            let body = if req.path == "/g/post" {
                "<html><head><title>Post successful!</title></head><body><h1>Post successful!</h1><!-- thread:100,no:205 --></body></html>"
            } else {
                "<html><head><title>Post successful!</title></head><body><h1>Post successful!</h1><!-- thread:0,no:777 --></body></html>"
            };
            MockHttpResponse {
                status_line: "200 OK".into(),
                headers: vec![("Content-Type".into(), "text/html".into())],
                body: body.as_bytes().to_vec(),
            }
        })
        .await;

        let client = ChanClient::new().unwrap().with_sys_base(&sys_base);
        client.set_cookie("4chan_pass", "cookie_pwd");

        // 1. Reply with file, spoiler, flag, captcha, fallback pwd from cookie
        let reply_res = client
            .submit_post(&SubmitPostRequest {
                board: "g".into(),
                thread_no: Some(100),
                name: Some("Tester".into()),
                email: Some("sage".into()),
                subject: Some("Ignored on reply".into()),
                comment: ">>100\nHello!".into(),
                spoiler: true,
                flag: Some("US".into()),
                pwd: None,
                file_name: Some("dir/sub\\pic\"1.png".into()),
                file_mime: Some("image/png".into()),
                file_bytes: Some(b"\x89PNGdata".to_vec()),
                max_file_size: Some(4_194_304),
                t_challenge: Some("ch_1".into()),
                t_response: Some("0123".into()),
            })
            .await
            .unwrap();

        assert_eq!(
            reply_res,
            PostSuccess {
                board: "g".into(),
                thread_no: 100,
                post_no: 205,
                is_reply: true,
            }
        );

        // 2. New thread (no resto, includes sub, thread:0,no:777 -> thread_no=777, is_reply=false)
        let thread_res = client
            .submit_post(&SubmitPostRequest {
                board: "a".into(),
                thread_no: None,
                name: None,
                email: None,
                subject: Some("New Topic".into()),
                comment: "First post".into(),
                spoiler: false,
                flag: None,
                pwd: Some("explicit_pwd".into()),
                file_name: None,
                file_mime: None,
                file_bytes: None,
                max_file_size: None,
                t_challenge: Some("noop".into()),
                t_response: Some(String::new()),
            })
            .await
            .unwrap();

        assert_eq!(
            thread_res,
            PostSuccess {
                board: "a".into(),
                thread_no: 777,
                post_no: 777,
                is_reply: false,
            }
        );

        let reqs = recorded.lock().await;
        assert_eq!(reqs.len(), 2);
        assert_eq!(reqs[0].method, "POST");
        assert_eq!(reqs[1].method, "POST");

        // Verify exact 4chan XT field order on reply
        let reply_body = String::from_utf8_lossy(&reqs[0].body);
        let expected_names = [
            "name=\"MAX_FILE_SIZE\"",
            "name=\"mode\"",
            "name=\"pwd\"",
            "name=\"resto\"",
            "name=\"name\"",
            "name=\"email\"",
            "name=\"com\"",
            "name=\"upfile\"; filename=\"dir-sub-pic_1.png\"",
            "name=\"spoiler\"",
            "name=\"flag\"",
            "name=\"t-challenge\"",
            "name=\"t-response\"",
        ];
        let mut last_idx = 0;
        for marker in expected_names {
            let idx = reply_body
                .find(marker)
                .unwrap_or_else(|| panic!("missing {marker} in:\n{reply_body}"));
            assert!(
                idx >= last_idx,
                "field {marker} appeared out of order in multipart body"
            );
            last_idx = idx;
        }
        assert!(!reply_body.contains("name=\"sub\""));
        assert!(reply_body.contains("cookie_pwd"));
        assert!(reply_body.contains("Content-Type: image/png"));

        // Verify new thread omits resto and includes sub
        let thread_body = String::from_utf8_lossy(&reqs[1].body);
        assert!(!thread_body.contains("name=\"resto\""));
        assert!(thread_body.contains("name=\"sub\""));
        assert!(thread_body.contains("New Topic"));
        assert!(thread_body.contains("explicit_pwd"));
    }

    #[test]
    fn parses_all_4chan_post_error_variants() {
        // Captcha mistyped
        let err = parse_post_response(
            "g",
            StatusCode::OK,
            r#"<html><body><span id="errmsg">Error: You seem to have mistyped the CAPTCHA.</span></body></html>"#,
        )
        .unwrap_err();
        assert_eq!(
            err,
            PostError::CaptchaFailed(
                "You mistyped the CAPTCHA, or the CAPTCHA malfunctioned.".into()
            )
        );

        // Captcha expired
        let err = parse_post_response(
            "g",
            StatusCode::OK,
            r#"<span id="errmsg">Error: Verification has expired.</span>"#,
        )
        .unwrap_err();
        assert_eq!(
            err,
            PostError::CaptchaFailed(
                "This CAPTCHA is no longer valid because it has expired.".into()
            )
        );

        // Cooldown with minutes + seconds
        let err = parse_post_response(
            "g",
            StatusCode::OK,
            r#"<span id="errmsg">Error: You must wait 1 minute 17 seconds before posting a duplicate reply.</span>"#,
        )
        .unwrap_err();
        assert_eq!(
            err,
            PostError::Cooldown {
                message:
                    "Error: You must wait 1 minute 17 seconds before posting a duplicate reply."
                        .into(),
                wait_secs: Some(77),
                muted: false,
            }
        );

        // Muted cooldown
        let err = parse_post_response(
            "g",
            StatusCode::OK,
            r#"<span id="errmsg">Error: You have been muted for 45 seconds.</span>"#,
        )
        .unwrap_err();
        assert_eq!(
            err,
            PostError::Cooldown {
                message: "Error: You have been muted for 45 seconds.".into(),
                wait_secs: Some(45),
                muted: true,
            }
        );

        // Banned / warned
        let err = parse_post_response(
            "g",
            StatusCode::OK,
            r#"<span id="errmsg">Error: You are <a href="/banned">banned</a> from posting.</span>"#,
        )
        .unwrap_err();
        assert_eq!(
            err,
            PostError::Banned("Error: You are banned from posting.".into())
        );

        // Banned page title
        let err = parse_post_response(
            "g",
            StatusCode::OK,
            r#"<html><head><title>4chan - Banned</title></head><body>Banned</body></html>"#,
        )
        .unwrap_err();
        assert!(matches!(err, PostError::Banned(_)));

        // Generic server error with HTML entities
        let err = parse_post_response(
            "g",
            StatusCode::OK,
            r#"<span id="errmsg">Error: Duplicate file exists &amp; cannot be posted.</span>"#,
        )
        .unwrap_err();
        assert_eq!(
            err,
            PostError::ServerError("Error: Duplicate file exists & cannot be posted.".into())
        );

        // Spam filter thread:0,no:0
        let err = parse_post_response(
            "g",
            StatusCode::OK,
            r#"<html><head><title>Post successful!</title></head><body><!-- thread:0,no:0 --></body></html>"#,
        )
        .unwrap_err();
        assert!(matches!(err, PostError::ServerError(_)));
    }
}
