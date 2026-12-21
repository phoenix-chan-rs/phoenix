//! Pure logic of the paged board index (`src/index_view.ts`): thread hide state from manual
//! hiding + XT filters, reply visibility, Pin Watched / Anchor Hidden ordering, and the flat row
//! list the virtualized view draws (one row per OP / omitted line / reply, so expanded threads
//! stay virtualized too).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use app_core::comment_ast::decode_entities;
use app_core::filter_ui::{field_values, post_has_file};
use chan_api::{IndexThread, Post};
use filters::{EvalOptions, XtFilterEngine, XtMatch, XtPost};
use storage::{HiddenPost, HiddenPosterId, HiddenThread};

/// Pages shown when `/boards.json` has not said how many a board has (`DEFAULT_PAGES`).
pub const DEFAULT_PAGES: u32 = 10;

/// How long a fetched page is reused without asking 4chan again (`PAGE_CACHE_MS`).
pub const PAGE_CACHE_SECS: u64 = 20;

/// Number of index pages of a board.
pub fn page_count(board_pages: Option<u32>) -> u32 {
    board_pages
        .filter(|p| *p > 0)
        .unwrap_or(DEFAULT_PAGES)
        .max(1)
}

/// Hide state of one thread on the page (`threadHidden`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThreadState {
    pub hidden: bool,
    pub stub: bool,
    pub reason: String,
    pub manual: bool,
    pub highlight: bool,
    pub top: bool,
}

pub fn thread_state(
    manual: Option<&HiddenThread>,
    m: Option<&XtMatch>,
    revealed: bool,
) -> ThreadState {
    let filtered = m.is_some_and(|m| m.hidden);
    ThreadState {
        hidden: (manual.is_some() || filtered) && !revealed,
        stub: match manual {
            Some(h) => h.make_stub,
            None => m.is_some_and(|m| m.stub),
        },
        reason: crate::catalog_model::hide_reason(manual, m),
        manual: manual.is_some(),
        highlight: m.is_some_and(|m| m.highlight),
        top: m.is_some_and(|m| m.top),
    }
}

/// XT filter result for one post (`None` when nothing matched).
pub fn evaluate_post(
    engine: &XtFilterEngine,
    board: &str,
    post: &Post,
    is_op: bool,
    filter_stubs: bool,
) -> Option<XtMatch> {
    if !engine.has_rules() {
        return None;
    }
    let values = |field: &str| field_values(post, field, is_op);
    let m = engine.evaluate(
        &XtPost {
            board,
            is_op,
            has_file: post_has_file(post),
            values: &values,
        },
        EvalOptions {
            hideable: true,
            default_stub: filter_stubs,
        },
    );
    m.is_match().then_some(m)
}

/// How a reply preview is drawn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyVis {
    Shown { highlight: bool },
    Stub { reason: String },
    Gone,
}

/// Hidden reply lists of one thread (manual post hiding and poster-ID hiding).
#[derive(Debug, Clone, Default)]
pub struct ThreadHiddenLists {
    pub posts: Vec<HiddenPost>,
    pub poster_ids: Vec<HiddenPosterId>,
}

/// Visibility of a reply: manual hiding, poster-ID hiding, then XT filters.
pub fn reply_vis(
    post: &Post,
    lists: Option<&ThreadHiddenLists>,
    m: Option<&XtMatch>,
    revealed: bool,
) -> ReplyVis {
    if revealed {
        return ReplyVis::Shown {
            highlight: m.is_some_and(|m| m.highlight),
        };
    }
    if let Some(lists) = lists {
        if let Some(h) = lists.posts.iter().find(|h| h.post_no == post.no) {
            return if h.make_stub {
                ReplyVis::Stub {
                    reason: if h.reason.is_empty() {
                        "Hidden manually".into()
                    } else {
                        h.reason.clone()
                    },
                }
            } else {
                ReplyVis::Gone
            };
        }
        if let Some(id) = post.id.as_deref()
            && let Some(h) = lists.poster_ids.iter().find(|h| h.poster_id == id)
        {
            return if h.make_stub {
                ReplyVis::Stub {
                    reason: format!("Poster ID {id} hidden"),
                }
            } else {
                ReplyVis::Gone
            };
        }
    }
    match m {
        Some(m) if m.hidden => {
            if m.stub {
                ReplyVis::Stub {
                    reason: m.reason.clone().unwrap_or_else(|| "Filtered".into()),
                }
            } else {
                ReplyVis::Gone
            }
        }
        _ => ReplyVis::Shown {
            highlight: m.is_some_and(|m| m.highlight),
        },
    }
}

