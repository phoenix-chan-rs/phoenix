//! Pure catalog logic shared by the catalog view (`src/catalog.ts` in the Tauri app):
//! thread indexing, search, filter/hidden-thread evaluation, sort order, stub text and the
//! virtualized grid math. Nothing here touches GPUI, so all of it is unit-tested.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use app_core::comment_ast::{decode_entities, strip_html_to_text};
use app_core::filter_ui::{field_values, post_has_file};
use chan_api::{CatalogPage, Post};
use filters::{EvalOptions, XtFilterEngine, XtMatch, XtPost};
use storage::{AppSettings, HiddenThread};

/// Card width (`grid-template-columns: repeat(auto-fill, 165px)`).
pub const CARD_WIDTH_PX: f32 = 165.0;
/// `gap: 5px 4px` (row, column).
pub const ROW_GAP_PX: f32 = 5.0;
pub const COL_GAP_PX: f32 = 4.0;
/// `.catalog-thumb-wrap img { max-width: 150px; max-height: 150px }`.
pub const THUMB_MAX_PX: u32 = 150;
/// `.catalog-card { max-height: 320px }`.
pub const CARD_MAX_HEIGHT_PX: f32 = 320.0;
/// Characters of the OP comment shown before "Catalog Hover Expand" (`snippet.slice(0, 220)`).
pub const SNIPPET_PREVIEW_CHARS: usize = 220;

/// Catalog sort order (`CatalogSort`, the `catalog_sort` setting).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CatalogSort {
    #[default]
    Bump,
    Replies,
    Images,
    Newest,
}

impl CatalogSort {
    pub const ALL: [CatalogSort; 4] = [Self::Bump, Self::Replies, Self::Images, Self::Newest];

    /// Unknown values fall back to bump order, like the `<select>` in the Tauri app.
    pub fn from_setting(value: &str) -> Self {
        match value {
            "replies" => Self::Replies,
            "images" => Self::Images,
            "newest" => Self::Newest,
            _ => Self::Bump,
        }
    }

    pub const fn setting_value(self) -> &'static str {
        match self {
            Self::Bump => "bump",
            Self::Replies => "replies",
            Self::Images => "images",
            Self::Newest => "newest",
        }
    }

    /// Labels of the `Sort by:` select.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Bump => "Bump order",
            Self::Replies => "Reply count",
            Self::Images => "Image count",
            Self::Newest => "Creation date",
        }
    }

    /// XT "Cycle sort type".
    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|s| *s == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }
}

/// One catalog thread with its pre-computed text (`IndexedThread`).
#[derive(Debug, Clone)]
pub struct IndexedThread {
    pub post: Post,
    /// Position in the API's bump order.
    pub bump_index: usize,
    /// Page the thread is on (1-based).
    pub page: u32,
    /// Decoded, trimmed subject.
    pub subject: String,
    /// OP comment as plain text.
    pub snippet: String,
    /// Lower-case `subject \n snippet \n no \n filename` for the search box.
    pub search_text: String,
}

impl IndexedThread {
    pub fn new(post: Post, bump_index: usize, page: u32) -> Self {
        let subject = decode_entities(post.sub.as_deref().unwrap_or(""))
            .trim()
            .to_owned();
        let snippet = strip_html_to_text(post.com.as_deref().unwrap_or(""));
        let search_text = format!(
            "{subject}\n{snippet}\n{}\n{}",
            post.no,
            post.filename.as_deref().unwrap_or("")
        )
        .to_lowercase();
        Self {
            post,
            bump_index,
            page,
            subject,
            snippet,
            search_text,
        }
    }

    pub fn no(&self) -> u64 {
        self.post.no
    }
}

/// A board's catalog, indexed once per fetch.
#[derive(Debug, Clone, Default)]
pub struct IndexedCatalog {
    pub board: String,
    pub fetched_at: u64,
    pub threads: Vec<IndexedThread>,
}

impl IndexedCatalog {
    pub fn from_pages(board: &str, pages: &[CatalogPage], fetched_at: u64) -> Self {
        let mut threads = Vec::new();
        for page in pages {
            for post in &page.threads {
                let idx = threads.len();
                threads.push(IndexedThread::new(post.clone(), idx, page.page));
            }
        }
        Self {
            board: board.to_owned(),
            fetched_at,
            threads,
        }
    }
}

