//! UI-free model of Step 4.2 (quote previews, inline quotes, dead quotes, quote threading
//! helpers), ported from `src/thread.ts` and `src/archive_quotes.ts`:
//!
//! * [`place_preview`]: `positionFloatingBox` (the hover preview sits 16px right of / below
//!   the pointer, flips to the other side when it would overflow, and is clamped 12px inside
//!   the window).
//! * [`InlineState`]: which quote / backlink of which rendered post has its target inlined
//!   (XT Quote Inlining). Every rendered post has a *render key*: the post number for posts of
//!   the list, [`InlineSlot::child_key`] for inlined copies, so the same post can be inlined in
//!   several places (including inside other inlined posts) without sharing hover or selection state.
//!   Closing a slot closes everything opened inside it. Inlined backlinks drive XT Forward
//!   Hiding ([`InlineState::forwarded`]).
//! * [`quote_click`]: what a click on a quote does (inline toggle or jump) for the XT
//!   settings, with the recursion guard of `collectAncestorChain`.
//! * [`FetchCache`]: remote lookups (archived dead quotes, cross-thread threads) with their
//!   loading / not found / failed states; failures are retried, "not found" is remembered.
//! * [`archive_search_route`]: FoolFuuka search page URL → native `ArchiveSearch` route.
//! * [`next_quoting_you`]: XT "Next/Previous Post Quoting You".

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;

use app_core::tabs::Route;

/// Gap between the pointer and the preview (`positionFloatingBox(.., 16)`).
pub const PREVIEW_OFFSET_PX: f32 = 16.0;
/// Distance kept from the window edges.
pub const PREVIEW_MARGIN_PX: f32 = 12.0;
/// `.hover-preview { max-width: min(680px, calc(100vw - 24px)) }`.
pub const PREVIEW_MAX_WIDTH_PX: f32 = 680.0;
/// Inline quotes nest at most this deep (the ancestor chain already prevents cycles).
pub const MAX_INLINE_DEPTH: usize = 24;
/// Threads kept for cross-thread previews (`MAX_CACHED_THREADS`).
pub const MAX_CACHED_THREADS: usize = 30;
/// Archived posts kept for dead-quote previews.
pub const MAX_CACHED_ARCHIVED: usize = 200;

/// Top-left corner of a `size` preview for a pointer at `cursor` in a `viewport` window
/// (all in logical pixels), as `positionFloatingBox` does it.
pub fn place_preview(cursor: (f32, f32), size: (f32, f32), viewport: (f32, f32)) -> (f32, f32) {
    let axis = |c: f32, len: f32, view: f32| {
        let mut start = c + PREVIEW_OFFSET_PX;
        if start + len > view - PREVIEW_MARGIN_PX {
            start = (c - len - PREVIEW_OFFSET_PX).max(PREVIEW_MARGIN_PX);
        }
        if start + len > view - PREVIEW_MARGIN_PX {
            start = (view - len - PREVIEW_MARGIN_PX).max(PREVIEW_MARGIN_PX);
        }
        start.round()
    };
    (
        axis(cursor.0, size.0, viewport.0),
        axis(cursor.1, size.1, viewport.1),
    )
}

/// The widest a preview may be in a window `viewport_w` wide.
pub fn preview_max_width(viewport_w: f32) -> f32 {
    PREVIEW_MAX_WIDTH_PX
        .min(viewport_w - 2.0 * PREVIEW_MARGIN_PX)
        .max(120.0)
}

// ------------------------------------------------------------------ inlines --

/// Which link of a rendered post opened an inline.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InlineLink {
    /// Link `ix` of the post's comment layout (`>>123` in the text).
    Quote(u16),
    /// The backlink from post `src` in the header.
    Backlink(u64),
}

/// One place an inline can open: a link of the rendered post `host` (a render key).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InlineSlot {
    pub host: u64,
    pub link: InlineLink,
}

/// Render keys of inlined posts have this bit set (post numbers never do).
pub const INLINE_KEY_BIT: u64 = 1 << 63;

