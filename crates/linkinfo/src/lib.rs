//! Link titles and embed data for linkified URLs (4chan XT's Linkification section).
//!
//! The front end recognises links to supported services (YouTube, Vimeo, SoundCloud, …) and
//! asks for their title, a GitHub gist's text or an X post through FxTwitter. This crate
//! builds the API URL for each service from the id the front end extracted (never from a
//! URL it was handed), fetches it with a small per-host rate limit, and parses the answer.
//! Parsing is pure so it is tested without the network; caching lives in the app crate.

pub mod public_net;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::{Mutex, Semaphore};
use url::Url;

#[derive(Debug, Error)]
pub enum LinkInfoError {
    #[error("unsupported service: {0}")]
    UnsupportedService(String),
    #[error("invalid id: {0}")]
    InvalidId(String),
    #[error("invalid endpoint: {0}")]
    InvalidEndpoint(String),
    #[error("request failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("HTTP {0}")]
    Status(u16),
    #[error("unexpected response: {0}")]
    Parse(String),
}

/// Services whose title 4chan XT fetches (`title` entries of XT's embedder list).
pub const TITLE_SERVICES: &[&str] = &[
    "Clyp",
    "Dailymotion",
    "Gist",
    "SoundCloud",
    "Streamable",
    "Vimeo",
    "YouTube",
];

/// Result of a title lookup: the title, or the HTTP status that explains its absence
/// (XT shows "Not Found" for 404, "Forbidden or Private" for 401/403, "{status}'d" otherwise).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TitleOutcome {
    pub title: Option<String>,
    pub status: u16,
}

/// True for ids the front end may send: letters, digits, `_`, `-`, `.` and inner `/`.
/// Keeps an id from adding query parameters, hosts or `..` to the API URL.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && !id.starts_with('/')
        && !id.contains("..")
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '/' | '.'))
}

/// The API URL XT uses for a service's title, built from the id.
pub fn title_api_url(service: &str, uid: &str) -> Result<String, LinkInfoError> {
    if !valid_id(uid) {
        return Err(LinkInfoError::InvalidId(uid.to_owned()));
    }
    let with_query = |base: &str, pairs: &[(&str, String)]| -> String {
        let mut u = Url::parse(base).expect("static base URL");
        {
            let mut q = u.query_pairs_mut();
            for (k, v) in pairs {
                q.append_pair(k, v);
            }
        }
        u.into()
    };
    let simple = |s: &str| !s.contains('/');
    let url = match service {
        "YouTube" if simple(uid) => with_query(
            "https://www.youtube.com/oembed",
            &[
                ("url", format!("https://www.youtube.com/watch?v={uid}")),
                ("format", "json".into()),
            ],
        ),
        "Vimeo" if simple(uid) => with_query(
            "https://vimeo.com/api/oembed.json",
            &[("url", format!("https://vimeo.com/{uid}"))],
        ),
        "SoundCloud" => with_query(
            "https://soundcloud.com/oembed",
            &[
                ("format", "json".into()),
                ("url", format!("https://soundcloud.com/{uid}")),
            ],
        ),
        "Streamable" if simple(uid) => with_query(
            "https://api.streamable.com/oembed",
            &[("url", format!("https://streamable.com/{uid}"))],
        ),
        "Clyp" if simple(uid) => with_query(
            "https://api.clyp.it/oembed",
            &[("url", format!("https://clyp.it/{uid}"))],
        ),
        "Dailymotion" if simple(uid) => format!("https://api.dailymotion.com/video/{uid}"),
        "Gist" if simple(uid) => gist_api_url(uid)?,
        _ if TITLE_SERVICES.contains(&service) => {
            return Err(LinkInfoError::InvalidId(uid.to_owned()));
        }
        _ => return Err(LinkInfoError::UnsupportedService(service.to_owned())),
    };
    Ok(url)
}