/// One row of the virtualized index list. `t` indexes the page's threads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndexRow {
    /// Toolbar (board title, page meta, Show hidden) + top pager.
    Header,
    /// The one-line stub of a hidden thread.
    Stub {
        t: usize,
    },
    Op {
        t: usize,
    },
    /// `N replies omitted. Click here to view.` with the `+`/`−` expand button.
    Omitted {
        t: usize,
    },
    /// Reply `post` (index into the thread's shown posts, 0 = OP).
    Reply {
        t: usize,
        post: usize,
    },
    ReplyStub {
        t: usize,
        post: usize,
    },
    /// Separator after a thread (`border-bottom: 1px solid var(--hr-color)`).
    ThreadEnd {
        t: usize,
    },
    /// `No threads on this page.`
    Empty,
    /// Bottom pager.
    Footer,
}

/// Posts shown for a thread: the full thread when expanded, else OP + last replies.
pub fn thread_posts(thread: &IndexThread, expanded: Option<&Arc<Vec<Post>>>) -> Vec<Post> {
    match expanded {
        Some(full) if !full.is_empty() => full.as_ref().clone(),
        _ => {
            let mut v = Vec::with_capacity(thread.replies.len() + 1);
            v.push(thread.op.clone());
            v.extend(thread.replies.iter().cloned());
            v
        }
    }
}

/// Inputs of [`build_rows`].
pub struct RowInputs<'a> {
    pub threads: &'a [IndexThread],
    pub states: &'a [ThreadState],
    /// Posts shown per thread (OP first), see [`thread_posts`].
    pub posts: &'a [Vec<Post>],
    /// Reply visibility per thread and post (same shape as `posts`; index 0 unused).
    pub reply_vis: &'a [Vec<ReplyVis>],
    pub expanded: &'a HashSet<u64>,
    pub show_hidden: bool,
    pub watched: &'a HashSet<u64>,
    pub pin_watched: bool,
    pub anchor_hidden: bool,
}

/// Result of [`build_rows`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IndexLayout {
    pub rows: Vec<IndexRow>,
    /// Threads drawn (not stubs or left out).
    pub shown: usize,
    pub hidden: usize,
}

/// Orders the threads (`orderIndexThreads`) and flattens them into rows.
pub fn build_rows(i: &RowInputs<'_>) -> IndexLayout {
    let order: Vec<usize> = app_core::xt_config::order_index_threads(
        &(0..i.threads.len()).collect::<Vec<_>>(),
        |t| i.watched.contains(&i.threads[*t].op.no),
        |t| i.states[*t].hidden,
        i.pin_watched,
        i.anchor_hidden,
    );
    let mut out = IndexLayout {
        rows: vec![IndexRow::Header],
        ..Default::default()
    };
    // XT "top" filter matches go first, keeping the order otherwise.
    let mut order = order;
    order.sort_by_key(|t| !i.states[*t].top || i.states[*t].hidden);
    for t in order {
        let thread = &i.threads[t];
        let state = &i.states[t];
        if state.hidden {
            out.hidden += 1;
            if !i.show_hidden {
                if state.stub {
                    out.rows.push(IndexRow::Stub { t });
                }
                continue;
            }
        }
        out.shown += 1;
        out.rows.push(IndexRow::Op { t });
        let expanded = i.expanded.contains(&thread.op.no);
        if thread.omitted_posts > 0 || expanded {
            out.rows.push(IndexRow::Omitted { t });
        }
        let posts = &i.posts[t];
        for (ix, _) in posts.iter().enumerate().skip(1) {
            match i.reply_vis[t].get(ix) {
                Some(ReplyVis::Gone) => {}
                Some(ReplyVis::Stub { .. }) => out.rows.push(IndexRow::ReplyStub { t, post: ix }),
                _ => out.rows.push(IndexRow::Reply { t, post: ix }),
            }
        }
        out.rows.push(IndexRow::ThreadEnd { t });
    }
    if i.threads.is_empty() {
        out.rows.push(IndexRow::Empty);
    }
    out.rows.push(IndexRow::Footer);
    out
}

