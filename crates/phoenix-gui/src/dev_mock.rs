//! A local stand-in for `sys.4chan.org` (dev and tests only, Step 5.4).
//!
//! Serves synthetic data so the Quick Reply's captcha and posting pipeline can be exercised
//! end to end without touching 4chan:
//!
//! * `GET /captcha?...`: a legacy layered challenge with generated PNG layers. The
//!   background holds random digits that line up with the foreground's window at a random
//!   slider position; the answer is those digits. Nothing here is a real 4chan captcha.
//!   With `ext=1` (how 4chan's page asks) it answers like 4chan's captcha frame (`postMessage({twister})`), and
//!   `PHOENIX_MOCK_CLOUDFLARE=1` puts a mock Cloudflare check page in front of it first;
//!   any other `GET` gets a plain page, so the Quick Reply's captcha webview can use the mock.
//! * `POST /<board>/post`: parses the multipart form and answers like 4chan would. Markers
//!   in the comment pick an outcome: `[mock:ban]`, `[mock:cooldown]`, `[mock:error]`,
//!   `[mock:cloudflare]`; a wrong captcha answer gives the "mistyped" error; otherwise
//!   "Post successful!" with a new post number.
//!
//! Run it with `cargo run -p phoenix-gui --example mock_sys` and start the app with
//! `PHOENIX_POST_ENDPOINT=http://127.0.0.1:8787`.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::captcha::base64_encode;

const FG_W: u32 = 300;
const BG_W: u32 = 380;
const H: u32 = 80;
const DIGIT_SCALE: u32 = 6;
const DIGITS: usize = 4;

/// One request the mock received.
#[derive(Debug, Clone)]
pub struct MockRequest {
    pub method: String,
    pub path: String,
    pub fields: HashMap<String, String>,
    /// `upfile` file name and size, when a file was attached.
    pub file: Option<(String, usize)>,
}

#[derive(Default)]
struct State {
    answers: HashMap<String, String>,
    requests: Vec<MockRequest>,
}

/// The running mock server (stops accepting when dropped is not needed: it is a dev tool and
/// lives for the process / test).
pub struct MockSys {
    pub base_url: String,
    state: Arc<Mutex<State>>,
}

impl MockSys {
    /// Binds `addr` (e.g. `127.0.0.1:0`) and serves on a background thread.
    pub fn start(addr: &str) -> std::io::Result<Self> {
        let listener = TcpListener::bind(addr)?;
        let base_url = format!("http://{}", listener.local_addr()?);
        let state = Arc::new(Mutex::new(State::default()));
        let st = Arc::clone(&state);
        let seq = Arc::new(AtomicU64::new(90_000_000));
        std::thread::Builder::new()
            .name("mock-sys".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let st = Arc::clone(&st);
                    let seq = Arc::clone(&seq);
                    std::thread::spawn(move || {
                        let _ = handle(stream, &st, &seq);
                    });
                }
            })?;
        Ok(Self { base_url, state })
    }

    /// Requests received so far.
    pub fn requests(&self) -> Vec<MockRequest> {
        self.state
            .lock()
            .map(|s| s.requests.clone())
            .unwrap_or_default()
    }

    /// The expected answer of a challenge this mock issued (tests only).
    pub fn answer_for(&self, challenge: &str) -> Option<String> {
        self.state.lock().ok()?.answers.get(challenge).cloned()
    }
}

fn handle(mut stream: TcpStream, state: &Mutex<State>, seq: &AtomicU64) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.split("\r\n");
    let mut req_line = lines.next().unwrap_or_default().split_whitespace();
    let method = req_line.next().unwrap_or("GET").to_owned();
    let path = req_line.next().unwrap_or("/").to_owned();
    let mut headers = HashMap::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while buf.len() < header_end + len {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = &buf[header_end..buf.len().min(header_end + len)];
    let boundary = headers
        .get("content-type")
        .and_then(|ct| ct.split("boundary=").nth(1))
        .map(str::to_owned);
    let (fields, file) = match boundary {
        Some(b) => parse_multipart(body, &b),
        None => (HashMap::new(), None),
    };
    let request = MockRequest {
        method: method.clone(),
        path: path.clone(),
        fields: fields.clone(),
        file,
    };
    let (status, ctype, body) = respond(&request, state, seq);
    if let Ok(mut s) = state.lock() {
        s.requests.push(request);
    }
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()
}

fn html(title: &str, body: &str) -> Vec<u8> {
    format!("<html><head><title>{title}</title></head><body>{body}</body></html>").into_bytes()
}

