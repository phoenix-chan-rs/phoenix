//! Backlinks graph construction, 4chan XT Quote Threading tree arrangement,
//! and quote/backlink label formatting (`%id`, `(OP)`, `(You)`, `(Dead)`, `(Cross-thread)`).

use std::collections::{HashMap, HashSet};

/// Builds a map from `quoted_post_no -> Vec<quoting_post_no>` preserving post arrival order
/// and avoiding duplicate backlinks from the same post.
pub fn build_backlinks(posts: &[(u64, &[u64])]) -> HashMap<u64, Vec<u64>> {
    let mut map: HashMap<u64, Vec<u64>> = HashMap::new();
    for &(post_no, quoted_nos) in posts {
        for &target in quoted_nos {
            if target == post_no {
                continue;
            }
            let list = map.entry(target).or_default();
            if !list.contains(&post_no) {
                list.push(post_no);
            }
        }
    }
    map
}

/// Computes `child_no -> parent_no` for 4chan XT's "Thread Quotes":
/// a reply that quotes *exactly one* earlier eligible reply (OP does not count) nests under it.
pub fn compute_quote_parents(
    order: &[u64],
    quotes: &HashMap<u64, Vec<u64>>,
    op_no: u64,
    is_eligible: impl Fn(u64) -> bool,
) -> HashMap<u64, u64> {
    let mut seen: HashSet<u64> = HashSet::with_capacity(order.len());
    let mut parents: HashMap<u64, u64> = HashMap::new();

    for &no in order {
        let mut candidate: Option<u64> = None;
        let mut multiple = false;
        if let Some(quoted) = quotes.get(&no) {
            for &q in quoted {
                if q == op_no || q == no || !seen.contains(&q) || q >= no {
                    continue;
                }
                if !is_eligible(q) {
                    continue;
                }
                match candidate {
                    None => candidate = Some(q),
                    Some(prev) if prev == q => {}
                    Some(_) => {
                        multiple = true;
                        break;
                    }
                }
            }
        }
        if !multiple && let Some(parent) = candidate {
            parents.insert(no, parent);
        }
        seen.insert(no);
    }

    parents
}

/// One post positioned in a virtualized flat list after optional Quote Threading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadedPost {
    pub post_no: u64,
    pub depth: usize,
    pub parent_no: Option<u64>,
}

/// Arranges `order` into a flat pre-order list with nesting depths for rendering.
/// When `enabled == false`, returns every post in `order` at `depth = 0`.
pub fn arrange_quote_threads(
    order: &[u64],
    quotes: &HashMap<u64, Vec<u64>>,
    op_no: u64,
    enabled: bool,
    is_eligible: impl Fn(u64) -> bool,
) -> Vec<ThreadedPost> {
    if !enabled {
        return order
            .iter()
            .map(|&post_no| ThreadedPost {
                post_no,
                depth: 0,
                parent_no: None,
            })
            .collect();
    }

    let parents = compute_quote_parents(order, quotes, op_no, is_eligible);
    let mut children: HashMap<u64, Vec<u64>> = HashMap::new();
    let mut roots: Vec<u64> = Vec::new();

    for &no in order {
        if let Some(&parent) = parents.get(&no) {
            children.entry(parent).or_default().push(no);
        } else {
            roots.push(no);
        }
    }

    fn walk(
        no: u64,
        depth: usize,
        parent_no: Option<u64>,
        children: &HashMap<u64, Vec<u64>>,
        out: &mut Vec<ThreadedPost>,
    ) {
        out.push(ThreadedPost {
            post_no: no,
            depth,
            parent_no,
        });
        if let Some(kids) = children.get(&no) {
            for &kid in kids {
                walk(kid, depth + 1, Some(no), children, out);
            }
        }
    }

    let mut out = Vec::with_capacity(order.len());
    for root in roots {
        walk(root, 0, None, &children, &mut out);
    }
    out
}

/// Backlink text from XT's `backlink` format string, where `%id` is the post number.
pub fn format_backlink(format: &str, post_no: u64) -> String {
    let fmt = if format.contains("%id") {
        format
    } else {
        ">>%id"
    };
    fmt.replace("%id", &post_no.to_string())
}

/// Options controlling quote link suffixes (`(OP)`, `(Cross-thread)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuoteMarkOptions {
    pub mark_op_quotes: bool,
    pub mark_cross_thread_quotes: bool,
}