/// ` · Page 2 of 10 · 15 threads (2 hidden)`.
pub fn meta_text(page: u32, count: u32, shown: usize, hidden: usize) -> String {
    let mut s = format!(" · Page {page} of {count} · {shown} threads");
    if hidden > 0 {
        s.push_str(&format!(" ({hidden} hidden)"));
    }
    s
}

/// The omitted line: ` 5 replies and 2 images omitted. ` or ` Showing all 40 replies.`
pub fn omitted_text(
    omitted_posts: u32,
    omitted_images: u32,
    expanded_replies: Option<usize>,
) -> String {
    if let Some(n) = expanded_replies {
        return format!(
            "Showing all {n} {}.",
            if n == 1 { "reply" } else { "replies" }
        );
    }
    let mut s = format!(
        "{omitted_posts} {}",
        if omitted_posts == 1 {
            "reply"
        } else {
            "replies"
        }
    );
    if omitted_images > 0 {
        s.push_str(&format!(
            " and {omitted_images} {}",
            if omitted_images == 1 {
                "image"
            } else {
                "images"
            }
        ));
    }
    s.push_str(" omitted.");
    s
}

/// Stub label `Subject (40) · Thread No.123`, plus ` hidden (reason)` with XT "Filter Reason".
pub fn stub_label(op: &Post, reason: &str, show_reason: bool) -> String {
    let sub = decode_entities(op.sub.as_deref().unwrap_or(""))
        .trim()
        .to_owned();
    let base = if sub.is_empty() {
        format!("Thread No.{}", op.no)
    } else {
        format!(
            "{} · Thread No.{}",
            sub.chars().take(40).collect::<String>(),
            op.no
        )
    };
    if show_reason {
        format!("{base} hidden ({reason})")
    } else {
        base
    }
}

/// Reply stub label `Name No.123`, plus ` (reason)` with XT "Filter Reason".
pub fn reply_stub_label(post: &Post, reason: &str, show_reason: bool) -> String {
    let name = decode_entities(post.name.as_deref().unwrap_or("Anonymous"));
    if show_reason {
        format!("{name} No.{} ({reason})", post.no)
    } else {
        format!("{name} No.{}", post.no)
    }
}

/// The error text of a failed page load (`/g/ has no page 11.` for 404s).
pub fn load_error_text(board: &str, page: u32, error: &str) -> String {
    if error.contains("404") {
        format!("/{board}/ has no page {page}.")
    } else {
        format!("Failed to load /{board}/ page {page}: {error}")
    }
}

/// Matches for every OP of the page.
pub fn op_matches(
    engine: &XtFilterEngine,
    board: &str,
    threads: &[IndexThread],
    filter_stubs: bool,
) -> Vec<Option<XtMatch>> {
    threads
        .iter()
        .map(|t| evaluate_post(engine, board, &t.op, true, filter_stubs))
        .collect()
}

