//! Header board list model (port of `renderBoardNav` in `src/boards.ts`).
//!
//! Produces a flat list of [`NavItem`]s that the header lays out inline. Three modes, as in
//! 4chan XT:
//!
//! * **Full list** (default without a custom `boardnav`, or after `Ctrl+B` with one):
//!   `[ - ]` toggle, then 4chan's own board list in its bracket groups.
//! * **Custom `boardnav`**: the user's XT boardnav string (`[ toggle-all ] [ g / a-title /
//!   v-replace / vg-text:"VG" / g-full / external-text:"FAQ","https://…" ]`).
//! * **Favorites**: `[ + ]` toggle then `[ g / a / v ]` from `favorite_boards`.

use app_core::tabs::Route;
use chan_api::BoardInfo;

/// One of the three board views of the header's `Index | Catalog | Archive` switch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BoardView {
    Index,
    Catalog,
    Archive,
}

impl BoardView {
    pub const ALL: [BoardView; 3] = [BoardView::Index, BoardView::Catalog, BoardView::Archive];

    pub const fn label(self) -> &'static str {
        match self {
            BoardView::Index => "Index",
            BoardView::Catalog => "Catalog",
            BoardView::Archive => "Archive",
        }
    }

    /// The route showing `board` in this view.
    pub fn route(self, board: &str) -> Route {
        let board = board.to_owned();
        match self {
            BoardView::Index => Route::Index { board, page: 1 },
            BoardView::Catalog => Route::Catalog { board },
            BoardView::Archive => Route::Archive { board },
        }
    }

    /// The view a route belongs to (`None` for threads and archive searches).
    pub fn of_route(route: &Route) -> Option<BoardView> {
        match route {
            Route::Index { .. } => Some(BoardView::Index),
            Route::Catalog { .. } => Some(BoardView::Catalog),
            Route::Archive { .. } => Some(BoardView::Archive),
            Route::Thread { .. } | Route::ArchiveSearch { .. } => None,
        }
    }
}

/// Board of any route.
pub fn route_board(route: &Route) -> &str {
    match route {
        Route::Catalog { board }
        | Route::Thread { board, .. }
        | Route::Index { board, .. }
        | Route::Archive { board }
        | Route::ArchiveSearch { board, .. } => board,
    }
}

/// Where a plain board link goes (`openBoardHome` + XT "Header catalog links").
pub fn board_home_route(
    board: &str,
    index_mode: &str,
    catalog_links: bool,
    header_catalog_links: bool,
) -> Route {
    if (catalog_links && header_catalog_links) || index_mode != "paged" {
        BoardView::Catalog.route(board)
    } else {
        BoardView::Index.route(board)
    }
}

/// One inline piece of the header board list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavItem {
    /// Literal text (brackets, slashes, spaces).
    Text(String),
    /// A board link. `view` comes from `-index` / `-catalog` / `-archive` suffixes.
    Board {
        slug: String,
        label: String,
        title: String,
        active: bool,
        view: Option<BoardView>,
    },
    /// The `[ + ]` / `[ - ]` full board list toggle (`Ctrl+B`).
    ToggleAll { label: String, title: String },
    /// An external link (`external-text:"Label","https://…"`, `@`).
    External { label: String, url: String },
}

/// Inputs of [`build_board_nav`].
pub struct NavInput<'a> {
    pub current_board: &'a str,
    pub favorite_boards: &'a [String],
    pub boardnav: &'a str,
    pub boards: &'a [BoardInfo],
    pub show_all_boards: bool,
}

/// 4chan's own board list (the header of every 4chan page), in its bracket groups.
pub const FOURCHAN_BOARD_GROUPS: &[&[&str]] = &[
    &[
        "a", "b", "c", "d", "e", "f", "g", "gif", "h", "hr", "k", "m", "o", "p", "r", "s", "t",
        "u", "v", "vg", "vm", "vmg", "vr", "vrpg", "vst", "w", "wg",
    ],
    &["i", "ic"],
    &["r9k", "s4s", "vip"],
    &["cm", "hm", "lgbt", "y"],
    &[
        "3", "aco", "adv", "an", "bant", "biz", "cgl", "ck", "co", "diy", "fa", "fit", "gd", "hc",
        "his", "int", "jp", "lit", "mlp", "mu", "n", "news", "out", "po", "pol", "pw", "qst",
        "sci", "soc", "sp", "tg", "toy", "trv", "tv", "vp", "vt", "wsg", "wsr", "x", "xs",
    ],
];