impl Default for QuoteMarkOptions {
    fn default() -> Self {
        Self {
            mark_op_quotes: true,
            mark_cross_thread_quotes: true,
        }
    }
}

/// Formats a quote link's display text with XT markers (`(OP)`, `(You)`, `(Dead)`, `(Cross-thread)`).
pub fn format_quote_label(
    base: &str,
    is_op: bool,
    is_you: bool,
    is_dead: bool,
    is_same_board_cross_thread: bool,
    opts: QuoteMarkOptions,
) -> String {
    let mut out = base.to_owned();
    if is_same_board_cross_thread {
        if opts.mark_cross_thread_quotes && !out.contains("(Cross-thread)") {
            out.push_str(" (Cross-thread)");
        }
        return out;
    }
    if is_op && opts.mark_op_quotes && !out.contains("(OP)") {
        out.push_str(" (OP)");
    } else if !opts.mark_op_quotes && out.contains(" (OP)") {
        out = out.replace(" (OP)", "");
    }
    if is_you && !out.contains("(You)") {
        out.push_str(" (You)");
    }
    if is_dead && !out.contains("(Dead)") {
        out.push_str(" (Dead)");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backlinks_map_deduplicates_and_skips_self_quotes() {
        let posts: Vec<(u64, &[u64])> = vec![
            (100, &[]),
            (101, &[100, 101]),
            (102, &[100, 101, 100]),
            (103, &[101]),
        ];
        let map = build_backlinks(&posts);
        assert_eq!(map.get(&100), Some(&vec![101, 102]));
        assert_eq!(map.get(&101), Some(&vec![102, 103]));
        assert_eq!(map.get(&102), None);
    }

    #[test]
    fn quote_threading_nests_single_earlier_reply_quotes_only() {
        let order = [100, 101, 102, 103, 104, 105];
        let mut quotes = HashMap::new();
        quotes.insert(101, vec![100]); // quotes OP -> top level
        quotes.insert(102, vec![101]); // quotes 101 -> child of 101
        quotes.insert(103, vec![102]); // quotes 102 -> grandchild under 102
        quotes.insert(104, vec![101, 102]); // quotes two replies -> top level
        quotes.insert(105, vec![101, 100]); // quotes 101 + OP -> OP ignored, nests under 101

        let parents = compute_quote_parents(&order, &quotes, 100, |_| true);
        assert_eq!(parents.get(&101), None);
        assert_eq!(parents.get(&102), Some(&101));
        assert_eq!(parents.get(&103), Some(&102));
        assert_eq!(parents.get(&104), None);
        assert_eq!(parents.get(&105), Some(&101));

        // Pre-order arranged list places 102, 103, 105 under 101 before 104.
        let arranged = arrange_quote_threads(&order, &quotes, 100, true, |_| true);
        let summary: Vec<(u64, usize)> = arranged.iter().map(|t| (t.post_no, t.depth)).collect();
        assert_eq!(
            summary,
            vec![(100, 0), (101, 0), (102, 1), (103, 2), (105, 1), (104, 0)]
        );

        // Skipping hidden post 101 prevents 102 from nesting under it.
        let filtered = compute_quote_parents(&order, &quotes, 100, |no| no != 101);
        assert_eq!(filtered.get(&102), None);
    }

    #[test]
    fn format_backlink_and_quote_labels() {
        assert_eq!(format_backlink(">>%id", 42), ">>42");
        assert_eq!(format_backlink("#%id", 42), "#42");
        assert_eq!(format_backlink("bad", 42), ">>42");

        let opts = QuoteMarkOptions::default();
        assert_eq!(
            format_quote_label(">>100", true, false, false, false, opts),
            ">>100 (OP)"
        );
        assert_eq!(
            format_quote_label(">>100", true, true, false, false, opts),
            ">>100 (OP) (You)"
        );
        assert_eq!(
            format_quote_label(">>999", false, false, true, false, opts),
            ">>999 (Dead)"
        );
        assert_eq!(
            format_quote_label(">>555", false, false, false, true, opts),
            ">>555 (Cross-thread)"
        );
        assert_eq!(
            format_quote_label(
                ">>100 (OP)",
                true,
                false,
                false,
                false,
                QuoteMarkOptions {
                    mark_op_quotes: false,
                    ..opts
                }
            ),
            ">>100"
        );
    }
}
