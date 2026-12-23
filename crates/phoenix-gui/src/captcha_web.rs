//! 4chan's captcha and posting through a hidden browser engine (Edge WebView2) inside the
//! Quick Reply.
//!
//! `sys.4chan.org` answers a plain `403 Forbidden` (Cloudflare) to requests that do not come
//! from a web browser, so Phoenix's own HTTP client cannot load a captcha or post. Phoenix
//! does not disguise its requests to get past that. Instead it does what 4chan XT does inside
//! the browser, from a real browser engine:
//!
//! * A WebView2 child of Phoenix's window, normally hidden, holds the thread's page on
//!   `boards.4chan.org` (so requests carry that origin and the browser's cookies).
//! * "Get Captcha" adds 4chan's own captcha frame (`sys.4chan.org/captcha?ext=1&…`) to
//!   that page, exactly as 4chan's page does. The frame hands the challenge to its parent
//!   (`postMessage({twister})`); the page passes it to Phoenix over IPC, and the Quick Reply
//!   shows it in its own captcha box, where **the person solves it**.
//! * If Cloudflare puts a check in front of the frame, the webview is shown over the captcha
//!   box with only that check in it, and **the person completes it**. Nothing here clicks,
//!   solves or answers anything.
//! * "Post" sends the same multipart body Phoenix would send, from that page with `fetch`
//!   (credentials included), and hands 4chan's answer back to be parsed.
//!
//! Cookies (Cloudflare clearance, a 4chan Pass) are kept in `<data dir>/webview`.

use serde::Deserialize;

/// What the page tells Phoenix.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum WebMsg {
    /// The page is loaded; queued requests can run.
    Ready,
    /// The captcha frame answered: the challenge JSON (`twister`).
    Challenge { json: String },
    /// Cloudflare put a check in front of the captcha: show the webview.
    Check,
    /// Something went wrong before a challenge arrived.
    Error { message: String },
    /// 4chan's answer to a post (`status` 0 = unreadable / network failure).
    Post {
        status: u16,
        html: String,
        #[serde(default)]
        error: Option<String>,
        /// Which request this answers (`post` or `delete:<id>`).
        #[serde(default)]
        tag: String,
    },
}

pub fn parse_msg(raw: &str) -> Option<WebMsg> {
    serde_json::from_str(raw).ok()
}

/// `scheme://host[:port]` of a page URL.
pub fn origin_of(url: &str) -> &str {
    let host = url.find("://").map_or(0, |i| i + 3);
    let end = url[host..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |i| host + i);
    &url[..end]
}

/// A message from the document at `uri`, accepted only from the boards origin: the webview
/// also visits sign-in pages and follows redirects, and those must not speak for 4chan.
pub fn accept_msg(uri: &str, boards_origin: &str, raw: &str) -> Option<WebMsg> {
    crate::captcha::is_same_origin(uri, boards_origin)
        .then(|| parse_msg(raw))
        .flatten()
}

/// `js`, run only if the webview is still on the boards origin when it gets there.
pub fn guarded_call(boards_origin: &str, js: &str) -> String {
    format!(
        "if (location.origin === {}) {{ {js} }}",
        js_str(boards_origin)
    )
}

/// The page the webview holds for a board / thread.
pub fn page_url(boards_base: &str, board: &str, thread: Option<u64>) -> String {
    match thread {
        Some(t) if t > 0 => format!("{boards_base}/{board}/thread/{t}"),
        _ => format!("{boards_base}/{board}/"),
    }
}

/// 4chan's captcha frame, as 4chan's own page (`tcaptcha.min.7.js`, `TCaptcha.load`) requests
/// it: `ext=1`, the board and the thread. The page adds 4chan's ticket from its own
/// `localStorage` ("4chan-tc-ticket"), as 4chan does. Without `ext=1` 4chan answers "The
/// captcha is outdated. Please refresh the page and try again."
pub fn captcha_url(sys_base: &str, board: &str, thread: Option<u64>) -> String {
    let mut u = format!("{sys_base}/captcha?ext=1&board={board}");
    if let Some(t) = thread.filter(|t| *t > 0) {
        u.push_str(&format!("&thread_id={t}"));
    }
    u
}

