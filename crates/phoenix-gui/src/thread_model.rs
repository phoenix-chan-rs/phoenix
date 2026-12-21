//! UI-free model of a thread view: parsed posts, backlinks, the filter / manual / poster-ID /
//! recursive hiding pass (`recomputeAndApplyAllHiding` in `src/thread.ts`), the visible rows,
//! post-info and file-info text, and the measured row heights.

use std::collections::{HashMap, HashSet};

use app_core::comment_ast::{ParsedComment, decode_entities, parse_comment};
use app_core::filter_ui::{field_values, post_has_file};
use app_core::format::{FileInfoInput, FileInfoPart, format_file_info, post_date_text};
use app_core::quotes::build_backlinks;
use chan_api::Post;
use filters::{EvalOptions, XtFilterEngine, XtMatch, XtPost};
use storage::{AppSettings, HiddenPost, HiddenPosterId};

/// Static asset host (`STATIC_BASE` in `src/api.ts`).
pub const STATIC_BASE: &str = "https://s.4cdn.org";
/// Media host for full files.
pub const MEDIA_BASE: &str = "https://i.4cdn.org";
/// `.op .fileThumb img { max-width/height: 250px }`.
pub const OP_THUMB_MAX_PX: f32 = 250.0;
/// `.reply .fileThumb img { max-width/height: 125px }`.
pub const REPLY_THUMB_MAX_PX: f32 = 125.0;
/// Row height hint before anything has been measured.
pub const DEFAULT_ROW_HEIGHT_PX: f32 = 90.0;

/// One post with its parsed comment.
#[derive(Debug, Clone)]
pub struct ThreadPost {
    pub post: Post,
    pub parsed: ParsedComment,
}

impl ThreadPost {
    pub fn no(&self) -> u64 {
        self.post.no
    }
}

/// A loaded thread, built off the UI thread.
#[derive(Debug, Clone, Default)]
pub struct ThreadData {
    pub board: String,
    pub thread_no: u64,
    pub posts: Vec<ThreadPost>,
    /// Post number → index in `posts`.
    pub index: HashMap<u64, usize>,
    /// Post number → posts of this thread quoting it, in thread order (`backlinksMap`).
    pub backlinks: HashMap<u64, Vec<u64>>,
    /// Poster ID → number of posts.
    pub id_counts: HashMap<String, usize>,
    pub fetched_at: u64,
    /// Set when the thread came from a third-party archive.
    pub archive_name: Option<String>,
    /// Posts deleted on 4chan since they were loaded (kept, marked `[Deleted]`).
    pub deleted: HashSet<u64>,
}

impl ThreadData {
    pub fn from_posts(
        board: &str,
        thread_no: u64,
        posts: &[Post],
        fetched_at: u64,
        archive_name: Option<String>,
    ) -> Self {
        let posts: Vec<ThreadPost> = posts
            .iter()
            .map(|p| ThreadPost {
                parsed: parse_comment(p.com.as_deref().unwrap_or(""), thread_no),
                post: p.clone(),
            })
            .collect();
        let index: HashMap<u64, usize> =
            posts.iter().enumerate().map(|(i, p)| (p.no(), i)).collect();
        let pairs: Vec<(u64, &[u64])> = posts
            .iter()
            .map(|p| (p.no(), p.parsed.quoted_nos.as_slice()))
            .collect();
        let mut backlinks = build_backlinks(&pairs);
        backlinks.retain(|target, _| index.contains_key(target));
        let mut id_counts: HashMap<String, usize> = HashMap::new();
        for p in &posts {
            if let Some(id) = p.post.id.as_deref().filter(|s| !s.is_empty()) {
                *id_counts.entry(id.to_owned()).or_default() += 1;
            }
        }
        Self {
            board: board.to_owned(),
            thread_no,
            posts,
            index,
            backlinks,
            id_counts,
            fetched_at,
            archive_name,
            deleted: HashSet::new(),
        }
    }

    pub fn op(&self) -> Option<&ThreadPost> {
        self.posts.first()
    }

    pub fn has(&self, no: u64) -> bool {
        self.index.contains_key(&no)
    }

    pub fn get(&self, no: u64) -> Option<&ThreadPost> {
        self.index.get(&no).map(|&i| &self.posts[i])
    }

    /// Tab label hint: the subject, else the start of the OP's comment (`route_label`).
    pub fn subject_hint(&self) -> Option<String> {
        let op = self.op()?;
        let sub = decode_entities(op.post.sub.as_deref().unwrap_or(""))
            .trim()
            .to_owned();
        if !sub.is_empty() {
            return Some(sub);
        }
        let teaser: String = op
            .parsed
            .plain_text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(60)
            .collect();
        (!teaser.is_empty()).then_some(teaser)
    }

    /// Whether the thread is archived (or came from an archive) or closed for good.
    pub fn is_dead(&self) -> bool {
        self.archive_name.is_some() || self.op().is_some_and(|op| op.post.archived == Some(1))
    }