/// Groups for the full board list: 4chan's groups minus boards a complete loaded list no longer
/// has, plus new boards from it at the end (`fullBoardListGroups`).
pub fn full_board_list_groups(boards: &[BoardInfo]) -> Vec<Vec<String>> {
    let known: std::collections::HashSet<&str> = boards.iter().map(|b| b.board.as_str()).collect();
    let filter = known.len() >= 40;
    let listed: std::collections::HashSet<&str> = FOURCHAN_BOARD_GROUPS
        .iter()
        .flat_map(|g| g.iter().copied())
        .collect();
    let mut groups: Vec<Vec<String>> = FOURCHAN_BOARD_GROUPS
        .iter()
        .map(|g| {
            g.iter()
                .filter(|b| !filter || known.contains(*b))
                .map(|b| (*b).to_owned())
                .collect()
        })
        .collect();
    let extra: Vec<String> = boards
        .iter()
        .map(|b| b.board.clone())
        .filter(|b| !listed.contains(b.as_str()))
        .collect();
    if let Some(last) = groups.last_mut() {
        last.extend(extra);
    }
    groups.retain(|g| !g.is_empty());
    groups
}

fn info<'a>(boards: &'a [BoardInfo], slug: &str) -> Option<&'a BoardInfo> {
    boards.iter().find(|b| b.board == slug)
}

fn text(items: &mut Vec<NavItem>, s: &str) {
    if s.is_empty() {
        return;
    }
    if let Some(NavItem::Text(prev)) = items.last_mut() {
        prev.push_str(s);
    } else {
        items.push(NavItem::Text(s.to_owned()));
    }
}

fn toggle(label: &str, title: &str) -> NavItem {
    NavItem::ToggleAll {
        label: label.to_owned(),
        title: title.to_owned(),
    }
}

/// Builds the header board list for the current settings and view.
pub fn build_board_nav(input: &NavInput<'_>) -> Vec<NavItem> {
    let mut items = Vec::new();
    let custom = input.boardnav.trim();
    // Compact (favorites or the custom nav) unless the full list was asked for.
    if input.show_all_boards {
        text(&mut items, "[");
        items.push(toggle(" - ", "Hide the full board list (Ctrl+B)"));
        text(&mut items, "] ");
        let groups = full_board_list_groups(input.boards);
        let n = groups.len();
        for (gi, group) in groups.into_iter().enumerate() {
            text(&mut items, "[");
            for (idx, slug) in group.into_iter().enumerate() {
                if idx > 0 {
                    text(&mut items, " / ");
                }
                let title = match info(input.boards, &slug) {
                    Some(i) if i.ws_board == 0 => format!("{} [NSFW]", i.title),
                    Some(i) => i.title.clone(),
                    None => format!("/{slug}/"),
                };
                items.push(NavItem::Board {
                    active: slug == input.current_board,
                    label: slug.clone(),
                    slug,
                    title,
                    view: None,
                });
            }
            text(&mut items, "]");
            if gi + 1 < n {
                text(&mut items, " ");
            }
        }
        return items;
    }

    if !custom.contains("toggle-all") {
        text(&mut items, "[");
        items.push(toggle(" + ", "Show the full board list (Ctrl+B)"));
        text(&mut items, "] ");
    }

    if !custom.is_empty() {
        let normalized = custom.replace("\r\n", " ").replace('\n', " ");
        for piece in strip_class_spans(&normalized) {
            emit_custom_chunk(&mut items, &piece, input);
        }
        return items;
    }

    if input.favorite_boards.is_empty() {
        return items;
    }
    text(&mut items, "[ ");
    for (idx, slug) in input.favorite_boards.iter().enumerate() {
        if idx > 0 {
            text(&mut items, " / ");
        }
        items.push(NavItem::Board {
            slug: slug.clone(),
            label: slug.clone(),
            title: info(input.boards, slug)
                .map(|i| format!("/{slug}/ — {}", i.title))
                .unwrap_or_else(|| format!("/{slug}/")),
            active: slug == input.current_board,
            view: None,
        });
    }
    text(&mut items, " ]");
    items
}