/// Hidden reply lists keyed by thread number.
pub type HiddenLists = HashMap<u64, ThreadHiddenLists>;

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn post(no: u64, resto: u64) -> Post {
        Post {
            no,
            resto,
            ..Post::default()
        }
    }

    fn thread(no: u64, replies: &[u64], omitted: u32) -> IndexThread {
        IndexThread {
            op: Post {
                sub: Some(format!("Thread {no}")),
                ..post(no, 0)
            },
            replies: replies.iter().map(|r| post(*r, no)).collect(),
            omitted_posts: omitted,
            omitted_images: 0,
        }
    }

    fn hidden(no: u64, stub: bool) -> HiddenThread {
        HiddenThread {
            board: "g".into(),
            thread_no: no,
            make_stub: stub,
            reason: "Hidden manually".into(),
            created_at: 0,
        }
    }

    struct Fixture {
        threads: Vec<IndexThread>,
        states: Vec<ThreadState>,
        posts: Vec<Vec<Post>>,
        vis: Vec<Vec<ReplyVis>>,
    }

    fn fixture(threads: Vec<IndexThread>, states: Vec<ThreadState>) -> Fixture {
        let posts: Vec<Vec<Post>> = threads.iter().map(|t| thread_posts(t, None)).collect();
        let vis = posts
            .iter()
            .map(|p| vec![ReplyVis::Shown { highlight: false }; p.len()])
            .collect();
        Fixture {
            threads,
            states,
            posts,
            vis,
        }
    }

    fn rows(f: &Fixture, show_hidden: bool, watched: &[u64], pin: bool) -> IndexLayout {
        let watched: HashSet<u64> = watched.iter().copied().collect();
        build_rows(&RowInputs {
            threads: &f.threads,
            states: &f.states,
            posts: &f.posts,
            reply_vis: &f.vis,
            expanded: &HashSet::new(),
            show_hidden,
            watched: &watched,
            pin_watched: pin,
            anchor_hidden: true,
        })
    }

    #[test]
    fn rows_map_op_omitted_and_last_replies() {
        let f = fixture(
            vec![thread(10, &[11, 12], 5), thread(20, &[], 0)],
            vec![ThreadState::default(), ThreadState::default()],
        );
        let l = rows(&f, false, &[], false);
        assert_eq!(
            l.rows,
            vec![
                IndexRow::Header,
                IndexRow::Op { t: 0 },
                IndexRow::Omitted { t: 0 },
                IndexRow::Reply { t: 0, post: 1 },
                IndexRow::Reply { t: 0, post: 2 },
                IndexRow::ThreadEnd { t: 0 },
                IndexRow::Op { t: 1 },
                IndexRow::ThreadEnd { t: 1 },
                IndexRow::Footer,
            ]
        );
        assert_eq!((l.shown, l.hidden), (2, 0));
    }

    #[test]
    fn hidden_threads_stub_or_vanish_and_show_hidden_reveals() {
        let stubbed = thread_state(Some(&hidden(10, true)), None, false);
        let gone = thread_state(Some(&hidden(20, false)), None, false);
        assert!(stubbed.hidden && stubbed.stub && stubbed.manual);
        assert_eq!(stubbed.reason, "Hidden manually");
        let f = fixture(
            vec![thread(10, &[], 0), thread(20, &[], 0), thread(30, &[], 0)],
            vec![stubbed, gone, ThreadState::default()],
        );
        let l = rows(&f, false, &[], false);
        // anchored: visible thread first, then the stub; the stub-less one vanishes
        assert_eq!(
            l.rows,
            vec![
                IndexRow::Header,
                IndexRow::Op { t: 2 },
                IndexRow::ThreadEnd { t: 2 },
                IndexRow::Stub { t: 0 },
                IndexRow::Footer,
            ]
        );
        assert_eq!((l.shown, l.hidden), (1, 2));
        let all = rows(&f, true, &[], false);
        assert_eq!(all.shown, 3);
        assert!(all.rows.contains(&IndexRow::Op { t: 1 }));
        // revealed threads are not hidden
        assert!(!thread_state(Some(&hidden(10, true)), None, true).hidden);
    }

    #[test]
    fn pin_watched_moves_threads_up() {
        let f = fixture(
            vec![thread(10, &[], 0), thread(20, &[], 0)],
            vec![ThreadState::default(), ThreadState::default()],
        );
        let l = rows(&f, false, &[20], true);
        assert_eq!(l.rows[1], IndexRow::Op { t: 1 });
        let l = rows(&f, false, &[20], false);
        assert_eq!(l.rows[1], IndexRow::Op { t: 0 });
    }

    #[test]
    fn reply_visibility_from_lists_and_filters() {
        let lists = ThreadHiddenLists {
            posts: vec![HiddenPost {
                board: "g".into(),
                thread_no: 10,
                post_no: 11,
                make_stub: true,
                hide_recursively: false,
                reason: String::new(),
                created_at: 0,
            }],
            poster_ids: vec![HiddenPosterId {
                board: "g".into(),
                thread_no: 10,
                poster_id: "abc".into(),
                make_stub: false,
                hide_recursively: false,
                created_at: 0,
            }],
        };
        assert_eq!(
            reply_vis(&post(11, 10), Some(&lists), None, false),
            ReplyVis::Stub {
                reason: "Hidden manually".into()
            }
        );
        let by_id = Post {
            id: Some("abc".into()),
            ..post(12, 10)
        };
        assert_eq!(reply_vis(&by_id, Some(&lists), None, false), ReplyVis::Gone);
        assert_eq!(
            reply_vis(&by_id, Some(&lists), None, true),
            ReplyVis::Shown { highlight: false }
        );
        assert_eq!(
            reply_vis(&post(13, 10), Some(&lists), None, false),
            ReplyVis::Shown { highlight: false }
        );
    }

    #[test]
    fn filters_hide_and_highlight_index_posts() {
        let mut map = BTreeMap::new();
        map.insert(
            "subject".to_owned(),
            "/spam/i;stub:no\n/good/i;highlight".to_owned(),
        );
        let engine = XtFilterEngine::new(&map);
        let threads = vec![thread(10, &[], 0), thread(20, &[], 0)];
        let mut threads = threads;
        threads[0].op.sub = Some("SPAM here".into());
        threads[1].op.sub = Some("good thread".into());
        let m = op_matches(&engine, "g", &threads, true);
        let s0 = thread_state(None, m[0].as_ref(), false);
        let s1 = thread_state(None, m[1].as_ref(), false);
        assert!(s0.hidden && !s0.stub);
        assert!(!s1.hidden && s1.highlight);
    }

    #[test]
    fn texts() {
        assert_eq!(page_count(None), 10);
        assert_eq!(page_count(Some(0)), 10);
        assert_eq!(page_count(Some(16)), 16);
        assert_eq!(meta_text(2, 10, 15, 0), " · Page 2 of 10 · 15 threads");
        assert_eq!(
            meta_text(1, 10, 13, 2),
            " · Page 1 of 10 · 13 threads (2 hidden)"
        );
        assert_eq!(omitted_text(1, 0, None), "1 reply omitted.");
        assert_eq!(omitted_text(5, 2, None), "5 replies and 2 images omitted.");
        assert_eq!(omitted_text(5, 1, None), "5 replies and 1 image omitted.");
        assert_eq!(omitted_text(5, 1, Some(40)), "Showing all 40 replies.");
        let op = Post {
            sub: Some("A &amp; B".into()),
            ..post(7, 0)
        };
        assert_eq!(stub_label(&op, "Hidden", false), "A & B · Thread No.7");
        assert_eq!(
            stub_label(&post(7, 0), "spam", true),
            "Thread No.7 hidden (spam)"
        );
        assert_eq!(reply_stub_label(&post(8, 7), "x", false), "Anonymous No.8");
        assert_eq!(load_error_text("g", 11, "HTTP 404"), "/g/ has no page 11.");
        assert!(load_error_text("g", 2, "timeout").starts_with("Failed to load /g/ page 2"));
        let t = thread(10, &[11], 3);
        let full = Arc::new(vec![post(10, 0), post(11, 10), post(12, 10)]);
        assert_eq!(thread_posts(&t, None).len(), 2);
        assert_eq!(thread_posts(&t, Some(&full)).len(), 3);
    }
}