fn mix(mut z: u64) -> u64 {
    // splitmix64 finalizer
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

impl InlineSlot {
    pub fn quote(host: u64, link: u16) -> Self {
        Self {
            host,
            link: InlineLink::Quote(link),
        }
    }

    pub fn backlink(host: u64, src: u64) -> Self {
        Self {
            host,
            link: InlineLink::Backlink(src),
        }
    }

    /// Render key of the post inlined at this slot.
    pub fn child_key(&self) -> u64 {
        let (tag, v) = match self.link {
            InlineLink::Quote(ix) => (1u64, u64::from(ix)),
            InlineLink::Backlink(src) => (2u64, src),
        };
        mix(mix(self.host ^ 0x9e37_79b9_7f4a_7c15).wrapping_add(tag) ^ mix(v)) | INLINE_KEY_BIT
    }
}

/// What an inline shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InlineTarget {
    /// A post of this thread.
    Post(u64),
    /// The archived copy of a post deleted from this thread (XT Resurrect Quotes).
    Archived(u64),
}

/// The open inlines of a thread view, in the order they were opened.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InlineState {
    open: Vec<(InlineSlot, InlineTarget)>,
}

impl InlineState {
    pub fn is_empty(&self) -> bool {
        self.open.is_empty()
    }

    pub fn len(&self) -> usize {
        self.open.len()
    }

    pub fn target(&self, slot: &InlineSlot) -> Option<InlineTarget> {
        self.open.iter().find(|(s, _)| s == slot).map(|(_, t)| *t)
    }

    pub fn is_open(&self, slot: &InlineSlot) -> bool {
        self.target(slot).is_some()
    }

    /// Opens `target` at `slot`, or closes the slot when it is open. Returns whether it opened.
    pub fn toggle(&mut self, slot: InlineSlot, target: InlineTarget) -> bool {
        if self.close(&slot) {
            return false;
        }
        self.open.push((slot, target));
        true
    }

    /// Closes `slot` and every inline opened inside it. Returns whether it was open.
    pub fn close(&mut self, slot: &InlineSlot) -> bool {
        if !self.is_open(slot) {
            return false;
        }
        let mut dead_hosts = vec![slot.child_key()];
        self.open.retain(|(s, _)| s != slot);
        while let Some(host) = dead_hosts.pop() {
            let mut i = 0;
            while i < self.open.len() {
                if self.open[i].0.host == host {
                    let (s, _) = self.open.remove(i);
                    dead_hosts.push(s.child_key());
                } else {
                    i += 1;
                }
            }
        }
        true
    }

    pub fn clear(&mut self) {
        self.open.clear();
    }

    /// Open quote links of the rendered post `host`, in the order they were opened.
    pub fn quote_slots(&self, host: u64) -> Vec<(u16, InlineTarget)> {
        self.open
            .iter()
            .filter_map(|(s, t)| match s.link {
                InlineLink::Quote(ix) if s.host == host => Some((ix, *t)),
                _ => None,
            })
            .collect()
    }

    /// Open backlinks of `host`, newest first (each new one is inserted right after the post
    /// info, above the older ones).
    pub fn backlink_slots(&self, host: u64) -> Vec<(u64, InlineTarget)> {
        self.open
            .iter()
            .rev()
            .filter_map(|(s, t)| match s.link {
                InlineLink::Backlink(src) if s.host == host => Some((src, *t)),
                _ => None,
            })
            .collect()
    }

    /// Whether anything is inlined in `host`.
    pub fn has_children(&self, host: u64) -> bool {
        self.open.iter().any(|(s, _)| s.host == host)
    }

    /// XT Forward Hiding: posts inlined from a backlink, hidden from the list while open.
    pub fn forwarded(&self) -> HashSet<u64> {
        self.open
            .iter()
            .filter_map(|(s, t)| match (s.link, t) {
                (InlineLink::Backlink(_), InlineTarget::Post(no)) => Some(*no),
                _ => None,
            })
            .collect()
    }
}