/// A JS string literal.
fn js_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// `phoenixCaptcha(url)` call for the page.
pub fn captcha_call(url: &str) -> String {
    format!(
        "window.phoenixCaptcha && window.phoenixCaptcha({});",
        js_str(url)
    )
}

/// `phoenixPost(url, contentType, base64Body, tag)` call for the page.
pub fn post_call(url: &str, content_type: &str, body: &[u8], tag: &str) -> String {
    format!(
        "window.phoenixPost && window.phoenixPost({}, {}, {}, {});",
        js_str(url),
        js_str(content_type),
        js_str(&crate::captcha::base64_encode(body)),
        js_str(tag)
    )
}

/// Main-frame script: captcha frame handling, posting, the ready signal. It never fills in
/// or answers a captcha and never clicks anything.
pub fn page_script(boards_origin: &str, sys_origin: &str) -> String {
    PAGE_JS
        .replace("__BOARDS__", &js_str(boards_origin))
        .replace("__SYS__", &js_str(sys_origin))
}

/// Script for the captcha frame: tells the page when Cloudflare shows a check instead of
/// the captcha (it only looks; the person completes the check).
pub fn frame_script(boards_origin: &str, sys_origin: &str) -> String {
    FRAME_JS
        .replace("__BOARDS__", &js_str(boards_origin))
        .replace("__SYS__", &js_str(sys_origin))
}

const PAGE_JS: &str = r##"(function () {
  if (window.top !== window || location.origin !== __BOARDS__) return;
  var SYS = __SYS__;
  var frame = null, timer = null, seen = "";
  function send(m) { try { window.ipc.postMessage(JSON.stringify(m)); } catch (e) {} }
  function place(show) {
    if (!frame) return;
    frame.style.cssText = show
      ? "position:fixed;left:0;top:0;width:100vw;height:100vh;border:0;margin:0;z-index:2147483647;background:#1d1f21"
      : "position:fixed;left:0;top:0;width:4px;height:4px;border:0;opacity:0;pointer-events:none";
    document.documentElement.style.overflow = show ? "hidden" : "";
  }
  function arm(ms, message) {
    clearTimeout(timer);
    timer = setTimeout(function () {
      send({ kind: "error", message: message + (seen ? " The captcha frame shows: " + seen : "") });
    }, ms);
  }
  window.addEventListener("message", function (e) {
    if (e.origin !== SYS || !frame || e.source !== frame.contentWindow) return;
    var d = e.data || {};
    if (typeof d === "string") { try { d = JSON.parse(d); } catch (x) { seen = d.slice(0, 200); return; } }
    if (d.phoenixSeen) { seen = String(d.phoenixSeen); return; }
    if (d.phoenixCheck) { clearTimeout(timer); place(true); send({ kind: "check" }); return; }
    if (!d.twister) { seen = "a message with " + Object.keys(d).join(","); }
    if (d.twister) {
      clearTimeout(timer);
      // As 4chan's TCaptcha: keep the ticket, and drop the frame so it can never load a
      // second challenge that would replace the one being solved.
      try {
        if (d.twister.ticket) localStorage.setItem(TICKET, d.twister.ticket);
        else if (d.twister.ticket === false) localStorage.removeItem(TICKET);
      } catch (x) {}
      dropFrame();
      send({ kind: "challenge", json: JSON.stringify(d.twister) });
    }
  });
  var TICKET = "4chan-tc-ticket";
  function dropFrame() { if (frame) { frame.remove(); frame = null; } document.documentElement.style.overflow = ""; }
  window.phoenixCaptcha = function (url) {
    dropFrame();
    seen = "";
    var ticket = null;
    try { ticket = localStorage.getItem(TICKET); } catch (x) {}
    if (ticket) url += "&ticket=" + encodeURIComponent(ticket);
    frame = document.createElement("iframe");
    place(false);
    frame.src = url;
    (document.body || document.documentElement).appendChild(frame);
    arm(30000, "4chan's captcha did not answer within 30 seconds.");
  };
  window.phoenixPost = function (url, type, b64, tag) {
    var bin = atob(b64), bytes = new Uint8Array(bin.length);
    for (var i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
    fetch(url, { method: "POST", credentials: "include", headers: { "Content-Type": type }, body: bytes })
      .then(function (r) { return r.text().then(function (t) { send({ kind: "post", status: r.status, html: t, tag: tag }); }); })
      .catch(function (e) { send({ kind: "post", status: 0, html: "", error: String(e), tag: tag }); });
  };
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", function () { send({ kind: "ready" }); });
  } else {
    send({ kind: "ready" });
  }
})();"##;