/// Removes XT's `{{"class" … }}` span markers, keeping their contents (no CSS classes here).
fn strip_class_spans(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = s;
    loop {
        let open = rest.find("{{");
        let close = rest.find("}}");
        match (open, close) {
            (None, None) => {
                out.push(rest.to_owned());
                return out;
            }
            (Some(o), c) if c.is_none_or(|c| o < c) => {
                out.push(rest[..o].to_owned());
                let mut after = &rest[o + 2..];
                if let Some(stripped) = after.strip_prefix('"')
                    && let Some(end) = stripped.find('"')
                {
                    after = &stripped[end + 1..];
                }
                rest = after;
            }
            (_, Some(c)) => {
                out.push(rest[..c].to_owned());
                rest = &rest[c + 2..];
            }
            _ => unreachable!(),
        }
    }
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'@'
}

/// Length of a `"…"` string at the start of `s`, quotes included.
fn quoted_len(s: &str) -> Option<usize> {
    let inner = s.strip_prefix('"')?;
    inner.find('"').map(|end| end + 2)
}

/// Matches the TS `TOKEN_RE` at the start of `s`; returns the token length.
fn match_token(s: &str) -> usize {
    const WORDS: [&str; 9] = [
        "all", "title", "replace", "full", "index", "catalog", "archive", "expired", "nt",
    ];
    let bytes = s.as_bytes();
    let mut i = bytes.iter().take_while(|b| is_word_byte(**b)).count();
    if i == 0 {
        return 0;
    }
    'suffix: while bytes.get(i) == Some(&b'-') {
        let rest = &s[i + 1..];
        for w in WORDS {
            if rest.starts_with(w) {
                i += 1 + w.len();
                continue 'suffix;
            }
        }
        for w in ["mode:", "sort:", "text:"] {
            if let Some(after) = rest.strip_prefix(w)
                && let Some(q) = quoted_len(after)
            {
                let mut len = 1 + w.len() + q;
                if let Some(second) = after[q..].strip_prefix(',')
                    && let Some(q2) = quoted_len(second)
                {
                    len += 1 + q2;
                }
                i += len;
                continue 'suffix;
            }
        }
        break;
    }
    i
}

/// Splits a chunk into literal text and boardnav tokens.
fn emit_custom_chunk(items: &mut Vec<NavItem>, chunk: &str, input: &NavInput<'_>) {
    let mut pos = 0;
    let mut text_start = 0;
    while pos < chunk.len() {
        let len = match_token(&chunk[pos..]);
        if len == 0 {
            pos += chunk[pos..].chars().next().map_or(1, char::len_utf8);
            continue;
        }
        text(items, &chunk[text_start..pos]);
        let token = &chunk[pos..pos + len];
        match parse_token(token, input) {
            Some(item) => items.push(item),
            None => text(items, token),
        }
        pos += len;
        text_start = pos;
    }
    text(items, &chunk[text_start..]);
}

/// First `-text:"…"` value, and the optional second quoted value after it.
fn text_suffix(suffixes: &str) -> Option<(String, Option<String>)> {
    let start = suffixes.find("-text:\"")? + "-text:\"".len();
    let rest = &suffixes[start..];
    let end = rest.find('"')?;
    let first = rest[..end].to_owned();
    let second = rest[end + 1..]
        .strip_prefix(",\"")
        .and_then(|r| r.find('"').map(|e| r[..e].to_owned()));
    Some((first, second))
}

fn has_suffix(suffixes: &str, word: &str) -> bool {
    let needle = format!("-{word}");
    let mut from = 0;
    while let Some(found) = suffixes[from..].find(&needle) {
        let end = from + found + needle.len();
        if end == suffixes.len() || suffixes.as_bytes()[end] == b'-' {
            return true;
        }
        from = end;
    }
    false
}