/// Evaluates the user's filters for every thread (catalog OPs: `isOp = true`, hideable,
/// `defaultStub` = the global Stubs setting). Returns `None` entries when nothing matched.
pub fn evaluate_filters(
    engine: &XtFilterEngine,
    catalog: &IndexedCatalog,
    filter_stubs: bool,
) -> Vec<Option<XtMatch>> {
    if !engine.has_rules() {
        return vec![None; catalog.threads.len()];
    }
    let options = EvalOptions {
        hideable: true,
        default_stub: filter_stubs,
    };
    catalog
        .threads
        .iter()
        .map(|t| {
            let values = |field: &str| field_values(&t.post, field, true);
            let m = engine.evaluate(
                &XtPost {
                    board: &catalog.board,
                    is_op: true,
                    has_file: post_has_file(&t.post),
                    values: &values,
                },
                options,
            );
            m.is_match().then_some(m)
        })
        .collect()
}

/// How a visible entry is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    /// A normal card; `hidden_preview` when a hidden thread is shown via "Show hidden" or
    /// after its stub was clicked.
    Card { hidden_preview: bool },
    /// The one-line filter stub.
    Stub,
}

/// One grid cell after search, filtering and sorting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    /// Index into `IndexedCatalog::threads`.
    pub thread: usize,
    pub kind: EntryKind,
}

/// The grid contents plus the banner counts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CatalogLayout {
    pub entries: Vec<Entry>,
    /// Threads hidden by filters or manually (after the search), for the banner.
    pub hidden_count: usize,
}

/// Everything besides the catalog that decides which cards show and in what order.
#[derive(Debug, Clone, Default)]
pub struct ViewInputs<'a> {
    /// Trimmed, lower-case search text (`""` = no search).
    pub query: &'a str,
    pub sort: CatalogSort,
    /// Manually hidden threads of this board by number.
    pub hidden: Option<&'a HashMap<u64, HiddenThread>>,
    /// Threads revealed by clicking their stub.
    pub revealed: Option<&'a HashSet<u64>>,
    /// "Show hidden (N)" toggle.
    pub show_hidden: bool,
    /// XT "Anchor Hidden Threads": hidden ones last.
    pub anchor_hidden: bool,
    /// XT "Pin Watched Threads": watched ones first.
    pub pin_watched: bool,
    /// Watched thread numbers on this board.
    pub watched: Option<&'a HashSet<u64>>,
}

/// Normalizes search input like `setQuery` (`trim().toLowerCase()`).
pub fn normalize_query(raw: &str) -> String {
    raw.trim().to_lowercase()
}