const FRAME_JS: &str = r##"(function () {
  if (window.top === window || location.origin !== __SYS__) return;
  function look() {
    var cf = /just a moment|attention required/i.test(document.title) ||
      !!document.querySelector("#challenge-form, #challenge-stage, .cf-turnstile, #cf-wrapper, #turnstile-wrapper");
    if (cf) parent.postMessage({ phoenixCheck: true }, __BOARDS__);
    var text = (document.title + " | " + (document.body ? document.body.innerText : "")).replace(/\s+/g, " ");
    parent.postMessage({ phoenixSeen: text.slice(0, 200) }, __BOARDS__);
  }
  window.addEventListener("load", function () { setTimeout(look, 4000); });
  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", look);
  else look();
})();"##;

#[cfg(windows)]
pub use imp::CaptchaWeb;

#[cfg(windows)]
mod imp {
    use std::num::NonZeroIsize;
    use std::path::Path;

    use raw_window_handle::{
        HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
    };
    use wry::dpi::{LogicalPosition, LogicalSize};
    use wry::{Rect, WebContext, WebView, WebViewBuilder};

    use super::{
        WebMsg, accept_msg, captcha_call, frame_script, guarded_call, origin_of, page_script,
        post_call,
    };

    /// Phoenix's window, as the webview's parent.
    struct Parent(isize);

