//! Imports 4chan XT's `hiddenThreads`, `hiddenPosts` and `hiddenPosterIds` DataBoards from
//! the stored XT document into Phoenix's hidden-item tables.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::StorageError;
use crate::models::{HiddenPost, HiddenPosterId, HiddenThread};
use crate::store::{FOURCHAN_X_DOC_KEY, Store, now_unix_secs};

/// Settings key remembering which XT document's hidden items were imported, so items the
/// user unhides later are not brought back on the next start.
const XT_HIDDEN_IMPORTED_KEY: &str = "xt_hidden_imported_from";

/// Hidden items read from an XT document.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct XtHidden {
    pub threads: Vec<HiddenThread>,
    pub posts: Vec<HiddenPost>,
    pub poster_ids: Vec<HiddenPosterId>,
}

/// Counts returned by [`Store::import_xt_hidden_once`].
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct XtHiddenCounts {
    pub threads: usize,
    pub posts: usize,
    pub poster_ids: usize,
}

/// XT DataBoards are `{boards: {...}}` or, with multi-site support,
/// `{"4chan.org": {boards: {...}}, ...}`.
fn data_board_boards(value: &Value) -> Vec<&Map<String, Value>> {
    let mut out = Vec::new();
    let Some(obj) = value.as_object() else {
        return out;
    };
    if let Some(boards) = obj.get("boards").and_then(Value::as_object) {
        out.push(boards);
    }
    for (site, site_val) in obj {
        if site == "boards" || !site.contains("4chan") {
            continue;
        }
        if let Some(boards) = site_val.get("boards").and_then(Value::as_object) {
            out.push(boards);
        }
    }
    out
}

fn is_board_slug(s: &str) -> bool {
    !s.is_empty() && s.len() <= 10 && s.chars().all(|c| c.is_ascii_alphanumeric())
}

fn bool_field(v: &Value, key: &str, default: bool) -> bool {
    match v.get(key) {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().is_some_and(|n| n != 0),
        _ => default,
    }
}

fn parse_no(s: &str) -> Option<u64> {
    s.parse::<u64>().ok().filter(|n| *n > 0)
}

/// Iterates `board -> key -> value` maps of a DataBoard, skipping malformed boards.
fn board_entries(val: &Value) -> Vec<(&String, &Map<String, Value>)> {
    let mut out = Vec::new();
    for boards in data_board_boards(val) {
        for (board, inner) in boards {
            if let Some(inner) = inner.as_object().filter(|_| is_board_slug(board)) {
                out.push((board, inner));
            }
        }
    }
    out
}

/// Parses XT's hidden-item DataBoards from a `Conf` object or a `{version, Conf}` export.
pub fn parse_xt_hidden(doc: &Value) -> XtHidden {
    let conf = doc.get("Conf").unwrap_or(doc);
    let mut out = XtHidden::default();
    let now = now_unix_secs();

    if let Some(val) = conf.get("hiddenThreads") {
        for (board, threads) in board_entries(val) {
            for (no, data) in threads {
                let Some(thread_no) = parse_no(no) else {
                    continue;
                };
                out.threads.push(HiddenThread {
                    board: board.clone(),
                    thread_no,
                    make_stub: bool_field(data, "makeStub", false),
                    reason: "Hidden in 4chan XT".into(),
                    created_at: now,
                });
            }
        }
    }

    if let Some(val) = conf.get("hiddenPosts") {
        for (board, threads) in board_entries(val) {
            for (tno, posts) in threads {
                let (Some(thread_no), Some(posts)) = (parse_no(tno), posts.as_object()) else {
                    continue;
                };
                for (pno, data) in posts {
                    let Some(post_no) = parse_no(pno) else {
                        continue;
                    };
                    let this_post = bool_field(data, "thisPost", true);
                    let hide_recursively = bool_field(data, "hideRecursively", false);
                    if !this_post && !hide_recursively {
                        continue;
                    }
                    out.posts.push(HiddenPost {
                        board: board.clone(),
                        thread_no,
                        post_no,
                        make_stub: bool_field(data, "makeStub", false),
                        hide_recursively,
                        reason: "Hidden in 4chan XT".into(),
                        created_at: now,
                    });
                }
            }
        }
    }

    if let Some(val) = conf.get("hiddenPosterIds") {
        for (board, threads) in board_entries(val) {
            for (tno, ids) in threads {
                let (Some(thread_no), Some(ids)) = (parse_no(tno), ids.as_object()) else {
                    continue;
                };
                for (id, data) in ids {
                    if id.is_empty() || id.len() > 16 {
                        continue;
                    }
                    out.poster_ids.push(HiddenPosterId {
                        board: board.clone(),
                        thread_no,
                        poster_id: id.clone(),
                        make_stub: bool_field(data, "makeStub", false),
                        hide_recursively: bool_field(data, "hideRecursively", false),
                        created_at: now,
                    });
                }
            }
        }
    }

    out
}