/// `getSortedFiltered` from `src/catalog.ts`.
pub fn sorted_filtered(
    catalog: &IndexedCatalog,
    matches: &[Option<XtMatch>],
    inputs: &ViewInputs<'_>,
) -> CatalogLayout {
    struct Row {
        thread: usize,
        hidden: bool,
        top: bool,
        watched: bool,
    }
    let revealed = |no: u64| inputs.revealed.is_some_and(|r| r.contains(&no));
    let mut rows = Vec::new();
    let mut hidden_count = 0;
    for (i, t) in catalog.threads.iter().enumerate() {
        if !inputs.query.is_empty() && !t.search_text.contains(inputs.query) {
            continue;
        }
        let no = t.no();
        let manual = inputs.hidden.and_then(|h| h.get(&no));
        let m = matches.get(i).and_then(Option::as_ref);
        let filter_hidden = m.is_some_and(|m| m.hidden);
        let is_hidden = manual.is_some() || filter_hidden;
        let use_stub = match manual {
            Some(h) => h.make_stub,
            None => m.is_some_and(|m| m.stub),
        };
        if is_hidden {
            hidden_count += 1;
            if !inputs.show_hidden && !use_stub && !revealed(no) {
                continue;
            }
        }
        rows.push(Row {
            thread: i,
            hidden: is_hidden && !revealed(no),
            top: m.is_some_and(|m| m.top),
            watched: inputs.pin_watched && inputs.watched.is_some_and(|w| w.contains(&no)),
        });
    }

    let threads = &catalog.threads;
    let by_sort = |a: &IndexedThread, b: &IndexedThread| match inputs.sort {
        CatalogSort::Replies => b
            .post
            .replies
            .unwrap_or(0)
            .cmp(&a.post.replies.unwrap_or(0)),
        CatalogSort::Images => b.post.images.unwrap_or(0).cmp(&a.post.images.unwrap_or(0)),
        CatalogSort::Newest => b.post.time.cmp(&a.post.time),
        CatalogSort::Bump => a.bump_index.cmp(&b.bump_index),
    };
    // Stable, like `Array.prototype.sort`.
    rows.sort_by(|a, b| {
        if inputs.anchor_hidden && a.hidden != b.hidden {
            return a.hidden.cmp(&b.hidden);
        }
        if a.watched != b.watched {
            return b.watched.cmp(&a.watched);
        }
        if a.top != b.top {
            return b.top.cmp(&a.top);
        }
        by_sort(&threads[a.thread], &threads[b.thread])
    });

    let entries = rows
        .into_iter()
        .map(|r| {
            let no = threads[r.thread].no();
            let is_hidden = inputs.hidden.is_some_and(|h| h.contains_key(&no))
                || matches
                    .get(r.thread)
                    .and_then(Option::as_ref)
                    .is_some_and(|m| m.hidden);
            let kind = if is_hidden && !inputs.show_hidden && !revealed(no) {
                EntryKind::Stub
            } else {
                EntryKind::Card {
                    hidden_preview: is_hidden,
                }
            };
            Entry {
                thread: r.thread,
                kind,
            }
        })
        .collect();
    CatalogLayout {
        entries,
        hidden_count,
    }
}

/// `N threads` / `N threads (M hidden)`.
pub fn meta_text(total: usize, hidden: usize) -> String {
    if hidden > 0 {
        format!("{total} threads ({hidden} hidden)")
    } else {
        format!("{total} threads")
    }
}

/// `Show hidden (N)` / `Hide hidden (N)`, or `None` when nothing is hidden.
pub fn show_hidden_label(hidden: usize, showing: bool) -> Option<String> {
    (hidden > 0).then(|| {
        if showing {
            format!("Hide hidden ({hidden})")
        } else {
            format!("Show hidden ({hidden})")
        }
    })
}

/// The empty-grid message.
pub fn empty_message(query: &str, hidden: usize) -> String {
    if !query.is_empty() {
        format!("No threads matching \"{query}\"")
    } else if hidden > 0 {
        format!("All {hidden} threads hidden — click \"Show hidden ({hidden})\" above to inspect.")
    } else {
        "No threads found on this board.".to_owned()
    }
}

/// Search counter `visible/total`, shown only while a search is active.
pub fn search_count(visible: usize, total: usize, query: &str) -> Option<String> {
    (!query.is_empty()).then(|| format!("{visible}/{total}"))
}

/// Why a thread is hidden (`manual.reason || match.reason || "Hidden"`).
pub fn hide_reason(manual: Option<&HiddenThread>, m: Option<&XtMatch>) -> String {
    manual
        .map(|h| h.reason.as_str())
        .filter(|r| !r.is_empty())
        .or_else(|| {
            m.and_then(|m| m.reason.as_deref())
                .filter(|r| !r.is_empty())
        })
        .unwrap_or("Hidden")
        .to_owned()
}

/// Stub text: `Subject (36 chars) · #123`, plus ` (reason)` only when XT "Filter Reason" is on
/// (off by default: the reason moves to the hover tooltip).
pub fn stub_label(subject: &str, no: u64, reason: &str, show_reason: bool) -> String {
    let sub = if subject.is_empty() {
        String::new()
    } else {
        format!("{} · ", subject.chars().take(36).collect::<String>())
    };
    if show_reason {
        format!("{sub}#{no} ({reason})")
    } else {
        format!("{sub}#{no}")
    }
}

