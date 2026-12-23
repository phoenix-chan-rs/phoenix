//! Background thread-watcher poll: catalog refresh plus "replies to (You)" counting.
//!
//! 4chan XT's thread watcher shows, per watched thread, how many unread posts there are and
//! whether any of them quote you. Reply counts come cheaply from one catalog request per
//! board (`refresh_watched_threads_inner`). Counting replies to (You) needs the thread
//! itself, so a thread is fetched only when all of these hold:
//!
//! - it is still alive,
//! - you have posted in it (only then can a reply quote you), and
//! - its reply count changed since the last scan (or it was never scanned).
//!
//! A thread that drops out of the catalog is fetched to tell alive, "archived" and "404"
//! apart (see `refresh_watched_threads_inner`). Every request goes through `ChanClient`, which
//! keeps the 1 request/second
//! limit. The per-thread scan state lives in the settings table under
//! [`YOU_SCAN_STATE_KEY`] so no schema migration is needed.

use std::collections::{BTreeMap, HashSet};

use chan_api::{CatalogPage, ChanClient, ChanError, Post};
use serde::{Deserialize, Serialize};
use storage::{Store, WatchedThread};

use crate::AppCore;
use crate::service::{WATCHED_PAGES_KEY, refresh_watched_threads_inner};

/// Settings-table key holding the per-thread (You) scan state.
pub const YOU_SCAN_STATE_KEY: &str = "watcher_you_scan";

/// Most quoting post numbers remembered per thread.
const MAX_QUOTING_PER_THREAD: usize = 300;

/// Most notifications reported for a thread scanned for the first time.
const FIRST_SCAN_NOTIFY_CAP: usize = 3;

/// Longest excerpt, in characters, sent with a reply notification.
const EXCERPT_CHARS: usize = 140;

/// What the poll remembers about one watched thread.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct YouScanEntry {
    /// Highest post number already scanned for quotes of (You).
    #[serde(default)]
    pub scanned_no: u64,
    /// Reply count of the thread at the last scan.
    #[serde(default)]
    pub scanned_replies: u32,
    /// Posts in the thread that quote one of your posts, ascending.
    #[serde(default)]
    pub quoting: Vec<u64>,
}

/// Scan state for all watched threads, keyed by `board:thread_no`.
pub type YouScanState = BTreeMap<String, YouScanEntry>;

/// A watched thread plus its (You) counts.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct WatchedThreadStatus {
    #[serde(flatten)]
    pub thread: WatchedThread,
    /// Unread posts (after `last_seen_no`) that quote you.
    pub you_unread: u32,
    /// All known posts in the thread that quote you.
    pub you_total: u32,
    /// Catalog page the thread was last seen on (XT "Show Page"), 1-based.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
}

/// Page per `board:thread_no`.
pub type WatchedPages = BTreeMap<String, u32>;

/// 1-based page of every thread listed in a catalog.
pub fn catalog_pages(pages: &[CatalogPage]) -> BTreeMap<u64, u32> {
    crate::service::catalog_pages_map(pages)
}

fn load_pages(store: &Store) -> WatchedPages {
    store
        .get_setting_json(WATCHED_PAGES_KEY)
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

/// Stores the catalog page of `threads` (watched threads of `board`); best effort.
pub fn record_watched_pages(
    store: &Store,
    board: &str,
    catalog: &[CatalogPage],
    threads: &[WatchedThread],
) {
    crate::service::record_watched_pages_inner(store, board, catalog, threads);
}

/// Fills in the stored page of each live thread (dead ones have none).
pub fn with_pages(
    mut statuses: Vec<WatchedThreadStatus>,
    pages: &WatchedPages,
) -> Vec<WatchedThreadStatus> {
    for s in &mut statuses {
        s.page = if s.thread.dead {
            None
        } else {
            pages
                .get(&scan_key(&s.thread.board, s.thread.thread_no))
                .copied()
        };
    }
    statuses
}

/// A newly found reply to one of your posts, for a desktop notification.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct YouReply {
    pub board: String,
    pub thread_no: u64,
    pub post_no: u64,
    pub subject: String,
    pub excerpt: String,
}

