//! Client for the official 4chan JSON API and `sys.4chan.org` posting endpoints.
//!
//! The read API lives at <https://a.4cdn.org> and serves boards, catalogs, thread
//! lists, threads and archive indexes as JSON; media comes from
//! <https://i.4cdn.org>, static assets (flags) from <https://s.4cdn.org>, and
//! TCaptcha / post submission live at <https://sys.4chan.org>.
//! This crate holds typed Serde models for those responses and an async HTTP
//! client ([`ChanClient`]) that respects the API rules: at most one request
//! per second, and `If-Modified-Since` on every refresh.
//!
//! Captchas are never auto-solved or bypassed: [`ChanClient::fetch_captcha`]
//! fetches 4chan's challenge payload for interactive human solving in the UI.

mod cache;
mod client;
mod error;
mod index;
mod models;
mod posting;

pub use bytes::Bytes;
pub use client::{
    ChanClient, DEFAULT_BOARDS_TTL, DEFAULT_CATALOG_TTL, DEFAULT_MEDIA_CACHE_BYTES,
    DEFAULT_MEDIA_MAX_ENTRY_BYTES, DEFAULT_RATE_LIMIT, DEFAULT_THREAD_CACHE_CAPACITY,
    DEFAULT_THREAD_TTL, MEDIA_RANGE_CHUNK_BYTES, MediaResponse, MediaSlice,
};
pub use error::ChanError;
pub use index::{IndexThread, MAX_INDEX_PAGE, parse_archive_list, parse_index_page};
pub use models::{
    BoardCooldowns, BoardInfo, BoardsResponse, CatalogPage, FetchResult, Post, ThreadResponse,
};
pub use posting::{
    CaptchaChallenge, CaptchaTask, DeleteOutcome, PostError, PostSuccess, SubmitPostRequest,
    parse_captcha_body, parse_delete_response, parse_delete_status, parse_post_response,
    parse_post_status,
};

/// Base URL of the read-only JSON API.
pub const API_BASE: &str = "https://a.4cdn.org";

/// Base URL for images and thumbnails.
pub const MEDIA_BASE: &str = "https://i.4cdn.org";

/// Base URL for static assets such as country and board flags.
pub const STATIC_BASE: &str = "https://s.4cdn.org";

/// Base URL for 4chan TCaptcha and post submission endpoints.
pub const SYS_BASE: &str = "https://sys.4chan.org";

/// Validates a 4chan board slug (`[a-z0-9]+`) to prevent path traversal and
/// malformed URLs.
pub fn validate_board(board: &str) -> Result<(), ChanError> {
    if board.is_empty()
        || board.len() > 16
        || !board
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return Err(ChanError::InvalidBoard(board.to_owned()));
    }
    Ok(())
}

/// URL of the board index, `https://a.4cdn.org/boards.json`.
pub fn boards_url() -> String {
    format!("{API_BASE}/boards.json")
}

/// URL of a board's catalog, e.g. `https://a.4cdn.org/g/catalog.json`.
pub fn catalog_url(board: &str) -> String {
    format!("{API_BASE}/{board}/catalog.json")
}

/// URL of one thread, e.g. `https://a.4cdn.org/g/thread/123.json`.
pub fn thread_url(board: &str, thread_no: u64) -> String {
    format!("{API_BASE}/{board}/thread/{thread_no}.json")
}

/// URL of a post's thumbnail, e.g. `https://i.4cdn.org/g/1700000000123s.jpg`.
pub fn thumb_url(board: &str, tim: u64) -> String {
    format!("{MEDIA_BASE}/{board}/{tim}s.jpg")
}

/// URL of a post's full media file, e.g. `https://i.4cdn.org/g/1700000000123.png`.
pub fn media_url(board: &str, tim: u64, ext: &str) -> String {
    format!("{MEDIA_BASE}/{board}/{tim}{ext}")
}

/// URL of a country flag icon, e.g. `https://s.4cdn.org/image/country/us.gif`.
pub fn country_flag_url(country: &str) -> String {
    format!(
        "{STATIC_BASE}/image/country/{}.gif",
        country.to_ascii_lowercase()
    )
}

