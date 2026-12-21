//! Plain-text URL linkification (`find_links`), 4chan XT embedder matching (`match_embed`,
//! `embed_spec`), and 4chan / FoolFuuka archive URL classification (`parse_archive_or_chan_url`).

use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use url::Url;

// ---------------------------------------------------------------------------
// Linkification (4chan XT Linkify)
// ---------------------------------------------------------------------------

const GENERIC_TLDS: &str = "com|net|org|edu|gov|mil|int|info|biz|name|pro|aero|coop|museum|mobi|asia|tel|travel|jobs|cat|xxx|xyz|top|moe|app|dev|page|blog|site|online|club|art|wiki|link|live|news|shop|store|tech|space|website|video|zone|one|cloud|host|social|world|lol|fun|chat|sexy|gay|onion|porn|ninja|codes";

fn scheme_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^(?:https?|mailto|git|magnet|ftp|irc):[a-z\d%/?]").unwrap())
}

fn domain_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(&format!(
            r"(?i)^(?:[a-z\d](?:[a-z\d-]*[a-z\d])?\.)+(?:{GENERIC_TLDS}|[a-z]{{2}})(?:[:/?#]|$)"
        ))
        .unwrap()
    })
}

fn ipv4_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^(?:\d{1,3}\.){3}\d{1,3}(?:[:/?#]|$)").unwrap())
}

fn email_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^[\w.+-]+@(?:[a-z\d-]+\.)+[a-z\d]{2,}$").unwrap())
}

fn word_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"[^\s"<>\u{3000}]+"#).unwrap())
}

fn leading_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"^[(\[{<'>`*]+"#).unwrap())
}

/// A plain-text link detected by [`find_links`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoundLink {
    /// Byte offset in the input text where the link starts.
    pub start: usize,
    /// Exclusive byte offset in the input text where the link ends.
    pub end: usize,
    /// Link display text with any joined line breaks removed.
    pub text: String,
    /// Normalized href (with `http://` or `mailto:` added when scheme-less).
    pub href: String,
}

/// True when `word` starts like a link (scheme, domain, IPv4, or e-mail address).
pub fn looks_like_link(word: &str) -> bool {
    if scheme_re().is_match(word) {
        return true;
    }
    if word.contains('@') && !word.contains('/') {
        return email_re().is_match(word);
    }
    let host = match word.find('@') {
        Some(at) if !word[..at].contains(['/', '?', '#']) => &word[at + 1..],
        _ => word,
    };
    domain_re().is_match(host) || ipv4_re().is_match(host)
}

/// Drops trailing punctuation XT drops while preserving balanced closing brackets.
pub fn trim_link(text: &str) -> &str {
    let mut t = text;
    loop {
        let Some(last) = t.chars().next_back() else {
            return t;
        };
        if matches!(last, '.' | ',' | '!' | '?' | ';' | ':' | '\'') {
            t = &t[..t.len() - last.len_utf8()];
            continue;
        }
        let open = match last {
            ')' => Some('('),
            ']' => Some('['),
            '}' => Some('{'),
            '>' => Some('<'),
            _ => None,
        };
        if let Some(open_ch) = open {
            let opens = t.chars().filter(|&c| c == open_ch).count();
            let closes = t.chars().filter(|&c| c == last).count();
            if closes > opens {
                t = &t[..t.len() - last.len_utf8()];
                continue;
            }
        }
        return t;
    }
}

/// XT's `makeLink`: a scheme-less link gets `mailto:` (e-mail) or `http://`.
pub fn link_href(text: &str) -> String {
    static HAS_SCHEME_RE: OnceLock<Regex> = OnceLock::new();
    let has_scheme = HAS_SCHEME_RE
        .get_or_init(|| Regex::new(r"(?i)^(?:mailto|magnet):|^[a-z][\w+.-]*://").unwrap());
    if has_scheme.is_match(text) {
        return text.to_owned();
    }
    static ANY_COLON_RE: OnceLock<Regex> = OnceLock::new();
    let any_colon = ANY_COLON_RE.get_or_init(|| Regex::new(r"(?i)^[a-z][\w+.-]*:").unwrap());
    if any_colon.is_match(text) && scheme_re().is_match(text) {
        return text.to_owned();
    }
    if text.contains('@') && !text.contains('/') {
        format!("mailto:{text}")
    } else {
        format!("http://{text}")
    }
}

