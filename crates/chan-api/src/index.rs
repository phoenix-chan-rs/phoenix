//! Board index pages (`/{board}/{page}.json`) and 4chan's own archive list
//! (`/{board}/archive.json`).
//!
//! An index page lists up to 15 threads, each as its OP followed by the last few
//! replies (5 on most boards); the OP carries `omitted_posts` / `omitted_images`.
//! The archive list is a plain JSON array of archived thread numbers (oldest
//! first) and returns 404 on boards without an archive.

use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ChanError;
use crate::models::Post;
use crate::{ChanClient, validate_board};

/// Highest index page number accepted (4chan boards have 10, a few have 16).
pub const MAX_INDEX_PAGE: u32 = 20;

/// One thread on a board index page: the OP, its last replies, and how many
/// replies/images were left out.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct IndexThread {
    pub op: Post,
    pub replies: Vec<Post>,
    pub omitted_posts: u32,
    pub omitted_images: u32,
}

/// Parses `/{board}/{page}.json` into [`IndexThread`]s, in page order.
///
/// Uses the OP's `omitted_posts`/`omitted_images` when present and falls back to
/// `replies - shown` / `images - shown with a file` otherwise.
pub fn parse_index_page(bytes: &[u8]) -> Result<Vec<IndexThread>, ChanError> {
    let root: Value = serde_json::from_slice(bytes)?;
    let threads = root
        .get("threads")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut out = Vec::with_capacity(threads.len());
    for thread in threads {
        let Some(posts) = thread.get("posts").and_then(Value::as_array) else {
            continue;
        };
        let Some(op_val) = posts.first() else {
            continue;
        };
        let op: Post = serde_json::from_value(op_val.clone())?;
        let mut replies = Vec::with_capacity(posts.len().saturating_sub(1));
        for p in &posts[1..] {
            replies.push(serde_json::from_value::<Post>(p.clone())?);
        }
        let shown = replies.len() as u32;
        let shown_images = replies.iter().filter(|p| p.tim.is_some()).count() as u32;
        let omitted_posts = op_val
            .get("omitted_posts")
            .and_then(Value::as_u64)
            .map(|n| n as u32)
            .unwrap_or_else(|| op.replies.unwrap_or(0).saturating_sub(shown));
        let omitted_images = op_val
            .get("omitted_images")
            .and_then(Value::as_u64)
            .map(|n| n as u32)
            .unwrap_or_else(|| op.images.unwrap_or(0).saturating_sub(shown_images));
        out.push(IndexThread {
            op,
            replies,
            omitted_posts,
            omitted_images,
        });
    }
    Ok(out)
}

/// Parses `/{board}/archive.json` (a JSON array of thread numbers).
pub fn parse_archive_list(bytes: &[u8]) -> Result<Vec<u64>, ChanError> {
    Ok(serde_json::from_slice(bytes)?)
}

impl ChanClient {
    /// Fetches one page of a board index (`/{board}/{page}.json`, pages start at 1).
    ///
    /// Waits for a slot on the shared 1 request/second limiter like every other
    /// JSON API call.
    pub async fn index_page(&self, board: &str, page: u32) -> Result<Vec<IndexThread>, ChanError> {
        validate_board(board)?;
        if page == 0 || page > MAX_INDEX_PAGE {
            return Err(ChanError::InvalidUrl(format!(
                "index page {page} is out of range 1-{MAX_INDEX_PAGE}"
            )));
        }
        let url = format!("{}/{board}/{page}.json", self.api_base());
        let bytes = self.get_api_bytes(&url).await?;
        parse_index_page(&bytes)
    }

    /// Fetches 4chan's own archive list for a board (`/{board}/archive.json`).
    /// Boards without an archive return [`ChanError::NotFound`].
    pub async fn archive_list(&self, board: &str) -> Result<Vec<u64>, ChanError> {
        validate_board(board)?;
        let url = format!("{}/{board}/archive.json", self.api_base());
        let bytes = self.get_api_bytes(&url).await?;
        parse_archive_list(&bytes)
    }