/// What a click on a same-thread quote or backlink does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuoteClick {
    /// Scroll to the post (and flash it).
    Jump,
    /// Open or close the inline.
    Toggle,
}

/// Inputs of [`quote_click`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClickInputs {
    /// XT "Inline Quotes".
    pub inline_quotes: bool,
    /// XT "Inline Cross-thread Quotes Only".
    pub inline_cross_thread_only: bool,
    /// The slot is open (a click closes it).
    pub open: bool,
    /// The target is shown as a post in the list (not hidden, stubbed or forwarded).
    pub visible_in_list: bool,
    /// The target is the post the link is in, or one it is inlined inside.
    pub in_chain: bool,
    /// Inline nesting depth of the post the link is in (0 in the list).
    pub depth: usize,
}

pub fn quote_click(c: ClickInputs) -> QuoteClick {
    if c.open {
        return QuoteClick::Toggle;
    }
    if !c.inline_quotes || c.in_chain || c.depth >= MAX_INLINE_DEPTH {
        return QuoteClick::Jump;
    }
    if c.inline_cross_thread_only && c.visible_in_list {
        return QuoteClick::Jump;
    }
    QuoteClick::Toggle
}

// ------------------------------------------------------------ remote fetches --

/// State of a remote lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fetch<T> {
    Loading,
    Ready(T),
    /// Looked up, not there (remembered).
    Missing(String),
    /// The lookup failed (retried on the next request).
    Failed(String),
}

impl<T> Fetch<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Fetch::Ready(t) => Some(t),
            _ => None,
        }
    }
}

/// Classifies an archive lookup error: "not found" / "no archives" are final.
pub fn archive_error<T>(message: String) -> Fetch<T> {
    let lower = message.to_ascii_lowercase();
    if lower.contains("not found") || lower.contains("no archives") || lower.starts_with("404") {
        Fetch::Missing(message)
    } else {
        Fetch::Failed(message)
    }
}

/// A bounded map of remote lookups (oldest settled entries evicted first).
#[derive(Debug, Clone)]
pub struct FetchCache<K, T> {
    map: HashMap<K, Fetch<T>>,
    order: VecDeque<K>,
    cap: usize,
}

impl<K: Clone + Eq + Hash, T> FetchCache<K, T> {
    pub fn new(cap: usize) -> Self {
        Self {
            map: HashMap::new(),
            order: VecDeque::new(),
            cap: cap.max(1),
        }
    }

