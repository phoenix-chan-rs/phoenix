//! Native 4chan captcha model (Step 5.4): the state machine behind the Quick Reply's captcha
//! box, the slider math that lines the challenge layers up, and image payload decoding.
//!
//! It mirrors the TCaptcha handling of the Tauri app's `src/qr.ts`: the challenge comes from
//! `chan_api::ChanClient::fetch_captcha` (one request per click on "Get Captcha", never
//! automatically repeated) and **the person solves it**: they slide the layers into place and
//! type the characters, or pick each task's image with the slider. Nothing here reads,
//! guesses or submits an answer on its own; [`CaptchaSession::answer`] only returns what the
//! person entered. Challenges 4chan gates behind Cloudflare / anti-bot checks, and challenge
//! kinds without a native widget, offer the "open in browser" fallback instead.

use chan_api::CaptchaChallenge;

/// Seconds subtracted from 4chan's TTL so a post never goes out with a just-expired captcha
/// (`Math.max(5, ttlSec - 3)` in `qr.ts`).
const TTL_MARGIN_SECS: u64 = 3;
const DEFAULT_TTL_SECS: u64 = 120;
/// Legacy challenge width when 4chan omits `img_width` (`qr.ts` uses 300).
const DEFAULT_FG_WIDTH: u32 = 300;

/// One modern TCaptcha task: a prompt and the images the slider picks from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptchaTaskView {
    pub prompt: Option<String>,
    /// Base64 / data-URL PNGs for the prompt (inline `<img src="data:...">` from `str` plus `img`).
    pub prompt_imgs: Vec<String>,
    /// Base64 / data-URL PNG choices.
    pub items: Vec<String>,
}

/// Where the captcha box is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CaptchaPhase {
    /// Nothing requested yet ("Get Captcha").
    Idle,
    Loading,
    /// Cloudflare shows a check in the captcha area; the person completes it in place.
    Verifying,
    /// Interactive `sys.4chan.org` sign-in / email verification inside Phoenix's WebView2
    /// so session cookies (`_ev1`, 4chan Pass) persist in `<data dir>/webview`.
    SignIn {
        url: String,
    },
    /// 4chan wants a real browser (Cloudflare, `mcl.spur.us`, hCaptcha ticket).
    NeedsBrowser {
        reason: String,
    },
    /// Posting cooldown before a captcha may be requested (`pcd`).
    Wait {
        message: String,
        /// First `http(s)` link extracted from 4chan's HTML `pcd_msg` (e.g. `sys.4chan.org/signin`).
        link: Option<String>,
        until_ms: u64,
    },
    /// Request failed or 4chan answered with an error.
    Error(String),
    /// No captcha needed (`noop`, or a 4chan Pass).
    NotRequired {
        pass: bool,
    },
    /// Modern tasks: pick one image per task with the slider.
    Tasks {
        tasks: Vec<CaptchaTaskView>,
        /// Index of the task on screen (`== tasks.len()` when all are answered).
        index: usize,
        /// Chosen item index per answered task.
        picks: Vec<usize>,
        /// Slider value for the current task: 0-based index into `tasks[index].items`.
        slider: u32,
    },
    /// Legacy layered challenge: slide the background under the foreground, type the text.
    Legacy {
        fg: String,
        bg: Option<String>,
        fg_width: u32,
        bg_width: u32,
        slider: u32,
        answer: String,
    },
    /// A challenge kind without a native widget (XT's `ext_task` grids): solve it in the
    /// browser.
    Unsupported {
        reason: String,
    },
    /// The challenge timed out.
    Expired,
}

/// One captcha of the Quick Reply: the challenge id, its expiry and what the person entered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptchaSession {
    pub phase: CaptchaPhase,
    pub challenge: String,
    pub expires_at_ms: u64,
    /// "Get Captcha" is disabled until then (`cd` / `cd_until`).
    pub cooldown_until_ms: u64,
}

impl Default for CaptchaSession {
    fn default() -> Self {
        Self {
            phase: CaptchaPhase::Idle,
            challenge: String::new(),
            expires_at_ms: 0,
            cooldown_until_ms: 0,
        }
    }
}