fn parse_token(token: &str, input: &NavInput<'_>) -> Option<NavItem> {
    if token == "toggle-all" || token.starts_with("toggle-all-") {
        let label = text_suffix(token)
            .map(|(t, _)| t)
            .unwrap_or_else(|| if input.show_all_boards { "−" } else { "+" }.to_owned());
        return Some(toggle(&label, "Toggle full board list (Ctrl+B)"));
    }
    if token.starts_with("external-") {
        return match text_suffix(token) {
            Some((label, Some(url))) => Some(NavItem::External { label, url }),
            _ => None,
        };
    }
    let (raw_base, suffixes) = match token.find('-') {
        Some(i) => (&token[..i], &token[i..]),
        None => (token, ""),
    };
    if raw_base == "@" {
        return Some(NavItem::External {
            label: "@".into(),
            url: "https://x.com/4chan".into(),
        });
    }
    let is_current = raw_base.eq_ignore_ascii_case("current");
    let slug = if is_current {
        input.current_board.to_owned()
    } else {
        raw_base.to_ascii_lowercase()
    };
    if slug.is_empty()
        || slug.len() > 10
        || !slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    {
        return None;
    }
    let board_info = info(input.boards, &slug);
    let label = if let Some((t, _)) = text_suffix(suffixes) {
        t
    } else if has_suffix(suffixes, "full") {
        board_info.map_or_else(
            || format!("/{slug}/"),
            |i| format!("/{slug}/ - {}", i.title),
        )
    } else if has_suffix(suffixes, "title") {
        board_info.map_or_else(|| slug.clone(), |i| i.title.clone())
    } else if has_suffix(suffixes, "replace") && slug == input.current_board {
        board_info.map_or_else(|| slug.clone(), |i| i.title.clone())
    } else {
        slug.clone()
    };
    let view = if has_suffix(suffixes, "index") {
        Some(BoardView::Index)
    } else if has_suffix(suffixes, "catalog") {
        Some(BoardView::Catalog)
    } else if has_suffix(suffixes, "archive") || has_suffix(suffixes, "expired") {
        Some(BoardView::Archive)
    } else {
        None
    };
    Some(NavItem::Board {
        title: board_info
            .map(|i| format!("/{slug}/ — {}", i.title))
            .unwrap_or_else(|| format!("/{slug}/")),
        active: slug == input.current_board && !is_current,
        label,
        slug,
        view,
    })
}