fn joins_across(text: &str, nl: usize) -> bool {
    static AFTER_RE: OnceLock<Regex> = OnceLock::new();
    static HOST_WORD_RE: OnceLock<Regex> = OnceLock::new();
    static SCHEME_HOST_RE: OnceLock<Regex> = OnceLock::new();

    let after_re = AFTER_RE.get_or_init(|| Regex::new(r"(?i)^(?:\.[a-z\d-]+)*/").unwrap());
    let host_word_re = HOST_WORD_RE.get_or_init(|| {
        Regex::new(r"(?i)^(?:[a-z][\w+.-]*://)?(?:[a-z\d-]+\.)*[a-z\d-]+$").unwrap()
    });
    let scheme_host_re =
        SCHEME_HOST_RE.get_or_init(|| Regex::new(r"(?i)^[a-z][\w+.-]*://[a-z\d.-]+$").unwrap());

    let before_slice = &text[..nl];
    let after = &text[nl + 1..];
    if !after_re.is_match(after) {
        return false;
    }
    let before_word = before_slice
        .rsplit(|c: char| c.is_whitespace() || c == '"')
        .next()
        .unwrap_or("");
    if before_word.is_empty() {
        return false;
    }
    let word = leading_re().replace(before_word, "");
    if (host_word_re.is_match(&word) && word.contains('.')) || scheme_host_re.is_match(&word) {
        return true;
    }
    if let Some(slash) = after.find('/') {
        let candidate = format!("{word}{}", &after[..=slash]);
        return looks_like_link(&candidate);
    }
    false
}