fn respond(req: &MockRequest, state: &Mutex<State>, seq: &AtomicU64) -> (String, String, Vec<u8>) {
    let ok = "200 OK".to_owned();
    let text_html = "text/html".to_owned();
    if req.method == "GET" && req.path.starts_with("/captcha") {
        let n = seq.fetch_add(1, Ordering::Relaxed);
        let (fg, bg, answer) = synthetic_challenge(n);
        let challenge = format!("mock-challenge-{n}");
        if let Ok(mut s) = state.lock() {
            s.answers.insert(challenge.clone(), answer);
        }
        let json = format!(
            r#"{{"challenge":"{challenge}","ttl":120,"cd":5,"img":"{}","bg":"{}","img_width":{FG_W},"bg_width":{BG_W}}}"#,
            base64_encode(&fg),
            base64_encode(&bg)
        );
        let framed = req.path.contains("ext=1");
        if framed
            && !req.path.contains("passed=1")
            && std::env::var("PHOENIX_MOCK_CLOUDFLARE").as_deref() == Ok("1")
        {
            // A stand-in for Cloudflare's check page; its link plays the person passing it.
            let page = format!(
                r#"<html><head><title>Just a moment...</title></head><body style="background:#fff;font:14px sans-serif"><div id="challenge-stage">Mock check. <a href="{}&passed=1">Verify you are human</a></div></body></html>"#,
                req.path
            );
            return (ok, text_html, page.into_bytes());
        }
        if framed {
            // What 4chan's captcha frame does: hand the challenge to the page.
            let page = format!(
                "<html><body><script>window.parent.postMessage({{\"twister\":{json}}}, \"*\");</script></body></html>"
            );
            return (ok, text_html, page.into_bytes());
        }
        return (ok, "application/json".into(), json.into_bytes());
    }
    if req.method == "GET" {
        // Stand-in for a boards.4chan.org page (the captcha webview's host page).
        return (ok, text_html, html("mock board page", "mock board page"));
    }
    if req.method != "POST" || !req.path.ends_with("/post") {
        return ("404 Not Found".into(), text_html, html("404", "not found"));
    }
    let com = req.fields.get("com").cloned().unwrap_or_default();
    let err = |m: &str| html("4chan", &format!(r#"<span id="errmsg">{m}</span>"#));
    if com.contains("[mock:ban]") {
        return (
            ok,
            text_html,
            html(
                "4chan - Banned",
                "You are banned (synthetic mock ban page).",
            ),
        );
    }
    if com.contains("[mock:cooldown]") {
        return (
            ok,
            text_html,
            err("Error: You must wait 1 minute 17 seconds before posting a duplicate reply."),
        );
    }
    if com.contains("[mock:cloudflare]") {
        return (
            "403 Forbidden".into(),
            text_html,
            html(
                "Just a moment...",
                "Enable JavaScript and cookies to continue",
            ),
        );
    }
    if com.contains("[mock:error]") {
        return (ok, text_html, err("Error: Duplicate file exists."));
    }
    if let Some(ch) = req.fields.get("t-challenge") {
        let expected = state.lock().ok().and_then(|s| s.answers.get(ch).cloned());
        let given = req.fields.get("t-response").cloned().unwrap_or_default();
        match expected {
            Some(ans) if !given.eq_ignore_ascii_case(&ans) => {
                return (
                    ok,
                    text_html,
                    err("Error: You seem to have mistyped the CAPTCHA."),
                );
            }
            None if ch != "noop" => {
                return (
                    ok,
                    text_html,
                    err("Error: This CAPTCHA is no longer valid because it has expired."),
                );
            }
            _ => {}
        }
    }
    let no = seq.fetch_add(1, Ordering::Relaxed);
    let thread: u64 = req
        .fields
        .get("resto")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    (
        ok,
        text_html,
        html(
            "Post successful!",
            &format!("<h1>Post successful!</h1><!-- thread:{thread},no:{no} -->"),
        ),
    )
}

/// Text fields plus the `upfile` name/size of a multipart body.
fn parse_multipart(
    body: &[u8],
    boundary: &str,
) -> (HashMap<String, String>, Option<(String, usize)>) {
    let mut fields = HashMap::new();
    let mut file = None;
    let delim = format!("--{boundary}");
    let text = body;
    let mut pos = 0;
    let find = |hay: &[u8], needle: &[u8], from: usize| -> Option<usize> {
        hay.get(from..)?
            .windows(needle.len())
            .position(|w| w == needle)
            .map(|p| p + from)
    };
    while let Some(start) = find(text, delim.as_bytes(), pos) {
        let part_start = start + delim.len() + 2;
        let Some(head_end) = find(text, b"\r\n\r\n", part_start) else {
            break;
        };
        let Some(next) = find(text, format!("\r\n{delim}").as_bytes(), head_end) else {
            break;
        };
        let head = String::from_utf8_lossy(&text[part_start..head_end]);
        let value = &text[head_end + 4..next];
        let name = head
            .split("name=\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap_or_default()
            .to_owned();
        if let Some(fname) = head
            .split("filename=\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
        {
            file = Some((fname.to_owned(), value.len()));
        } else {
            fields.insert(name, String::from_utf8_lossy(value).into_owned());
        }
        pos = next + 2;
    }
    (fields, file)
}

/// 5×7 digit glyphs.
const GLYPHS: [[&str; 7]; 10] = [
    [
        "01110", "10001", "10011", "10101", "11001", "10001", "01110",
    ],
    [
        "00100", "01100", "00100", "00100", "00100", "00100", "01110",
    ],
    [
        "01110", "10001", "00001", "00010", "00100", "01000", "11111",
    ],
    [
        "11110", "00001", "00001", "01110", "00001", "00001", "11110",
    ],
    [
        "00010", "00110", "01010", "10010", "11111", "00010", "00010",
    ],
    [
        "11111", "10000", "11110", "00001", "00001", "10001", "01110",
    ],
    [
        "00110", "01000", "10000", "11110", "10001", "10001", "01110",
    ],
    [
        "11111", "00001", "00010", "00100", "01000", "01000", "01000",
    ],
    [
        "01110", "10001", "10001", "01110", "10001", "10001", "01110",
    ],
    [
        "01110", "10001", "10001", "01111", "00001", "00010", "01100",
    ],
];

fn lcg(seed: &mut u64) -> u64 {
    *seed = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    *seed >> 33
}

/// `(foreground PNG, background PNG, answer)` for challenge `n`.
pub fn synthetic_challenge(n: u64) -> (Vec<u8>, Vec<u8>, String) {
    let mut seed = n ^ 0x5eed_cafe;
    let shift = 10 + (lcg(&mut seed) % u64::from(BG_W - FG_W - 20)) as u32;
    let digits: Vec<usize> = (0..DIGITS)
        .map(|_| (lcg(&mut seed) % 10) as usize)
        .collect();
    let answer: String = digits.iter().map(|d| d.to_string()).collect();

    let mut bg = image::RgbaImage::from_pixel(BG_W, H, image::Rgba([228, 228, 228, 255]));
    for y in 0..H {
        for x in 0..BG_W {
            if lcg(&mut seed).is_multiple_of(7) {
                bg.put_pixel(x, y, image::Rgba([190, 190, 200, 255]));
            }
        }
    }
    let glyph_w = 5 * DIGIT_SCALE + 8;
    let text_w = glyph_w * DIGITS as u32;
    let x0 = shift + (FG_W - text_w) / 2;
    let y0 = (H - 7 * DIGIT_SCALE) / 2;
    for (i, d) in digits.iter().enumerate() {
        for (row, bits) in GLYPHS[*d].iter().enumerate() {
            for (col, b) in bits.bytes().enumerate() {
                if b != b'1' {
                    continue;
                }
                for dy in 0..DIGIT_SCALE {
                    for dx in 0..DIGIT_SCALE {
                        let x = x0 + i as u32 * glyph_w + col as u32 * DIGIT_SCALE + dx;
                        let y = y0 + row as u32 * DIGIT_SCALE + dy;
                        if x < BG_W && y < H {
                            bg.put_pixel(x, y, image::Rgba([30, 30, 60, 255]));
                        }
                    }
                }
            }
        }
    }
    // Foreground: semi-opaque noise with a clear window in the middle.
    let mut fg = image::RgbaImage::new(FG_W, H);
    for y in 0..H {
        for x in 0..FG_W {
            let in_window = x > 20 && x < FG_W - 20 && y > 8 && y < H - 8;
            let px = if in_window {
                if lcg(&mut seed).is_multiple_of(11) {
                    image::Rgba([80, 80, 90, 140])
                } else {
                    image::Rgba([0, 0, 0, 0])
                }
            } else {
                image::Rgba([120, 120, 130, 235])
            };
            fg.put_pixel(x, y, px);
        }
    }
    let enc = |img: &image::RgbaImage| {
        crate::qr_model::encode_png(img.width(), img.height(), img.as_raw()).unwrap_or_default()
    };
    (enc(&fg), enc(&bg), answer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::captcha::{CaptchaInput, CaptchaPhase, CaptchaSession};
    use crate::qr_model::{
        Attachment, PostFailure, QrDraft, build_request, classify_post_error, submit_and_record,
    };
    use chan_api::ChanClient;
    use storage::AppSettings;

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap()
    }

    #[test]
    fn synthetic_challenge_is_deterministic_pngs() {
        let (fg, bg, ans) = synthetic_challenge(7);
        assert!(fg.starts_with(b"\x89PNG") && bg.starts_with(b"\x89PNG"));
        assert_eq!(ans.len(), DIGITS);
        assert_eq!(synthetic_challenge(7).2, ans);
    }

    /// Captcha fetch → person's answer → submit → (You) recorded, all against the local mock.
    #[test]
    fn mock_endpoint_submit_success_error_and_ban() {
        let mock = MockSys::start("127.0.0.1:0").unwrap();
        let rt = runtime();
        let client = ChanClient::new().unwrap().with_sys_base(&mock.base_url);
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(storage::Store::open(tmp.path().join("phoenix.sqlite3")).unwrap());
        let settings = AppSettings::default();

        let ch = rt
            .block_on(client.fetch_captcha("g", Some(100), None))
            .unwrap();
        let mut session = CaptchaSession::from_challenge(&ch, false, 0);
        assert!(matches!(session.phase, CaptchaPhase::Legacy { .. }));
        assert_eq!(session.slider_max(), Some(80));
        session.input(CaptchaInput::Slide(30));
        // The test plays the person: it types the answer the mock issued.
        let answer = mock.answer_for(&ch.challenge).unwrap();
        session.set_typed_answer(&answer);
        let (t_ch, t_resp) = session.answer().unwrap();

        let png = crate::qr_model::encode_png(1, 1, &[0, 0, 0, 255]).unwrap();
        let draft = QrDraft {
            board: "g".into(),
            thread_no: Some(100),
            name: "Synthetic".into(),
            comment: ">>100\nmock reply".into(),
            attachment: Some(Attachment::new("pic.png", png, &settings, "g")),
            ..Default::default()
        };
        let req = build_request(&draft, None, &settings, t_ch, t_resp);
        let ok = rt
            .block_on(submit_and_record(client.clone(), Some(store.clone()), req))
            .unwrap();
        assert_eq!(ok.thread_no, 100);
        assert!(ok.is_reply);
        assert_eq!(
            store.list_your_posts("g", Some(100)).unwrap(),
            vec![ok.post_no],
            "(You) recorded"
        );
        let reqs = mock.requests();
        let post = reqs.iter().find(|r| r.method == "POST").unwrap();
        assert_eq!(post.path, "/g/post");
        assert_eq!(post.fields.get("resto").map(String::as_str), Some("100"));
        assert_eq!(
            post.fields.get("name").map(String::as_str),
            Some("Synthetic")
        );
        assert_eq!(post.fields.get("t-response"), Some(&answer));
        assert_eq!(post.file.as_ref().map(|f| f.0.as_str()), Some("pic.png"));

        let attempt = |comment: &str, t_resp: Option<String>| {
            let ch = rt.block_on(client.fetch_captcha("g", None, None)).unwrap();
            let draft = QrDraft {
                board: "g".into(),
                thread_no: Some(5),
                comment: comment.into(),
                ..Default::default()
            };
            let resp = t_resp.or_else(|| mock.answer_for(&ch.challenge));
            let req = build_request(&draft, None, &settings, Some(ch.challenge), resp);
            rt.block_on(submit_and_record(client.clone(), Some(store.clone()), req))
                .map_err(|e| classify_post_error(&e))
        };
        assert!(matches!(
            attempt("hi", Some("WRONG".into())),
            Err(PostFailure::Captcha(_))
        ));
        assert!(matches!(
            attempt("[mock:ban]", None),
            Err(PostFailure::Banned(_))
        ));
        assert_eq!(
            attempt("[mock:cooldown]", None),
            Err(PostFailure::Cooldown {
                message: "You must wait 1 minute 17 seconds before posting a duplicate reply."
                    .into(),
                wait_secs: Some(77)
            })
        );
        assert!(matches!(
            attempt("[mock:cloudflare]", None),
            Err(PostFailure::Blocked(_))
        ));
        assert_eq!(
            attempt("[mock:error]", None),
            Err(PostFailure::Other("Duplicate file exists.".into()))
        );
        assert_eq!(
            store.list_your_posts("g", None).unwrap().len(),
            1,
            "failed posts are not recorded"
        );
    }
}