/// What the captcha box asks its owner to do after an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptchaInput {
    /// The slider moved to a value.
    Slide(u32),
    /// `Space` / `Enter` / "Next": keep the current task's choice.
    CommitTask,
    /// "Redo": start the tasks over.
    RedoTasks,
}

impl CaptchaSession {
    /// The session for a fresh challenge (`loadCaptcha` + `renderCaptchaBody` in `qr.ts`).
    pub fn from_challenge(ch: &CaptchaChallenge, has_pass: bool, now_ms: u64) -> Self {
        let ttl = if ch.ttl > 0 {
            u64::from(ch.ttl)
        } else {
            DEFAULT_TTL_SECS
        };
        let expires_at_ms = now_ms + ttl.saturating_sub(TTL_MARGIN_SECS).max(5) * 1000;
        let cooldown_until_ms = if ch.cd > 0 {
            now_ms + u64::from(ch.cd) * 1000
        } else {
            ch.cd_until
                .map(|s| s * 1000)
                .filter(|&t| t > now_ms)
                .unwrap_or(0)
        };
        let mut session = Self {
            phase: CaptchaPhase::Idle,
            challenge: ch.challenge.clone(),
            expires_at_ms,
            cooldown_until_ms,
        };
        session.phase = if ch.requires_webview {
            CaptchaPhase::NeedsBrowser {
                reason: ch.webview_reason.clone().unwrap_or_else(|| {
                    "4chan requires browser-level verification (Cloudflare / anti-bot ticket)."
                        .to_owned()
                }),
            }
        } else if let Some(pcd) = ch.pcd.filter(|p| *p > 0) {
            let parsed = ch
                .pcd_msg
                .as_deref()
                .map(parse_html_notice)
                .filter(|n| !n.text.is_empty());
            let (message, link) = match parsed {
                Some(n) => (n.text, n.link),
                None => ("Please wait before requesting a captcha.".to_owned(), None),
            };
            CaptchaPhase::Wait {
                message,
                link,
                until_ms: now_ms + u64::from(pcd) * 1000,
            }
        } else if let Some(err) = ch.error.clone() {
            CaptchaPhase::Error(err)
        } else if ch.challenge == "noop"
            || (ch.tasks.is_empty() && ch.ext_task.is_none() && ch.img.is_none())
        {
            if session.challenge.is_empty() {
                session.challenge = "noop".to_owned();
            }
            CaptchaPhase::NotRequired { pass: has_pass }
        } else if !ch.tasks.is_empty() {
            CaptchaPhase::Tasks {
                tasks: ch
                    .tasks
                    .iter()
                    .map(|t| {
                        let parsed = parse_task_prompt(t.str.as_deref(), t.img.as_deref());
                        CaptchaTaskView {
                            prompt: parsed.text,
                            prompt_imgs: parsed.images,
                            items: t.items.clone(),
                        }
                    })
                    .collect(),
                index: 0,
                picks: Vec::new(),
                slider: 0,
            }
        } else if ch.ext_task.is_some() {
            CaptchaPhase::Unsupported {
                reason: "This captcha type has no native widget yet; solve it in the browser."
                    .to_owned(),
            }
        } else {
            let fg_width = ch.img_width.filter(|w| *w > 0).unwrap_or(DEFAULT_FG_WIDTH);
            let bg_width = ch.bg_width.filter(|w| *w > 0).unwrap_or(fg_width);
            CaptchaPhase::Legacy {
                fg: ch.img.clone().unwrap_or_default(),
                bg: ch.bg.clone(),
                fg_width,
                bg_width,
                slider: 0,
                answer: String::new(),
            }
        };
        session
    }

    /// A 4chan Pass needs no captcha: the post goes out without `t-challenge`.
    pub fn pass() -> Self {
        Self {
            phase: CaptchaPhase::NotRequired { pass: true },
            ..Self::default()
        }
    }

    /// `true` while a challenge is on screen with a running TTL.
    fn has_ttl(&self) -> bool {
        matches!(
            self.phase,
            CaptchaPhase::Tasks { .. } | CaptchaPhase::Legacy { .. }
        ) && self.expires_at_ms > 0
    }