/// Title from an API answer. Non-2xx statuses give no title; a 2xx answer without one
/// counts as a 404 (XT: "Not Found").
pub fn parse_title(service: &str, status: u16, body: &str) -> TitleOutcome {
    if !(200..300).contains(&status) {
        return TitleOutcome {
            title: None,
            status,
        };
    }
    let Ok(json) = serde_json::from_str::<Value>(body) else {
        return TitleOutcome {
            title: None,
            status: 404,
        };
    };
    // YouTube's oEmbed has answered errors as `{"error": "404 Not Found"}` with a 200.
    if let Some(err) = json.get("error").and_then(Value::as_str) {
        let code = err
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|d| d.parse::<u16>().ok())
            .unwrap_or(404);
        return TitleOutcome {
            title: None,
            status: code,
        };
    }
    let title = if service == "Gist" {
        json.get("files")
            .and_then(Value::as_object)
            .and_then(|files| files.keys().next().cloned())
    } else {
        json.get("title").and_then(Value::as_str).map(str::to_owned)
    };
    match title.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty()) {
        Some(t) => TitleOutcome {
            title: Some(t),
            status,
        },
        None => TitleOutcome {
            title: None,
            status: 404,
        },
    }
}

// ---------------------------------------------------------------------------
// GitHub gists
// ---------------------------------------------------------------------------

/// The first file of a gist, which XT shows as a `<pre class="prettyprint">`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GistFile {
    pub filename: String,
    pub content: String,
}

pub fn gist_api_url(uid: &str) -> Result<String, LinkInfoError> {
    if !valid_id(uid) || uid.contains('/') {
        return Err(LinkInfoError::InvalidId(uid.to_owned()));
    }
    Ok(format!("https://api.github.com/gists/{uid}"))
}

pub fn parse_gist(body: &str) -> Result<GistFile, LinkInfoError> {
    let json: Value =
        serde_json::from_str(body).map_err(|e| LinkInfoError::Parse(e.to_string()))?;
    let files = json
        .get("files")
        .and_then(Value::as_object)
        .ok_or_else(|| LinkInfoError::Parse("no files".into()))?;
    let (name, file) = files
        .iter()
        .next()
        .ok_or_else(|| LinkInfoError::Parse("empty gist".into()))?;
    let content = file
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    Ok(GistFile {
        filename: name.clone(),
        content,
    })
}

