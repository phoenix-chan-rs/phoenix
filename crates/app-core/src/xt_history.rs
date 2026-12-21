//! 4chan XT "Export History": the XT export carries the reading history, `lastReadPosts`
//! (last read post per thread) and `yourPosts` (posts made by you), in XT's per-site
//! layout `{"4chan.org": {"boards": {...}}}`. Without history both keys are left out,
//! as XT does.

use serde_json::{Map, Value, json};
use storage::{ReadState, Store};

/// History keys of XT's `Conf`.
pub const HISTORY_KEYS: [&str; 2] = ["lastReadPosts", "yourPosts"];

/// `lastReadPosts` from Phoenix's reading positions.
pub fn last_read_posts(states: &[ReadState]) -> Value {
    let mut boards = Map::new();
    for s in states.iter().filter(|s| s.last_seen_no > 0) {
        let board = boards
            .entry(s.board.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(obj) = board.as_object_mut() {
            obj.insert(s.thread_no.to_string(), json!(s.last_seen_no));
        }
    }
    json!({ "4chan.org": { "boards": boards } })
}

/// `yourPosts` from `(board, thread, post)` triples.
pub fn your_posts(posts: &[(String, u64, u64)]) -> Value {
    let mut boards = Map::new();
    for (board, thread_no, post_no) in posts {
        let threads = boards
            .entry(board.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(threads) = threads.as_object_mut() else {
            continue;
        };
        let thread = threads
            .entry(thread_no.to_string())
            .or_insert_with(|| Value::Object(Map::new()));
        if let Some(t) = thread.as_object_mut() {
            t.insert(post_no.to_string(), Value::Bool(true));
        }
    }
    json!({ "4chan.org": { "boards": boards } })
}

/// Adds (or removes) the history keys in an XT export document's `Conf`.
pub fn apply_history(doc: &mut Value, history: Option<(Value, Value)>) {
    let Some(conf) = doc.get_mut("Conf").and_then(Value::as_object_mut) else {
        return;
    };
    match history {
        Some((last_read, yours)) => {
            conf.insert(HISTORY_KEYS[0].into(), last_read);
            conf.insert(HISTORY_KEYS[1].into(), yours);
        }
        None => {
            for k in HISTORY_KEYS {
                conf.remove(k);
            }
        }
    }
}

/// History values from the store.
pub fn load_history(store: &Store) -> Result<(Value, Value), String> {
    let states = store.list_read_states().map_err(|e| e.to_string())?;
    let posts = store.list_all_your_posts().map_err(|e| e.to_string())?;
    Ok((last_read_posts(&states), your_posts(&posts)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(board: &str, thread_no: u64, last: u64) -> ReadState {
        ReadState {
            board: board.into(),
            thread_no,
            last_seen_no: last,
            scroll_y: 0.0,
            updated_at: 0,
        }
    }

    #[test]
    fn history_uses_4chan_xt_layout() {
        let lr = last_read_posts(&[state("g", 1, 5), state("g", 2, 9), state("a", 3, 0)]);
        assert_eq!(
            lr,
            json!({"4chan.org": {"boards": {"g": {"1": 5, "2": 9}}}})
        );
        let yp = your_posts(&[("g".into(), 1, 4), ("g".into(), 1, 6), ("v".into(), 7, 8)]);
        assert_eq!(
            yp,
            json!({"4chan.org": {"boards": {"g": {"1": {"4": true, "6": true}}, "v": {"7": {"8": true}}}}})
        );
    }

    #[test]
    fn apply_history_adds_or_strips_the_keys() {
        let mut doc =
            json!({"version": "2.24.3", "Conf": {"lastReadPosts": {"old": 1}, "Linkify": true}});
        apply_history(&mut doc, Some((json!({"a": 1}), json!({"b": 2}))));
        assert_eq!(doc["Conf"]["lastReadPosts"], json!({"a": 1}));
        assert_eq!(doc["Conf"]["yourPosts"], json!({"b": 2}));
        apply_history(&mut doc, None);
        assert!(doc["Conf"].get("lastReadPosts").is_none());
        assert!(doc["Conf"].get("yourPosts").is_none());
        assert_eq!(doc["Conf"]["Linkify"], true);
    }

    #[test]
    fn history_read_from_the_store() {
        let store = Store::open_in_memory().unwrap();
        store.save_read_state(&state("g", 10, 15)).unwrap();
        store.add_your_post("g", 10, 12).unwrap();
        let (lr, yp) = load_history(&store).unwrap();
        assert_eq!(lr["4chan.org"]["boards"]["g"]["10"], 15);
        assert_eq!(yp["4chan.org"]["boards"]["g"]["10"]["12"], true);
    }
}