/// Finds plain-text links in `text` (`\n` = `<br>`), joining links split across a line break.
pub fn find_links(text: &str) -> Vec<FoundLink> {
    static EMPTY_SCHEME_RE: OnceLock<Regex> = OnceLock::new();
    let empty_scheme = EMPTY_SCHEME_RE.get_or_init(|| Regex::new(r"(?i)^[a-z]+:/*$").unwrap());

    // Map each byte index in `joined` to `(orig_start, orig_end)` in `text`.
    let mut joined = String::with_capacity(text.len());
    let mut byte_map: Vec<(usize, usize)> = Vec::with_capacity(text.len());
    for (idx, ch) in text.char_indices() {
        if ch == '\n' && joins_across(text, idx) {
            continue;
        }
        let ch_len = ch.len_utf8();
        let start = idx;
        let end = idx + ch_len;
        joined.push(ch);
        for _ in 0..ch_len {
            byte_map.push((start, end));
        }
    }

    let mut out = Vec::new();
    for m in word_re().find_iter(&joined) {
        let mut word = m.as_str();
        let mut start = m.start();
        if let Some(lead) = leading_re().find(word) {
            word = &word[lead.end()..];
            start += lead.end();
        }
        let trimmed = trim_link(word);
        if trimmed.len() < 4 || !looks_like_link(trimmed) || empty_scheme.is_match(trimmed) {
            continue;
        }
        let end = start + trimmed.len();
        let orig_start = byte_map[start].0;
        let orig_end = byte_map[end - 1].1;
        out.push(FoundLink {
            start: orig_start,
            end: orig_end,
            text: trimmed.to_owned(),
            href: link_href(trimmed),
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Embedders (4chan XT Embedding)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmbedKind {
    Iframe,
    Image,
    Video,
    Audio,
    Gist,
    Tweet,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbedPreview {
    pub url: String,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbedMatch {
    pub key: &'static str,
    pub uid: String,
    pub options: String,
    pub title_service: Option<&'static str>,
    pub preview: Option<EmbedPreview>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmbedSpec {
    pub kind: EmbedKind,
    pub src: String,
    pub allow_fullscreen: bool,
}

/// Supported embedder keys in XT match order.
pub const EMBED_KEYS: &[&str] = &[
    "audio",
    "image",
    "video",
    "BitChute",
    "Clyp",
    "Dailymotion",
    "Gist",
    "Openings.moe",
    "Pastebin",
    "SoundCloud",
    "StrawPoll",
    "Streamable",
    "TwitchTV",
    "Twitter",
    "VidLii",
    "Vimeo",
    "Vocaroo",
    "YouTube",
];

struct CompiledEmbedders {
    audio: Regex,
    image: Regex,
    video: Regex,
    bitchute: Regex,
    clyp: Regex,
    dailymotion: Regex,
    gist: Regex,
    openings_moe: Regex,
    pastebin: Regex,
    soundcloud: Regex,
    strawpoll: Regex,
    streamable: Regex,
    twitch: Regex,
    twitter: Regex,
    vidlii: Regex,
    vimeo: Regex,
    vocaroo: Regex,
    youtube: Regex,
}

fn embedders() -> &'static CompiledEmbedders {
    static CELL: OnceLock<CompiledEmbedders> = OnceLock::new();
    CELL.get_or_init(|| CompiledEmbedders {
        audio: Regex::new(r"(?i)^[^?#]+\.(?:mp3|m4a|oga|wav|flac)(?:[?#]|$)").unwrap(),
        image: Regex::new(r"(?i)^[^?#]+\.(?:gif|png|jpg|jpeg|bmp|webp)(?::\w+)?(?:[?#]|$)").unwrap(),
        video: Regex::new(r"(?i)^[^?#]+\.(?:og[gv]|webm|mp4)(?:[?#]|$)").unwrap(),
        bitchute: Regex::new(r"^\w+://(?:www\.)?bitchute\.com/video/([\w-]+)").unwrap(),
        clyp: Regex::new(r"^\w+://(?:www\.)?clyp\.it/(\w{8})").unwrap(),
        dailymotion: Regex::new(
            r"^\w+://(?:(?:www\.)?dailymotion\.com/(?:embed/)?video|dai\.ly)/([A-Za-z0-9]+)[^?]*(.*)",
        )
        .unwrap(),
        gist: Regex::new(r"^\w+://gist\.github\.com/[\w-]+/(\w+)").unwrap(),
        openings_moe: Regex::new(r"^\w+://openings\.moe/\?video=([^.&=]+)").unwrap(),
        pastebin: Regex::new(r"^\w+://(?:\w+\.)?pastebin\.com/(?:([\w.]+)(?:/|\?i=))?(\w+)").unwrap(),
        soundcloud: Regex::new(r"^\w+://(?:www\.)?(?:soundcloud\.com/|snd\.sc/)([\w\-/]+)").unwrap(),
        strawpoll: Regex::new(r"^\w+://(?:www\.)?strawpoll\.me/(?:embed_\d+/)?(\d+(?:/r)?)").unwrap(),
        streamable: Regex::new(r"^\w+://(?:www\.)?streamable\.com/(\w+)").unwrap(),
        twitch: Regex::new(r"^\w+://(?:www\.|secure\.|clips\.|m\.)?twitch\.tv/(\w[^#&?]*)").unwrap(),
        twitter: Regex::new(
            r"^\w+://(?:www\.|mobile\.)?(?:(?:(?:fx|vx)?twitter|(?:fixup|fixv)?x|twittpr|xcancel)\.com|nitter\.\w+\.\w+)/(\w+/status/\d+)",
        )
        .unwrap(),
        vidlii: Regex::new(r"^\w+://(?:www\.)?vidlii\.com/watch\?v=(\w{11})").unwrap(),
        vimeo: Regex::new(r"^\w+://(?:www\.)?vimeo\.com/(\d+)").unwrap(),
        vocaroo: Regex::new(r"^\w+://(?:(?:www\.|old\.)?vocaroo\.com|voca\.ro)/((?:i/)?\w+)").unwrap(),
        youtube: Regex::new(
            r"^\w+://(?:youtu\.be/|[\w.]*youtube[\w.]*/.*(?:v=|\bembed/|\bv/|shorts/|live/|watch/))([\w-]{11})(.*)",
        )
        .unwrap(),
    })
}

/// Matches `href` against 4chan XT's supported embedders in priority order.
pub fn match_embed(href: &str) -> Option<EmbedMatch> {
    let e = embedders();
    if e.audio.is_match(href) {
        return Some(EmbedMatch {
            key: "audio",
            uid: href.to_owned(),
            options: String::new(),
            title_service: None,
            preview: None,
        });
    }
    if e.image.is_match(href) {
        return Some(EmbedMatch {
            key: "image",
            uid: href.to_owned(),
            options: String::new(),
            title_service: None,
            preview: Some(EmbedPreview {
                url: href.to_owned(),
                height: 0,
            }),
        });
    }
    if e.video.is_match(href) {
        return Some(EmbedMatch {
            key: "video",
            uid: href.to_owned(),
            options: String::new(),
            title_service: None,
            preview: None,
        });
    }
    if let Some(c) = e.bitchute.captures(href) {
        return Some(EmbedMatch {
            key: "BitChute",
            uid: c[1].to_owned(),
            options: String::new(),
            title_service: None,
            preview: None,
        });
    }
    if let Some(c) = e.clyp.captures(href) {
        return Some(EmbedMatch {
            key: "Clyp",
            uid: c[1].to_owned(),
            options: String::new(),
            title_service: Some("Clyp"),
            preview: None,
        });
    }
    if let Some(c) = e.dailymotion.captures(href) {
        let uid = c[1].to_owned();
        let preview = EmbedPreview {
            url: format!("https://www.dailymotion.com/thumbnail/video/{uid}"),
            height: 240,
        };
        return Some(EmbedMatch {
            key: "Dailymotion",
            uid,
            options: c.get(2).map_or_else(String::new, |m| m.as_str().to_owned()),
            title_service: Some("Dailymotion"),
            preview: Some(preview),
        });
    }
    if let Some(c) = e.gist.captures(href) {
        return Some(EmbedMatch {
            key: "Gist",
            uid: c[1].to_owned(),
            options: String::new(),
            title_service: Some("Gist"),
            preview: None,
        });
    }
    if let Some(c) = e.openings_moe.captures(href) {
        return Some(EmbedMatch {
            key: "Openings.moe",
            uid: c[1].to_owned(),
            options: String::new(),
            title_service: None,
            preview: None,
        });
    }
    if let Some(c) = e.pastebin.captures(href) {
        // Reject user profile URLs (`/u/...`), matching XT's `(?!u\/)`.
        if c.get(1).is_none_or(|m| m.as_str() != "u") {
            return Some(EmbedMatch {
                key: "Pastebin",
                uid: c[2].to_owned(),
                options: String::new(),
                title_service: None,
                preview: None,
            });
        }
    }
    if let Some(c) = e.soundcloud.captures(href) {
        return Some(EmbedMatch {
            key: "SoundCloud",
            uid: c[1].to_owned(),
            options: String::new(),
            title_service: Some("SoundCloud"),
            preview: None,
        });
    }
    if let Some(c) = e.strawpoll.captures(href) {
        return Some(EmbedMatch {
            key: "StrawPoll",
            uid: c[1].to_owned(),
            options: String::new(),
            title_service: None,
            preview: None,
        });
    }
    if let Some(c) = e.streamable.captures(href) {
        return Some(EmbedMatch {
            key: "Streamable",
            uid: c[1].to_owned(),
            options: String::new(),
            title_service: Some("Streamable"),
            preview: None,
        });
    }
    if let Some(c) = e.twitch.captures(href) {
        return Some(EmbedMatch {
            key: "TwitchTV",
            uid: c[1].to_owned(),
            options: href.to_owned(),
            title_service: None,
            preview: None,
        });
    }
    if let Some(c) = e.twitter.captures(href) {
        return Some(EmbedMatch {
            key: "Twitter",
            uid: c[1].to_owned(),
            options: String::new(),
            title_service: None,
            preview: None,
        });
    }
    if let Some(c) = e.vidlii.captures(href) {
        return Some(EmbedMatch {
            key: "VidLii",
            uid: c[1].to_owned(),
            options: String::new(),
            title_service: None,
            preview: None,
        });
    }
    if let Some(c) = e.vimeo.captures(href) {
        return Some(EmbedMatch {
            key: "Vimeo",
            uid: c[1].to_owned(),
            options: String::new(),
            title_service: Some("Vimeo"),
            preview: None,
        });
    }
    if let Some(c) = e.vocaroo.captures(href) {
        return Some(EmbedMatch {
            key: "Vocaroo",
            uid: c[1].to_owned(),
            options: String::new(),
            title_service: None,
            preview: None,
        });
    }
    if let Some(c) = e.youtube.captures(href) {
        let uid = c[1].to_owned();
        let preview = EmbedPreview {
            url: format!("https://img.youtube.com/vi/{uid}/0.jpg"),
            height: 360,
        };
        return Some(EmbedMatch {
            key: "YouTube",
            uid,
            options: c.get(2).map_or_else(String::new, |m| m.as_str().to_owned()),
            title_service: Some("YouTube"),
            preview: Some(preview),
        });
    }
    None
}

/// Parses YouTube's `t=1h2m3s`, `t=90`, or `start=15` into seconds.
pub fn youtube_start(options: &str) -> Option<u64> {
    static PARAM_RE: OnceLock<Regex> = OnceLock::new();
    static HMS_RE: OnceLock<Regex> = OnceLock::new();
    let param_re = PARAM_RE.get_or_init(|| Regex::new(r"\b(?:star)?t=(\w+)").unwrap());
    let hms_re = HMS_RE.get_or_init(|| Regex::new(r"^(?:(\d+)h)?(?:(\d+)m)?(?:(\d+)s)?$").unwrap());

    let caps = param_re.captures(options)?;
    let v = &caps[1];
    if v.bytes().all(|b| b.is_ascii_digit()) {
        return v.parse::<u64>().ok();
    }
    let hms = hms_re.captures(v)?;
    if hms.get(1).is_none() && hms.get(2).is_none() && hms.get(3).is_none() {
        return None;
    }
    let h = hms
        .get(1)
        .and_then(|m| m.as_str().parse::<u64>().ok())
        .unwrap_or(0);
    let m = hms
        .get(2)
        .and_then(|m| m.as_str().parse::<u64>().ok())
        .unwrap_or(0);
    let s = hms
        .get(3)
        .and_then(|m| m.as_str().parse::<u64>().ok())
        .unwrap_or(0);
    Some(h * 3600 + m * 60 + s)
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Builds the [`EmbedSpec`] for an [`EmbedMatch`].
pub fn embed_spec(m: &EmbedMatch, x_embedder: &str, hostname: &str) -> EmbedSpec {
    let frame = |src: String, allow_fullscreen: bool| EmbedSpec {
        kind: EmbedKind::Iframe,
        src,
        allow_fullscreen,
    };
    let uid = &m.uid;
    match m.key {
        "audio" => EmbedSpec {
            kind: EmbedKind::Audio,
            src: uid.clone(),
            allow_fullscreen: false,
        },
        "image" => EmbedSpec {
            kind: EmbedKind::Image,
            src: uid.clone(),
            allow_fullscreen: false,
        },
        "video" => EmbedSpec {
            kind: EmbedKind::Video,
            src: uid.clone(),
            allow_fullscreen: false,
        },
        "BitChute" => frame(format!("https://www.bitchute.com/embed/{uid}/"), true),
        "Clyp" => frame(format!("https://clyp.it/{uid}/widget"), false),
        "Dailymotion" => {
            static DM_START_RE: OnceLock<Regex> = OnceLock::new();
            let re = DM_START_RE.get_or_init(|| Regex::new(r"[?&]start=(\d+)").unwrap());
            let suffix = re
                .captures(&m.options)
                .map_or_else(String::new, |c| format!("?start={}", &c[1]));
            frame(
                format!("https://www.dailymotion.com/embed/video/{uid}{suffix}"),
                true,
            )
        }
        "Gist" => EmbedSpec {
            kind: EmbedKind::Gist,
            src: uid.clone(),
            allow_fullscreen: false,
        },
        "Openings.moe" => frame(
            format!("https://openings.moe/?video={}", percent_encode(uid)),
            true,
        ),
        "Pastebin" => frame(format!("https://pastebin.com/embed_iframe/{uid}"), false),
        "SoundCloud" => frame(
            format!(
                "https://w.soundcloud.com/player/?visual=true&show_comments=false&url=https%3A%2F%2Fsoundcloud.com%2F{}",
                percent_encode(uid)
            ),
            false,
        ),
        "StrawPoll" => frame(format!("https://www.strawpoll.me/embed_1/{uid}"), false),
        "Streamable" => frame(format!("https://streamable.com/o/{uid}"), true),
        "TwitchTV" => {
            static CLIPS_HOST_RE: OnceLock<Regex> = OnceLock::new();
            static VOD_RE: OnceLock<Regex> = OnceLock::new();
            static TIME_RE: OnceLock<Regex> = OnceLock::new();
            let clips_host = CLIPS_HOST_RE.get_or_init(|| Regex::new(r"^\w+://clips\.").unwrap());
            let vod_re =
                VOD_RE.get_or_init(|| Regex::new(r"(?:^|/)(?:videos?|v)/(\d+)|^(\d+)$").unwrap());
            let time_re = TIME_RE.get_or_init(|| Regex::new(r"[?&]t=(\w+)").unwrap());
            let parent = percent_encode(if hostname.is_empty() {
                "localhost"
            } else {
                hostname
            });
            if uid.contains("/clip/") || clips_host.is_match(&m.options) {
                let name = uid.rsplit('/').next().unwrap_or(uid);
                return frame(
                    format!(
                        "https://clips.twitch.tv/embed?clip={}&parent={parent}",
                        percent_encode(name)
                    ),
                    true,
                );
            }
            let base = if let Some(c) = vod_re.captures(uid) {
                let id = c.get(1).or_else(|| c.get(2)).unwrap().as_str();
                format!("https://player.twitch.tv/?video=v{id}")
            } else {
                let chan = uid.split('/').next().unwrap_or(uid);
                format!("https://player.twitch.tv/?channel={}", percent_encode(chan))
            };
            let time_suffix = time_re
                .captures(&m.options)
                .map_or_else(String::new, |c| format!("&time={}", &c[1]));
            frame(
                format!("{base}&autoplay=false&parent={parent}{time_suffix}"),
                true,
            )
        }
        "Twitter" => {
            if x_embedder == "tf" {
                let full = format!("https://twitter.com/{uid}");
                frame(
                    format!("https://twitframe.com/show?url={}", percent_encode(&full)),
                    false,
                )
            } else {
                EmbedSpec {
                    kind: EmbedKind::Tweet,
                    src: uid.clone(),
                    allow_fullscreen: false,
                }
            }
        }
        "VidLii" => frame(format!("https://www.vidlii.com/embed?v={uid}&a=0"), true),
        "Vimeo" => frame(
            format!("https://player.vimeo.com/video/{uid}?wmode=opaque"),
            true,
        ),
        "Vocaroo" => {
            let clean = uid.strip_prefix("i/").unwrap_or(uid);
            frame(
                format!("https://vocaroo.com/embed/{clean}?autoplay=0"),
                false,
            )
        }
        "YouTube" => {
            let start =
                youtube_start(&m.options).map_or_else(String::new, |s| format!("&start={s}"));
            frame(
                format!("https://www.youtube.com/embed/{uid}?rel=0&wmode=opaque{start}"),
                true,
            )
        }
        _ => frame(uid.clone(), true),
    }
}

/// XT's text for a link title that could not be fetched.
pub fn title_error_text(status: u16) -> String {
    match status {
        404 => "Not Found".to_owned(),
        401 | 403 => "Forbidden or Private".to_owned(),
        other => format!("{other}'d"),
    }
}

// ---------------------------------------------------------------------------
// Archive & 4chan URL classification (`archive_links.ts`)
// ---------------------------------------------------------------------------

const ARCHIVE_DOMAINS: &[&str] = &[
    "desuarchive.org",
    "4plebs.org",
    "b4k.co",
    "b4k.dev",
    "thebarchive.com",
    "archived.moe",
    "archiveofsins.com",
    "palanq.win",
    "warosu.org",
    "rbt.asia",
    "fireden.net",
    "yuki.la",
    "4archive.org",
    "tokyochronos.net",
];

const CHAN_DOMAINS: &[&str] = &["4chan.org", "4channel.org"];

/// Classification of a clicked 4chan or archive URL for in-app navigation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ParsedArchiveUrl {
    Thread {
        board: String,
        thread_no: u64,
        post_no: Option<u64>,
        is_archive: bool,
        url: String,
    },
    Post {
        board: String,
        post_no: u64,
        is_archive: bool,
        url: String,
    },
    Page {
        board: Option<String>,
        is_archive: bool,
        url: String,
    },
}

fn matches_domain(host: &str, domains: &[&str]) -> bool {
    domains
        .iter()
        .any(|&d| host == d || host.ends_with(&format!(".{d}")))
}

fn parse_post_hash(fragment: Option<&str>) -> Option<u64> {
    let frag = fragment?.trim();
    let digits = frag
        .strip_prefix('p')
        .or_else(|| frag.strip_prefix('P'))
        .or_else(|| frag.strip_prefix('q'))
        .or_else(|| frag.strip_prefix('Q'))
        .unwrap_or(frag);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u64>().ok().filter(|&n| n > 0)
}

/// Classifies a clicked URL if it points to a known 4chan archive or a 4chan thread.
/// Returns `None` for unrelated external URLs.
pub fn parse_archive_or_chan_url(raw_url: &str) -> Option<ParsedArchiveUrl> {
    static CHAN_THREAD_RE: OnceLock<Regex> = OnceLock::new();
    static ARCHIVE_THREAD_RE: OnceLock<Regex> = OnceLock::new();
    static ARCHIVE_POST_RE: OnceLock<Regex> = OnceLock::new();
    static ARCHIVE_BOARD_RE: OnceLock<Regex> = OnceLock::new();

    let url = Url::parse(raw_url.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    let is_archive = matches_domain(&host, ARCHIVE_DOMAINS);
    let is_chan = !is_archive && matches_domain(&host, CHAN_DOMAINS);
    if !is_archive && !is_chan {
        return None;
    }

    let path = url.path();
    let url_str = url.as_str().to_owned();

    if is_chan {
        if host != "boards.4chan.org" && host != "boards.4channel.org" {
            return None;
        }
        let re = CHAN_THREAD_RE
            .get_or_init(|| Regex::new(r"(?i)^/([a-z0-9]+)/thread/(\d+)(?:/.*)?$").unwrap());
        let caps = re.captures(path)?;
        let thread_no = caps[2].parse::<u64>().ok().filter(|&n| n > 0)?;
        let post_no = parse_post_hash(url.fragment()).filter(|&p| p != thread_no);
        return Some(ParsedArchiveUrl::Thread {
            board: caps[1].to_ascii_lowercase(),
            thread_no,
            post_no,
            is_archive: false,
            url: url_str,
        });
    }

    let thread_re = ARCHIVE_THREAD_RE
        .get_or_init(|| Regex::new(r"(?i)^/(?:board/)?([a-z0-9]+)/thread/(\d+)(?:/.*)?$").unwrap());
    if let Some(caps) = thread_re.captures(path)
        && let Ok(thread_no) = caps[2].parse::<u64>()
        && thread_no > 0
    {
        let post_no = parse_post_hash(url.fragment()).filter(|&p| p != thread_no);
        return Some(ParsedArchiveUrl::Thread {
            board: caps[1].to_ascii_lowercase(),
            thread_no,
            post_no,
            is_archive: true,
            url: url_str,
        });
    }

    let post_re =
        ARCHIVE_POST_RE.get_or_init(|| Regex::new(r"(?i)^/([a-z0-9]+)/post/(\d+)/?$").unwrap());
    if let Some(caps) = post_re.captures(path)
        && let Ok(post_no) = caps[2].parse::<u64>()
        && post_no > 0
    {
        return Some(ParsedArchiveUrl::Post {
            board: caps[1].to_ascii_lowercase(),
            post_no,
            is_archive: true,
            url: url_str,
        });
    }

    let board_re =
        ARCHIVE_BOARD_RE.get_or_init(|| Regex::new(r"(?i)^/([a-z0-9]+)(?:/|$)").unwrap());
    let board = board_re.captures(path).map(|c| c[1].to_ascii_lowercase());
    Some(ParsedArchiveUrl::Page {
        board,
        is_archive: true,
        url: url_str,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hrefs(text: &str) -> Vec<String> {
        find_links(text).into_iter().map(|l| l.href).collect()
    }

    #[test]
    fn linkify_schemes_domains_ips_emails_and_non_links() {
        assert_eq!(
            hrefs("see https://example.com/a?b=1#c now"),
            vec!["https://example.com/a?b=1#c"]
        );
        assert_eq!(
            hrefs("www.youtube.com/watch?v=dQw4w9WgXcQ"),
            vec!["http://www.youtube.com/watch?v=dQw4w9WgXcQ"]
        );
        assert_eq!(hrefs("go to example.org"), vec!["http://example.org"]);
        assert_eq!(hrefs("pomf.moe/abc.webm"), vec!["http://pomf.moe/abc.webm"]);
        assert_eq!(hrefs("10.0.0.1:8080/x"), vec!["http://10.0.0.1:8080/x"]);
        assert_eq!(hrefs("mail me@example.com"), vec!["mailto:me@example.com"]);
        assert_eq!(
            hrefs("magnet:?xt=urn:btih:abc"),
            vec!["magnet:?xt=urn:btih:abc"]
        );
        assert_eq!(
            hrefs("ftp://files.example.com/x"),
            vec!["ftp://files.example.com/x"]
        );

        assert!(hrefs("file.png and e.g. this, i.e. that").is_empty());
        assert!(hrefs(">>123456 >implying").is_empty());
        assert!(hrefs("http:// alone").is_empty());
        assert!(hrefs("version 1.2.3 released").is_empty());
        assert!(!looks_like_link("hello"));
    }

    #[test]
    fn linkify_punctuation_brackets_offsets_and_line_breaks() {
        assert_eq!(
            hrefs("(see example.com/page)."),
            vec!["http://example.com/page"]
        );
        assert_eq!(
            hrefs("https://en.wikipedia.org/wiki/Foo_(bar), ok"),
            vec!["https://en.wikipedia.org/wiki/Foo_(bar)"]
        );
        assert_eq!(trim_link("example.com/a]"), "example.com/a");
        assert_eq!(trim_link("example.com/[a]"), "example.com/[a]");
        assert_eq!(
            hrefs(r#""https://example.com/q""#),
            vec!["https://example.com/q"]
        );

        let text = "a https://x.com/y b";
        let links = find_links(text);
        assert_eq!(&text[links[0].start..links[0].end], "https://x.com/y");

        let broken = "look https://example.com\n/some/long/path end";
        let bl = find_links(broken);
        assert_eq!(bl[0].href, "https://example.com/some/long/path");
        assert_eq!(
            &broken[bl[0].start..bl[0].end],
            "https://example.com\n/some/long/path"
        );
        assert_eq!(
            hrefs("https://example.com\nnext line"),
            vec!["https://example.com"]
        );

        assert_eq!(link_href("example.com"), "http://example.com");
        assert_eq!(link_href("https://example.com"), "https://example.com");
        assert_eq!(link_href("a@b.com"), "mailto:a@b.com");
        assert_eq!(link_href("mailto:a@b.com"), "mailto:a@b.com");
    }

    #[test]
    fn embeds_match_services_specs_and_youtube_start() {
        let m = |href: &str| match_embed(href).map(|r| (r.key, r.uid));
        assert_eq!(
            m("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=1m30s"),
            Some(("YouTube", "dQw4w9WgXcQ".into()))
        );
        assert_eq!(
            m("https://youtu.be/dQw4w9WgXcQ"),
            Some(("YouTube", "dQw4w9WgXcQ".into()))
        );
        assert_eq!(
            m("https://www.youtube.com/shorts/dQw4w9WgXcQ"),
            Some(("YouTube", "dQw4w9WgXcQ".into()))
        );
        assert_eq!(
            m("https://vimeo.com/76979871"),
            Some(("Vimeo", "76979871".into()))
        );
        assert_eq!(
            m("https://soundcloud.com/artist/track"),
            Some(("SoundCloud", "artist/track".into()))
        );
        assert_eq!(
            m("https://streamable.com/abc12"),
            Some(("Streamable", "abc12".into()))
        );
        assert_eq!(
            m("https://www.twitch.tv/somechannel"),
            Some(("TwitchTV", "somechannel".into()))
        );
        assert_eq!(
            m("https://x.com/jack/status/20"),
            Some(("Twitter", "jack/status/20".into()))
        );
        assert_eq!(
            m("https://fxtwitter.com/jack/status/20"),
            Some(("Twitter", "jack/status/20".into()))
        );
        assert_eq!(
            m("https://gist.github.com/user/abc123"),
            Some(("Gist", "abc123".into()))
        );
        assert_eq!(
            m("https://www.dailymotion.com/video/x7tgad0"),
            Some(("Dailymotion", "x7tgad0".into()))
        );
        assert_eq!(
            m("https://vocaroo.com/i/s1abc"),
            Some(("Vocaroo", "i/s1abc".into()))
        );
        assert_eq!(
            m("https://pastebin.com/AbCd1234"),
            Some(("Pastebin", "AbCd1234".into()))
        );
        assert_eq!(m("https://pastebin.com/u/someone"), None);
        assert_eq!(
            m("https://example.com/pic.png"),
            Some(("image", "https://example.com/pic.png".into()))
        );
        assert_eq!(
            m("https://example.com/clip.webm?x=1"),
            Some(("video", "https://example.com/clip.webm?x=1".into()))
        );
        assert_eq!(
            m("https://example.com/song.mp3"),
            Some(("audio", "https://example.com/song.mp3".into()))
        );
        assert_eq!(m("https://example.com/page"), None);

        assert_eq!(youtube_start("&t=90"), Some(90));
        assert_eq!(youtube_start("?t=1h2m3s"), Some(3723));
        assert_eq!(youtube_start("?t=2m"), Some(120));
        assert_eq!(youtube_start("&start=15"), Some(15));
        assert_eq!(youtube_start(""), None);

        let spec =
            |href: &str, xe: &str| embed_spec(&match_embed(href).unwrap(), xe, "tauri.localhost");
        assert_eq!(
            spec("https://youtu.be/dQw4w9WgXcQ?t=90", "fxt").src,
            "https://www.youtube.com/embed/dQw4w9WgXcQ?rel=0&wmode=opaque&start=90"
        );
        assert_eq!(
            spec("https://clips.twitch.tv/FunnyClip", "fxt").src,
            "https://clips.twitch.tv/embed?clip=FunnyClip&parent=tauri.localhost"
        );
        assert_eq!(
            spec("https://x.com/jack/status/20", "fxt").kind,
            EmbedKind::Tweet
        );
        assert_eq!(
            spec("https://x.com/jack/status/20", "tf").src,
            "https://twitframe.com/show?url=https%3A%2F%2Ftwitter.com%2Fjack%2Fstatus%2F20"
        );

        assert_eq!(title_error_text(404), "Not Found");
        assert_eq!(title_error_text(403), "Forbidden or Private");
        assert_eq!(title_error_text(500), "500'd");
    }

    #[test]
    fn archive_and_chan_url_classification() {
        assert_eq!(
            parse_archive_or_chan_url("https://desuarchive.org/g/thread/123456/"),
            Some(ParsedArchiveUrl::Thread {
                board: "g".into(),
                thread_no: 123_456,
                post_no: None,
                is_archive: true,
                url: "https://desuarchive.org/g/thread/123456/".into(),
            })
        );
        assert_eq!(
            parse_archive_or_chan_url("https://archive.4plebs.org/pol/thread/999/#1005"),
            Some(ParsedArchiveUrl::Thread {
                board: "pol".into(),
                thread_no: 999,
                post_no: Some(1005),
                is_archive: true,
                url: "https://archive.4plebs.org/pol/thread/999/#1005".into(),
            })
        );
        assert_eq!(
            parse_archive_or_chan_url("https://arch.b4k.co/v/thread/777/#q780"),
            Some(ParsedArchiveUrl::Thread {
                board: "v".into(),
                thread_no: 777,
                post_no: Some(780),
                is_archive: true,
                url: "https://arch.b4k.co/v/thread/777/#q780".into(),
            })
        );
        assert_eq!(
            parse_archive_or_chan_url("https://4archive.org/board/g/thread/1234"),
            Some(ParsedArchiveUrl::Thread {
                board: "g".into(),
                thread_no: 1234,
                post_no: None,
                is_archive: true,
                url: "https://4archive.org/board/g/thread/1234".into(),
            })
        );
        assert_eq!(
            parse_archive_or_chan_url("https://desuarchive.org/g/post/88888/"),
            Some(ParsedArchiveUrl::Post {
                board: "g".into(),
                post_no: 88_888,
                is_archive: true,
                url: "https://desuarchive.org/g/post/88888/".into(),
            })
        );
        assert_eq!(
            parse_archive_or_chan_url("https://desuarchive.org/g/search/text/linux/"),
            Some(ParsedArchiveUrl::Page {
                board: Some("g".into()),
                is_archive: true,
                url: "https://desuarchive.org/g/search/text/linux/".into(),
            })
        );
        assert_eq!(
            parse_archive_or_chan_url("https://boards.4chan.org/g/thread/1000/some-slug#p1020"),
            Some(ParsedArchiveUrl::Thread {
                board: "g".into(),
                thread_no: 1000,
                post_no: Some(1020),
                is_archive: false,
                url: "https://boards.4chan.org/g/thread/1000/some-slug#p1020".into(),
            })
        );
        assert_eq!(
            parse_archive_or_chan_url("https://boards.4chan.org/g/thread/1000#p1000"),
            Some(ParsedArchiveUrl::Thread {
                board: "g".into(),
                thread_no: 1000,
                post_no: None,
                is_archive: false,
                url: "https://boards.4chan.org/g/thread/1000#p1000".into(),
            })
        );
        assert_eq!(
            parse_archive_or_chan_url("https://www.4chan.org/rules"),
            None
        );
        assert_eq!(
            parse_archive_or_chan_url("https://i.4cdn.org/g/12345.png"),
            None
        );
        assert_eq!(
            parse_archive_or_chan_url("https://example.com/g/thread/123"),
            None
        );
        assert_eq!(
            parse_archive_or_chan_url("https://evil-desuarchive.org/g/thread/123"),
            None
        );
        assert_eq!(parse_archive_or_chan_url("javascript:alert(1)"), None);
    }
}