// ---------------------------------------------------------------------------
// X posts through FxTwitter (XT `XEmbedder` = "fxt")
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TweetAuthor {
    pub name: String,
    pub screen_name: String,
    pub avatar_url: String,
    pub url: String,
    pub description: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TweetMedia {
    /// `photo`, `video` or `gif`.
    pub kind: String,
    pub url: String,
    pub thumbnail_url: String,
    pub alt_text: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TweetPollChoice {
    pub label: String,
    pub percentage: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TweetTranslation {
    pub text: String,
    pub source_lang: String,
    pub source_lang_en: String,
    pub target_lang: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Tweet {
    pub url: String,
    pub text: String,
    pub lang: String,
    pub created_at: String,
    pub author: TweetAuthor,
    pub media: Vec<TweetMedia>,
    pub poll: Vec<TweetPollChoice>,
    pub poll_total_votes: u64,
    pub community_note: Option<String>,
    pub quote: Option<Box<Tweet>>,
    /// Screen name and status id of the post this one answers, for the reply chain.
    pub replying_to: Option<String>,
    pub replying_to_status: Option<String>,
    pub replies: u64,
    pub retweets: u64,
    pub likes: u64,
    pub translation: Option<TweetTranslation>,
}

/// True for `user/status/123` paths (XT's Twitter embedder uid).
pub fn valid_status_path(path: &str) -> bool {
    let mut parts = path.split('/');
    let (Some(user), Some(status), Some(id), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    !user.is_empty()
        && user.len() <= 50
        && user.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && status == "status"
        && !id.is_empty()
        && id.len() <= 25
        && id.chars().all(|c| c.is_ascii_digit())
}

/// `{endpoint}/{user}/status/{id}[/{lang}]`, the endpoint being XT's `fxtUrl`.
pub fn fxtwitter_url(endpoint: &str, path: &str, lang: &str) -> Result<String, LinkInfoError> {
    if !valid_status_path(path) {
        return Err(LinkInfoError::InvalidId(path.to_owned()));
    }
    let base = endpoint.trim().trim_end_matches('/');
    let parsed = Url::parse(base).map_err(|_| LinkInfoError::InvalidEndpoint(base.to_owned()))?;
    if !public_net::url_allowed(&parsed, public_net::is_public_ip) || parsed.query().is_some() {
        return Err(LinkInfoError::InvalidEndpoint(base.to_owned()));
    }
    let lang = lang.trim();
    let suffix = if !lang.is_empty()
        && lang.len() <= 8
        && lang.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        format!("/{lang}")
    } else {
        String::new()
    };
    Ok(format!("{base}/{path}{suffix}"))
}

fn s(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn n(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

fn opt_s(v: &Value, key: &str) -> Option<String> {
    match v.get(key) {
        Some(Value::String(x)) if !x.is_empty() => Some(x.clone()),
        Some(Value::Number(x)) => Some(x.to_string()),
        _ => None,
    }
}

fn tweet_from_json(t: &Value, depth: u8) -> Tweet {
    let author = t.get("author").cloned().unwrap_or(Value::Null);
    let media = t
        .get("media")
        .and_then(|m| m.get("all"))
        .and_then(Value::as_array)
        .map(|all| {
            all.iter()
                .map(|m| TweetMedia {
                    kind: s(m, "type"),
                    url: s(m, "url"),
                    thumbnail_url: s(m, "thumbnail_url"),
                    alt_text: s(m, "altText"),
                    width: n(m, "width") as u32,
                    height: n(m, "height") as u32,
                })
                .filter(|m| !m.url.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let poll = t.get("poll");
    let poll_choices = poll
        .and_then(|p| p.get("choices"))
        .and_then(Value::as_array)
        .map(|cs| {
            cs.iter()
                .map(|c| TweetPollChoice {
                    label: s(c, "label"),
                    percentage: c.get("percentage").and_then(Value::as_f64).unwrap_or(0.0),
                })
                .collect()
        })
        .unwrap_or_default();
    let translation = t.get("translation").and_then(|tr| {
        let text = s(tr, "text");
        (!text.is_empty()).then(|| TweetTranslation {
            text,
            source_lang: s(tr, "source_lang"),
            source_lang_en: s(tr, "source_lang_en"),
            target_lang: s(tr, "target_lang"),
        })
    });
    let quote = if depth < 2 {
        t.get("quote")
            .filter(|q| q.is_object())
            .map(|q| Box::new(tweet_from_json(q, depth + 1)))
    } else {
        None
    };
    Tweet {
        url: s(t, "url"),
        text: s(t, "text"),
        lang: s(t, "lang"),
        created_at: s(t, "created_at"),
        author: TweetAuthor {
            name: s(&author, "name"),
            screen_name: s(&author, "screen_name"),
            avatar_url: s(&author, "avatar_url"),
            url: s(&author, "url"),
            description: s(&author, "description"),
        },
        media,
        poll: poll_choices,
        poll_total_votes: poll.map(|p| n(p, "total_votes")).unwrap_or(0),
        community_note: t
            .get("community_note")
            .map(|c| s(c, "text"))
            .filter(|x| !x.is_empty()),
        quote,
        replying_to: opt_s(t, "replying_to"),
        replying_to_status: opt_s(t, "replying_to_status"),
        replies: n(t, "replies"),
        retweets: n(t, "retweets"),
        likes: n(t, "likes"),
        translation,
    }
}

/// The `tweet` object of an FxTwitter API answer.
pub fn parse_fxtwitter(status: u16, body: &str) -> Result<Tweet, LinkInfoError> {
    if status == 404 {
        return Err(LinkInfoError::Status(404));
    }
    let json: Value =
        serde_json::from_str(body).map_err(|e| LinkInfoError::Parse(e.to_string()))?;
    let code = json
        .get("code")
        .and_then(Value::as_u64)
        .unwrap_or(status as u64);
    if code == 404 || !(200..300).contains(&status) {
        return Err(LinkInfoError::Status(if code == 404 {
            404
        } else {
            status
        }));
    }
    let tweet = json
        .get("tweet")
        .filter(|t| t.is_object())
        .ok_or_else(|| LinkInfoError::Parse("no tweet".into()))?;
    Ok(tweet_from_json(tweet, 0))
}

// ---------------------------------------------------------------------------
// Client
// ---------------------------------------------------------------------------

/// Time between two requests to one host.
const HOST_SPACING: Duration = Duration::from_millis(300);
/// Requests in flight at once, all hosts together.
const MAX_IN_FLIGHT: usize = 4;

/// HTTP client with a per-host rate limit, shared by every link lookup.
#[derive(Clone)]
pub struct LinkClient {
    http: reqwest::Client,
    /// For endpoints that come from settings: public addresses only.
    guarded: reqwest::Client,
    permits: Arc<Semaphore>,
    last_by_host: Arc<Mutex<HashMap<String, Instant>>>,
}

impl LinkClient {
    pub fn new() -> Result<Self, LinkInfoError> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("phoenix/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::limited(3))
            .build()?;
        let guarded = public_net::client_builder(public_net::is_public_ip)
            .user_agent(concat!("phoenix/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(15))
            .build()?;
        Ok(Self {
            http,
            guarded,
            permits: Arc::new(Semaphore::new(MAX_IN_FLIGHT)),
            last_by_host: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// GET `url` within the rate limit; returns the status and body (bodies over 2 MiB fail).
    pub async fn get(&self, url: &str) -> Result<(u16, String), LinkInfoError> {
        self.get_with(&self.http, url).await
    }

    async fn get_with(
        &self,
        http: &reqwest::Client,
        url: &str,
    ) -> Result<(u16, String), LinkInfoError> {
        let parsed = Url::parse(url).map_err(|_| LinkInfoError::InvalidEndpoint(url.to_owned()))?;
        let host = parsed.host_str().unwrap_or_default().to_owned();
        let _permit = self
            .permits
            .acquire()
            .await
            .expect("semaphore never closed");
        let wait = {
            let mut last = self.last_by_host.lock().await;
            let now = Instant::now();
            let next = last
                .get(&host)
                .map(|t| (*t + HOST_SPACING).max(now))
                .unwrap_or(now);
            last.insert(host, next);
            next - now
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
        let resp = http
            .get(parsed)
            .header("Accept", "application/json")
            .send()
            .await?;
        let status = resp.status().as_u16();
        if resp.content_length().is_some_and(|l| l > 2 * 1024 * 1024) {
            return Err(LinkInfoError::Parse("response too large".into()));
        }
        let body = resp.text().await?;
        Ok((status, body))
    }

    pub async fn title(&self, service: &str, uid: &str) -> Result<TitleOutcome, LinkInfoError> {
        let url = title_api_url(service, uid)?;
        let (status, body) = self.get(&url).await?;
        Ok(parse_title(service, status, &body))
    }

    pub async fn gist(&self, uid: &str) -> Result<GistFile, LinkInfoError> {
        let (status, body) = self.get(&gist_api_url(uid)?).await?;
        if !(200..300).contains(&status) {
            return Err(LinkInfoError::Status(status));
        }
        parse_gist(&body)
    }

    pub async fn tweet(
        &self,
        endpoint: &str,
        path: &str,
        lang: &str,
    ) -> Result<Tweet, LinkInfoError> {
        let (status, body) = self
            .get_with(&self.guarded, &fxtwitter_url(endpoint, path, lang)?)
            .await?;
        parse_fxtwitter(status, &body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_validated() {
        assert!(valid_id("dQw4w9WgXcQ"));
        assert!(valid_id("artist/track-name"));
        assert!(!valid_id(""));
        assert!(!valid_id("a?b=c"));
        assert!(!valid_id("../x"));
        assert!(!valid_id("/abs"));
        assert!(!valid_id("a b"));
        assert!(!valid_id("evil.com#"));
    }

    #[test]
    fn title_urls_match_xt() {
        assert_eq!(
            title_api_url("YouTube", "dQw4w9WgXcQ").unwrap(),
            "https://www.youtube.com/oembed?url=https%3A%2F%2Fwww.youtube.com%2Fwatch%3Fv%3DdQw4w9WgXcQ&format=json"
        );
        assert_eq!(
            title_api_url("Vimeo", "76979871").unwrap(),
            "https://vimeo.com/api/oembed.json?url=https%3A%2F%2Fvimeo.com%2F76979871"
        );
        assert_eq!(
            title_api_url("SoundCloud", "artist/track").unwrap(),
            "https://soundcloud.com/oembed?format=json&url=https%3A%2F%2Fsoundcloud.com%2Fartist%2Ftrack"
        );
        assert_eq!(
            title_api_url("Dailymotion", "x7tgad0").unwrap(),
            "https://api.dailymotion.com/video/x7tgad0"
        );
        assert_eq!(
            title_api_url("Gist", "abc123").unwrap(),
            "https://api.github.com/gists/abc123"
        );
        assert!(matches!(
            title_api_url("Vine", "x"),
            Err(LinkInfoError::UnsupportedService(_))
        ));
        assert!(matches!(
            title_api_url("YouTube", "a/b"),
            Err(LinkInfoError::InvalidId(_))
        ));
    }

    #[test]
    fn oembed_title_is_parsed() {
        let body = r#"{"title":"Rick Astley - Never Gonna Give You Up","author_name":"Rick Astley","type":"video"}"#;
        assert_eq!(
            parse_title("YouTube", 200, body),
            TitleOutcome {
                title: Some("Rick Astley - Never Gonna Give You Up".into()),
                status: 200
            }
        );
    }

    #[test]
    fn title_errors_keep_the_status() {
        assert_eq!(parse_title("YouTube", 404, "Not Found").status, 404);
        assert_eq!(parse_title("YouTube", 401, "Unauthorized").status, 401);
        assert_eq!(
            parse_title("YouTube", 200, r#"{"error":"403 Forbidden"}"#),
            TitleOutcome {
                title: None,
                status: 403
            }
        );
        // Not JSON, or JSON without a title: treated as not found.
        assert_eq!(parse_title("Vimeo", 200, "<html>").status, 404);
        assert_eq!(parse_title("Vimeo", 200, r#"{"title":"  "}"#).status, 404);
    }

    #[test]
    fn gist_title_and_content() {
        let body = r#"{"id":"abc","files":{"hello.rs":{"filename":"hello.rs","content":"fn main() {}"},"z.txt":{"content":"z"}}}"#;
        assert_eq!(
            parse_title("Gist", 200, body).title.as_deref(),
            Some("hello.rs")
        );
        let g = parse_gist(body).unwrap();
        assert_eq!(g.filename, "hello.rs");
        assert_eq!(g.content, "fn main() {}");
        assert!(parse_gist(r#"{"files":{}}"#).is_err());
    }

    #[test]
    fn fxtwitter_urls() {
        assert_eq!(
            fxtwitter_url("https://api.fxtwitter.com/", "jack/status/20", "").unwrap(),
            "https://api.fxtwitter.com/jack/status/20"
        );
        assert_eq!(
            fxtwitter_url("https://api.fxtwitter.com", "jack/status/20", "en").unwrap(),
            "https://api.fxtwitter.com/jack/status/20/en"
        );
        assert!(fxtwitter_url("https://api.fxtwitter.com", "jack/status/x", "").is_err());
        assert!(fxtwitter_url("https://api.fxtwitter.com", "../status/1", "").is_err());
        assert!(fxtwitter_url("file:///etc", "jack/status/20", "").is_err());
        assert!(fxtwitter_url("https://x.test/?a=1", "jack/status/20", "").is_err());
    }

    #[test]
    fn fxtwitter_answer_is_parsed() {
        let body = r#"{"code":200,"message":"OK","tweet":{
            "url":"https://x.com/jack/status/20","text":"just setting up my twttr","lang":"en",
            "created_at":"Tue Mar 21 20:50:14 +0000 2006","replies":1000,"retweets":120000,"likes":300000,
            "author":{"name":"jack","screen_name":"jack","avatar_url":"https://pbs.twimg.com/a.jpg","url":"https://x.com/jack"},
            "media":{"all":[{"type":"photo","url":"https://pbs.twimg.com/m.jpg","width":1200,"height":800,"altText":"alt"}]},
            "poll":{"choices":[{"label":"yes","percentage":60.5},{"label":"no","percentage":39.5}],"total_votes":200},
            "quote":{"url":"https://x.com/b/status/1","text":"quoted","author":{"name":"B","screen_name":"b"}},
            "replying_to":"someone","replying_to_status":"19",
            "translation":{"text":"bonjour","source_lang":"en","source_lang_en":"English","target_lang":"fr"}
        }}"#;
        let t = parse_fxtwitter(200, body).unwrap();
        assert_eq!(t.author.screen_name, "jack");
        assert_eq!(t.text, "just setting up my twttr");
        assert_eq!(t.likes, 300000);
        assert_eq!(t.media.len(), 1);
        assert_eq!(t.media[0].kind, "photo");
        assert_eq!(t.media[0].alt_text, "alt");
        assert_eq!(t.poll.len(), 2);
        assert_eq!(t.poll_total_votes, 200);
        assert_eq!(t.quote.as_ref().unwrap().text, "quoted");
        assert_eq!(t.replying_to.as_deref(), Some("someone"));
        assert_eq!(t.replying_to_status.as_deref(), Some("19"));
        assert_eq!(t.translation.as_ref().unwrap().text, "bonjour");
    }

    #[test]
    fn fxtwitter_errors() {
        assert!(matches!(
            parse_fxtwitter(404, ""),
            Err(LinkInfoError::Status(404))
        ));
        assert!(matches!(
            parse_fxtwitter(200, r#"{"code":404,"message":"NOT_FOUND"}"#),
            Err(LinkInfoError::Status(404))
        ));
        assert!(parse_fxtwitter(200, "not json").is_err());
    }
}
