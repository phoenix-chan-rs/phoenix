//! Timing bench for the SQLite store calls that back the Tauri IPC commands.
//!
//! Run with `cargo run -p storage --example store_bench` (add `--release` to compare).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use storage::{AppSettings, ReadState, Store, WatchedThread};

fn time(label: &str, iters: u32, mut f: impl FnMut(u32)) {
    f(0);
    let start = Instant::now();
    for i in 1..=iters {
        f(i);
    }
    let per = start.elapsed() / iters;
    println!("{label:<36} {:>8.3} ms", per.as_secs_f64() * 1000.0);
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let profile = if cfg!(debug_assertions) {
        "dev"
    } else {
        "release"
    };
    println!("profile: {profile}");

    let dir = tempfile::tempdir()?;
    let t = Instant::now();
    let store = Store::open(dir.path().join("bench.sqlite3"))?;
    println!(
        "{:<36} {:>8.3} ms",
        "Store::open (+migrate)",
        ms(t.elapsed())
    );

    for n in 0..50u64 {
        store.upsert_watched_thread(&WatchedThread {
            board: "g".to_owned(),
            thread_no: 1_000 + n,
            subject: format!("thread {n}"),
            teaser: "teaser text".repeat(8),
            thumb_tim: Some(1_700_000_000_000 + n),
            total_replies: 100,
            unread_count: 0,
            last_seen_no: 1_000 + n,
            dead: false,
            archived: false,
            updated_at: 1_700_000_000,
        })?;
    }
    let mut filters = BTreeMap::new();
    filters.insert("comment".to_owned(), "/foo/i\n/bar/i;boards:g\n".repeat(50));
    filters.insert(
        "subject".to_owned(),
        "/general/i;highlight;top:yes".to_owned(),
    );
    store.save_filters(&filters)?;
    store.save_settings(&AppSettings::default())?;

    time("get_settings", 200, |_| {
        store.get_settings().unwrap();
    });
    time("save_settings", 200, |_| {
        store.save_settings(&AppSettings::default()).unwrap();
    });
    time("get_filters", 200, |_| {
        store.get_filters().unwrap();
    });
    time("save_filters (+get_filters)", 100, |_| {
        store.save_filters(&filters).unwrap();
        store.get_filters().unwrap();
    });
    time("list_watched_threads (50)", 200, |_| {
        store.list_watched_threads().unwrap();
    });
    time("mark_watched_read", 200, |i| {
        store
            .mark_watched_read("g", 1_000, 2_000 + u64::from(i), None)
            .unwrap();
    });
    time("save_read_state", 200, |i| {
        store
            .save_read_state(&ReadState {
                board: "g".to_owned(),
                thread_no: 1_000,
                last_seen_no: 2_000,
                scroll_y: f64::from(i),
                updated_at: 1_700_000_000,
            })
            .unwrap();
    });
    time("get_read_state", 200, |_| {
        store.get_read_state("g", 1_000).unwrap();
    });
    let boards_json = "x".repeat(60 * 1024);
    time("save_cached_json (60 KiB)", 100, |_| {
        store
            .save_cached_json("boards_json", &boards_json, 1)
            .unwrap();
    });
    time("get_cached_json (60 KiB)", 200, |_| {
        store.get_cached_json("boards_json").unwrap();
    });
    Ok(())
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}