    async fn get_api_bytes(&self, url: &str) -> Result<bytes::Bytes, ChanError> {
        self.acquire_interactive_slot().await;
        let resp = self.http_client().get(url).send().await?;
        let status = resp.status();
        if status == StatusCode::NOT_FOUND {
            return Err(ChanError::NotFound(url.to_owned()));
        }
        if !status.is_success() {
            return Err(ChanError::UnexpectedStatus {
                status: status.as_u16(),
                url: url.to_owned(),
            });
        }
        Ok(resp.bytes().await?)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    use super::*;

    const INDEX_FIXTURE: &str = r##"{"threads":[
        {"posts":[
            {"no":100,"resto":0,"now":"12/16/26(Wed)18:47:49","time":1797464869,"name":"Anonymous",
             "sub":"First thread","com":"OP text","tim":1797464869080574,"ext":".png","filename":"pic",
             "w":595,"h":1000,"tn_w":14,"tn_h":250,"md5":"ZMiS4h2m5P9UmgMS8WnOGQ==","fsize":2578,
             "replies":208,"images":36,"omitted_posts":203,"omitted_images":35,"bumplimit":0},
            {"no":101,"resto":100,"time":1797464870,"name":"Anonymous","com":"<a href=\"#p100\" class=\"quotelink\">&gt;&gt;100</a>"},
            {"no":102,"resto":100,"time":1797464871,"name":"Anonymous","com":"r2","tim":1797464871000000,"ext":".jpg"},
            {"no":103,"resto":100,"time":1797464872,"name":"Anonymous","com":"r3"},
            {"no":104,"resto":100,"time":1797464873,"name":"Anonymous","com":"r4"},
            {"no":105,"resto":100,"time":1797464874,"name":"Anonymous","com":"r5"}
        ]},
        {"posts":[
            {"no":200,"resto":0,"time":1797464000,"name":"Anonymous","com":"no omitted fields","replies":3,"images":1},
            {"no":201,"resto":200,"time":1797464001,"name":"Anonymous","com":"only reply"}
        ]},
        {"posts":[]}
    ]}"##;

    #[test]
    fn parses_index_page_threads_with_omitted_counts() {
        let threads = parse_index_page(INDEX_FIXTURE.as_bytes()).unwrap();
        assert_eq!(threads.len(), 2, "empty thread entries are skipped");

        let t = &threads[0];
        assert_eq!(t.op.no, 100);
        assert_eq!(t.op.sub.as_deref(), Some("First thread"));
        assert_eq!(t.op.replies, Some(208));
        assert_eq!(t.replies.len(), 5);
        assert_eq!(t.replies[0].no, 101);
        assert_eq!(t.replies[4].no, 105);
        assert_eq!(t.omitted_posts, 203);
        assert_eq!(t.omitted_images, 35);

        // Falls back to replies/images minus what is shown.
        let t2 = &threads[1];
        assert_eq!(t2.op.no, 200);
        assert_eq!(t2.replies.len(), 1);
        assert_eq!(t2.omitted_posts, 2);
        assert_eq!(t2.omitted_images, 1);

        let json = serde_json::to_value(t).unwrap();
        assert_eq!(json["op"]["no"], 100);
        assert_eq!(json["omitted_posts"], 203);
        assert_eq!(json["replies"].as_array().unwrap().len(), 5);
    }

    #[test]
    fn parses_archive_list_and_rejects_garbage() {
        assert_eq!(
            parse_archive_list(b"[110196400,110365988,110417224]").unwrap(),
            vec![110196400, 110365988, 110417224]
        );
        assert!(parse_archive_list(b"[]").unwrap().is_empty());
        assert!(parse_archive_list(b"{\"error\":1}").is_err());
    }

    async fn spawn_server(
        routes: Vec<(&'static str, &'static str, &'static str)>,
    ) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_bg = Arc::clone(&seen);
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let seen = Arc::clone(&seen_bg);
                let routes = routes.clone();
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
                    let text = String::from_utf8_lossy(&buf);
                    let path = text
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .to_owned();
                    seen.lock().await.push(path.clone());
                    let (status, body) = routes
                        .iter()
                        .find(|(p, _, _)| *p == path)
                        .map(|(_, s, b)| (*s, *b))
                        .unwrap_or(("404 Not Found", "not found"));
                    let head = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(body.as_bytes()).await;
                    let _ = stream.shutdown().await;
                });
            }
        });
        (format!("http://{addr}"), seen)
    }

    #[tokio::test]
    async fn index_page_and_archive_list_hit_expected_urls() {
        let (base, seen) = spawn_server(vec![
            ("/g/2.json", "200 OK", INDEX_FIXTURE),
            ("/g/archive.json", "200 OK", "[1,2,3]"),
        ])
        .await;
        let client = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::ZERO);

        let threads = client.index_page("g", 2).await.unwrap();
        assert_eq!(threads.len(), 2);
        assert_eq!(client.archive_list("g").await.unwrap(), vec![1, 2, 3]);

        // Boards without an archive answer 404.
        assert!(matches!(
            client.archive_list("b").await,
            Err(ChanError::NotFound(_))
        ));
        assert!(matches!(
            client.index_page("g", 0).await,
            Err(ChanError::InvalidUrl(_))
        ));
        assert!(matches!(
            client.index_page("../x", 1).await,
            Err(ChanError::InvalidBoard(_))
        ));

        let paths = seen.lock().await.clone();
        assert_eq!(
            paths,
            vec!["/g/2.json", "/g/archive.json", "/b/archive.json"]
        );
    }

    #[tokio::test]
    async fn index_requests_share_the_rate_limiter() {
        let (base, _) = spawn_server(vec![
            ("/g/1.json", "200 OK", "{\"threads\":[]}"),
            ("/g/2.json", "200 OK", "{\"threads\":[]}"),
        ])
        .await;
        let client = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::from_millis(150));
        let start = std::time::Instant::now();
        client.index_page("g", 1).await.unwrap();
        client.index_page("g", 2).await.unwrap();
        assert!(start.elapsed() >= Duration::from_millis(140));
    }
}