    /// Seconds of challenge life left (`None` when no timed challenge is shown).
    pub fn ttl_left_secs(&self, now_ms: u64) -> Option<u64> {
        self.has_ttl()
            .then(|| self.expires_at_ms.saturating_sub(now_ms).div_ceil(1000))
    }

    /// Seconds until "Get Captcha" may be pressed again.
    pub fn reload_cooldown_secs(&self, now_ms: u64) -> u64 {
        self.cooldown_until_ms.saturating_sub(now_ms).div_ceil(1000)
    }

    /// Seconds left in a server-requested posting cooldown (`pcd`), or `0`.
    pub fn wait_left_secs(&self, now_ms: u64) -> u64 {
        match self.phase {
            CaptchaPhase::Wait { until_ms, .. } => until_ms.saturating_sub(now_ms).div_ceil(1000),
            _ => 0,
        }
    }

    /// Advances timers: expires the challenge when its TTL ran out. Returns whether the
    /// phase changed.
    pub fn tick(&mut self, now_ms: u64) -> bool {
        if self.has_ttl() && now_ms >= self.expires_at_ms {
            self.phase = CaptchaPhase::Expired;
            self.challenge.clear();
            self.expires_at_ms = 0;
            return true;
        }
        false
    }

    /// Applies a slider / task input from the person.
    pub fn input(&mut self, input: CaptchaInput) {
        match (&mut self.phase, input) {
            (
                CaptchaPhase::Tasks {
                    tasks,
                    index,
                    slider,
                    ..
                },
                CaptchaInput::Slide(v),
            ) => {
                if let Some(t) = tasks.get(*index) {
                    *slider = v.min(t.items.len().saturating_sub(1) as u32);
                }
            }
            (
                CaptchaPhase::Tasks {
                    tasks,
                    index,
                    picks,
                    slider,
                },
                CaptchaInput::CommitTask,
            ) => {
                if let Some(t) = tasks.get(*index)
                    && (*slider as usize) < t.items.len()
                {
                    picks.push(*slider as usize);
                    *index += 1;
                    *slider = 0;
                }
            }
            (
                CaptchaPhase::Tasks {
                    index,
                    picks,
                    slider,
                    ..
                },
                CaptchaInput::RedoTasks,
            ) => {
                *index = 0;
                picks.clear();
                *slider = 0;
            }
            (
                CaptchaPhase::Legacy {
                    fg_width,
                    bg_width,
                    slider,
                    ..
                },
                CaptchaInput::Slide(v),
            ) => {
                *slider = v.min(max_shift(*fg_width, *bg_width));
            }
            _ => {}
        }
    }

    /// The characters typed for a legacy challenge (`qr.ts` trims and upper-cases them).
    pub fn set_typed_answer(&mut self, typed: &str) {
        if let CaptchaPhase::Legacy { answer, .. } = &mut self.phase {
            *answer = typed.trim().to_uppercase();
        }
    }

    /// The slider range for the current phase (`0..=max`), if a slider is shown.
    pub fn slider_max(&self) -> Option<u32> {
        match &self.phase {
            CaptchaPhase::Tasks { tasks, index, .. } => tasks
                .get(*index)
                .filter(|t| !t.items.is_empty())
                .map(|t| t.items.len().saturating_sub(1) as u32),
            CaptchaPhase::Legacy {
                fg_width, bg_width, ..
            } => Some(max_shift(*fg_width, *bg_width)).filter(|m| *m > 0),
            _ => None,
        }
    }

    pub fn slider_value(&self) -> u32 {
        match &self.phase {
            CaptchaPhase::Tasks { slider, .. } | CaptchaPhase::Legacy { slider, .. } => *slider,
            _ => 0,
        }
    }

    /// `(t-challenge, t-response)` once the person has finished the captcha; `None` while
    /// it still needs input. A 4chan Pass yields `Some((None, None))`: no captcha fields.
    #[allow(clippy::type_complexity)]
    pub fn answer(&self) -> Option<(Option<String>, Option<String>)> {
        match &self.phase {
            CaptchaPhase::NotRequired { pass: true } if self.challenge.is_empty() => {
                Some((None, None))
            }
            CaptchaPhase::NotRequired { .. } => {
                Some((Some(self.challenge.clone()), Some(String::new())))
            }
            CaptchaPhase::Tasks {
                tasks,
                index,
                picks,
                ..
            } if *index >= tasks.len() && !self.challenge.is_empty() => {
                let digits: String = picks.iter().map(|p| p.to_string()).collect();
                Some((Some(self.challenge.clone()), Some(digits)))
            }
            CaptchaPhase::Legacy { answer, .. }
                if !answer.is_empty() && !self.challenge.is_empty() =>
            {
                Some((Some(self.challenge.clone()), Some(answer.clone())))
            }
            _ => None,
        }
    }