/// Result of `poll_watched_threads`.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct WatcherPollResult {
    pub threads: Vec<WatchedThreadStatus>,
    pub new_you_replies: Vec<YouReply>,
}

pub fn scan_key(board: &str, thread_no: u64) -> String {
    format!("{board}:{thread_no}")
}

/// Post numbers a comment quotes: every `#p<digits>` inside an `href` (same-thread
/// `#p123` and cross-thread `/g/thread/1#p123` links alike), in order, without repeats.
pub fn quoted_post_nos(com: &str) -> Vec<u64> {
    let mut out = Vec::new();
    let mut rest = com;
    while let Some(idx) = rest.find("href=\"") {
        rest = &rest[idx + 6..];
        let end = rest.find('"').unwrap_or(rest.len());
        let href = &rest[..end];
        if let Some(pos) = href.rfind("#p") {
            let digits: String = href[pos + 2..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            if let Ok(no) = digits.parse::<u64>()
                && !out.contains(&no)
            {
                out.push(no);
            }
        }
        rest = &rest[end..];
    }
    out
}

/// Posts after `scanned_no` that quote one of `your_posts` and are not your own.
pub fn find_replies_to_you<'a>(
    posts: &'a [Post],
    your_posts: &HashSet<u64>,
    scanned_no: u64,
) -> Vec<&'a Post> {
    find_replies_to_you_with(posts, your_posts, scanned_no, false)
}

/// Like [`find_replies_to_you`]; with `all_replies` (you started the thread and XT's
/// "Require OP Quote Link" is off) every reply counts as a reply to you, as in XT.
pub fn find_replies_to_you_with<'a>(
    posts: &'a [Post],
    your_posts: &HashSet<u64>,
    scanned_no: u64,
    all_replies: bool,
) -> Vec<&'a Post> {
    posts
        .iter()
        .filter(|p| p.no > scanned_no && !your_posts.contains(&p.no) && p.resto != 0)
        .filter(|p| {
            all_replies
                || p.com
                    .as_deref()
                    .is_some_and(|com| quoted_post_nos(com).iter().any(|q| your_posts.contains(q)))
        })
        .collect()
}

/// Whether every reply in a thread counts as quoting you (XT `Require OP Quote Link` off
/// and the OP is yours).
pub fn all_replies_quote_you(
    thread_no: u64,
    your_posts: &HashSet<u64>,
    require_op_quote: bool,
) -> bool {
    !require_op_quote && your_posts.contains(&thread_no)
}

/// Whether a live watched thread should be fetched to look for replies to you.
pub fn needs_you_scan(
    thread: &WatchedThread,
    entry: Option<&YouScanEntry>,
    has_your_posts: bool,
) -> bool {
    if thread.dead || !has_your_posts {
        return false;
    }
    match entry {
        None => true,
        Some(e) => e.scanned_no == 0 || e.scanned_replies != thread.total_replies,
    }
}

/// Adds newly found quoting posts to `entry`, returning the numbers that were new.
pub fn record_scan(
    entry: &mut YouScanEntry,
    posts: &[Post],
    your_posts: &HashSet<u64>,
    total_replies: u32,
) -> Vec<u64> {
    record_scan_with(entry, posts, your_posts, total_replies, false)
}

/// [`record_scan`] with XT's "every reply in your thread" rule (see
/// [`find_replies_to_you_with`]).
pub fn record_scan_with(
    entry: &mut YouScanEntry,
    posts: &[Post],
    your_posts: &HashSet<u64>,
    total_replies: u32,
    all_replies: bool,
) -> Vec<u64> {
    let found: Vec<u64> =
        find_replies_to_you_with(posts, your_posts, entry.scanned_no, all_replies)
            .into_iter()
            .map(|p| p.no)
            .filter(|no| !entry.quoting.contains(no))
            .collect();
    entry.quoting.extend(&found);
    entry.quoting.sort_unstable();
    if entry.quoting.len() > MAX_QUOTING_PER_THREAD {
        let drop = entry.quoting.len() - MAX_QUOTING_PER_THREAD;
        entry.quoting.drain(..drop);
    }
    if let Some(max) = posts.iter().map(|p| p.no).max() {
        entry.scanned_no = entry.scanned_no.max(max);
    }
    entry.scanned_replies = total_replies;
    found
}