    pub fn stats(&self) -> ThreadStats {
        let op = self.op().map(|p| &p.post);
        let images = self
            .posts
            .iter()
            .filter(|p| p.post.tim.is_some() && p.post.filedeleted != Some(1))
            .count();
        ThreadStats {
            replies: op
                .and_then(|o| o.replies)
                .map_or(self.posts.len().saturating_sub(1), |r| r as usize),
            images: op.and_then(|o| o.images).map_or(images, |i| i as usize),
            posters: op.and_then(|o| o.unique_ips).map(|n| n as usize),
            sticky: op.is_some_and(|o| o.sticky == Some(1)),
            closed: op.is_some_and(|o| o.closed == Some(1)),
            archived: self.is_dead(),
            bumplimit: op.is_some_and(|o| o.bumplimit == Some(1)),
            imagelimit: op.is_some_and(|o| o.imagelimit == Some(1)),
            deleted: self.deleted.len(),
        }
    }
}

/// Toolbar numbers and OP status badges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ThreadStats {
    pub replies: usize,
    pub images: usize,
    pub posters: Option<usize>,
    pub sticky: bool,
    pub closed: bool,
    pub archived: bool,
    pub bumplimit: bool,
    pub imagelimit: bool,
    /// Posts found deleted by updates.
    pub deleted: usize,
}

impl ThreadStats {
    /// `Replies: N · Images: M · Posters: K · Deleted: D`.
    pub fn text(&self) -> String {
        let mut parts = vec![
            format!("Replies: {}", self.replies),
            format!("Images: {}", self.images),
        ];
        if let Some(n) = self.posters {
            parts.push(format!("Posters: {n}"));
        }
        if self.deleted > 0 {
            parts.push(format!("Deleted: {}", self.deleted));
        }
        parts.join(" \u{b7} ")
    }
}

// ------------------------------------------------------------------- hiding --

/// Why and how a post is hidden (`EffectiveHiddenInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveHidden {
    pub make_stub: bool,
    pub hide_recursively: bool,
    pub reason: String,
    pub manual: bool,
    pub by_poster_id: bool,
    pub recursive: bool,
}

/// Result of the hiding pass.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Hiding {
    pub hidden: HashMap<u64, EffectiveHidden>,
    /// Posts drawn with the filter highlight bar.
    pub highlighted: HashSet<u64>,
}

impl Hiding {
    /// Hidden and not revealed with its stub's `[+]`.
    pub fn is_hidden(&self, no: u64, revealed: &HashSet<u64>) -> bool {
        self.hidden.contains_key(&no) && !revealed.contains(&no)
    }
}

/// Evaluates the user's filters for every post (`isOp` for the first, own posts and the OP
/// not hideable, `defaultStub` = the global Stubs setting).
pub fn evaluate_post_filters(
    engine: &XtFilterEngine,
    data: &ThreadData,
    your: &HashSet<u64>,
    filter_stubs: bool,
) -> Vec<Option<XtMatch>> {
    evaluate_post_filters_from(engine, data, your, filter_stubs, 0)
}

/// [`evaluate_post_filters`] for the posts from index `start` on (posts appended by an
/// update).
pub fn evaluate_post_filters_from(
    engine: &XtFilterEngine,
    data: &ThreadData,
    your: &HashSet<u64>,
    filter_stubs: bool,
    start: usize,
) -> Vec<Option<XtMatch>> {
    let start = start.min(data.posts.len());
    if !engine.has_rules() {
        return vec![None; data.posts.len() - start];
    }
    data.posts
        .iter()
        .enumerate()
        .skip(start)
        .map(|(i, p)| {
            let is_op = i == 0;
            let values = |field: &str| field_values(&p.post, field, is_op);
            let m = engine.evaluate(
                &XtPost {
                    board: &data.board,
                    is_op,
                    has_file: post_has_file(&p.post),
                    values: &values,
                },
                EvalOptions {
                    hideable: !is_op && !your.contains(&p.no()),
                    default_stub: filter_stubs,
                },
            );
            m.is_match().then_some(m)
        })
        .collect()
}

/// Inputs of [`compute_hiding`].
pub struct HidingInputs<'a> {
    pub matches: &'a [Option<XtMatch>],
    pub manual: &'a HashMap<u64, HiddenPost>,
    pub poster_ids: &'a HashMap<String, HiddenPosterId>,
    pub your: &'a HashSet<u64>,
    pub recursive_hiding: bool,
    pub filter_stubs: bool,
}