/// Normalizes a typed board (`/pol/`, ` G `) to a slug, or `None` when invalid.
pub fn normalize_board_input(raw: &str) -> Option<String> {
    let slug = raw.trim().trim_matches('/').to_ascii_lowercase();
    (!slug.is_empty()
        && slug.len() <= 10
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
    .then_some(slug)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board(slug: &str, title: &str, sfw: bool) -> BoardInfo {
        BoardInfo {
            board: slug.into(),
            title: title.into(),
            ws_board: u8::from(sfw),
            ..Default::default()
        }
    }

    fn boards() -> Vec<BoardInfo> {
        vec![
            board("g", "Technology", true),
            board("a", "Anime & Manga", true),
            board("v", "Video Games", true),
            board("b", "Random", false),
        ]
    }

    fn input<'a>(
        favs: &'a [String],
        nav: &'a str,
        boards: &'a [BoardInfo],
        show_all: bool,
    ) -> NavInput<'a> {
        NavInput {
            current_board: "g",
            favorite_boards: favs,
            boardnav: nav,
            boards,
            show_all_boards: show_all,
        }
    }

    fn board_labels(items: &[NavItem]) -> Vec<String> {
        items
            .iter()
            .filter_map(|i| match i {
                NavItem::Board { label, .. } => Some(label.clone()),
                _ => None,
            })
            .collect()
    }

    fn flat(items: &[NavItem]) -> String {
        items
            .iter()
            .map(|i| match i {
                NavItem::Text(t) => t.clone(),
                NavItem::Board { label, .. } => format!("<{label}>"),
                NavItem::ToggleAll { label, .. } => format!("{{{label}}}"),
                NavItem::External { label, .. } => format!("({label})"),
            })
            .collect()
    }

    #[test]
    fn default_shows_favorites_and_toggle_shows_full_list() {
        let b = boards();
        let favs = vec!["g".to_owned(), "a".to_owned()];
        let full = build_board_nav(&input(&favs, "", &b, true));
        assert!(flat(&full).starts_with("[{ - }] [<a> / <b> / <c>"));
        // Short list (only 4 loaded boards): nothing is filtered out.
        assert!(board_labels(&full).contains(&"pol".to_owned()));
        let short = build_board_nav(&input(&favs, "", &b, false));
        assert_eq!(flat(&short), "[{ + }] [ <g> / <a> ]");
        match &short[3] {
            NavItem::Board {
                active,
                title,
                view,
                ..
            } => {
                assert!(*active);
                assert_eq!(title, "/g/ — Technology");
                assert_eq!(*view, None);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn full_list_filters_by_complete_board_list_and_appends_new_boards() {
        let mut b: Vec<BoardInfo> = FOURCHAN_BOARD_GROUPS
            .iter()
            .flat_map(|g| g.iter())
            .filter(|s| **s != "vip")
            .map(|s| board(s, s, true))
            .collect();
        b.push(board("newb", "New board", true));
        let groups = full_board_list_groups(&b);
        assert!(!groups[2].contains(&"vip".to_owned()));
        assert_eq!(groups.last().unwrap().last().unwrap(), "newb");
        let nsfw = full_board_list_groups(&boards());
        assert_eq!(nsfw.len(), 5);
    }

    #[test]
    fn custom_boardnav_tokens() {
        let b = boards();
        let nav = "[ toggle-all ]\n[ g / a-title / v-replace / g-replace / b-text:\"Random!\" / g-full / external-text:\"FAQ\",\"https://example.org/faq\" / @ ]";
        let items = build_board_nav(&input(&[], nav, &b, false));
        assert_eq!(
            flat(&items),
            "[ {+} ] [ <g> / <Anime & Manga> / <v> / <Technology> / <Random!> / </g/ - Technology> / (FAQ) / (@) ]"
        );
        // Ctrl+B with a custom boardnav shows the full list instead.
        let toggled = build_board_nav(&input(&[], nav, &b, true));
        assert!(flat(&toggled).starts_with("[{ - }]"));
    }

    #[test]
    fn xt_colon_syntax_current_view_links_and_class_spans() {
        let b = boards();
        let nav = "[current-index-text:\"Index\"\ncurrent-catalog-text:\"Catalog\"\ncurrent-archive-text:\"Archive\"] {{\"nsfw\" b }}";
        let items = build_board_nav(&input(&[], nav, &b, false));
        assert_eq!(flat(&items), "[{ + }] [<Index> <Catalog> <Archive>]  <b> ");
        let views: Vec<_> = items
            .iter()
            .filter_map(|i| match i {
                NavItem::Board {
                    slug, view, active, ..
                } => Some((slug.as_str(), *view, *active)),
                _ => None,
            })
            .collect();
        assert_eq!(
            views,
            vec![
                ("g", Some(BoardView::Index), false),
                ("g", Some(BoardView::Catalog), false),
                ("g", Some(BoardView::Archive), false),
                ("b", None, false),
            ]
        );
    }

    #[test]
    fn invalid_tokens_stay_text() {
        let b = boards();
        let items = build_board_nav(&input(&[], "[ g / waytoolongboardname / x_y ]", &b, false));
        assert_eq!(
            board_labels(&items),
            vec!["g".to_owned()],
            "{:?}",
            flat(&items)
        );
        assert!(flat(&items).contains("waytoolongboardname"));
    }

    #[test]
    fn home_route_and_input_normalization() {
        assert_eq!(
            board_home_route("g", "catalog", false, false),
            Route::Catalog { board: "g".into() }
        );
        assert_eq!(
            board_home_route("g", "paged", false, false),
            Route::Index {
                board: "g".into(),
                page: 1
            }
        );
        assert_eq!(
            board_home_route("g", "paged", true, true),
            Route::Catalog { board: "g".into() }
        );
        assert_eq!(normalize_board_input(" /POL/ "), Some("pol".into()));
        assert_eq!(normalize_board_input("a b"), None);
        assert_eq!(normalize_board_input(""), None);
        assert_eq!(
            BoardView::of_route(&BoardView::Archive.route("g")),
            Some(BoardView::Archive)
        );
    }
}