    impl HasWindowHandle for Parent {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let hwnd = NonZeroIsize::new(self.0).ok_or(HandleError::Unavailable)?;
            let raw = RawWindowHandle::Win32(Win32WindowHandle::new(hwnd));
            // SAFETY: the handle is Phoenix's live main window; wry only uses it while
            // creating the child webview, on this (the UI) thread.
            Ok(unsafe { WindowHandle::borrow_raw(raw) })
        }
    }

    /// The hidden WebView2 child and the requests waiting for its page.
    pub struct CaptchaWeb {
        webview: WebView,
        _context: WebContext,
        page: String,
        /// The only origin whose messages count and where requests run.
        boards: String,
        ready: bool,
        pending: Vec<String>,
        shown: Option<(f32, f32, f32, f32)>,
    }

    impl CaptchaWeb {
        /// Creates the (hidden) webview as a child of the window `hwnd`; messages go to
        /// `on_msg`. Call it outside GPUI updates: WebView2 pumps window messages while it
        /// starts.
        pub fn new(
            hwnd: isize,
            data_dir: &Path,
            sys_origin: &str,
            page: &str,
            on_msg: impl Fn(WebMsg) + 'static,
        ) -> Result<Self, String> {
            let boards = origin_of(page).to_owned();
            let origin = boards.clone();
            let mut context = WebContext::new(Some(data_dir.join("webview")));
            let webview = WebViewBuilder::new_with_web_context(&mut context)
                .with_url(page)
                .with_visible(false)
                .with_bounds(Rect {
                    position: LogicalPosition::new(0.0, 0.0).into(),
                    size: LogicalSize::new(1.0, 1.0).into(),
                })
                .with_initialization_script(page_script(&boards, sys_origin))
                .with_initialization_script_for_main_only(frame_script(&boards, sys_origin), false)
                .with_ipc_handler(move |req: wry::http::Request<String>| {
                    let uri = req.uri().to_string();
                    if let Some(m) = accept_msg(&uri, &origin, req.body()) {
                        on_msg(m);
                    }
                })
                .build_as_child(&Parent(hwnd))
                .map_err(|e| format!("Edge WebView2 could not start: {e}"))?;
            Ok(Self {
                webview,
                _context: context,
                page: page.to_owned(),
                boards,
                ready: false,
                pending: Vec::new(),
                shown: None,
            })
        }

        /// Makes sure the page for this board / thread is loaded.
        pub fn set_page(&mut self, page: &str) {
            if self.page != page {
                self.page = page.to_owned();
                self.ready = false;
                let _ = self.webview.load_url(page);
            }
        }

        /// Navigates the webview directly to `url` (e.g. `https://sys.4chan.org/signin`) for
        /// interactive verification, dropping any queued captcha/post calls.
        pub fn open_url(&mut self, url: &str) {
            self.page = url.to_owned();
            self.ready = false;
            self.pending.clear();
            let _ = self.webview.load_url(url);
        }

        /// Whether the webview's current page is on `origin` (e.g. `https://boards.4chan.org`).
        pub fn is_on_origin(&self, origin: &str) -> bool {
            crate::captcha::is_same_origin(&self.page, origin)
        }

        /// The page said it is loaded.
        pub fn on_ready(&mut self) {
            self.ready = true;
            for js in std::mem::take(&mut self.pending) {
                self.evaluate(&js);
            }
        }

        fn evaluate(&self, js: &str) {
            let _ = self
                .webview
                .evaluate_script(&guarded_call(&self.boards, js));
        }

        fn run(&mut self, js: String) {
            if self.ready {
                self.evaluate(&js);
            } else {
                self.pending.push(js);
            }
        }

        pub fn request_captcha(&mut self, url: &str) {
            self.pending
                .retain(|j| !j.starts_with("window.phoenixCaptcha"));
            self.run(captcha_call(url));
        }

        pub fn post(&mut self, url: &str, content_type: &str, body: &[u8], tag: &str) {
            self.run(post_call(url, content_type, body, tag));
        }

        /// Shows the webview at `(x, y, w, h)` (logical pixels in the window).
        pub fn show_at(&mut self, b: (f32, f32, f32, f32)) {
            if self.shown == Some(b) {
                return;
            }
            self.shown = Some(b);
            let _ = self.webview.set_bounds(Rect {
                position: LogicalPosition::new(f64::from(b.0), f64::from(b.1)).into(),
                size: LogicalSize::new(f64::from(b.2.max(1.0)), f64::from(b.3.max(1.0))).into(),
            });
            let _ = self.webview.set_visible(true);
        }

        pub fn hide(&mut self) {
            if self.shown.take().is_some() {
                let _ = self.webview.set_visible(false);
                let _ = self.webview.focus_parent();
            }
        }
    }
}

#[cfg(not(windows))]
pub use stub::CaptchaWeb;

#[cfg(not(windows))]
mod stub {
    use std::path::Path;

    use super::WebMsg;

    /// Only Windows builds have the WebView2 captcha.
    pub struct CaptchaWeb;