    pub fn get(&self, key: &K) -> Option<&Fetch<T>> {
        self.map.get(key)
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Marks `key` loading. Returns whether a fetch should start (nothing cached, or the last
    /// attempt failed).
    pub fn begin(&mut self, key: K) -> bool {
        match self.map.get(&key) {
            Some(Fetch::Loading | Fetch::Ready(_) | Fetch::Missing(_)) => false,
            Some(Fetch::Failed(_)) => {
                self.map.insert(key, Fetch::Loading);
                true
            }
            None => {
                self.map.insert(key.clone(), Fetch::Loading);
                self.order.push_back(key);
                self.evict();
                true
            }
        }
    }

    /// Stores the result of a fetch started with [`FetchCache::begin`].
    pub fn finish(&mut self, key: K, result: Fetch<T>) {
        if !self.map.contains_key(&key) {
            self.order.push_back(key.clone());
        }
        self.map.insert(key, result);
        self.evict();
    }

    fn evict(&mut self) {
        let mut guard = self.order.len();
        while self.map.len() > self.cap && guard > 0 {
            guard -= 1;
            let Some(k) = self.order.pop_front() else {
                break;
            };
            if matches!(self.map.get(&k), Some(Fetch::Loading)) {
                self.order.push_back(k);
            } else {
                self.map.remove(&k);
            }
        }
    }
}

// --------------------------------------------------------------- URL routing --

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// FoolFuuka search fields Phoenix's native search understands, in preference order.
const SEARCH_FIELDS: &[&str] = &[
    "text", "subject", "username", "tripcode", "filename", "image", "uid", "email", "country",
    "capcode",
];

/// A FoolFuuka search page (`https://archive/g/search/text/foo/page/2/`, also
/// `/_/search/boards/g/text/foo/`) as a native `ArchiveSearch` route.
pub fn archive_search_route(url: &str) -> Option<Route> {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let path = rest.split_once('/').map(|(_, p)| p)?;
    let path = path.split(['?', '#']).next().unwrap_or("");
    let segs: Vec<String> = path
        .split('/')
        .filter(|s| !s.is_empty())
        .map(percent_decode)
        .collect();
    let search_at = segs.iter().position(|s| s == "search")?;
    if search_at != 1 {
        return None;
    }
    let mut board = (segs[0] != "_").then(|| segs[0].to_ascii_lowercase());
    let mut pairs: HashMap<String, String> = HashMap::new();
    for kv in segs[search_at + 1..].chunks(2) {
        if let [k, v] = kv {
            pairs.insert(k.to_ascii_lowercase(), v.clone());
        }
    }
    if board.is_none() {
        board = pairs
            .get("boards")
            .and_then(|b| b.split(['.', ',']).next())
            .map(|b| b.to_ascii_lowercase());
    }
    let board = board.filter(|b| !b.is_empty() && b.bytes().all(|c| c.is_ascii_alphanumeric()))?;
    let page = pairs
        .get("page")
        .and_then(|p| p.parse::<u32>().ok())
        .filter(|p| *p > 0)
        .unwrap_or(1);
    let (field, value) = SEARCH_FIELDS.iter().find_map(|f| {
        let v = pairs.get(*f)?.trim();
        (!v.is_empty()).then(|| ((*f).to_owned(), v.to_owned()))
    })?;
    let value = if field == "image" {
        // URL-safe base64 MD5 back to the standard alphabet.
        let mut v: String = value
            .chars()
            .map(|c| match c {
                '-' => '+',
                '_' => '/',
                c => c,
            })
            .collect();
        while !v.len().is_multiple_of(4) {
            v.push('=');
        }
        v
    } else {
        value
    };
    Some(Route::ArchiveSearch {
        board,
        field,
        value,
        page,
    })
}

// ------------------------------------------------------------- quoting you --

/// XT "Next/Previous Post Quoting You": the row (index into `rows`) of the next post after
/// `current` (or from the top / bottom when `None`) whose comment quotes one of your posts.
/// `quotes_you[i]` tells whether row `i` qualifies. Wraps around like XT.
pub fn next_quoting_you(
    quotes_you: &[bool],
    current: Option<usize>,
    forward: bool,
) -> Option<usize> {
    let n = quotes_you.len();
    if n == 0 {
        return None;
    }
    let start = match (current, forward) {
        (Some(c), true) => c + 1,
        (Some(c), false) => c + n - 1,
        (None, true) => 0,
        (None, false) => n - 1,
    };
    (0..n)
        .map(|k| {
            if forward {
                (start + k) % n
            } else {
                (start + n * 2 - k) % n
            }
        })
        .find(|&i| quotes_you[i])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_goes_right_below_then_flips_then_clamps() {
        let vp = (1000.0, 800.0);
        // room on the right and below
        assert_eq!(
            place_preview((100.0, 100.0), (300.0, 200.0), vp),
            (116.0, 116.0)
        );
        // near the right edge: to the left of the pointer
        assert_eq!(
            place_preview((900.0, 100.0), (300.0, 200.0), vp),
            (584.0, 116.0)
        );
        // near the bottom: above the pointer
        assert_eq!(
            place_preview((100.0, 700.0), (300.0, 200.0), vp),
            (116.0, 484.0)
        );
        // too tall for either side: clamped inside the margin
        let (_, y) = place_preview((100.0, 400.0), (300.0, 700.0), vp);
        assert_eq!(y, 12.0);
        // bigger than the window: pinned to the margin
        assert_eq!(
            place_preview((500.0, 400.0), (2000.0, 2000.0), vp),
            (12.0, 12.0)
        );
        // never off the window on the left/top
        let (x, y) = place_preview((5.0, 5.0), (990.0, 790.0), vp);
        assert!(x >= 0.0 && y >= 0.0);
        assert_eq!(preview_max_width(1920.0), 680.0);
        assert_eq!(preview_max_width(500.0), 476.0);
    }

    #[test]
    fn inline_toggle_close_recursive_and_forwarded() {
        let mut s = InlineState::default();
        let a = InlineSlot::quote(10, 0);
        assert!(s.toggle(a, InlineTarget::Post(5)));
        assert!(s.is_open(&a));
        // nested inside the inlined copy of 5
        let inner = InlineSlot::backlink(a.child_key(), 12);
        assert!(s.toggle(inner, InlineTarget::Post(12)));
        let deeper = InlineSlot::quote(inner.child_key(), 1);
        s.toggle(deeper, InlineTarget::Post(3));
        let other = InlineSlot::backlink(11, 13);
        s.toggle(other, InlineTarget::Post(13));
        assert_eq!(s.len(), 4);
        assert_eq!(s.forwarded(), [12, 13].into());
        assert_eq!(s.quote_slots(10), vec![(0, InlineTarget::Post(5))]);
        assert!(s.has_children(a.child_key()));
        // closing `a` closes everything opened inside it
        assert!(!s.toggle(a, InlineTarget::Post(5)));
        assert_eq!(s.len(), 1);
        assert!(s.is_open(&other));
        assert_eq!(s.forwarded(), [13].into());
        assert!(!s.close(&a));
    }

    #[test]
    fn child_keys_are_distinct_and_marked() {
        let a = InlineSlot::quote(10, 0).child_key();
        let b = InlineSlot::quote(10, 1).child_key();
        let c = InlineSlot::backlink(10, 0).child_key();
        let d = InlineSlot::quote(11, 0).child_key();
        let keys: HashSet<u64> = [a, b, c, d].into();
        assert_eq!(keys.len(), 4);
        assert!(keys.iter().all(|k| k & INLINE_KEY_BIT != 0));
        assert_eq!(
            a,
            InlineSlot::quote(10, 0).child_key(),
            "stable across frames"
        );
    }

    #[test]
    fn backlinks_newest_first() {
        let mut s = InlineState::default();
        s.toggle(InlineSlot::backlink(1, 2), InlineTarget::Post(2));
        s.toggle(InlineSlot::backlink(1, 3), InlineTarget::Post(3));
        assert_eq!(
            s.backlink_slots(1),
            vec![(3, InlineTarget::Post(3)), (2, InlineTarget::Post(2))]
        );
    }

    #[test]
    fn click_rules_follow_xt_settings_and_guard_recursion() {
        let base = ClickInputs {
            inline_quotes: true,
            inline_cross_thread_only: false,
            open: false,
            visible_in_list: true,
            in_chain: false,
            depth: 0,
        };
        assert_eq!(quote_click(base), QuoteClick::Toggle);
        assert_eq!(
            quote_click(ClickInputs {
                inline_quotes: false,
                ..base
            }),
            QuoteClick::Jump
        );
        // the target is an ancestor: jump instead of inlining it inside itself
        assert_eq!(
            quote_click(ClickInputs {
                in_chain: true,
                ..base
            }),
            QuoteClick::Jump
        );
        assert_eq!(
            quote_click(ClickInputs {
                depth: MAX_INLINE_DEPTH,
                ..base
            }),
            QuoteClick::Jump
        );
        // "Inline Cross-thread Quotes Only": visible posts are scrolled to, others inlined
        let cross_only = ClickInputs {
            inline_cross_thread_only: true,
            ..base
        };
        assert_eq!(quote_click(cross_only), QuoteClick::Jump);
        assert_eq!(
            quote_click(ClickInputs {
                visible_in_list: false,
                ..cross_only
            }),
            QuoteClick::Toggle
        );
        // an open inline always closes
        assert_eq!(
            quote_click(ClickInputs {
                open: true,
                inline_quotes: false,
                in_chain: true,
                ..base
            }),
            QuoteClick::Toggle
        );
    }

    #[test]
    fn dead_quote_fetch_states() {
        let mut c: FetchCache<u64, &str> = FetchCache::new(10);
        assert!(c.get(&1).is_none());
        assert!(c.begin(1), "first lookup starts");
        assert_eq!(c.get(&1), Some(&Fetch::Loading));
        assert!(!c.begin(1), "no second fetch while loading");
        c.finish(
            1,
            archive_error("thread /g/1 not found in any archive".into()),
        );
        assert!(matches!(c.get(&1), Some(Fetch::Missing(_))));
        assert!(!c.begin(1), "not found is remembered");

        assert!(c.begin(2));
        c.finish(2, archive_error("HTTP request failed: timeout".into()));
        assert!(matches!(c.get(&2), Some(Fetch::Failed(_))));
        assert!(c.begin(2), "failures are retried");
        c.finish(2, Fetch::Ready("post"));
        assert_eq!(c.get(&2).and_then(Fetch::ready), Some(&"post"));
        assert!(!c.begin(2));
        assert!(matches!(
            archive_error::<()>("no archives configured for board /x/".into()),
            Fetch::Missing(_)
        ));
    }

    #[test]
    fn fetch_cache_evicts_oldest_settled() {
        let mut c: FetchCache<u64, u64> = FetchCache::new(2);
        c.begin(1);
        c.finish(1, Fetch::Ready(1));
        c.begin(2); // loading
        c.begin(3);
        c.finish(3, Fetch::Ready(3));
        assert_eq!(c.len(), 2);
        assert!(c.get(&1).is_none(), "oldest settled entry evicted");
        assert_eq!(c.get(&2), Some(&Fetch::Loading), "loading entries are kept");
    }

    #[test]
    fn archive_search_urls_become_native_routes() {
        assert_eq!(
            archive_search_route("https://desuarchive.org/g/search/text/rust%20gui/page/3/"),
            Some(Route::ArchiveSearch {
                board: "g".into(),
                field: "text".into(),
                value: "rust gui".into(),
                page: 3
            })
        );
        assert_eq!(
            archive_search_route("https://archive.4plebs.org/_/search/boards/pol/subject/news/"),
            Some(Route::ArchiveSearch {
                board: "pol".into(),
                field: "subject".into(),
                value: "news".into(),
                page: 1
            })
        );
        assert_eq!(
            archive_search_route("https://desuarchive.org/g/search/image/ab-c_d/"),
            Some(Route::ArchiveSearch {
                board: "g".into(),
                field: "image".into(),
                value: "ab+c/d==".into(),
                page: 1
            })
        );
        assert_eq!(archive_search_route("https://desuarchive.org/g/"), None);
        assert_eq!(
            archive_search_route("https://desuarchive.org/g/search/"),
            None
        );
        assert_eq!(
            archive_search_route("https://desuarchive.org/g/page/2/search/text/x"),
            None
        );
    }

    #[test]
    fn quoting_you_navigation_wraps() {
        let q = [false, true, false, true, false];
        assert_eq!(next_quoting_you(&q, None, true), Some(1));
        assert_eq!(next_quoting_you(&q, Some(1), true), Some(3));
        assert_eq!(next_quoting_you(&q, Some(3), true), Some(1), "wraps");
        assert_eq!(next_quoting_you(&q, None, false), Some(3));
        assert_eq!(next_quoting_you(&q, Some(3), false), Some(1));
        assert_eq!(next_quoting_you(&q, Some(1), false), Some(3), "wraps back");
        assert_eq!(next_quoting_you(&[false, false], None, true), None);
        assert_eq!(next_quoting_you(&[], None, true), None);
    }
}