/// Unread replies to you: quoting posts after the thread's last read post.
pub fn you_unread(entry: Option<&YouScanEntry>, last_seen_no: u64) -> u32 {
    entry.map_or(0, |e| {
        let n = e.quoting.iter().filter(|&&no| no > last_seen_no).count();
        u32::try_from(n).unwrap_or(u32::MAX)
    })
}

/// Joins the watched list with the scan state.
pub fn build_statuses(
    threads: Vec<WatchedThread>,
    state: &YouScanState,
) -> Vec<WatchedThreadStatus> {
    threads
        .into_iter()
        .map(|thread| {
            let entry = state.get(&scan_key(&thread.board, thread.thread_no));
            let you_unread = you_unread(entry, thread.last_seen_no);
            let you_total = entry.map_or(0, |e| u32::try_from(e.quoting.len()).unwrap_or(0));
            WatchedThreadStatus {
                thread,
                you_unread,
                you_total,
                page: None,
            }
        })
        .collect()
}

/// Plain-text excerpt of a 4chan comment: tags dropped, `<br>` as spaces, entities decoded.
pub fn comment_excerpt(com: &str, max_chars: usize) -> String {
    let with_breaks = com.replace("<br>", " ").replace("<wbr>", "");
    let mut text = String::with_capacity(with_breaks.len());
    let mut in_tag = false;
    for ch in with_breaks.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => text.push(ch),
            _ => {}
        }
    }
    let decoded = text
        .replace("&gt;", ">")
        .replace("&lt;", "<")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    let collapsed = decoded.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        collapsed
    } else {
        let cut: String = collapsed
            .chars()
            .take(max_chars.saturating_sub(1))
            .collect();
        format!("{}…", cut.trim_end())
    }
}

fn load_state(store: &Store) -> YouScanState {
    store
        .get_setting_json(YOU_SCAN_STATE_KEY)
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_value(v).ok())
        .unwrap_or_default()
}

fn save_state(store: &Store, state: &YouScanState) -> Result<(), String> {
    let value = serde_json::to_value(state).map_err(|e| e.to_string())?;
    store
        .save_setting_json(YOU_SCAN_STATE_KEY, &value)
        .map_err(|e| e.to_string())
}

/// Polls the watched threads. With `network` off it only reads what is stored.
pub async fn poll_watched_threads_inner(
    chan: &ChanClient,
    store: &Store,
    network: bool,
) -> Result<WatcherPollResult, String> {
    poll_watched_threads_skipping(chan, store, network, &HashSet::new()).await
}