    impl CaptchaWeb {
        pub fn new(
            _hwnd: isize,
            _data_dir: &Path,
            _sys_origin: &str,
            _page: &str,
            _on_msg: impl Fn(WebMsg) + 'static,
        ) -> Result<Self, String> {
            Err("4chan's captcha needs the Windows build of Phoenix.".into())
        }
        pub fn set_page(&mut self, _page: &str) {}
        pub fn open_url(&mut self, _url: &str) {}
        pub fn is_on_origin(&self, _origin: &str) -> bool {
            false
        }
        pub fn on_ready(&mut self) {}
        pub fn request_captcha(&mut self, _url: &str) {}
        pub fn post(&mut self, _url: &str, _content_type: &str, _body: &[u8], _tag: &str) {}
        pub fn show_at(&mut self, _b: (f32, f32, f32, f32)) {}
        pub fn hide(&mut self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(
            page_url("https://boards.4chan.org", "g", Some(5)),
            "https://boards.4chan.org/g/thread/5"
        );
        assert_eq!(
            page_url("https://boards.4chan.org", "g", None),
            "https://boards.4chan.org/g/"
        );
        assert_eq!(
            captcha_url("https://sys.4chan.org", "g", Some(5)),
            "https://sys.4chan.org/captcha?ext=1&board=g&thread_id=5"
        );
        assert_eq!(
            captcha_url("https://sys.4chan.org", "g", None),
            "https://sys.4chan.org/captcha?ext=1&board=g"
        );
    }

    #[test]
    fn messages() {
        assert_eq!(parse_msg(r#"{"kind":"ready"}"#), Some(WebMsg::Ready));
        assert_eq!(parse_msg(r#"{"kind":"check"}"#), Some(WebMsg::Check));
        assert_eq!(
            parse_msg(r#"{"kind":"challenge","json":"{}"}"#),
            Some(WebMsg::Challenge { json: "{}".into() })
        );
        assert_eq!(
            parse_msg(r#"{"kind":"post","status":200,"html":"x"}"#),
            Some(WebMsg::Post {
                status: 200,
                html: "x".into(),
                error: None,
                tag: String::new()
            })
        );
        assert_eq!(parse_msg(r#"{"kind":"nope"}"#), None);
    }

    #[test]
    fn only_the_boards_page_is_heard_and_scripted() {
        let boards = origin_of("https://boards.4chan.org/g/thread/5");
        assert_eq!(boards, "https://boards.4chan.org");
        assert_eq!(origin_of("http://127.0.0.1:4740"), "http://127.0.0.1:4740");

        let ready = r#"{"kind":"ready"}"#;
        assert_eq!(
            accept_msg("https://boards.4chan.org/g/", boards, ready),
            Some(WebMsg::Ready)
        );
        for uri in [
            "https://sys.4chan.org/signin",
            "https://boards.4chan.org.evil.example/",
            "http://boards.4chan.org/g/",
            "about:blank",
        ] {
            assert_eq!(accept_msg(uri, boards, ready), None, "{uri}");
        }

        let page = page_script(boards, "https://sys.4chan.org");
        assert!(page.contains(r#"location.origin !== "https://boards.4chan.org") return;"#));
        assert!(!frame_script(boards, "https://sys.4chan.org").contains(r#", "*")"#));
        assert_eq!(
            guarded_call(boards, "go();"),
            r#"if (location.origin === "https://boards.4chan.org") { go(); }"#
        );
    }

    #[test]
    fn scripts_only_listen_and_never_answer() {
        let page = page_script("https://boards.4chan.org", "https://sys.4chan.org");
        let frame = frame_script("https://boards.4chan.org", "https://sys.4chan.org");
        assert!(page.contains(r#"var SYS = "https://sys.4chan.org";"#));
        assert!(
            page.contains("encodeURIComponent(ticket)"),
            "4chan tickets contain base64 chars (+, /, =) and must be URL-encoded"
        );
        for js in [&page, &frame] {
            assert!(!js.contains(".click("), "the person clicks");
            assert!(!js.contains("t-response"), "the person answers the captcha");
        }
        let call = post_call("u", "multipart/form-data; boundary=x", b"ab\"c", "post");
        assert!(call.contains(r#""YWIiYw==""#));
    }
}
