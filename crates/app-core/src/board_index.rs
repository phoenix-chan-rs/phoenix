//! Paged board index, 4chan's own archive list, and dead-quote lookups on FoolFuuka archives.

use chan_api::{ChanClient, IndexThread};
use serde::Serialize;

use crate::AppCore;
use crate::service::format_chan_error;

/// One page of a board index.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct IndexPagePayload {
    pub board: String,
    pub page: u32,
    pub threads: Vec<IndexThread>,
}

/// Archived thread numbers of a board, newest first.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct BoardArchivePayload {
    pub board: String,
    /// False when the board has no 4chan archive (`archive.json` answered 404).
    pub has_archive: bool,
    pub threads: Vec<u64>,
}

/// Fetches one page (1-based) of a board index from `/{board}/{page}.json`.
pub async fn get_index_page_inner(
    chan: &ChanClient,
    board: String,
    page: u32,
) -> Result<IndexPagePayload, String> {
    let threads = chan
        .index_page(&board, page)
        .await
        .map_err(|e| format_chan_error(&e))?;
    Ok(IndexPagePayload {
        board,
        page,
        threads,
    })
}

/// Fetches 4chan's own archive list for a board from `/{board}/archive.json`, newest first.
pub async fn get_board_archive_inner(
    chan: &ChanClient,
    board: String,
) -> Result<BoardArchivePayload, String> {
    match chan.archive_list(&board).await {
        Ok(mut threads) => {
            threads.reverse();
            Ok(BoardArchivePayload {
                board,
                has_archive: true,
                threads,
            })
        }
        Err(chan_api::ChanError::NotFound(_)) => Ok(BoardArchivePayload {
            board,
            has_archive: false,
            threads: Vec::new(),
        }),
        Err(e) => Err(format_chan_error(&e)),
    }
}

/// Fetches one post (the target of a dead quote) from the board's FoolFuuka archives.
pub async fn fetch_archived_post(
    board: &str,
    post_no: u64,
) -> Result<archive::ArchivedPost, String> {
    let archives = archive::archives_for_board(board);
    archive::fetch_archived_post(board, post_no, &archives)
        .await
        .map_err(|e| e.to_string())
}

impl AppCore {
    /// Fetches one page (1-based) of a board index.
    pub async fn get_index_page(
        &self,
        board: String,
        page: u32,
    ) -> Result<IndexPagePayload, String> {
        get_index_page_inner(&self.chan, board, page).await
    }

    /// Fetches 4chan's own archive list for a board.
    pub async fn get_board_archive(&self, board: String) -> Result<BoardArchivePayload, String> {
        get_board_archive_inner(&self.chan, board).await
    }

    /// Fetches one archived post from FoolFuuka archives.
    pub async fn fetch_archived_post(
        &self,
        board: &str,
        post_no: u64,
    ) -> Result<archive::ArchivedPost, String> {
        fetch_archived_post(board, post_no).await
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    async fn spawn_server(routes: Vec<(&'static str, &'static str)>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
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
                    let (status, body) = routes
                        .iter()
                        .find(|(p, _)| *p == path)
                        .map(|(_, b)| ("200 OK", *b))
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
        format!("http://{addr}")
    }

    fn client(base: &str) -> ChanClient {
        ChanClient::with_bases(base, base)
            .unwrap()
            .with_rate_limit(Duration::ZERO)
    }

    #[tokio::test]
    async fn index_page_payload_has_ipc_shape() {
        let base = spawn_server(vec![(
            "/a/3.json",
            r#"{"threads":[{"posts":[
                {"no":10,"resto":0,"time":1,"sub":"Hi","replies":7,"images":0,"omitted_posts":6,"omitted_images":0},
                {"no":17,"resto":10,"time":2,"com":"last"}
            ]}]}"#,
        )])
        .await;
        let payload = get_index_page_inner(&client(&base), "a".into(), 3)
            .await
            .unwrap();
        let json = serde_json::to_value(&payload).unwrap();
        assert_eq!(json["board"], "a");
        assert_eq!(json["page"], 3);
        assert_eq!(json["threads"][0]["op"]["no"], 10);
        assert_eq!(json["threads"][0]["op"]["sub"], "Hi");
        assert_eq!(json["threads"][0]["replies"][0]["no"], 17);
        assert_eq!(json["threads"][0]["omitted_posts"], 6);
        assert_eq!(json["threads"][0]["omitted_images"], 0);

        let err = get_index_page_inner(&client(&base), "a".into(), 4)
            .await
            .unwrap_err();
        assert!(err.contains("404"), "{err}");
    }

    #[tokio::test]
    async fn board_archive_is_newest_first_and_handles_boards_without_archive() {
        let base = spawn_server(vec![("/g/archive.json", "[100,200,300]")]).await;
        let payload = get_board_archive_inner(&client(&base), "g".into())
            .await
            .unwrap();
        assert!(payload.has_archive);
        assert_eq!(payload.threads, vec![300, 200, 100]);

        let none = get_board_archive_inner(&client(&base), "b".into())
            .await
            .unwrap();
        assert!(!none.has_archive);
        assert!(none.threads.is_empty());

        assert!(
            get_board_archive_inner(&client(&base), "../x".into())
                .await
                .is_err()
        );
    }
}