/// The unified filter + manual + poster-ID + recursive hiding pass. Sources in priority
/// order: manual > hidden poster ID > filtered poster ID > filter > recursive. The OP and
/// your own posts are never hidden (they can still be highlighted).
pub fn compute_hiding(data: &ThreadData, inp: &HidingInputs<'_>) -> Hiding {
    let mut out = Hiding::default();
    let mut filter_poster_ids: HashSet<String> = HashSet::new();
    let mut highlight_from: HashSet<u64> = HashSet::new();
    for (i, p) in data.posts.iter().enumerate() {
        let no = p.no();
        let is_op = i == 0;
        let is_own = inp.your.contains(&no);
        let quotes = &p.parsed.quoted_nos;
        let m = inp.matches.get(i).and_then(Option::as_ref);

        let mut highlight = false;
        let mut filter_hidden = false;
        let mut filter_stub = inp.filter_stubs;
        let mut filter_recursive = inp.recursive_hiding;
        let mut filter_reason: Option<String> = None;
        if let Some(m) = m {
            if m.highlight {
                highlight = true;
                if m.replies {
                    highlight_from.insert(no);
                }
            }
            if m.hidden && !is_own && !is_op {
                filter_hidden = true;
                filter_stub = m.stub;
                filter_recursive = m.replies || inp.recursive_hiding;
                filter_reason = m.reason.clone();
                if m.poster
                    && let Some(id) = p.post.id.as_deref()
                {
                    filter_poster_ids.insert(id.to_owned());
                }
            }
        }
        if !highlight && quotes.iter().any(|q| highlight_from.contains(q)) {
            highlight = true;
            highlight_from.insert(no);
        }
        if highlight {
            out.highlighted.insert(no);
        }
        if is_own || is_op {
            continue;
        }

        let pid = p.post.id.as_deref().filter(|s| !s.is_empty());
        let eff = if let Some(manual) = inp.manual.get(&no) {
            Some(EffectiveHidden {
                make_stub: manual.make_stub,
                hide_recursively: manual.hide_recursively,
                reason: if manual.reason.is_empty() {
                    "Hidden manually".to_owned()
                } else {
                    manual.reason.clone()
                },
                manual: true,
                by_poster_id: false,
                recursive: false,
            })
        } else if let Some(by) = pid.and_then(|id| inp.poster_ids.get(id)) {
            Some(EffectiveHidden {
                make_stub: by.make_stub,
                hide_recursively: by.hide_recursively,
                reason: format!("Hidden because of poster ID {}", by.poster_id),
                manual: false,
                by_poster_id: true,
                recursive: false,
            })
        } else if let Some(id) = pid.filter(|id| filter_poster_ids.contains(*id)) {
            Some(EffectiveHidden {
                make_stub: inp.filter_stubs,
                hide_recursively: inp.recursive_hiding,
                reason: format!("Filtered poster ID {id}"),
                manual: false,
                by_poster_id: true,
                recursive: false,
            })
        } else if filter_hidden {
            Some(EffectiveHidden {
                make_stub: filter_stub,
                hide_recursively: filter_recursive,
                reason: filter_reason.unwrap_or_else(|| "Filtered".to_owned()),
                manual: false,
                by_poster_id: false,
                recursive: false,
            })
        } else {
            quotes.iter().find_map(|q| {
                let parent = out.hidden.get(q)?;
                parent.hide_recursively.then(|| EffectiveHidden {
                    make_stub: parent.make_stub,
                    hide_recursively: true,
                    reason: format!("Hidden recursively from >>{q}"),
                    manual: false,
                    by_poster_id: false,
                    recursive: true,
                })
            })
        };
        if let Some(eff) = eff {
            out.hidden.insert(no, eff);
        }
    }
    out
}

/// How a post appears in the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    Post,
    /// Hidden with a stub (`[+] Name No.123`).
    Stub,
}

/// One list row: index into `ThreadData::posts`, how it is drawn and its Quote Threading
/// nesting depth (0 without threading).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Row {
    pub post: usize,
    pub kind: RowKind,
    pub depth: u16,
}

/// How a post appears, or `None` when it is left out (hidden without a stub).
fn row_kind(no: u64, hiding: &Hiding, revealed: &HashSet<u64>) -> Option<RowKind> {
    match hiding.hidden.get(&no) {
        None => Some(RowKind::Post),
        Some(_) if revealed.contains(&no) => Some(RowKind::Post),
        Some(h) if h.make_stub => Some(RowKind::Stub),
        Some(_) => None,
    }
}

/// The rows of the list: hidden posts without a stub are left out entirely.
pub fn visible_rows(data: &ThreadData, hiding: &Hiding, revealed: &HashSet<u64>) -> Vec<Row> {
    arranged_rows(data, hiding, revealed, false, &HashSet::new())
}