/// Status chips over the thumbnail (no WEBM/MP4 chip: Phoenix UI preference).
pub fn badges(post: &Post, hidden_preview: bool, top: bool) -> Vec<(&'static str, BadgeTone)> {
    let mut out = Vec::new();
    if hidden_preview {
        out.push(("Hidden", BadgeTone::Error));
    }
    if top {
        out.push(("Pinned", BadgeTone::Pinned));
    }
    if post.sticky == Some(1) {
        out.push(("Sticky", BadgeTone::Quote));
    }
    if post.closed == Some(1) {
        out.push(("Closed", BadgeTone::Error));
    }
    out
}

/// Text color of a status chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeTone {
    Error,
    Pinned,
    Quote,
}

/// `R: n / I: n` parts (counts are rendered bold).
pub fn reply_image_counts(post: &Post) -> (u32, u32) {
    (post.replies.unwrap_or(0), post.images.unwrap_or(0))
}

/// Tooltip of the stats line: dimensions, file and page.
pub fn stats_tooltip(post: &Post, page: u32) -> String {
    let mut parts = Vec::new();
    if let (Some(w), Some(h)) = (post.w, post.h)
        && w > 0
        && h > 0
    {
        let size = post
            .fsize
            .map(app_core::format::format_chan_file_size)
            .unwrap_or_default();
        parts.push(format!(
            "{w}×{h} {}{} ({size})",
            decode_entities(post.filename.as_deref().unwrap_or("")),
            post.ext.as_deref().unwrap_or("")
        ));
    }
    if page > 0 {
        parts.push(format!("Page {page}"));
    }
    parts.join(" · ")
}

/// The teaser shown on a card: subject + first [`SNIPPET_PREVIEW_CHARS`] of the comment
/// (the rest only with hover expand). Returns `(text, bold_subject_len)`.
pub fn teaser(subject: &str, snippet: &str, expanded: bool) -> (String, usize) {
    let snip: String = if expanded {
        snippet.to_owned()
    } else {
        snippet.chars().take(SNIPPET_PREVIEW_CHARS).collect()
    };
    match (subject.is_empty(), snip.is_empty()) {
        (true, _) => (snip, 0),
        (false, true) => (subject.to_owned(), subject.len()),
        (false, false) => (format!("{subject}: {snip}"), subject.len()),
    }
}

/// Displayed thumbnail size: the API's `tn_w × tn_h` scaled down to fit 150×150.
pub fn thumb_display_size(post: &Post) -> (f32, f32) {
    let (w, h) = match (post.tn_w, post.tn_h) {
        (Some(w), Some(h)) if w > 0 && h > 0 => (w as f32, h as f32),
        _ => (THUMB_MAX_PX as f32, THUMB_MAX_PX as f32),
    };
    let max = THUMB_MAX_PX as f32;
    let scale = (max / w).min(max / h).min(1.0);
    ((w * scale).round(), (h * scale).round())
}

/// Card padding above and below (`padding: 5px 0 3px`).
pub const CARD_PAD_TOP_PX: f32 = 5.0;
pub const CARD_PAD_BOTTOM_PX: f32 = 3.0;
/// Smallest thumbnail box (a card with no image or a tiny one).
pub const THUMB_BOX_MIN_PX: f32 = 40.0;

/// Height of a card's thumbnail box, known from `tn_w`/`tn_h` before the image loads.
pub fn thumb_box_height(post: &Post) -> f32 {
    if post.tim.is_none() {
        return THUMB_BOX_MIN_PX;
    }
    thumb_display_size(post).1.max(THUMB_BOX_MIN_PX)
}

/// Room left under the thumbnail for the stats line, subject and teaser. The thumbnail is
/// never shrunk; text past this height is clipped at the bottom of the card.
pub fn card_text_room(post: &Post) -> f32 {
    (CARD_MAX_HEIGHT_PX - CARD_PAD_TOP_PX - CARD_PAD_BOTTOM_PX - thumb_box_height(post)).max(0.0)
}

/// Whether the thumbnail is drawn blurred until hovered.
pub fn spoiler_blur(post: &Post, settings: &AppSettings) -> bool {
    post.spoiler == Some(1) && !settings.reveal_spoilers
}

// ------------------------------------------------------------------ grid math --