/// [`poll_watched_threads_inner`] that leaves the (You) scan of the threads in `skip_scan`
/// (`(board, thread_no)`) to someone else: the native app's open thread tabs fetch and count
/// those themselves, so the watcher neither requests them again nor reports their replies.
/// Their reply counts and dead/archived state still come from the catalog.
pub async fn poll_watched_threads_skipping(
    chan: &ChanClient,
    store: &Store,
    network: bool,
    skip_scan: &HashSet<(String, u64)>,
) -> Result<WatcherPollResult, String> {
    let mut state = load_state(store);
    let mut new_you_replies = Vec::new();
    let require_op_quote = store
        .get_settings()
        .map(|s| s.watcher_require_op_quote)
        .unwrap_or(false);

    if network {
        let after = refresh_watched_threads_inner(chan, store).await?;

        for thread in &after {
            if skip_scan.contains(&(thread.board.clone(), thread.thread_no)) {
                continue;
            }
            let key = scan_key(&thread.board, thread.thread_no);
            let your_posts: HashSet<u64> = store
                .list_your_posts(&thread.board, Some(thread.thread_no))
                .map_err(|e| e.to_string())?
                .into_iter()
                .collect();
            if !needs_you_scan(thread, state.get(&key), !your_posts.is_empty()) {
                continue;
            }

            let posts = match chan.thread(&thread.board, thread.thread_no, false).await {
                Ok(res) => res.data,
                Err(ChanError::NotFound(_)) => {
                    store
                        .update_watched_stats(
                            &thread.board,
                            thread.thread_no,
                            0,
                            true,
                            thread.archived,
                        )
                        .map_err(|e| e.to_string())?;
                    continue;
                }
                Err(_) => continue,
            };

            let entry = state.entry(key).or_default();
            let first_scan = entry.scanned_no == 0;
            let all = all_replies_quote_you(thread.thread_no, &your_posts, require_op_quote);
            let found = record_scan_with(entry, &posts, &your_posts, thread.total_replies, all);
            let mut reported = 0usize;
            for no in found {
                if no <= thread.last_seen_no {
                    continue;
                }
                if first_scan && reported >= FIRST_SCAN_NOTIFY_CAP {
                    break;
                }
                let excerpt = posts
                    .iter()
                    .find(|p| p.no == no)
                    .and_then(|p| p.com.as_deref())
                    .map(|com| comment_excerpt(com, EXCERPT_CHARS))
                    .unwrap_or_default();
                new_you_replies.push(YouReply {
                    board: thread.board.clone(),
                    thread_no: thread.thread_no,
                    post_no: no,
                    subject: if thread.subject.is_empty() {
                        thread.teaser.clone()
                    } else {
                        thread.subject.clone()
                    },
                    excerpt,
                });
                reported += 1;
            }
        }
    }

    let threads = store.list_watched_threads().map_err(|e| e.to_string())?;
    let live: HashSet<String> = threads
        .iter()
        .map(|t| scan_key(&t.board, t.thread_no))
        .collect();
    let before_len = state.len();
    state.retain(|k, _| live.contains(k));
    if network || state.len() != before_len {
        save_state(store, &state)?;
    }

    Ok(WatcherPollResult {
        threads: with_pages(build_statuses(threads, &state), &load_pages(store)),
        new_you_replies,
    })
}

impl AppCore {
    /// Polls watched threads (optionally hitting the network) and returns `(You)` reply notifications.
    pub async fn poll_watched_threads(&self, network: bool) -> Result<WatcherPollResult, String> {
        poll_watched_threads_inner(&self.chan, &self.store, network).await
    }

    /// [`Self::poll_watched_threads`] without the (You) scan of `skip_scan` threads (see
    /// [`poll_watched_threads_skipping`]).
    pub async fn poll_watched_threads_skipping(
        &self,
        network: bool,
        skip_scan: HashSet<(String, u64)>,
    ) -> Result<WatcherPollResult, String> {
        poll_watched_threads_skipping(&self.chan, &self.store, network, &skip_scan).await
    }