/// URL of a board-specific flag icon, e.g. `https://s.4cdn.org/image/flags/pol/ac.gif`.
pub fn board_flag_url(board: &str, flag: &str) -> String {
    format!(
        "{STATIC_BASE}/image/flags/{board}/{}.gif",
        flag.to_ascii_lowercase()
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    use super::*;

    #[derive(Debug, Clone)]
    struct RecordedRequest {
        path: String,
        headers: HashMap<String, String>,
    }

    #[derive(Debug, Clone)]
    struct MockResponse {
        status_line: String,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl MockResponse {
        fn json(body: impl Into<Vec<u8>>, last_modified: Option<&str>) -> Self {
            let mut headers = vec![("Content-Type".into(), "application/json".into())];
            if let Some(lm) = last_modified {
                headers.push(("Last-Modified".into(), lm.into()));
            }
            Self {
                status_line: "200 OK".into(),
                headers,
                body: body.into(),
            }
        }

        fn not_modified(last_modified: Option<&str>) -> Self {
            let mut headers = Vec::new();
            if let Some(lm) = last_modified {
                headers.push(("Last-Modified".into(), lm.into()));
            }
            Self {
                status_line: "304 Not Modified".into(),
                headers,
                body: Vec::new(),
            }
        }

        fn not_found() -> Self {
            Self {
                status_line: "404 Not Found".into(),
                headers: vec![("Content-Type".into(), "text/plain".into())],
                body: b"not found".to_vec(),
            }
        }

        fn binary(content_type: &str, body: impl Into<Vec<u8>>) -> Self {
            Self {
                status_line: "200 OK".into(),
                headers: vec![("Content-Type".into(), content_type.into())],
                body: body.into(),
            }
        }
    }

    async fn spawn_mock_server<F>(handler: F) -> (String, Arc<Mutex<Vec<RecordedRequest>>>)
    where
        F: Fn(&RecordedRequest) -> MockResponse + Send + Sync + 'static,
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
                    let mut lines = req_text.split("\r\n");
                    let request_line = lines.next().unwrap_or_default();
                    let path = request_line
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/")
                        .to_owned();
                    let mut headers = HashMap::new();
                    for line in lines {
                        if line.is_empty() {
                            break;
                        }
                        if let Some((k, v)) = line.split_once(':') {
                            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
                        }
                    }

                    let req = RecordedRequest { path, headers };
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

    #[test]
    fn builds_api_and_media_urls() {
        assert_eq!(boards_url(), "https://a.4cdn.org/boards.json");
        assert_eq!(catalog_url("g"), "https://a.4cdn.org/g/catalog.json");
        assert_eq!(thread_url("g", 123), "https://a.4cdn.org/g/thread/123.json");
        assert_eq!(
            thumb_url("g", 1700000000123),
            "https://i.4cdn.org/g/1700000000123s.jpg"
        );
        assert_eq!(
            media_url("g", 1700000000123, ".png"),
            "https://i.4cdn.org/g/1700000000123.png"
        );
        assert_eq!(
            country_flag_url("US"),
            "https://s.4cdn.org/image/country/us.gif"
        );
        assert_eq!(
            board_flag_url("pol", "AC"),
            "https://s.4cdn.org/image/flags/pol/ac.gif"
        );
    }

    #[test]
    fn validates_board_slugs() {
        for valid in ["g", "a", "3", "v", "vg", "s4s", "bant", "trash"] {
            assert!(
                validate_board(valid).is_ok(),
                "expected {valid} to be valid"
            );
        }
        for invalid in [
            "",
            "G",
            "../etc",
            "g/thread",
            "g?x=1",
            "g#frag",
            "foo_bar",
            "foo-bar",
            "hello world",
            "abcdefghijklmnopq",
        ] {
            assert!(
                matches!(validate_board(invalid), Err(ChanError::InvalidBoard(_))),
                "expected {invalid:?} to fail validation"
            );
        }
    }

    #[test]
    fn deserializes_4chan_models_with_unknown_and_missing_fields() {
        let boards_json = r#"{
            "boards": [{
                "board": "pol",
                "title": "Politically Incorrect",
                "ws_board": 0,
                "per_page": 15,
                "pages": 10,
                "max_filesize": 4194304,
                "max_webm_filesize": 4194304,
                "max_comment_chars": 2000,
                "bump_limit": 300,
                "image_limit": 150,
                "meta_description": "Politics",
                "country_flags": 1,
                "board_flags": {"AC": "Anarcho-Capitalist"},
                "unknown_future_field": true
            }]
        }"#;
        let parsed: BoardsResponse = serde_json::from_str(boards_json).unwrap();
        assert_eq!(parsed.boards.len(), 1);
        assert_eq!(parsed.boards[0].board, "pol");
        assert_eq!(
            parsed.boards[0]
                .board_flags
                .as_ref()
                .and_then(|m| m.get("AC"))
                .map(String::as_str),
            Some("Anarcho-Capitalist")
        );

        let post_json = r#"{
            "no": 999,
            "time": 1700000000,
            "sub": "Thread subject",
            "last_replies": [{"no": 1000, "resto": 999, "com": "reply"}],
            "some_extra_flag": 42
        }"#;
        let post: Post = serde_json::from_str(post_json).unwrap();
        assert_eq!(post.no, 999);
        assert_eq!(post.resto, 0);
        // `last_replies` is intentionally ignored on deserialize for speed.
        assert!(post.last_replies.is_none());
    }

    #[test]
    fn deserializes_extended_board_and_post_fields() {
        let board_json = r#"{
            "board": "b",
            "title": "Random",
            "ws_board": 0,
            "forced_anon": 1,
            "require_subject": 0,
            "text_only": 0,
            "user_ids": 1,
            "max_webm_duration": 180,
            "min_image_width": 10,
            "min_image_height": 12,
            "sjis_tags": 1,
            "math_tags": 1,
            "cooldowns": { "threads": 600, "replies": 60, "images": 30 }
        }"#;
        let board: BoardInfo = serde_json::from_str(board_json).unwrap();
        assert_eq!(board.forced_anon, Some(1));
        assert_eq!(board.require_subject, Some(0));
        assert_eq!(board.text_only, Some(0));
        assert_eq!(board.user_ids, Some(1));
        assert_eq!(board.max_webm_duration, Some(180));
        assert_eq!(board.min_image_width, Some(10));
        assert_eq!(board.min_image_height, Some(12));
        assert_eq!(board.sjis_tags, Some(1));
        assert_eq!(board.math_tags, Some(1));
        assert_eq!(
            board.cooldowns,
            Some(BoardCooldowns {
                threads: 600,
                replies: 60,
                images: 30,
            })
        );

        let post_json = r#"{
            "no": 42,
            "email": "sage",
            "since4pass": 2021
        }"#;
        let post: Post = serde_json::from_str(post_json).unwrap();
        assert_eq!(post.email.as_deref(), Some("sage"));
        assert_eq!(post.since4pass, Some(2021));

        // Optional fields omitted when None
        let minimal: Post = serde_json::from_str(r#"{"no": 1}"#).unwrap();
        let val = serde_json::to_value(&minimal).unwrap();
        assert!(val.get("email").is_none());
        assert!(val.get("since4pass").is_none());
    }

    #[tokio::test]
    async fn boards_fetch_ttl_cache_and_conditional_304() {
        let lm = "Wed, 21 Oct 2015 07:28:00 GMT";
        let payload = br#"{"boards":[{"board":"g","title":"Technology","ws_board":1}]}"#.to_vec();

        let (base, recorded) = spawn_mock_server(move |req| {
            assert_eq!(req.path, "/boards.json");
            if req.headers.get("if-modified-since").map(String::as_str) == Some(lm) {
                MockResponse::not_modified(Some(lm))
            } else {
                MockResponse::json(payload.clone(), Some(lm))
            }
        })
        .await;

        let client = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::ZERO)
            .with_boards_ttl(Duration::from_secs(60));

        // 1. Initial fetch -> 200 OK
        let r1 = client.boards(false).await.unwrap();
        assert!(!r1.not_modified);
        assert_eq!(r1.data.len(), 1);
        assert_eq!(r1.data[0].board, "g");
        assert_eq!(r1.last_modified.as_deref(), Some(lm));
        assert_eq!(recorded.lock().await.len(), 1);

        // 2. Within TTL (!force) -> immediate cache hit, zero extra HTTP requests
        let r2 = client.boards(false).await.unwrap();
        assert!(r2.not_modified);
        assert!(Arc::ptr_eq(&r1.data, &r2.data));
        assert_eq!(recorded.lock().await.len(), 1);

        // 3. Forced refresh -> sends If-Modified-Since -> 304 returns cached Arc
        let r3 = client.boards(true).await.unwrap();
        assert!(r3.not_modified);
        assert!(Arc::ptr_eq(&r1.data, &r3.data));
        let reqs = recorded.lock().await;
        assert_eq!(reqs.len(), 2);
        assert_eq!(
            reqs[1].headers.get("if-modified-since").map(String::as_str),
            Some(lm)
        );
    }

    #[tokio::test]
    async fn catalog_fetch_conditional_304_and_ttl() {
        let lm = "Thu, 01 Jan 2026 00:00:00 GMT";
        let payload =
            br#"[{"page":1,"threads":[{"no":101,"resto":0,"sub":"Rust","time":1700000000}]}]"#
                .to_vec();

        let (base, recorded) = spawn_mock_server(move |req| {
            assert_eq!(req.path, "/g/catalog.json");
            if req.headers.get("if-modified-since").map(String::as_str) == Some(lm) {
                MockResponse::not_modified(Some(lm))
            } else {
                MockResponse::json(payload.clone(), Some(lm))
            }
        })
        .await;

        let client = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::ZERO)
            .with_catalog_ttl(Duration::from_secs(5));

        // 1. Cold fetch
        let r1 = client.catalog("g", false).await.unwrap();
        assert!(!r1.not_modified);
        assert_eq!(r1.data.len(), 1);
        assert_eq!(r1.data[0].threads[0].no, 101);
        assert_eq!(recorded.lock().await.len(), 1);

        // 2. Fresh cache hit (no HTTP request)
        let r2 = client.catalog("g", false).await.unwrap();
        assert!(r2.not_modified);
        assert!(Arc::ptr_eq(&r1.data, &r2.data));
        assert_eq!(recorded.lock().await.len(), 1);

        // 3. Forced refresh -> If-Modified-Since -> 304 hit reusing cached Arc
        let r3 = client.catalog("g", true).await.unwrap();
        assert!(r3.not_modified);
        assert!(Arc::ptr_eq(&r1.data, &r3.data));
        let reqs = recorded.lock().await;
        assert_eq!(reqs.len(), 2);
        assert_eq!(
            reqs[1].headers.get("if-modified-since").map(String::as_str),
            Some(lm)
        );
    }

    #[tokio::test]
    async fn thread_fetch_304_update_404_and_lru_eviction() {
        let lm1 = "Thu, 01 Jan 2026 00:00:01 GMT";
        let lm2 = "Thu, 01 Jan 2026 00:00:02 GMT";
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);

        let (base, recorded) = spawn_mock_server(move |req| match req.path.as_str() {
            "/g/thread/100.json" => {
                let n = hits_bg.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    MockResponse::json(
                        br#"{"posts":[{"no":100,"resto":0,"sub":"OP","time":10}]}"#.to_vec(),
                        Some(lm1),
                    )
                } else if n == 1
                    && req.headers.get("if-modified-since").map(String::as_str) == Some(lm1)
                {
                    MockResponse::not_modified(Some(lm1))
                } else {
                    MockResponse::json(
                        br#"{"posts":[{"no":100,"resto":0,"sub":"OP","time":10},{"no":101,"resto":100,"com":"new","time":11}]}"#
                            .to_vec(),
                        Some(lm2),
                    )
                }
            }
            "/g/thread/200.json" => MockResponse::json(
                br#"{"posts":[{"no":200,"resto":0,"time":20}]}"#.to_vec(),
                Some(lm1),
            ),
            "/g/thread/300.json" => MockResponse::json(
                br#"{"posts":[{"no":300,"resto":0,"time":30}]}"#.to_vec(),
                Some(lm1),
            ),
            "/g/thread/404.json" => MockResponse::not_found(),
            _ => MockResponse::not_found(),
        })
        .await;

        let client = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::ZERO)
            .with_thread_ttl(Duration::ZERO)
            .with_thread_cache_capacity(2);

        // 1. Initial fetch -> 200
        let t1 = client.thread("g", 100, false).await.unwrap();
        assert!(!t1.not_modified);
        assert_eq!(t1.data.len(), 1);

        // 2. Conditional GET -> 304
        let t2 = client.thread("g", 100, false).await.unwrap();
        assert!(t2.not_modified);
        assert!(Arc::ptr_eq(&t1.data, &t2.data));

        // 3. New reply arrives -> 200 with 2 posts
        let t3 = client.thread("g", 100, false).await.unwrap();
        assert!(!t3.not_modified);
        assert_eq!(t3.data.len(), 2);
        assert_eq!(t3.last_modified.as_deref(), Some(lm2));

        // 4. 404 NotFound
        let err = client.thread("g", 404, false).await.unwrap_err();
        assert!(matches!(err, ChanError::NotFound(_)));

        // 5. LRU capacity = 2: fetch 200 & 300 to evict 100; next fetch of 100 has no If-Modified-Since
        let _ = client.thread("g", 200, false).await.unwrap();
        let _ = client.thread("g", 300, false).await.unwrap();
        let _ = client.thread("g", 100, false).await.unwrap();
        let reqs = recorded.lock().await;
        let last_req = reqs.last().unwrap();
        assert_eq!(last_req.path, "/g/thread/100.json");
        assert!(!last_req.headers.contains_key("if-modified-since"));
    }

    #[tokio::test]
    async fn media_fetch_caches_bytes_and_enforces_host_allowlist() {
        let img_bytes = b"\x89PNG\r\n\x1a\nfake-png-bytes".to_vec();
        let body_clone = img_bytes.clone();

        let (base, recorded) = spawn_mock_server(move |req| match req.path.as_str() {
            "/g/12345s.jpg" => MockResponse::binary("image/jpeg", body_clone.clone()),
            "/g/missing.jpg" => MockResponse::not_found(),
            _ => MockResponse::not_found(),
        })
        .await;

        let client = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::from_secs(60)); // Ensure media is NOT throttled!

        let url = format!("{base}/g/12345s.jpg");
        let start = Instant::now();
        let (b1, ct1) = client.fetch_media(&url).await.unwrap();
        assert_eq!(b1.as_ref(), img_bytes.as_slice());
        assert_eq!(ct1, "image/jpeg");
        assert_eq!(recorded.lock().await.len(), 1);

        // Second fetch hits in-memory byte cache
        let (b2, ct2) = client.fetch_media(&url).await.unwrap();
        assert_eq!(b2, b1);
        assert_eq!(ct2, "image/jpeg");
        assert_eq!(recorded.lock().await.len(), 1);
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "media fetches must not wait on the JSON API rate limiter"
        );

        // 404 media returns NotFound
        let missing = format!("{base}/g/missing.jpg");
        assert!(matches!(
            client.fetch_media(&missing).await,
            Err(ChanError::NotFound(_))
        ));

        // Disallowed hosts, schemes, ports, and userinfo are rejected before network I/O
        for bad in [
            "https://evil.example.com/g/123s.jpg",
            "https://i.4cdn.org.evil.com/g/123s.jpg",
            "http://i.4cdn.org/g/123s.jpg",
            "file:///etc/passwd",
            "https://user:pass@i.4cdn.org/g/123s.jpg",
            "http://127.0.0.1:1/g/123s.jpg",
        ] {
            let err = client.fetch_media(bad).await.unwrap_err();
            assert!(
                matches!(err, ChanError::DisallowedHost(_)),
                "expected DisallowedHost for {bad}, got {err:?}"
            );
        }
    }

    #[tokio::test]
    async fn media_range_requests_only_fetch_the_requested_slice() {
        let video: Vec<u8> = (0..100u8).collect();
        let body = video.clone();
        let (base, recorded) = spawn_mock_server(move |req| {
            let Some(range) = req.headers.get("range") else {
                return MockResponse::binary("video/webm", body.clone());
            };
            let (start, end) = range
                .strip_prefix("bytes=")
                .and_then(|s| s.split_once('-'))
                .map(|(s, e)| (s.parse::<usize>().unwrap(), e.parse::<usize>().unwrap()))
                .unwrap();
            let end = end.min(body.len() - 1);
            MockResponse {
                status_line: "206 Partial Content".into(),
                headers: vec![
                    ("Content-Type".into(), "video/webm".into()),
                    (
                        "Content-Range".into(),
                        format!("bytes {start}-{end}/{}", body.len()),
                    ),
                ],
                body: body[start..=end].to_vec(),
            }
        })
        .await;
        let client = ChanClient::with_bases(&base, &base).unwrap();
        let url = format!("{base}/g/1.webm");

        // Uncached bounded range: only that slice is requested and relayed as partial.
        let res = client
            .fetch_media_range(&url, Some("bytes=10-19"))
            .await
            .unwrap();
        assert_eq!(res.bytes.as_ref(), &video[10..=19]);
        assert_eq!(
            res.partial,
            Some(MediaSlice {
                start: 10,
                end: 19,
                total: 100
            })
        );
        assert_eq!(
            recorded.lock().await[0]
                .headers
                .get("range")
                .map(String::as_str),
            Some("bytes=10-19")
        );

        // Open-ended range is capped at one chunk; here that covers the whole file,
        // so it comes back whole and is cached.
        let res = client
            .fetch_media_range(&url, Some("bytes=0-"))
            .await
            .unwrap();
        assert_eq!(res.bytes.as_ref(), video.as_slice());
        assert!(res.partial.is_none());
        assert_eq!(
            recorded.lock().await[1].headers.get("range").cloned(),
            Some(format!("bytes=0-{}", MEDIA_RANGE_CHUNK_BYTES - 1))
        );

        // Later ranges are served from the cache without another request.
        let res = client
            .fetch_media_range(&url, Some("bytes=50-"))
            .await
            .unwrap();
        assert_eq!(res.bytes.len(), 100);
        assert!(res.partial.is_none());
        assert_eq!(recorded.lock().await.len(), 2);

        // No Range header keeps the plain whole-file path.
        let (bytes, _) = client.fetch_media(&url).await.unwrap();
        assert_eq!(bytes.as_ref(), video.as_slice());
    }

    #[tokio::test]
    async fn invalid_board_rejected_without_network_call() {
        let (base, recorded) =
            spawn_mock_server(|_| MockResponse::json(b"[]".to_vec(), None)).await;
        let client = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::ZERO);

        assert!(matches!(
            client.catalog("../secret", false).await,
            Err(ChanError::InvalidBoard(_))
        ));
        assert!(matches!(
            client.thread("G", 123, false).await,
            Err(ChanError::InvalidBoard(_))
        ));
        assert_eq!(recorded.lock().await.len(), 0);
    }

    #[tokio::test]
    async fn rate_limiter_throttles_api_requests_but_skips_cache_hits() {
        let (base, recorded) = spawn_mock_server(|req| match req.path.as_str() {
            "/g/catalog.json" | "/a/catalog.json" => MockResponse::json(
                br#"[{"page":1,"threads":[]}]"#.to_vec(),
                Some("Thu, 01 Jan 2026 00:00:00 GMT"),
            ),
            _ => MockResponse::not_found(),
        })
        .await;

        let client = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::from_millis(80))
            .with_catalog_ttl(Duration::from_secs(30));

        // 1. First request executes immediately
        let _ = client.catalog("g", false).await.unwrap();

        // 2. Cache hit for /g/ skips the rate limiter
        let cache_start = Instant::now();
        let cached = client.catalog("g", false).await.unwrap();
        assert!(cached.not_modified);
        assert!(
            cache_start.elapsed() < Duration::from_millis(40),
            "cache hit should bypass rate limiter"
        );

        // 3. Uncached request for /a/ waits for the rate-limit interval
        let t_before = Instant::now();
        let _ = client.catalog("a", false).await.unwrap();
        assert!(
            t_before.elapsed() >= Duration::from_millis(50),
            "second API request should respect rate limit"
        );
        assert_eq!(recorded.lock().await.len(), 2);
    }

    #[tokio::test]
    async fn prefetch_populates_thread_cache_and_malformed_json_errors() {
        let (base, recorded) = spawn_mock_server(|req| match req.path.as_str() {
            "/g/thread/777.json" => MockResponse::json(
                br#"{"posts":[{"no":777,"resto":0,"sub":"Prefetched","time":100}]}"#.to_vec(),
                Some("Thu, 01 Jan 2026 00:00:00 GMT"),
            ),
            "/g/thread/888.json" => MockResponse::json(b"{not valid json".to_vec(), None),
            _ => MockResponse::not_found(),
        })
        .await;

        let client = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::ZERO)
            .with_thread_ttl(Duration::from_secs(30));

        client.prefetch_thread("g", 777).await.unwrap();
        assert_eq!(recorded.lock().await.len(), 1);

        // Subsequent thread() call hits fresh cache without extra network request
        let res = client.thread("g", 777, false).await.unwrap();
        assert!(res.not_modified);
        assert_eq!(res.data[0].sub.as_deref(), Some("Prefetched"));
        assert_eq!(recorded.lock().await.len(), 1);

        // Verify FetchResult<Arc<Vec<Post>>> serializes cleanly for IPC consumers
        let serialized = serde_json::to_value(&res).unwrap();
        assert_eq!(serialized["not_modified"], true);
        assert_eq!(serialized["data"][0]["no"], 777);

        // Malformed JSON maps to ChanError::Json
        let err = client.thread("g", 888, false).await.unwrap_err();
        assert!(matches!(err, ChanError::Json(_)));
    }

    async fn spawn_async_mock_server<F, Fut>(
        handler: F,
    ) -> (String, Arc<Mutex<Vec<RecordedRequest>>>)
    where
        F: Fn(RecordedRequest) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = MockResponse> + Send + 'static,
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
                    let mut lines = req_text.split("\r\n");
                    let request_line = lines.next().unwrap_or_default();
                    let path = request_line
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/")
                        .to_owned();
                    let mut headers = HashMap::new();
                    for line in lines {
                        if line.is_empty() {
                            break;
                        }
                        if let Some((k, v)) = line.split_once(':') {
                            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
                        }
                    }

                    let req = RecordedRequest { path, headers };
                    recorded.lock().await.push(req.clone());

                    let resp = handler(req).await;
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

    #[test]
    fn default_ttls_match_tuned_values() {
        assert_eq!(DEFAULT_CATALOG_TTL, Duration::from_secs(15));
        assert_eq!(DEFAULT_THREAD_TTL, Duration::from_secs(5));
    }

    #[tokio::test]
    async fn singleflight_deduplicates_concurrent_thread_catalog_and_boards_requests() {
        let (base, recorded) = spawn_async_mock_server(|req| async move {
            tokio::time::sleep(Duration::from_millis(60)).await;
            match req.path.as_str() {
                "/boards.json" => MockResponse::json(
                    br#"{"boards":[{"board":"g","title":"Technology","ws_board":1}]}"#.to_vec(),
                    Some("Thu, 01 Jan 2026 00:00:00 GMT"),
                ),
                "/g/catalog.json" => MockResponse::json(
                    br#"[{"page":1,"threads":[{"no":101,"resto":0,"sub":"Rust","time":1700000000}]}]"#
                        .to_vec(),
                    Some("Thu, 01 Jan 2026 00:00:00 GMT"),
                ),
                "/g/thread/123.json" => MockResponse::json(
                    br#"{"posts":[{"no":123,"resto":0,"sub":"Singleflight","time":100}]}"#
                        .to_vec(),
                    Some("Thu, 01 Jan 2026 00:00:00 GMT"),
                ),
                _ => MockResponse::not_found(),
            }
        })
        .await;

        let client = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::from_millis(400))
            .with_thread_ttl(Duration::from_secs(30))
            .with_catalog_ttl(Duration::from_secs(30));

        // 1. Two concurrent thread() calls -> ONLY ONE HTTP request, no 2nd rate-limit sleep
        let start = Instant::now();
        let (t1, t2) = tokio::join!(
            client.thread("g", 123, false),
            client.thread("g", 123, false)
        );
        let t1 = t1.unwrap();
        let t2 = t2.unwrap();
        assert!(Arc::ptr_eq(&t1.data, &t2.data));
        assert_eq!(t1.data[0].no, 123);
        assert!(
            start.elapsed() < Duration::from_millis(300),
            "coalesced thread calls must not wait for a second rate-limit slot"
        );
        assert_eq!(recorded.lock().await.len(), 1);

        // Wait for rate-limit window to clear before testing catalog and boards
        let fast_client = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::ZERO);

        // 2. Two concurrent catalog() calls -> ONLY ONE HTTP request
        let (c1, c2) = tokio::join!(
            fast_client.catalog("g", false),
            fast_client.catalog("g", false)
        );
        assert!(Arc::ptr_eq(&c1.unwrap().data, &c2.unwrap().data));
        assert_eq!(recorded.lock().await.len(), 2);

        // 3. Two concurrent boards() calls -> ONLY ONE HTTP request
        let (b1, b2) = tokio::join!(fast_client.boards(false), fast_client.boards(false));
        assert!(Arc::ptr_eq(&b1.unwrap().data, &b2.unwrap().data));
        assert_eq!(recorded.lock().await.len(), 3);
    }

    #[tokio::test]
    async fn boards_background_yields_rate_limit_slot_to_interactive_catalog() {
        let (base, recorded) = spawn_async_mock_server(|req| async move {
            match req.path.as_str() {
                "/boards.json" => MockResponse::json(
                    br#"{"boards":[{"board":"g","title":"Technology","ws_board":1}]}"#.to_vec(),
                    None,
                ),
                "/g/catalog.json" => MockResponse::json(
                    br#"[{"page":1,"threads":[{"no":101,"resto":0,"time":1}]}]"#.to_vec(),
                    None,
                ),
                _ => MockResponse::not_found(),
            }
        })
        .await;
        let client = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::from_millis(300));

        // The interactive catalog takes the first slot; the background refresh
        // waits for the next one instead of jumping ahead of it.
        let start = Instant::now();
        let catalog_client = client.clone();
        let catalog = tokio::spawn(async move { catalog_client.catalog("g", false).await });
        tokio::task::yield_now().await;
        let boards = client.boards_background(true).await.unwrap();
        let catalog = catalog.await.unwrap().unwrap();
        assert_eq!(catalog.data[0].threads[0].no, 101);
        assert_eq!(boards.data[0].board, "g");
        assert!(start.elapsed() >= Duration::from_millis(250));

        let paths: Vec<String> = recorded
            .lock()
            .await
            .iter()
            .map(|r| r.path.clone())
            .collect();
        assert_eq!(paths, ["/g/catalog.json", "/boards.json"]);
    }

    #[tokio::test]
    async fn interactive_thread_joins_in_flight_prefetch_with_single_http_request() {
        let req_started = Arc::new(tokio::sync::Notify::new());
        let release_resp = Arc::new(tokio::sync::Notify::new());
        let req_started_bg = Arc::clone(&req_started);
        let release_resp_bg = Arc::clone(&release_resp);

        let (base, recorded) = spawn_async_mock_server(move |req| {
            let req_started = Arc::clone(&req_started_bg);
            let release_resp = Arc::clone(&release_resp_bg);
            async move {
                assert_eq!(req.path, "/g/thread/456.json");
                req_started.notify_one();
                release_resp.notified().await;
                MockResponse::json(
                    br#"{"posts":[{"no":456,"resto":0,"sub":"Joined Prefetch","time":200}]}"#
                        .to_vec(),
                    Some("Thu, 01 Jan 2026 00:00:00 GMT"),
                )
            }
        })
        .await;

        let client = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::from_secs(2))
            .with_thread_ttl(Duration::from_secs(30));

        // 1. Start prefetch_thread() when limiter is idle and wait until HTTP request is on the wire
        let prefetch_client = client.clone();
        let prefetch_handle =
            tokio::spawn(async move { prefetch_client.prefetch_thread("g", 456).await });
        req_started.notified().await;

        // 2. A second prefetch for the same in-flight thread skips immediately without waiting
        let dup_start = Instant::now();
        client.prefetch_thread("g", 456).await.unwrap();
        assert!(
            dup_start.elapsed() < Duration::from_millis(50),
            "duplicate prefetch for an in-flight thread must skip immediately"
        );

        // 3. Interactive thread() joins the SAME in-flight prefetch without waiting 2s
        let click_start = Instant::now();
        let click_client = client.clone();
        let click_handle = tokio::spawn(async move { click_client.thread("g", 456, false).await });

        // Give click task a moment to attach to the watch channel, then release the single HTTP response
        tokio::time::sleep(Duration::from_millis(20)).await;
        release_resp.notify_waiters();

        prefetch_handle.await.unwrap().unwrap();
        let result = click_handle.await.unwrap().unwrap();
        assert_eq!(result.data[0].sub.as_deref(), Some("Joined Prefetch"));
        assert!(
            click_start.elapsed() < Duration::from_millis(500),
            "interactive click joining an in-flight prefetch must not incur a rate-limit wait"
        );
        assert_eq!(
            recorded.lock().await.len(),
            1,
            "prefetch + interactive click must make ONLY ONE HTTP request"
        );
    }

    #[tokio::test]
    async fn singleflight_follower_recovers_if_leader_is_cancelled() {
        let hits = Arc::new(AtomicUsize::new(0));
        let first_started = Arc::new(tokio::sync::Notify::new());
        let hits_bg = Arc::clone(&hits);
        let first_started_bg = Arc::clone(&first_started);

        let (base, recorded) = spawn_async_mock_server(move |_req| {
            let hits = Arc::clone(&hits_bg);
            let first_started = Arc::clone(&first_started_bg);
            async move {
                let n = hits.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    first_started.notify_one();
                    // Hold the first request open until the leader task is aborted
                    tokio::time::sleep(Duration::from_secs(10)).await;
                }
                MockResponse::json(
                    br#"{"posts":[{"no":555,"resto":0,"sub":"Recovered","time":300}]}"#.to_vec(),
                    None,
                )
            }
        })
        .await;

        let client = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::ZERO);

        let leader_client = client.clone();
        let leader = tokio::spawn(async move { leader_client.thread("g", 555, false).await });
        first_started.notified().await;

        let follower_client = client.clone();
        let follower = tokio::spawn(async move { follower_client.thread("g", 555, false).await });
        tokio::time::sleep(Duration::from_millis(20)).await;

        // Abort the leader mid-flight; follower must retry and succeed
        leader.abort();
        let res = follower.await.unwrap().unwrap();
        assert_eq!(res.data[0].sub.as_deref(), Some("Recovered"));
        assert_eq!(recorded.lock().await.len(), 2);
    }

    #[tokio::test]
    async fn prefetch_skips_immediately_when_rate_limiter_is_busy_without_reserving_slots() {
        let (base, recorded) = spawn_mock_server(|req| match req.path.as_str() {
            "/g/catalog.json" | "/a/catalog.json" => {
                MockResponse::json(br#"[{"page":1,"threads":[]}]"#.to_vec(), None)
            }
            _ => MockResponse::json(
                br#"{"posts":[{"no":1,"resto":0,"time":10}]}"#.to_vec(),
                None,
            ),
        })
        .await;

        let client = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::from_millis(150))
            .with_catalog_ttl(Duration::from_secs(30))
            .with_thread_ttl(Duration::from_secs(30));

        // 1. Interactive catalog request claims the initial slot (next_allowed = now + 150ms)
        client.catalog("g", false).await.unwrap();
        assert_eq!(recorded.lock().await.len(), 1);

        // 2. Spam 10 prefetch_thread calls while rate limiter is busy:
        //    all must return Ok(()) immediately without sleeping or hitting the server
        let prefetch_start = Instant::now();
        for thread_no in 1..=10 {
            client.prefetch_thread("g", thread_no).await.unwrap();
        }
        assert!(
            prefetch_start.elapsed() < Duration::from_millis(60),
            "prefetches must skip immediately while rate limiter is busy, took {:?}",
            prefetch_start.elapsed()
        );
        assert_eq!(
            recorded.lock().await.len(),
            1,
            "skipped prefetches must not send HTTP requests"
        );

        // 3. Subsequent interactive request must only wait for the original 150ms slot,
        //    NOT 11 * 150ms!
        let click_start = Instant::now();
        client.catalog("a", false).await.unwrap();
        assert!(
            click_start.elapsed() < Duration::from_millis(450),
            "interactive request was delayed by skipped prefetches: {:?}",
            click_start.elapsed()
        );
        assert_eq!(recorded.lock().await.len(), 2);
    }

    #[tokio::test]
    async fn interactive_requests_not_stalled_behind_prefetch_spam_or_background_catalog() {
        let (base, recorded) = spawn_mock_server(|req| {
            if req.path.ends_with("/catalog.json") {
                MockResponse::json(br#"[{"page":1,"threads":[]}]"#.to_vec(), None)
            } else {
                MockResponse::json(
                    br#"{"posts":[{"no":999,"resto":0,"sub":"Interactive","time":10}]}"#.to_vec(),
                    None,
                )
            }
        })
        .await;

        // Part A: Burst of 20 concurrent prefetch_thread calls must NOT stall an interactive click
        let client = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::from_millis(120))
            .with_thread_ttl(Duration::from_secs(30));

        let mut prefetch_tasks = Vec::new();
        for thread_no in 1..=20 {
            let c = client.clone();
            prefetch_tasks.push(tokio::spawn(async move {
                c.prefetch_thread("g", thread_no).await
            }));
        }

        let interactive_start = Instant::now();
        let interactive_res = client.thread("g", 999, false).await.unwrap();
        let interactive_elapsed = interactive_start.elapsed();
        assert_eq!(interactive_res.data[0].sub.as_deref(), Some("Interactive"));

        for task in prefetch_tasks {
            task.await.unwrap().unwrap();
        }

        assert!(
            interactive_elapsed < Duration::from_millis(400),
            "interactive thread() took too long behind prefetch spam: {interactive_elapsed:?}"
        );
        let spam_hits = recorded.lock().await.len();
        assert!(
            spam_hits <= 2,
            "at most 1 idle prefetch + 1 interactive request should hit server, got {spam_hits}"
        );

        // Part B: catalog_background() yields to interactive catalog() requests
        recorded.lock().await.clear();
        let bg_client = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::from_millis(120))
            .with_catalog_ttl(Duration::from_secs(30));

        // Consume slot 0 so limiter is on cooldown for 120ms
        bg_client.catalog("g", false).await.unwrap();

        // Start background catalog refresh FIRST while limiter is on cooldown
        let c_bg = bg_client.clone();
        let bg_handle = tokio::spawn(async move { c_bg.catalog_background("v", false).await });

        // Give background task a head start to enter wait loop, then issue interactive click
        tokio::time::sleep(Duration::from_millis(20)).await;
        let c_fg = bg_client.clone();
        let fg_handle = tokio::spawn(async move { c_fg.catalog("a", false).await });

        fg_handle.await.unwrap().unwrap();
        bg_handle.await.unwrap().unwrap();

        let paths: Vec<String> = recorded
            .lock()
            .await
            .iter()
            .map(|r| r.path.clone())
            .collect();
        assert_eq!(
            paths,
            vec!["/g/catalog.json", "/a/catalog.json", "/v/catalog.json"],
            "interactive /a/ catalog must preempt earlier background /v/ catalog"
        );
    }

    #[tokio::test]
    async fn catalog_skips_last_replies_previews() {
        let payload = br#"[{
            "page": 1,
            "threads": [{
                "no": 101,
                "resto": 0,
                "sub": "Rust",
                "time": 1700000000,
                "last_replies": [{"no": 102, "resto": 101, "com": "preview"}]
            }]
        }]"#
        .to_vec();

        let (base, recorded) =
            spawn_mock_server(move |_req| MockResponse::json(payload.clone(), None)).await;

        let client = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::ZERO)
            .with_catalog_ttl(Duration::from_secs(30));

        let catalog = client.catalog("g", false).await.unwrap();
        assert!(catalog.data[0].threads[0].last_replies.is_none());
        assert_eq!(recorded.lock().await.len(), 1);

        // Cached catalog is returned without another network request.
        let cached = client.catalog("g", false).await.unwrap();
        assert!(cached.data[0].threads[0].last_replies.is_none());
        assert_eq!(recorded.lock().await.len(), 1);
    }
}