    /// `true` once every task is answered (XT "Post on Captcha Completion" fires then).
    pub fn just_completed_tasks(&self) -> bool {
        matches!(&self.phase, CaptchaPhase::Tasks { tasks, index, .. } if *index >= tasks.len())
    }
}

// ------------------------------------------------------------- slider math --

/// How far the background can move under the foreground: `bg_width - fg_width`.
pub fn max_shift(fg_width: u32, bg_width: u32) -> u32 {
    bg_width.saturating_sub(fg_width)
}

/// Slider value for a pointer at `x` on a track from `track_left` spanning `track_width`
/// (both in the same units), for a slider `0..=max`. Clamped; rounds to the nearest step.
pub fn slider_value_at(x: f32, track_left: f32, track_width: f32, max: u32) -> u32 {
    if max == 0 || track_width <= 0.0 {
        return 0;
    }
    let t = ((x - track_left) / track_width).clamp(0.0, 1.0);
    (t * max as f32).round() as u32
}

/// Left edge of the slider thumb for `value` on a track `track_width` wide with a thumb
/// `thumb_width` wide.
pub fn thumb_left(value: u32, max: u32, track_width: f32, thumb_width: f32) -> f32 {
    if max == 0 {
        return 0.0;
    }
    let span = (track_width - thumb_width).max(0.0);
    span * (value.min(max) as f32 / max as f32)
}

/// Horizontal offset of the background layer for a legacy slider value: the background
/// moves left by `value` pixels (`translateX(-value px)` in `qr.ts`).
pub fn background_offset(value: u32, fg_width: u32, bg_width: u32) -> i32 {
    -(value.min(max_shift(fg_width, bg_width)) as i32)
}

/// Keyboard steps: arrows move 1, Shift+arrows 10, Home/End jump to the ends.
pub fn slider_key_step(value: u32, max: u32, key: &str, shift: bool) -> Option<u32> {
    let step = if shift { 10 } else { 1 };
    match key {
        "left" | "down" => Some(value.saturating_sub(step)),
        "right" | "up" => Some((value + step).min(max)),
        "home" => Some(0),
        "end" => Some(max),
        _ => None,
    }
}

// ----------------------------------------------------------- HTML notices --

/// Plain-text message and optional first `http(s)` link parsed from a 4chan HTML notice
/// (such as `pcd_msg` containing `<a href="https://sys.4chan.org/signin">here</a>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedNotice {
    pub text: String,
    pub link: Option<String>,
}

/// Cleaned text and base64/data-URL prompt images parsed from a 4chan TCaptcha task
/// (`task.str` often embeds `<img src="data:image/png;base64,...">`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTaskPrompt {
    pub text: Option<String>,
    pub images: Vec<String>,
}

/// Strips HTML tags, decodes common entities, and extracts the first `http(s)` `<a href>`.
pub fn parse_html_notice(raw: &str) -> ParsedNotice {
    let link = extract_first_http_href(raw);
    let text = strip_html_tags(raw);
    let text = decode_html_entities(&text);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    ParsedNotice { text, link }
}

/// Extracts clean text and inline `<img src="data:...">` payloads from `task.str` plus `task.img`.
pub fn parse_task_prompt(raw_str: Option<&str>, raw_img: Option<&str>) -> ParsedTaskPrompt {
    let mut images = raw_str.map(extract_data_img_srcs).unwrap_or_default();
    if let Some(img) = raw_img.map(str::trim).filter(|s| !s.is_empty())
        && !images.iter().any(|existing| existing == img)
    {
        images.push(img.to_owned());
    }
    let text = raw_str
        .map(|s| {
            let stripped = strip_html_tags(s);
            let decoded = decode_html_entities(&stripped);
            decoded.split_whitespace().collect::<Vec<_>>().join(" ")
        })
        .filter(|s| !s.is_empty());
    ParsedTaskPrompt { text, images }
}