/// Columns that fit in `width` px (`repeat(auto-fill, 165px)` with a 4px column gap).
pub fn columns_for_width(width: f32) -> usize {
    if !width.is_finite() || width <= CARD_WIDTH_PX {
        return 1;
    }
    (((width + COL_GAP_PX) / (CARD_WIDTH_PX + COL_GAP_PX)).floor() as usize).max(1)
}

/// Width of a row of `cols` cards (the grid is centered in the viewport).
pub fn row_width(cols: usize) -> f32 {
    let cols = cols.max(1) as f32;
    cols * CARD_WIDTH_PX + (cols - 1.0) * COL_GAP_PX
}

/// Rows needed for `entries` cards in `cols` columns.
pub fn row_count(entries: usize, cols: usize) -> usize {
    entries.div_ceil(cols.max(1))
}

/// Entry indices of grid row `row`.
pub fn row_entries(row: usize, cols: usize, entries: usize) -> Range<usize> {
    let cols = cols.max(1);
    let start = (row * cols).min(entries);
    start..((row + 1) * cols).min(entries)
}

/// The grid row holding entry `entry`.
pub fn row_of_entry(entry: usize, cols: usize) -> usize {
    entry / cols.max(1)
}

/// Entry indices covered by a range of visible rows (thumbnail requests / cancellation).
pub fn entries_for_rows(rows: Range<usize>, cols: usize, entries: usize) -> Range<usize> {
    if rows.is_empty() {
        return 0..0;
    }
    let first = row_entries(rows.start, cols, entries);
    let last = row_entries(rows.end - 1, cols, entries);
    first.start..last.end.max(first.start)
}

/// Thumbnail of every card in `entries`, as `(thread index, tim)`.
pub fn thumbs_in(
    catalog: &IndexedCatalog,
    layout: &CatalogLayout,
    range: Range<usize>,
) -> Vec<(usize, u64)> {
    layout
        .entries
        .get(range)
        .unwrap_or(&[])
        .iter()
        .filter(|e| matches!(e.kind, EntryKind::Card { .. }))
        .filter_map(|e| {
            let t = catalog.threads.get(e.thread)?;
            t.post.tim.map(|tim| (e.thread, tim))
        })
        .collect()
}

/// Banner heading: `/g/ — Technology` (XT Custom Board Titles applied), or `/g/`.
pub fn board_banner_title(board: &str, title: Option<&str>, settings: &AppSettings) -> String {
    match title {
        Some(orig) => {
            let shown = app_core::xt_config::board_title_for(settings, board, orig);
            format!("/{board}/ — {}", shown.title)
        }
        None => format!("/{board}/"),
    }
}

/// Scrollbar track position (`y` px from the track top of `height`) → scroll fraction 0..=1.
pub fn scroll_fraction(y: f32, height: f32) -> f32 {
    if height <= 0.0 || !y.is_finite() {
        return 0.0;
    }
    (y / height).clamp(0.0, 1.0)
}

/// Shared, cheaply clonable catalog snapshot.
pub type SharedCatalog = Arc<IndexedCatalog>;

#[cfg(test)]
mod tests {
    use super::*;

    /// The thumbnail keeps its full size and the text gets only what is left, for every
    /// thumbnail shape, so the stats and subject always start below the image.
    #[test]
    fn card_text_starts_below_the_full_thumbnail() {
        for (tn_w, tn_h) in [(250, 250), (125, 250), (250, 120), (20, 20), (0, 0)] {
            let post: Post = serde_json::from_value(serde_json::json!({
                "no": 1, "tim": 1, "ext": ".jpg", "tn_w": tn_w, "tn_h": tn_h
            }))
            .unwrap();
            let thumb = thumb_box_height(&post);
            assert!(thumb >= thumb_display_size(&post).1, "{tn_w}x{tn_h}");
            assert!(thumb <= THUMB_MAX_PX as f32);
            let room = card_text_room(&post);
            assert!(room > 100.0, "{tn_w}x{tn_h}: {room}");
            assert_eq!(
                CARD_PAD_TOP_PX + thumb + room + CARD_PAD_BOTTOM_PX,
                CARD_MAX_HEIGHT_PX
            );
        }
        let no_image: Post = serde_json::from_value(serde_json::json!({ "no": 2 })).unwrap();
        assert_eq!(thumb_box_height(&no_image), THUMB_BOX_MIN_PX);
    }
    use std::collections::BTreeMap;