/// The rows of the list with XT Quote Threading (`threading`: replies quoting exactly one
/// earlier reply nest under it, `app_core::quotes::arrange_quote_threads`; hidden posts
/// without a stub are not nested under) and Forward Hiding (`forwarded` posts, shown inlined
/// under a backlink, are left out).
pub fn arranged_rows(
    data: &ThreadData,
    hiding: &Hiding,
    revealed: &HashSet<u64>,
    threading: bool,
    forwarded: &HashSet<u64>,
) -> Vec<Row> {
    // XT does not nest under hidden posts (stubs still count).
    let eligible = |no: u64| row_kind(no, hiding, revealed).is_some();
    if !threading {
        return data
            .posts
            .iter()
            .enumerate()
            .filter(|(_, p)| !forwarded.contains(&p.no()))
            .filter_map(|(i, p)| {
                row_kind(p.no(), hiding, revealed).map(|kind| Row {
                    post: i,
                    kind,
                    depth: 0,
                })
            })
            .collect();
    }
    let order: Vec<u64> = data.posts.iter().map(ThreadPost::no).collect();
    let quotes: HashMap<u64, Vec<u64>> = data
        .posts
        .iter()
        .map(|p| (p.no(), p.parsed.quoted_nos.clone()))
        .collect();
    let arranged =
        app_core::quotes::arrange_quote_threads(&order, &quotes, data.thread_no, true, eligible);
    // A post left out takes its subtree's depth down with it (children of a forwarded post
    // move up a level), so depths stay contiguous.
    let mut depth_of: HashMap<u64, u16> = HashMap::new();
    let mut rows = Vec::with_capacity(arranged.len());
    for t in arranged {
        let parent_depth = t.parent_no.and_then(|p| depth_of.get(&p).copied());
        let Some(&i) = data.index.get(&t.post_no) else {
            continue;
        };
        let kind = (!forwarded.contains(&t.post_no))
            .then(|| row_kind(t.post_no, hiding, revealed))
            .flatten();
        let depth = match (t.parent_no, parent_depth) {
            (None, _) => 0,
            (Some(_), Some(d)) => d,
            (Some(_), None) => 0,
        };
        match kind {
            Some(kind) => {
                depth_of.insert(t.post_no, depth + 1);
                rows.push(Row {
                    post: i,
                    kind,
                    depth,
                });
            }
            None => {
                depth_of.insert(t.post_no, depth);
            }
        }
    }
    rows
}

/// The row showing `post_no`; else the row of the first later post (in thread order); else
/// the last row.
pub fn row_for_post(rows: &[Row], data: &ThreadData, post_no: u64) -> Option<usize> {
    if rows.is_empty() {
        return None;
    }
    if let Some(i) = rows.iter().position(|r| data.posts[r.post].no() == post_no) {
        return Some(i);
    }
    rows.iter()
        .enumerate()
        .filter(|(_, r)| data.posts[r.post].no() > post_no)
        .min_by_key(|(_, r)| data.posts[r.post].no())
        .map(|(i, _)| i)
        .or(Some(rows.len() - 1))
}

/// Stub text (`buildPostStub`): `Name No.123`, plus ` — reason` when Filter Reason is on.
/// Returns the text and the hover tooltip (the reason, when it is not in the text).
pub fn stub_text(post: &Post, reason: &str, show_reason: bool) -> (String, Option<String>) {
    let name = display_name(post);
    if show_reason {
        (format!("{name} No.{} \u{2014} {reason}", post.no), None)
    } else {
        (
            format!("{name} No.{}", post.no),
            (!reason.is_empty()).then(|| reason.to_owned()),
        )
    }
}

fn display_name(post: &Post) -> String {
    let name = decode_entities(post.name.as_deref().unwrap_or(""));
    if name.is_empty() {
        "Anonymous".to_owned()
    } else {
        name
    }
}

// --------------------------------------------------------------- post info --

/// Capcode colors (`.capcode.mod`, `.admin`, …).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapcodeKind {
    Mod,
    Admin,
    Founder,
    Developer,
    Manager,
    Verified,
    Other,
}

/// A country or board flag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlagInfo {
    pub url: String,
    pub title: String,
}

/// The text parts of a `.postInfo` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostInfo {
    pub subject: Option<String>,
    pub name: String,
    pub trip: Option<String>,
    pub capcode: Option<(String, CapcodeKind)>,
    pub poster_id: Option<String>,
    pub flag: Option<FlagInfo>,
    pub date_text: String,
    pub date_title: String,
    pub relative: bool,
}