/// Returns whether `url` has the exact same scheme + authority as `origin` (e.g.
/// `https://sys.4chan.org/signin` matches `https://sys.4chan.org`, while
/// `https://sys.4chan.org.evil.example/signin` and `https://sys.4chan.org@evil.example` do not).
pub fn is_same_origin(url: &str, origin: &str) -> bool {
    let url = url.trim();
    let origin = origin.trim().trim_end_matches('/');
    if origin.is_empty() {
        return false;
    }
    let Some(prefix) = url.get(..origin.len()) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case(origin) {
        return false;
    }
    matches!(
        url.as_bytes().get(origin.len()),
        None | Some(b'/' | b'?' | b'#')
    )
}

fn extract_first_http_href(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("<a") {
        let tag_start = pos + rel;
        let after_a = tag_start + 2;
        if !lower
            .as_bytes()
            .get(after_a)
            .is_some_and(u8::is_ascii_whitespace)
        {
            pos = after_a;
            continue;
        }
        let Some(gt_rel) = lower[after_a..].find('>') else {
            break;
        };
        let attrs_raw = &html[after_a..after_a + gt_rel];
        let attrs_lower = &lower[after_a..after_a + gt_rel];
        if let Some(href) = extract_attr(attrs_raw, attrs_lower, "href") {
            let decoded = decode_html_entities(href);
            let trimmed = decoded.trim();
            if trimmed
                .get(..7)
                .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
                || trimmed
                    .get(..8)
                    .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
            {
                return Some(trimmed.to_owned());
            }
        }
        pos = after_a + gt_rel + 1;
    }
    None
}

fn extract_data_img_srcs(html: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find("<img") {
        let tag_start = pos + rel;
        let after_img = tag_start + 4;
        if !lower
            .as_bytes()
            .get(after_img)
            .is_some_and(u8::is_ascii_whitespace)
        {
            pos = after_img;
            continue;
        }
        let Some(gt_rel) = lower[after_img..].find('>') else {
            break;
        };
        let attrs_raw = &html[after_img..after_img + gt_rel];
        let attrs_lower = &lower[after_img..after_img + gt_rel];
        if let Some(src) = extract_attr(attrs_raw, attrs_lower, "src") {
            let decoded = decode_html_entities(src);
            let trimmed = decoded.trim();
            if trimmed
                .get(..5)
                .is_some_and(|p| p.eq_ignore_ascii_case("data:"))
            {
                out.push(trimmed.to_owned());
            }
        }
        pos = after_img + gt_rel + 1;
    }
    out
}