    fn post(no: u64, sub: &str, com: &str) -> Post {
        Post {
            no,
            sub: (!sub.is_empty()).then(|| sub.to_owned()),
            com: (!com.is_empty()).then(|| com.to_owned()),
            time: no,
            ..Post::default()
        }
    }

    fn catalog(posts: Vec<Post>) -> IndexedCatalog {
        let pages = vec![CatalogPage {
            page: 1,
            threads: posts,
        }];
        IndexedCatalog::from_pages("g", &pages, 1)
    }

    fn engine(pairs: &[(&str, &str)]) -> XtFilterEngine {
        let map: BTreeMap<String, String> = pairs
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect();
        XtFilterEngine::new(&map)
    }

    fn nos(c: &IndexedCatalog, l: &CatalogLayout) -> Vec<u64> {
        l.entries.iter().map(|e| c.threads[e.thread].no()).collect()
    }

    #[test]
    fn sort_settings_round_trip_and_cycle() {
        for s in CatalogSort::ALL {
            assert_eq!(CatalogSort::from_setting(s.setting_value()), s);
        }
        assert_eq!(CatalogSort::from_setting("lastreply"), CatalogSort::Bump);
        assert_eq!(CatalogSort::Newest.next(), CatalogSort::Bump);
        assert_eq!(CatalogSort::Bump.next(), CatalogSort::Replies);
    }

    #[test]
    fn indexing_decodes_and_builds_search_text() {
        let mut p = post(42, " Rust &amp; GPUs ", "Hello<br>world &gt;");
        p.filename = Some("Cat".into());
        let c = catalog(vec![p]);
        let t = &c.threads[0];
        assert_eq!(t.subject, "Rust & GPUs");
        assert!(t.snippet.contains("Hello"));
        assert!(t.search_text.contains("rust & gpus"));
        assert!(t.search_text.contains("\n42\ncat"));
        assert_eq!(t.page, 1);
    }

    #[test]
    fn sort_modes_and_search() {
        let mut a = post(1, "alpha", "");
        a.replies = Some(5);
        a.images = Some(1);
        let mut b = post(3, "beta", "");
        b.replies = Some(9);
        b.images = Some(0);
        let mut c = post(2, "gamma", "alpha inside");
        c.replies = Some(1);
        c.images = Some(7);
        let cat = catalog(vec![a, b, c]);
        let none = vec![None; 3];
        let mut inputs = ViewInputs::default();
        assert_eq!(nos(&cat, &sorted_filtered(&cat, &none, &inputs)), [1, 3, 2]);
        inputs.sort = CatalogSort::Replies;
        assert_eq!(nos(&cat, &sorted_filtered(&cat, &none, &inputs)), [3, 1, 2]);
        inputs.sort = CatalogSort::Images;
        assert_eq!(nos(&cat, &sorted_filtered(&cat, &none, &inputs)), [2, 1, 3]);
        inputs.sort = CatalogSort::Newest;
        assert_eq!(nos(&cat, &sorted_filtered(&cat, &none, &inputs)), [3, 2, 1]);
        let q = normalize_query("  ALPHA ");
        inputs.query = &q;
        inputs.sort = CatalogSort::Bump;
        let l = sorted_filtered(&cat, &none, &inputs);
        assert_eq!(nos(&cat, &l), [1, 2]);
        assert_eq!(search_count(l.entries.len(), 3, &q).as_deref(), Some("2/3"));
        assert_eq!(search_count(2, 3, ""), None);
        assert_eq!(empty_message("zzz", 0), "No threads matching \"zzz\"");
    }