/// Builds the post-info parts (`buildPostHeader`). `anonymize` follows XT "Anonymize".
pub fn post_info(
    post: &Post,
    board: &str,
    settings: &AppSettings,
    tz_offset_secs: i64,
    now_ms: i64,
) -> PostInfo {
    let subject = decode_entities(post.sub.as_deref().unwrap_or(""))
        .trim()
        .to_owned();
    let anonymize = settings.anonymize;
    let name = if anonymize {
        "Anonymous".to_owned()
    } else {
        display_name(post)
    };
    let trip = post
        .trip
        .as_deref()
        .filter(|t| !t.is_empty() && !anonymize)
        .map(decode_entities);
    let capcode = post.capcode.as_deref().filter(|c| !c.is_empty()).map(|c| {
        let mut chars = c.chars();
        let label = match chars.next() {
            Some(first) => format!("## {}{}", first.to_uppercase(), chars.as_str()),
            None => String::new(),
        };
        let kind = match c.to_ascii_lowercase().as_str() {
            "mod" => CapcodeKind::Mod,
            "admin" | "admin_highlight" => CapcodeKind::Admin,
            "founder" => CapcodeKind::Founder,
            "developer" => CapcodeKind::Developer,
            "manager" => CapcodeKind::Manager,
            "verified" => CapcodeKind::Verified,
            _ => CapcodeKind::Other,
        };
        (label, kind)
    });
    let flag = if let Some(cc) = post.country.as_deref().filter(|c| !c.is_empty()) {
        Some(FlagInfo {
            url: format!(
                "{STATIC_BASE}/image/country/{}.gif",
                cc.to_ascii_lowercase()
            ),
            title: post
                .country_name
                .clone()
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| cc.to_owned()),
        })
    } else {
        post.board_flag
            .as_deref()
            .filter(|c| !c.is_empty())
            .map(|code| FlagInfo {
                url: format!(
                    "{STATIC_BASE}/image/flags/{board}/{}.gif",
                    code.to_ascii_lowercase()
                ),
                title: post
                    .flag_name
                    .clone()
                    .filter(|n| !n.is_empty())
                    .unwrap_or_else(|| code.to_owned()),
            })
    };
    let (date_text, date_title) = if post.time > 0 {
        let d = post_date_text(
            post.time as i64,
            tz_offset_secs,
            settings.relative_dates,
            &settings.time_format,
            now_ms,
        );
        (d.text, d.title)
    } else {
        (post.now.clone().unwrap_or_default(), String::new())
    };
    PostInfo {
        subject: (!subject.is_empty()).then_some(subject),
        name,
        trip,
        capcode,
        poster_id: post.id.clone().filter(|s| !s.is_empty()),
        flag,
        date_text,
        date_title,
        relative: settings.relative_dates && post.time > 0,
    }
}

/// Whether a post shows a file (`post.tim && post.ext && filedeleted !== 1`).
pub fn has_file(post: &Post) -> bool {
    post.tim.is_some()
        && post.ext.as_deref().is_some_and(|e| !e.is_empty())
        && post.filedeleted != Some(1)
}

/// The file line parts in XT's File Info Formatting.
pub fn file_info_parts(post: &Post, settings: &AppSettings) -> Vec<FileInfoPart> {
    let (Some(tim), Some(ext)) = (post.tim, post.ext.as_deref()) else {
        return Vec::new();
    };
    let filename = decode_entities(post.filename.as_deref().unwrap_or(""));
    let filename = if filename.is_empty() {
        tim.to_string()
    } else {
        filename
    };
    format_file_info(
        &settings.file_info_format,
        &FileInfoInput {
            filename: &filename,
            ext,
            tim,
            fsize: post.fsize,
            w: post.w,
            h: post.h,
            spoiler: post.spoiler == Some(1),
        },
    )
}

/// Full file URL on 4chan's media host.
pub fn media_url(board: &str, tim: u64, ext: &str) -> String {
    format!("{MEDIA_BASE}/{board}/{tim}{ext}")
}

/// Displayed thumbnail size: `tn_w × tn_h` scaled to fit `max` px.
pub fn thumb_size(post: &Post, max: f32) -> (f32, f32) {
    let (w, h) = match (post.tn_w, post.tn_h) {
        (Some(w), Some(h)) if w > 0 && h > 0 => (w as f32, h as f32),
        _ => (max, max),
    };
    let scale = (max / w).min(max / h).min(1.0);
    ((w * scale).round(), (h * scale).round())
}

// ------------------------------------------------------------------ heights --

/// Measured row heights by post number at the current content width. GPUI's `ListState`
/// keeps its own measurements (a sum tree) while the rows stay the same; this cache survives
/// a list reset (filters, stubs, settings), giving the reset an accurate height hint and
/// letting the view keep the post at the top of the viewport in place.
#[derive(Debug, Clone, Default)]
pub struct HeightCache {
    width: f32,
    heights: HashMap<u64, f32>,
    total: f64,
}

impl HeightCache {
    /// Records a measured height; a different width drops every earlier measurement.
    pub fn record(&mut self, post_no: u64, width: f32, height: f32) {
        if (width - self.width).abs() > 0.5 {
            self.width = width;
            self.heights.clear();
            self.total = 0.0;
        }
        if !height.is_finite() || height <= 0.0 {
            return;
        }
        if let Some(old) = self.heights.insert(post_no, height) {
            self.total -= f64::from(old);
        }
        self.total += f64::from(height);
    }

    pub fn get(&self, post_no: u64) -> Option<f32> {
        self.heights.get(&post_no).copied()
    }

    pub fn len(&self) -> usize {
        self.heights.len()
    }

    pub fn is_empty(&self) -> bool {
        self.heights.is_empty()
    }

    /// Average measured height (the hint for rows not measured yet).
    pub fn average(&self, fallback: f32) -> f32 {
        if self.heights.is_empty() {
            fallback
        } else {
            (self.total / self.heights.len() as f64) as f32
        }
    }