impl Store {
    /// Imports hidden threads/posts/poster IDs from the stored 4chan X / XT document, once
    /// per document. Returns `None` when there is no document or it was already imported.
    pub fn import_xt_hidden_once(&self) -> Result<Option<XtHiddenCounts>, StorageError> {
        let Some(doc) = self.get_setting_json(FOURCHAN_X_DOC_KEY)? else {
            return Ok(None);
        };
        let marker = Value::String(format!(
            "{}:{}",
            doc.get("date").map(ToString::to_string).unwrap_or_default(),
            doc.get("version")
                .map(ToString::to_string)
                .unwrap_or_default()
        ));
        if self.get_setting_json(XT_HIDDEN_IMPORTED_KEY)?.as_ref() == Some(&marker) {
            return Ok(None);
        }
        let parsed = parse_xt_hidden(&doc);
        for t in &parsed.threads {
            self.hide_thread(t)?;
        }
        for p in &parsed.posts {
            self.hide_post(p)?;
        }
        for p in &parsed.poster_ids {
            self.hide_poster_id(p)?;
        }
        self.save_setting_json(XT_HIDDEN_IMPORTED_KEY, &marker)?;
        Ok(Some(XtHiddenCounts {
            threads: parsed.threads.len(),
            posts: parsed.posts.len(),
            poster_ids: parsed.poster_ids.len(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_doc() -> Value {
        json!({
            "version": "2.24.3",
            "date": 1,
            "Conf": {
                "hiddenThreads": {
                    "4chan.org": {
                        "boards": { "g": { "123": { "makeStub": true }, "bad": {} } },
                        "lastChecked": 1
                    },
                    "lastChecked": 1
                },
                "hiddenPosts": {
                    "boards": {
                        "v": { "50": {
                            "51": { "thisPost": true, "makeStub": false, "hideRecursively": true },
                            "52": { "thisPost": false, "hideRecursively": false }
                        } }
                    }
                },
                "hiddenPosterIds": {
                    "boards": { "pol": { "77": { "XyZ12345": { "makeStub": true } } } }
                }
            }
        })
    }

    #[test]
    fn parses_xt_hidden_data_boards() {
        let parsed = parse_xt_hidden(&sample_doc());
        assert_eq!(parsed.threads.len(), 1);
        assert_eq!(parsed.threads[0].thread_no, 123);
        assert!(parsed.threads[0].make_stub);
        assert_eq!(parsed.posts.len(), 1);
        assert_eq!(parsed.posts[0].post_no, 51);
        assert!(parsed.posts[0].hide_recursively);
        assert!(!parsed.posts[0].make_stub);
        assert_eq!(parsed.poster_ids.len(), 1);
        assert_eq!(parsed.poster_ids[0].poster_id, "XyZ12345");
    }

    #[test]
    fn empty_data_boards_import_nothing() {
        let doc = json!({ "hiddenThreads": { "4chan.org": { "boards": {} }, "lastChecked": 3 } });
        assert_eq!(parse_xt_hidden(&doc), XtHidden::default());
    }

    #[test]
    fn imports_once_per_document_and_unhides_stick() {
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.import_xt_hidden_once().unwrap(), None);

        store
            .save_setting_json(FOURCHAN_X_DOC_KEY, &sample_doc())
            .unwrap();
        let counts = store.import_xt_hidden_once().unwrap().expect("imported");
        assert_eq!(
            counts,
            XtHiddenCounts {
                threads: 1,
                posts: 1,
                poster_ids: 1
            }
        );
        assert_eq!(store.list_hidden_threads("g").unwrap().len(), 1);

        assert!(store.unhide_thread("g", 123).unwrap());
        assert_eq!(store.import_xt_hidden_once().unwrap(), None);
        assert!(store.list_hidden_threads("g").unwrap().is_empty());
    }
}