    #[test]
    fn filters_hide_stub_pin_and_highlight_like_the_tauri_catalog() {
        let cat = catalog(vec![
            post(1, "normal", ""),
            post(2, "spam thread", ""),
            post(3, "nostub spam", ""),
            post(4, "pinme", ""),
            post(5, "", "plain"),
        ]);
        let e = engine(&[
            (
                "subject",
                "/spam/\n/nostub/;stub:no\n/pinme/;highlight:mine",
            ),
            ("comment", "/^$/;op:only;highlight;top:no"),
        ]);
        let m = evaluate_filters(&e, &cat, true);
        assert!(m[0].as_ref().is_some_and(|m| m.highlight && !m.top));
        assert!(m[1].as_ref().is_some_and(|m| m.hidden && m.stub));
        assert!(m[2].as_ref().is_some_and(|m| m.hidden && !m.stub));
        assert!(m[3].as_ref().is_some_and(|m| m.top));
        assert!(m[4].is_none());

        let inputs = ViewInputs {
            anchor_hidden: true,
            ..ViewInputs::default()
        };
        let l = sorted_filtered(&cat, &m, &inputs);
        // pinned first, the nostub thread is gone, the stub anchored last
        assert_eq!(nos(&cat, &l), [4, 1, 5, 2]);
        assert_eq!(l.hidden_count, 2);
        assert_eq!(l.entries[3].kind, EntryKind::Stub);
        assert_eq!(
            l.entries[0].kind,
            EntryKind::Card {
                hidden_preview: false
            }
        );

        // global Stubs off: filter stubs disappear too
        let m_off = evaluate_filters(&e, &cat, false);
        assert_eq!(
            nos(&cat, &sorted_filtered(&cat, &m_off, &inputs)),
            [4, 1, 5]
        );

        // Show hidden: every hidden thread as a dashed preview card, anchored last
        let shown = ViewInputs {
            show_hidden: true,
            anchor_hidden: true,
            ..ViewInputs::default()
        };
        let l = sorted_filtered(&cat, &m, &shown);
        assert_eq!(nos(&cat, &l), [4, 1, 5, 2, 3]);
        assert_eq!(
            l.entries[4].kind,
            EntryKind::Card {
                hidden_preview: true
            }
        );

        // Revealing a stub turns it into a preview card in its normal place
        let revealed = HashSet::from([2]);
        let r = ViewInputs {
            revealed: Some(&revealed),
            anchor_hidden: true,
            ..ViewInputs::default()
        };
        let l = sorted_filtered(&cat, &m, &r);
        assert_eq!(nos(&cat, &l), [4, 1, 2, 5]);
        assert_eq!(
            l.entries[2].kind,
            EntryKind::Card {
                hidden_preview: true
            }
        );

        // anchor off keeps stubs in sort position
        let no_anchor = ViewInputs::default();
        assert_eq!(
            nos(&cat, &sorted_filtered(&cat, &m, &no_anchor)),
            [4, 1, 2, 5]
        );
    }

    #[test]
    fn manual_hidden_threads_and_watched_pins() {
        let cat = catalog(vec![post(1, "a", ""), post(2, "b", ""), post(3, "c", "")]);
        let none = vec![None; 3];
        let hidden = HashMap::from([
            (
                1,
                HiddenThread {
                    board: "g".into(),
                    thread_no: 1,
                    make_stub: true,
                    reason: "Hidden manually".into(),
                    created_at: 0,
                },
            ),
            (
                2,
                HiddenThread {
                    board: "g".into(),
                    thread_no: 2,
                    make_stub: false,
                    reason: String::new(),
                    created_at: 0,
                },
            ),
        ]);
        let watched = HashSet::from([3]);
        let inputs = ViewInputs {
            hidden: Some(&hidden),
            anchor_hidden: true,
            pin_watched: true,
            watched: Some(&watched),
            ..ViewInputs::default()
        };
        let l = sorted_filtered(&cat, &none, &inputs);
        assert_eq!(nos(&cat, &l), [3, 1]);
        assert_eq!(l.hidden_count, 2);
        assert_eq!(l.entries[1].kind, EntryKind::Stub);
        assert_eq!(meta_text(3, l.hidden_count), "3 threads (2 hidden)");
        assert_eq!(
            show_hidden_label(2, false).as_deref(),
            Some("Show hidden (2)")
        );
        assert_eq!(show_hidden_label(0, false), None);
        assert_eq!(hide_reason(hidden.get(&1), None), "Hidden manually");
        assert_eq!(hide_reason(hidden.get(&2), None), "Hidden");
    }