    /// Estimated content height of `rows` (measured where known).
    pub fn estimate(&self, post_nos: impl Iterator<Item = u64>, fallback: f32) -> f32 {
        let avg = self.average(fallback);
        post_nos.map(|n| self.get(n).unwrap_or(avg)).sum()
    }
}

// ------------------------------------------------------------------- clock --

/// The local UTC offset in seconds (Windows `GetTimeZoneInformation`; 0 elsewhere).
pub fn local_utc_offset_secs() -> i64 {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct SystemTime([u16; 8]);
        #[repr(C)]
        struct TimeZoneInformation {
            bias: i32,
            standard_name: [u16; 32],
            standard_date: SystemTime,
            standard_bias: i32,
            daylight_name: [u16; 32],
            daylight_date: SystemTime,
            daylight_bias: i32,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetTimeZoneInformation(info: *mut TimeZoneInformation) -> u32;
        }
        let mut info = TimeZoneInformation {
            bias: 0,
            standard_name: [0; 32],
            standard_date: SystemTime([0; 8]),
            standard_bias: 0,
            daylight_name: [0; 32],
            daylight_date: SystemTime([0; 8]),
            daylight_bias: 0,
        };
        // SAFETY: `info` is a valid, writable TIME_ZONE_INFORMATION for the call.
        let r = unsafe { GetTimeZoneInformation(&mut info) };
        let bias = match r {
            1 => info.bias + info.standard_bias,
            2 => info.bias + info.daylight_bias,
            0 => info.bias,
            _ => return 0,
        };
        -i64::from(bias) * 60
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn post(no: u64, com: &str) -> Post {
        Post {
            no,
            com: Some(com.to_owned()),
            time: 1_700_000_000,
            ..Post::default()
        }
    }

    fn quote(n: u64) -> String {
        format!(r##"<a href="#p{n}" class="quotelink">&gt;&gt;{n}</a>"##)
    }

    fn data(posts: Vec<Post>) -> ThreadData {
        ThreadData::from_posts("g", posts[0].no, &posts, 1, None)
    }

    fn sample() -> ThreadData {
        let mut p2 = post(2, &quote(1));
        p2.id = Some("abc".into());
        let mut p3 = post(3, &format!("{} {}", quote(2), quote(1)));
        p3.id = Some("abc".into());
        data(vec![
            post(1, "op text"),
            p2,
            p3,
            post(4, &quote(3)),
            post(5, &quote(999)),
        ])
    }

    fn inputs<'a>(
        matches: &'a [Option<XtMatch>],
        manual: &'a HashMap<u64, HiddenPost>,
        pids: &'a HashMap<String, HiddenPosterId>,
        your: &'a HashSet<u64>,
    ) -> HidingInputs<'a> {
        HidingInputs {
            matches,
            manual,
            poster_ids: pids,
            your,
            recursive_hiding: false,
            filter_stubs: true,
        }
    }

    #[test]
    fn backlinks_only_point_at_posts_in_the_thread() {
        let d = sample();
        assert_eq!(d.backlinks.get(&1), Some(&vec![2, 3]));
        assert_eq!(d.backlinks.get(&2), Some(&vec![3]));
        assert_eq!(d.backlinks.get(&3), Some(&vec![4]));
        assert!(!d.backlinks.contains_key(&999));
        assert_eq!(d.id_counts.get("abc"), Some(&2));
        assert_eq!(d.stats().replies, 4);
        assert_eq!(d.subject_hint().as_deref(), Some("op text"));
    }

    #[test]
    fn manual_hide_recursive_and_stub_rows() {
        let d = sample();
        let none = vec![None; d.posts.len()];
        let mut manual = HashMap::new();
        manual.insert(
            2,
            HiddenPost {
                board: "g".into(),
                thread_no: 1,
                post_no: 2,
                make_stub: true,
                hide_recursively: true,
                reason: String::new(),
                created_at: 0,
            },
        );
        let pids = HashMap::new();
        let your = HashSet::new();
        let h = compute_hiding(&d, &inputs(&none, &manual, &pids, &your));
        assert_eq!(h.hidden[&2].reason, "Hidden manually");
        assert!(h.hidden[&2].manual);
        assert_eq!(h.hidden[&3].reason, "Hidden recursively from >>2");
        assert!(h.hidden[&3].recursive);
        assert_eq!(h.hidden[&4].reason, "Hidden recursively from >>3");
        assert!(!h.hidden.contains_key(&5));

        let rows = visible_rows(&d, &h, &HashSet::new());
        let kinds: Vec<_> = rows
            .iter()
            .map(|r| (d.posts[r.post].no(), r.kind))
            .collect();
        assert_eq!(
            kinds,
            vec![
                (1, RowKind::Post),
                (2, RowKind::Stub),
                (3, RowKind::Stub),
                (4, RowKind::Stub),
                (5, RowKind::Post)
            ]
        );
        let revealed: HashSet<u64> = [3].into();
        let rows = visible_rows(&d, &h, &revealed);
        assert_eq!(rows[2].kind, RowKind::Post);
        assert!(!h.is_hidden(3, &revealed) && h.is_hidden(2, &revealed));

        // your own posts are never hidden
        let your: HashSet<u64> = [3].into();
        let h = compute_hiding(&d, &inputs(&none, &manual, &pids, &your));
        assert!(!h.hidden.contains_key(&3));
        assert!(!h.hidden.contains_key(&4), "chain broken at your post");
    }

    #[test]
    fn poster_id_and_no_stub_hiding() {
        let d = sample();
        let none = vec![None; d.posts.len()];
        let manual = HashMap::new();
        let mut pids = HashMap::new();
        pids.insert(
            "abc".to_owned(),
            HiddenPosterId {
                board: "g".into(),
                thread_no: 1,
                poster_id: "abc".into(),
                make_stub: false,
                hide_recursively: false,
                created_at: 0,
            },
        );
        let your = HashSet::new();
        let h = compute_hiding(&d, &inputs(&none, &manual, &pids, &your));
        assert_eq!(h.hidden[&2].reason, "Hidden because of poster ID abc");
        assert!(h.hidden[&3].by_poster_id);
        let rows = visible_rows(&d, &h, &HashSet::new());
        let nos: Vec<u64> = rows.iter().map(|r| d.posts[r.post].no()).collect();
        assert_eq!(nos, vec![1, 4, 5], "no stub: rows left out");
        assert_eq!(
            row_for_post(&rows, &d, 2),
            Some(1),
            "next row after a hidden post"
        );
        assert_eq!(row_for_post(&rows, &d, 99), Some(2));
    }

    #[test]
    fn quote_threading_order_depth_and_forward_hiding() {
        let d = sample();
        let h = Hiding::default();
        let none = HashSet::new();
        let summary = |rows: &[Row]| -> Vec<(u64, u16)> {
            rows.iter()
                .map(|r| (d.posts[r.post].no(), r.depth))
                .collect()
        };
        let flat = arranged_rows(&d, &h, &none, false, &none);
        assert_eq!(flat, visible_rows(&d, &h, &none));
        assert!(flat.iter().all(|r| r.depth == 0));

        // 2 quotes the OP (top level), 3 quotes 2 (+ OP, ignored), 4 quotes 3, 5 a dead post
        let threaded = arranged_rows(&d, &h, &none, true, &none);
        assert_eq!(
            summary(&threaded),
            vec![(1, 0), (2, 0), (3, 1), (4, 2), (5, 0)]
        );
        assert_eq!(row_for_post(&threaded, &d, 4), Some(3));

        // Forward Hiding: 3 is shown inlined elsewhere; its reply moves up a level
        let fwd: HashSet<u64> = [3].into();
        let rows = arranged_rows(&d, &h, &none, true, &fwd);
        assert_eq!(summary(&rows), vec![(1, 0), (2, 0), (4, 1), (5, 0)]);
        assert_eq!(row_for_post(&rows, &d, 3), Some(2), "next later post");
        let flat_fwd = arranged_rows(&d, &h, &none, false, &fwd);
        assert_eq!(summary(&flat_fwd), vec![(1, 0), (2, 0), (4, 0), (5, 0)]);

        // no nesting under a post hidden without a stub
        let mut hidden = Hiding::default();
        hidden.hidden.insert(
            2,
            EffectiveHidden {
                make_stub: false,
                hide_recursively: false,
                reason: String::new(),
                manual: true,
                by_poster_id: false,
                recursive: false,
            },
        );
        let rows = arranged_rows(&d, &hidden, &none, true, &none);
        assert_eq!(summary(&rows), vec![(1, 0), (3, 0), (4, 1), (5, 0)]);
        // a stub still takes replies
        hidden.hidden.get_mut(&2).unwrap().make_stub = true;
        let rows = arranged_rows(&d, &hidden, &none, true, &none);
        assert_eq!(summary(&rows), vec![(1, 0), (2, 0), (3, 1), (4, 2), (5, 0)]);
        assert_eq!(rows[1].kind, RowKind::Stub);
    }

    #[test]
    fn filters_hide_highlight_and_spare_op() {
        let d = sample();
        let mut map = BTreeMap::new();
        map.insert(
            "comment".to_owned(),
            "/op text/\n/>>1/;highlight".to_owned(),
        );
        let engine = XtFilterEngine::new(&map);
        let your = HashSet::new();
        let matches = evaluate_post_filters(&engine, &d, &your, true);
        let manual = HashMap::new();
        let pids = HashMap::new();
        let h = compute_hiding(&d, &inputs(&matches, &manual, &pids, &your));
        assert!(!h.hidden.contains_key(&1), "OP is never hidden");
        assert!(h.highlighted.contains(&2) && h.highlighted.contains(&3));
        assert!(!h.highlighted.contains(&4));
    }

    #[test]
    fn stub_text_follows_filter_reason() {
        let mut p = post(7, "");
        p.name = Some("Bob &amp; co".into());
        assert_eq!(
            stub_text(&p, "Filtered", false),
            ("Bob & co No.7".into(), Some("Filtered".into()))
        );
        assert_eq!(
            stub_text(&p, "Filtered", true),
            ("Bob & co No.7 \u{2014} Filtered".into(), None)
        );
        p.name = None;
        assert_eq!(stub_text(&p, "", false).0, "Anonymous No.7");
    }

    #[test]
    fn post_info_formats_header_parts() {
        let mut p = post(8, "");
        p.sub = Some("Hello &gt; world".into());
        p.name = Some("Anon".into());
        p.trip = Some("!!abc".into());
        p.capcode = Some("mod".into());
        p.id = Some("XyZ".into());
        p.country = Some("US".into());
        p.country_name = Some("United States".into());
        p.time = 1_700_000_000; // 2023-11-14 22:13:20 UTC (Tue)
        let s = AppSettings {
            relative_dates: false,
            time_format: "%m/%d/%y(%a)%H:%M:%S".into(),
            ..AppSettings::default()
        };
        let i = post_info(&p, "pol", &s, 0, 1_700_000_060_000);
        assert_eq!(i.subject.as_deref(), Some("Hello > world"));
        assert_eq!(i.name, "Anon");
        assert_eq!(i.trip.as_deref(), Some("!!abc"));
        assert_eq!(i.capcode, Some(("## Mod".into(), CapcodeKind::Mod)));
        assert_eq!(i.poster_id.as_deref(), Some("XyZ"));
        assert_eq!(
            i.flag,
            Some(FlagInfo {
                url: "https://s.4cdn.org/image/country/us.gif".into(),
                title: "United States".into()
            })
        );
        assert_eq!(i.date_text, "11/14/23(Tue)22:13:20");
        assert_eq!(i.date_title, "1 minute ago");
        assert!(!i.relative);

        // relative dates swap text and tooltip; the time zone shifts the absolute time
        let rel = AppSettings {
            relative_dates: true,
            ..s.clone()
        };
        let i = post_info(&p, "pol", &rel, 19_800, 1_700_000_060_000);
        assert_eq!(i.date_text, "1 minute ago");
        assert_eq!(i.date_title, "11/15/23(Wed)03:43:20");

        // board flag + anonymize
        p.country = None;
        p.board_flag = Some("PC".into());
        p.flag_name = None;
        let anon = AppSettings {
            anonymize: true,
            ..s
        };
        let i = post_info(&p, "pol", &anon, 0, 0);
        assert_eq!(i.name, "Anonymous");
        assert_eq!(i.trip, None);
        assert_eq!(
            i.flag.unwrap().url,
            "https://s.4cdn.org/image/flags/pol/pc.gif"
        );
    }

    #[test]
    fn file_info_and_thumb_sizes() {
        let mut p = post(9, "");
        p.tim = Some(1234);
        p.ext = Some(".png".into());
        p.filename = Some("pic".into());
        p.fsize = Some(2048);
        p.w = Some(800);
        p.h = Some(600);
        p.tn_w = Some(250);
        p.tn_h = Some(188);
        assert!(has_file(&p));
        let parts = file_info_parts(&p, &AppSettings::default());
        let text: String = parts
            .iter()
            .map(|part| match part {
                FileInfoPart::Text { text } | FileInfoPart::Link { text, .. } => text.clone(),
                FileInfoPart::Download => "[dl]".into(),
            })
            .collect();
        assert!(text.contains("pic.png"), "{text}");
        assert!(text.contains("2 KB") && text.contains("800x600"), "{text}");
        assert_eq!(thumb_size(&p, OP_THUMB_MAX_PX), (250.0, 188.0));
        assert_eq!(thumb_size(&p, REPLY_THUMB_MAX_PX), (125.0, 94.0));
        assert_eq!(
            media_url("g", 1234, ".png"),
            "https://i.4cdn.org/g/1234.png"
        );
        p.filedeleted = Some(1);
        assert!(!has_file(&p));
    }

    #[test]
    fn height_cache_averages_and_resets_on_width_change() {
        let mut c = HeightCache::default();
        assert_eq!(c.average(90.0), 90.0);
        c.record(1, 800.0, 100.0);
        c.record(2, 800.0, 50.0);
        c.record(2, 800.0, 60.0); // re-measured
        assert_eq!(c.len(), 2);
        assert_eq!(c.average(90.0), 80.0);
        assert_eq!(c.estimate([1, 2, 3].into_iter(), 90.0), 100.0 + 60.0 + 80.0);
        c.record(3, 800.0, f32::NAN);
        assert_eq!(c.get(3), None);
        c.record(1, 640.0, 120.0);
        assert_eq!(c.len(), 1, "new width: old measurements dropped");
        assert_eq!(c.get(1), Some(120.0));
    }
}