    /// Updates the read progress and unread count of a watched thread.
    pub async fn set_watched_progress(
        &self,
        board: String,
        thread_no: u64,
        last_seen_no: u64,
        unread_count: u32,
    ) -> Result<(), String> {
        self.with_store(move |store| {
            store.set_watched_progress(&board, thread_no, last_seen_no, unread_count)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Mutex;

    use super::*;

    fn post(no: u64, com: &str) -> Post {
        Post {
            no,
            resto: 100,
            com: Some(com.to_owned()),
            ..Post::default()
        }
    }

    fn quote(no: u64) -> String {
        format!("<a href=\"#p{no}\" class=\"quotelink\">&gt;&gt;{no}</a>")
    }

    fn watched(board: &str, thread_no: u64, replies: u32, last_seen_no: u64) -> WatchedThread {
        WatchedThread {
            board: board.to_owned(),
            thread_no,
            subject: format!("Thread {thread_no}"),
            teaser: String::new(),
            thumb_tim: None,
            total_replies: replies,
            unread_count: 0,
            last_seen_no,
            dead: false,
            archived: false,
            updated_at: 1_700_000_000,
        }
    }

    #[test]
    fn quoted_post_nos_reads_same_and_cross_thread_links() {
        let com = format!(
            "{}<br>{}<br><a href=\"/g/thread/5#p77\" class=\"quotelink\">&gt;&gt;77</a> {}",
            quote(12),
            quote(34),
            quote(12)
        );
        assert_eq!(quoted_post_nos(&com), vec![12, 34, 77]);
        assert!(quoted_post_nos("no links &gt;&gt;12 here").is_empty());
        assert!(quoted_post_nos("<a href=\"https://example.com/\">x</a>").is_empty());
    }

    #[test]
    fn find_replies_to_you_skips_old_own_and_unrelated_posts() {
        let mine: HashSet<u64> = [101, 105].into_iter().collect();
        let posts = vec![
            post(100, "op"),
            post(101, "my post"),
            post(102, &quote(101)),
            post(103, &quote(100)),
            post(104, &format!("{} lol", quote(101))),
            post(105, &quote(101)),
            post(106, &format!("{}{}", quote(100), quote(105))),
        ];
        let found: Vec<u64> = find_replies_to_you(&posts, &mine, 102)
            .into_iter()
            .map(|p| p.no)
            .collect();
        assert_eq!(found, vec![104, 106]);
    }

    #[test]
    fn needs_you_scan_only_for_live_threads_with_your_posts_and_new_replies() {
        let t = watched("g", 100, 10, 100);
        assert!(!needs_you_scan(&t, None, false));
        assert!(needs_you_scan(&t, None, true));

        let unchanged = YouScanEntry {
            scanned_no: 150,
            scanned_replies: 10,
            quoting: vec![],
        };
        assert!(!needs_you_scan(&t, Some(&unchanged), true));

        let grown = YouScanEntry {
            scanned_replies: 8,
            ..unchanged.clone()
        };
        assert!(needs_you_scan(&t, Some(&grown), true));

        let mut dead = t.clone();
        dead.dead = true;
        assert!(!needs_you_scan(&dead, None, true));
    }

    #[test]
    fn record_scan_accumulates_and_counts_unread_after_last_read() {
        let mine: HashSet<u64> = [101].into_iter().collect();
        let mut entry = YouScanEntry::default();
        let first = vec![post(100, "op"), post(101, "mine"), post(102, &quote(101))];
        assert_eq!(record_scan(&mut entry, &first, &mine, 2), vec![102]);
        assert_eq!(entry.scanned_no, 102);
        assert_eq!(entry.scanned_replies, 2);

        let mut second = first.clone();
        second.push(post(103, "unrelated"));
        second.push(post(104, &quote(101)));
        assert_eq!(record_scan(&mut entry, &second, &mine, 4), vec![104]);
        assert_eq!(entry.quoting, vec![102, 104]);

        assert_eq!(you_unread(Some(&entry), 101), 2);
        assert_eq!(you_unread(Some(&entry), 102), 1);
        assert_eq!(you_unread(Some(&entry), 104), 0);
        assert_eq!(you_unread(None, 0), 0);
    }

    #[test]
    fn build_statuses_joins_scan_state_by_board_and_thread() {
        let mut state = YouScanState::new();
        state.insert(
            scan_key("g", 100),
            YouScanEntry {
                scanned_no: 110,
                scanned_replies: 9,
                quoting: vec![103, 108, 110],
            },
        );
        let statuses = build_statuses(
            vec![watched("g", 100, 9, 105), watched("a", 100, 3, 100)],
            &state,
        );
        assert_eq!(statuses[0].you_unread, 2);
        assert_eq!(statuses[0].you_total, 3);
        assert_eq!(statuses[1].you_unread, 0);
        assert_eq!(statuses[1].you_total, 0);

        let json = serde_json::to_value(&statuses[0]).unwrap();
        assert_eq!(json["board"], "g");
        assert_eq!(json["thread_no"], 100);
        assert_eq!(json["you_unread"], 2);
    }

    #[test]
    fn comment_excerpt_strips_tags_and_decodes_entities() {
        let com = format!(
            "{}<br><span class=\"quote\">&gt;implying</span><br>it&#039;s &quot;fine&quot; &amp; good",
            quote(5)
        );
        assert_eq!(
            comment_excerpt(&com, 140),
            ">>5 >implying it's \"fine\" & good"
        );
        let long = "word ".repeat(50);
        let cut = comment_excerpt(&long, 20);
        assert!(cut.ends_with('…'));
        assert!(cut.chars().count() <= 20);
    }

    async fn spawn_server<F>(handler: F) -> (String, Arc<Mutex<Vec<String>>>)
    where
        F: Fn(&str) -> (&'static str, String) + Send + Sync + 'static,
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
                    let req = String::from_utf8_lossy(&buf);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .to_owned();
                    recorded.lock().await.push(path.clone());
                    let (status, body) = handler(&path);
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
        (format!("http://{addr}"), recorded)
    }

    fn thread_json(posts: &[(u64, String)]) -> String {
        let items: Vec<serde_json::Value> = posts
            .iter()
            .map(|(no, com)| {
                serde_json::json!({
                    "no": no,
                    "resto": if *no == 100 { 0 } else { 100 },
                    "time": 1_700_000_000,
                    "com": com,
                })
            })
            .collect();
        serde_json::json!({ "posts": items }).to_string()
    }

    #[tokio::test]
    async fn poll_fetches_only_threads_you_posted_in_and_reports_new_quotes_once() {
        let round = Arc::new(AtomicU32::new(0));
        let round_bg = Arc::clone(&round);
        let (base, recorded) = spawn_server(move |path| {
            let r = round_bg.load(Ordering::SeqCst);
            match path {
                "/g/catalog.json" => {
                    let replies = if r == 0 { 2 } else { 4 };
                    let body = serde_json::json!([{ "page": 1, "threads": [
                        { "no": 100, "resto": 0, "replies": replies },
                        { "no": 200, "resto": 0, "replies": 10 + r },
                    ]}]);
                    ("200 OK", body.to_string())
                }
                "/g/thread/100.json" => {
                    let mut posts = vec![
                        (100, "op".to_owned()),
                        (101, "my post".to_owned()),
                        (102, format!("{} first reply", quote(101))),
                    ];
                    if r > 0 {
                        posts.push((103, "unrelated".to_owned()));
                        posts.push((104, format!("{}<br>second &gt;reply", quote(101))));
                    }
                    ("200 OK", thread_json(&posts))
                }
                "/g/thread/300.json" => (
                    "200 OK",
                    serde_json::json!({ "posts": [
                        { "no": 300, "resto": 0, "time": 1, "archived": 1 }
                    ]})
                    .to_string(),
                ),
                _ => ("404 Not Found", "{}".to_owned()),
            }
        })
        .await;

        let chan = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::ZERO)
            .with_thread_ttl(Duration::ZERO)
            .with_catalog_ttl(Duration::ZERO);
        let store = Store::open_in_memory().unwrap();
        store
            .upsert_watched_thread(&watched("g", 100, 1, 101))
            .unwrap();
        store
            .upsert_watched_thread(&watched("g", 200, 9, 200))
            .unwrap();
        store
            .upsert_watched_thread(&watched("g", 300, 5, 300))
            .unwrap();
        store.add_your_post("g", 100, 101).unwrap();

        let offline = poll_watched_threads_inner(&chan, &store, false)
            .await
            .unwrap();
        assert!(recorded.lock().await.is_empty());
        assert_eq!(offline.threads.len(), 3);
        assert!(offline.threads.iter().all(|t| t.you_unread == 0));

        let first = poll_watched_threads_inner(&chan, &store, true)
            .await
            .unwrap();
        {
            let mut paths = recorded.lock().await.clone();
            paths.sort();
            assert_eq!(
                paths.as_slice(),
                &[
                    "/g/catalog.json",
                    "/g/thread/100.json",
                    "/g/thread/300.json"
                ]
            );
        }
        assert_eq!(
            first
                .new_you_replies
                .iter()
                .map(|r| r.post_no)
                .collect::<Vec<_>>(),
            vec![102]
        );
        let t100 = first
            .threads
            .iter()
            .find(|t| t.thread.thread_no == 100)
            .unwrap();
        assert_eq!(t100.you_unread, 1);
        let t300 = first
            .threads
            .iter()
            .find(|t| t.thread.thread_no == 300)
            .unwrap();
        assert!(t300.thread.dead && t300.thread.archived);

        recorded.lock().await.clear();
        let again = poll_watched_threads_inner(&chan, &store, true)
            .await
            .unwrap();
        assert_eq!(recorded.lock().await.as_slice(), &["/g/catalog.json"]);
        assert!(again.new_you_replies.is_empty());

        round.store(1, Ordering::SeqCst);
        recorded.lock().await.clear();
        let second = poll_watched_threads_inner(&chan, &store, true)
            .await
            .unwrap();
        assert_eq!(
            recorded.lock().await.as_slice(),
            &["/g/catalog.json", "/g/thread/100.json"]
        );
        assert_eq!(second.new_you_replies.len(), 1);
        let reply = &second.new_you_replies[0];
        assert_eq!(
            (reply.board.as_str(), reply.thread_no, reply.post_no),
            ("g", 100, 104)
        );
        assert_eq!(reply.excerpt, ">>101 second >reply");
        let t100 = second
            .threads
            .iter()
            .find(|t| t.thread.thread_no == 100)
            .unwrap();
        assert_eq!(t100.you_unread, 2);
        assert_eq!(t100.you_total, 2);

        store.set_watched_progress("g", 100, 102, 2).unwrap();
        let read = poll_watched_threads_inner(&chan, &store, false)
            .await
            .unwrap();
        let t100 = read
            .threads
            .iter()
            .find(|t| t.thread.thread_no == 100)
            .unwrap();
        assert_eq!(t100.you_unread, 1);
        assert_eq!(t100.thread.unread_count, 2);
    }

    #[tokio::test]
    async fn only_a_fresh_thread_answer_kills_or_revives() {
        let failing = Arc::new(AtomicU32::new(1));
        let failing_server = Arc::clone(&failing);
        let (base, recorded) = spawn_server(move |path| {
            let down = failing_server.load(Ordering::SeqCst) == 1;
            match path {
                "/g/catalog.json" => ("200 OK", "[]".to_owned()),
                "/g/thread/100.json" if down => ("503 Service Unavailable", "{}".to_owned()),
                "/g/thread/100.json" => ("200 OK", thread_json(&[(100, "op".to_owned())])),
                "/g/thread/300.json" => ("200 OK", thread_json(&[(300, "op".to_owned())])),
                "/g/thread/400.json" if down => ("500 Internal Server Error", "{}".to_owned()),
                _ => ("404 Not Found", "{}".to_owned()),
            }
        })
        .await;
        let chan = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::ZERO);
        let store = Store::open_in_memory().unwrap();
        for (no, dead) in [(100, false), (200, false), (300, true), (400, true)] {
            let mut thread = watched("g", no, 3, no);
            thread.dead = dead;
            store.upsert_watched_thread(&thread).unwrap();
        }
        let dead = |store: &Store, no| store.get_watched_thread("g", no).unwrap().unwrap().dead;

        poll_watched_threads_inner(&chan, &store, true)
            .await
            .unwrap();
        assert!(!dead(&store, 100), "a 503 is not a death");
        assert!(dead(&store, 200), "a 404 is");
        assert!(!dead(&store, 300), "wrongly dead threads come back");
        assert!(dead(&store, 400), "a 500 is not a revival");

        failing.store(0, Ordering::SeqCst);
        recorded.lock().await.clear();
        poll_watched_threads_inner(&chan, &store, true)
            .await
            .unwrap();
        let paths = recorded.lock().await.clone();
        assert!(
            !paths.contains(&"/g/thread/200.json".to_owned()),
            "{paths:?}"
        );
        assert!(
            paths.contains(&"/g/thread/400.json".to_owned()),
            "{paths:?}"
        );
        assert!(!dead(&store, 100) && dead(&store, 400));
    }

    #[tokio::test]
    async fn skipped_threads_get_catalog_stats_but_no_thread_fetch_or_reports() {
        let (base, recorded) = spawn_server(move |path| match path {
            "/g/catalog.json" => (
                "200 OK",
                serde_json::json!([{ "page": 1, "threads": [
                    { "no": 100, "resto": 0, "replies": 2 },
                ]}])
                .to_string(),
            ),
            "/g/thread/100.json" => (
                "200 OK",
                thread_json(&[
                    (100, "op".to_owned()),
                    (101, "my post".to_owned()),
                    (102, quote(101)),
                ]),
            ),
            _ => ("404 Not Found", "{}".to_owned()),
        })
        .await;
        let chan = ChanClient::with_bases(&base, &base)
            .unwrap()
            .with_rate_limit(Duration::ZERO)
            .with_thread_ttl(Duration::ZERO)
            .with_catalog_ttl(Duration::ZERO);
        let store = Store::open_in_memory().unwrap();
        store
            .upsert_watched_thread(&watched("g", 100, 0, 101))
            .unwrap();
        store.add_your_post("g", 100, 101).unwrap();

        let skip: HashSet<(String, u64)> = [("g".to_owned(), 100)].into_iter().collect();
        let res = poll_watched_threads_skipping(&chan, &store, true, &skip)
            .await
            .unwrap();
        assert_eq!(recorded.lock().await.as_slice(), &["/g/catalog.json"]);
        assert!(res.new_you_replies.is_empty());
        assert_eq!(res.threads[0].thread.total_replies, 2);
        assert_eq!(res.threads[0].thread.unread_count, 2);

        // Once the tab is gone the scan catches up from scratch.
        recorded.lock().await.clear();
        let res = poll_watched_threads_inner(&chan, &store, true)
            .await
            .unwrap();
        assert_eq!(
            recorded.lock().await.as_slice(),
            &["/g/catalog.json", "/g/thread/100.json"]
        );
        assert_eq!(res.new_you_replies.len(), 1);
    }

    #[test]
    fn every_reply_quotes_you_in_your_own_thread_unless_op_quote_required() {
        let mine: HashSet<u64> = [100].into_iter().collect();
        let mut op = post(100, "my thread");
        op.resto = 0;
        let posts = vec![op, post(101, "no quote"), post(102, &quote(100))];
        assert!(all_replies_quote_you(100, &mine, false));
        assert!(!all_replies_quote_you(100, &mine, true));
        assert!(!all_replies_quote_you(200, &mine, false));
        let all: Vec<u64> = find_replies_to_you_with(&posts, &mine, 0, true)
            .into_iter()
            .map(|p| p.no)
            .collect();
        assert_eq!(all, vec![101, 102]);
        let quoted: Vec<u64> = find_replies_to_you_with(&posts, &mine, 0, false)
            .into_iter()
            .map(|p| p.no)
            .collect();
        assert_eq!(quoted, vec![102]);
    }

    #[test]
    fn watched_thread_pages_come_from_the_catalog() {
        let page = |n: u32, nos: &[u64]| CatalogPage {
            page: n,
            threads: nos.iter().map(|&no| post(no, "")).collect(),
        };
        let pages = catalog_pages(&[page(1, &[10, 11]), page(2, &[12]), page(0, &[13])]);
        assert_eq!(pages.get(&10), Some(&1));
        assert_eq!(pages.get(&12), Some(&2));
        assert_eq!(pages.get(&13), Some(&3));

        let store = Store::open_in_memory().unwrap();
        let watched = |no: u64, dead: bool| WatchedThread {
            board: "g".into(),
            thread_no: no,
            subject: String::new(),
            teaser: String::new(),
            thumb_tim: None,
            total_replies: 0,
            unread_count: 0,
            last_seen_no: 0,
            dead,
            archived: false,
            updated_at: 0,
        };
        let threads = vec![watched(12, false), watched(99, false)];
        record_watched_pages(&store, "g", &[page(1, &[10]), page(2, &[12])], &threads);
        let statuses = with_pages(
            build_statuses(
                vec![watched(12, false), watched(99, false), watched(12, true)],
                &YouScanState::new(),
            ),
            &load_pages(&store),
        );
        assert_eq!(statuses[0].page, Some(2));
        assert_eq!(statuses[1].page, None);
        assert_eq!(statuses[2].page, None, "dead threads have no page");
        let json = serde_json::to_value(&statuses[0]).unwrap();
        assert_eq!(json["page"], 2);
        assert!(
            serde_json::to_value(&statuses[1])
                .unwrap()
                .get("page")
                .is_none()
        );
    }
}