    #[test]
    fn stub_labels_follow_filter_reason() {
        let long = "x".repeat(50);
        assert_eq!(stub_label("", 9, "r", false), "#9");
        assert_eq!(stub_label("Sub", 9, "Spam", true), "Sub · #9 (Spam)");
        assert_eq!(
            stub_label(&long, 1, "r", false),
            format!("{} · #1", "x".repeat(36))
        );
    }

    #[test]
    fn badges_teaser_and_thumb_size() {
        let mut p = post(1, "", "");
        p.sticky = Some(1);
        p.closed = Some(1);
        p.ext = Some(".webm".into());
        let b: Vec<_> = badges(&p, true, true).into_iter().map(|(t, _)| t).collect();
        assert_eq!(b, ["Hidden", "Pinned", "Sticky", "Closed"]);

        let long = "y".repeat(300);
        let (t, bold) = teaser("Sub", &long, false);
        assert_eq!(bold, 3);
        assert_eq!(t.chars().count(), 3 + 2 + SNIPPET_PREVIEW_CHARS);
        assert_eq!(teaser("Sub", &long, true).0.chars().count(), 305);
        assert_eq!(teaser("", "c", false), ("c".to_owned(), 0));
        assert_eq!(teaser("S", "", false), ("S".to_owned(), 1));

        p.tn_w = Some(250);
        p.tn_h = Some(125);
        assert_eq!(thumb_display_size(&p), (150.0, 75.0));
        p.tn_w = Some(100);
        p.tn_h = Some(120);
        assert_eq!(thumb_display_size(&p), (100.0, 120.0));
        p.tn_w = None;
        assert_eq!(thumb_display_size(&p), (150.0, 150.0));

        let mut s = AppSettings::default();
        p.spoiler = Some(1);
        assert!(spoiler_blur(&p, &s));
        s.reveal_spoilers = true;
        assert!(!spoiler_blur(&p, &s));
    }

    #[test]
    fn banner_and_scrollbar_helpers() {
        let s = AppSettings::default();
        assert_eq!(
            board_banner_title("g", Some("Technology"), &s),
            "/g/ — Technology"
        );
        assert_eq!(board_banner_title("g", None, &s), "/g/");
        assert_eq!(scroll_fraction(50.0, 200.0), 0.25);
        assert_eq!(scroll_fraction(-5.0, 200.0), 0.0);
        assert_eq!(scroll_fraction(500.0, 200.0), 1.0);
        assert_eq!(scroll_fraction(5.0, 0.0), 0.0);
    }

    #[test]
    fn grid_virtualization_math() {
        assert_eq!(columns_for_width(0.0), 1);
        assert_eq!(columns_for_width(165.0), 1);
        assert_eq!(columns_for_width(333.0), 1);
        assert_eq!(columns_for_width(334.0), 2);
        assert_eq!(columns_for_width(1274.0), 7);
        assert_eq!(columns_for_width(f32::NAN), 1);
        assert_eq!(row_width(1), 165.0);
        assert_eq!(row_width(3), 165.0 * 3.0 + 8.0);
        assert_eq!(row_count(0, 7), 0);
        assert_eq!(row_count(150, 7), 22);
        assert_eq!(row_count(5, 0), 5);
        assert_eq!(row_entries(0, 7, 150), 0..7);
        assert_eq!(row_entries(21, 7, 150), 147..150);
        assert_eq!(row_entries(30, 7, 150), 150..150);
        assert_eq!(row_of_entry(147, 7), 21);
        assert_eq!(entries_for_rows(2..5, 7, 150), 14..35);
        assert_eq!(entries_for_rows(20..30, 7, 150), 140..150);
        assert_eq!(entries_for_rows(3..3, 7, 150), 0..0);

        let mut with = post(1, "", "");
        with.tim = Some(111);
        let cat = catalog(vec![with, post(2, "", ""), {
            let mut p = post(3, "", "");
            p.tim = Some(333);
            p
        }]);
        let layout = sorted_filtered(&cat, &[None, None, None], &ViewInputs::default());
        assert_eq!(thumbs_in(&cat, &layout, 0..3), vec![(0, 111), (2, 333)]);
        assert_eq!(thumbs_in(&cat, &layout, 1..2), vec![]);
        assert_eq!(thumbs_in(&cat, &layout, 5..9), vec![]);
    }
}