fn extract_attr<'a>(raw: &'a str, lower: &str, attr_name: &str) -> Option<&'a str> {
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find(attr_name) {
        let idx = pos + rel;
        let prev_ok = idx == 0
            || lower
                .as_bytes()
                .get(idx - 1)
                .is_some_and(|b| b.is_ascii_whitespace() || *b == b'/');
        if !prev_ok {
            pos = idx + attr_name.len();
            continue;
        }
        let after_name = &lower[idx + attr_name.len()..];
        let ws = after_name.len() - after_name.trim_start().len();
        let eq_idx = idx + attr_name.len() + ws;
        if lower.as_bytes().get(eq_idx) != Some(&b'=') {
            pos = eq_idx;
            continue;
        }
        let after_eq = &raw[eq_idx + 1..];
        let val_ws = after_eq.len() - after_eq.trim_start().len();
        let val = &after_eq[val_ws..];
        if let Some(rest) = val.strip_prefix('"') {
            return rest.split('"').next();
        }
        if let Some(rest) = val.strip_prefix('\'') {
            return rest.split('\'').next();
        }
        return Some(
            val.split(|c: char| c.is_ascii_whitespace() || c == '>')
                .next()
                .unwrap_or(""),
        );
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

// --------------------------------------------------------- image payloads --

/// Decodes a captcha image payload: raw base64 or a `data:image/...;base64,` URL (remote
/// URLs return `None`: they are not fetched).
pub fn decode_image_payload(raw: &str) -> Option<Vec<u8>> {
    let raw = raw.trim();
    if raw.starts_with('<')
        && let Some(src) = extract_data_img_srcs(raw).into_iter().next()
    {
        return decode_image_payload(&src);
    }
    if raw.starts_with("http://") || raw.starts_with("https://") {
        return None;
    }
    let b64 = match raw.strip_prefix("data:") {
        Some(rest) => rest.split_once(";base64,")?.1,
        None => raw,
    };
    base64_decode(b64)
}

/// Standard / URL-safe base64 decoder (whitespace and padding tolerant).
pub fn base64_decode(input: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    }
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut acc: u32 = 0;
    let mut bits = 0;
    for c in input.bytes() {
        if c.is_ascii_whitespace() || c == b'=' {
            continue;
        }
        acc = (acc << 6) | val(c)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    Some(out)
}

/// Standard base64 encoder (used by tests and the dev mock server).
pub fn base64_encode(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chan_api::CaptchaTask;

    fn legacy() -> CaptchaChallenge {
        CaptchaChallenge {
            challenge: "synthetic-legacy".into(),
            ttl: 120,
            img: Some("Zmc=".into()),
            bg: Some("Ymc=".into()),
            img_width: Some(300),
            bg_width: Some(380),
            ..Default::default()
        }
    }

    #[test]
    fn slider_alignment_math() {
        assert_eq!(max_shift(300, 380), 80);
        assert_eq!(max_shift(300, 200), 0, "never negative");
        // Track 200 px wide starting at x = 50, slider 0..=80.
        assert_eq!(slider_value_at(50.0, 50.0, 200.0, 80), 0);
        assert_eq!(slider_value_at(150.0, 50.0, 200.0, 80), 40);
        assert_eq!(slider_value_at(250.0, 50.0, 200.0, 80), 80);
        assert_eq!(slider_value_at(999.0, 50.0, 200.0, 80), 80, "clamped right");
        assert_eq!(slider_value_at(-5.0, 50.0, 200.0, 80), 0, "clamped left");
        assert_eq!(
            slider_value_at(51.2, 50.0, 200.0, 80),
            0,
            "rounds to nearest"
        );
        assert_eq!(slider_value_at(51.3, 50.0, 200.0, 80), 1);
        assert_eq!(slider_value_at(10.0, 0.0, 0.0, 80), 0, "zero-width track");
        assert_eq!(thumb_left(40, 80, 200.0, 20.0), 90.0);
        assert_eq!(thumb_left(80, 80, 200.0, 20.0), 180.0);
        assert_eq!(thumb_left(5, 0, 200.0, 20.0), 0.0);
        assert_eq!(background_offset(30, 300, 380), -30);
        assert_eq!(
            background_offset(500, 300, 380),
            -80,
            "clamped to max shift"
        );
        assert_eq!(slider_key_step(5, 80, "left", false), Some(4));
        assert_eq!(slider_key_step(0, 80, "left", true), Some(0));
        assert_eq!(slider_key_step(75, 80, "right", true), Some(80));
        assert_eq!(slider_key_step(7, 80, "end", false), Some(80));
        assert_eq!(slider_key_step(7, 80, "x", false), None);
    }

    #[test]
    fn legacy_flow_needs_the_typed_answer() {
        let mut s = CaptchaSession::from_challenge(&legacy(), false, 1_000);
        assert!(matches!(s.phase, CaptchaPhase::Legacy { .. }));
        assert_eq!(s.slider_max(), Some(80));
        assert_eq!(s.answer(), None, "nothing typed yet");
        s.input(CaptchaInput::Slide(200));
        assert_eq!(s.slider_value(), 80, "clamped to max shift");
        s.set_typed_answer("  ab3k ");
        assert_eq!(
            s.answer(),
            Some((Some("synthetic-legacy".into()), Some("AB3K".into())))
        );
        // TTL 120 s − 3 s margin.
        assert_eq!(s.ttl_left_secs(1_000), Some(117));
        assert!(!s.tick(117_999));
        assert!(s.tick(118_000));
        assert_eq!(s.phase, CaptchaPhase::Expired);
        assert_eq!(s.answer(), None, "expired captchas cannot be used");
        assert_eq!(s.ttl_left_secs(200_000), None);
    }

    #[test]
    fn task_flow_state_machine() {
        let ch = CaptchaChallenge {
            challenge: "synthetic-tasks".into(),
            ttl: 60,
            tasks: vec![
                CaptchaTask {
                    str: Some("Pick the square".into()),
                    img: None,
                    items: vec!["a".into(), "b".into(), "c".into()],
                },
                CaptchaTask {
                    str: Some("Pick the circle".into()),
                    img: None,
                    items: vec!["d".into(), "e".into()],
                },
            ],
            ..Default::default()
        };
        let mut s = CaptchaSession::from_challenge(&ch, false, 0);
        assert_eq!(s.slider_max(), Some(2));
        assert_eq!(s.slider_value(), 0, "starts on first candidate image");
        s.input(CaptchaInput::Slide(9));
        assert_eq!(s.slider_value(), 2, "clamped to last item index");
        s.input(CaptchaInput::Slide(1));
        s.input(CaptchaInput::CommitTask);
        assert_eq!(s.slider_max(), Some(1));
        assert_eq!(s.slider_value(), 0, "slider resets to first image per task");
        assert_eq!(s.answer(), None);
        s.input(CaptchaInput::CommitTask);
        assert!(s.just_completed_tasks());
        assert_eq!(
            s.answer(),
            Some((Some("synthetic-tasks".into()), Some("10".into())))
        );
        s.input(CaptchaInput::RedoTasks);
        assert_eq!(s.answer(), None);
        assert!(!s.just_completed_tasks());
    }

    #[test]
    fn special_challenges() {
        let now = 10_000;
        let cf = CaptchaChallenge {
            requires_webview: true,
            webview_reason: Some("Cloudflare verification required".into()),
            ..Default::default()
        };
        assert_eq!(
            CaptchaSession::from_challenge(&cf, false, now).phase,
            CaptchaPhase::NeedsBrowser {
                reason: "Cloudflare verification required".into()
            }
        );
        let pcd = CaptchaChallenge {
            challenge: "x".into(),
            pcd: Some(30),
            pcd_msg: Some("Wait please".into()),
            cd: 15,
            ..Default::default()
        };
        let s = CaptchaSession::from_challenge(&pcd, false, now);
        assert_eq!(
            s.phase,
            CaptchaPhase::Wait {
                message: "Wait please".into(),
                link: None,
                until_ms: now + 30_000
            }
        );
        assert_eq!(s.wait_left_secs(now), 30);
        assert_eq!(s.wait_left_secs(now + 29_001), 1);
        assert_eq!(s.wait_left_secs(now + 30_000), 0);
        assert_eq!(s.reload_cooldown_secs(now), 15);
        assert_eq!(s.reload_cooldown_secs(now + 14_001), 1);

        let pcd_html = CaptchaChallenge {
            pcd: Some(46),
            pcd_msg: Some(
                r#"Please wait a while before making a post or verify your email <a target="_blank" href="https://sys.4chan.org/signin">here</a>."#
                    .into(),
            ),
            ..Default::default()
        };
        let s_html = CaptchaSession::from_challenge(&pcd_html, false, now);
        assert_eq!(
            s_html.phase,
            CaptchaPhase::Wait {
                message: "Please wait a while before making a post or verify your email here."
                    .into(),
                link: Some("https://sys.4chan.org/signin".into()),
                until_ms: now + 46_000,
            }
        );
        let cd_until = CaptchaChallenge {
            challenge: "noop".into(),
            cd_until: Some(20),
            ..Default::default()
        };
        assert_eq!(
            CaptchaSession::from_challenge(&cd_until, false, now).cooldown_until_ms,
            20_000
        );
        let noop = CaptchaSession::from_challenge(
            &CaptchaChallenge {
                challenge: "noop".into(),
                ..Default::default()
            },
            false,
            now,
        );
        assert_eq!(noop.phase, CaptchaPhase::NotRequired { pass: false });
        assert_eq!(
            noop.answer(),
            Some((Some("noop".into()), Some(String::new())))
        );
        let ext = CaptchaChallenge {
            challenge: "e".into(),
            ext_task: Some(serde_json::json!({"mode": 2})),
            ..Default::default()
        };
        assert!(matches!(
            CaptchaSession::from_challenge(&ext, false, now).phase,
            CaptchaPhase::Unsupported { .. }
        ));
        let err = CaptchaChallenge {
            error: Some("You have to wait a while".into()),
            ..Default::default()
        };
        assert_eq!(
            CaptchaSession::from_challenge(&err, false, now).phase,
            CaptchaPhase::Error("You have to wait a while".into())
        );
        assert_eq!(CaptchaSession::pass().answer(), Some((None, None)));
        assert_eq!(CaptchaSession::default().answer(), None);
    }

    #[test]
    fn base64_payloads() {
        let bytes = b"\x89PNG\r\n\x1a\nsynthetic";
        let enc = base64_encode(bytes);
        assert_eq!(base64_decode(&enc).unwrap(), bytes);
        assert_eq!(
            decode_image_payload(&format!("data:image/png;base64,{enc}")).unwrap(),
            bytes
        );
        assert_eq!(base64_decode("aGk=\n").unwrap(), b"hi");
        assert_eq!(base64_decode("_-8").unwrap(), vec![0xff, 0xef]);
        assert!(base64_decode("a$b").is_none());
        assert!(decode_image_payload("https://s.4cdn.org/x.png").is_none());
    }

    #[test]
    fn html_notice_and_origin_check() {
        let p = parse_html_notice(
            r#"Wait or verify <a target="_blank" href="https://sys.4chan.org/signin?a=1&amp;b=2">here</a>.<br>Thanks"#,
        );
        assert_eq!(p.text, "Wait or verify here. Thanks");
        assert_eq!(
            p.link.as_deref(),
            Some("https://sys.4chan.org/signin?a=1&b=2")
        );

        let single = parse_html_notice("See <A HREF='https://www.4chan.org/pass'>Pass</A>");
        assert_eq!(single.text, "See Pass");
        assert_eq!(single.link.as_deref(), Some("https://www.4chan.org/pass"));

        let js_link = parse_html_notice(r#"<a href="javascript:alert(1)">click</a>"#);
        assert_eq!(js_link.text, "click");
        assert_eq!(js_link.link, None);

        assert!(is_same_origin(
            "https://sys.4chan.org/signin",
            "https://sys.4chan.org"
        ));
        assert!(is_same_origin(
            "https://sys.4chan.org/signin?token=xyz",
            "https://sys.4chan.org/"
        ));
        assert!(is_same_origin(
            "HTTPS://SYS.4CHAN.ORG",
            "https://sys.4chan.org"
        ));
        assert!(!is_same_origin(
            "https://sys.4chan.org.evil.example/signin",
            "https://sys.4chan.org"
        ));
        assert!(!is_same_origin(
            "https://sys.4chan.org@evil.example/signin",
            "https://sys.4chan.org"
        ));
        assert!(!is_same_origin(
            "https://sys.4chan.org😀",
            "https://sys.4chan.org"
        ));
        assert!(!is_same_origin(
            "https://www.4chan.org/pass",
            "https://sys.4chan.org"
        ));
    }

    #[test]
    fn task_prompt_extracts_inline_data_img_and_cleans_text() {
        let raw = r#"<img src="data:image/png;base64,aGk=" style="float:right;margin:10px 0 0 10px">Use the scroll bar below to find the image that contains the object on the right, then click Next."#;
        let parsed = parse_task_prompt(Some(raw), None);
        assert_eq!(
            parsed.text.as_deref(),
            Some(
                "Use the scroll bar below to find the image that contains the object on the right, then click Next."
            )
        );
        assert_eq!(parsed.images, vec!["data:image/png;base64,aGk="]);
        assert_eq!(
            decode_image_payload(&parsed.images[0]).as_deref(),
            Some(b"hi".as_slice())
        );

        // Remote <img src="https://..."> is ignored; explicit task.img is kept.
        let remote = parse_task_prompt(
            Some(r#"<img src="https://evil.example/x.png">Pick <b>one</b>"#),
            Some("Ymc="),
        );
        assert_eq!(remote.text.as_deref(), Some("Pick one"));
        assert_eq!(remote.images, vec!["Ymc="]);
    }
}
