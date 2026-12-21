//! Live smoke test of the Step 4.4 update pipeline without a window (reads 4chan's public
//! JSON API and FoolFuuka archives only; uses a throwaway data directory).
//!
//! `cargo run --release -p phoenix-gui --example update_smoke -- <board> [thread] [polls] [archived_thread]`
//!
//! * No thread: picks the page-1 thread with the most replies per minute that was bumped in
//!   the last minute.
//! * Polls the thread `polls` times (default 4) at the 4chan minimum interval, folding each
//!   response in with `diff_thread` / `apply_delta` and printing what a delta update costs.
//! * `archived_thread`: a thread number that 404s on 4chan, loaded through the archive
//!   fallback (`run_load` with 404 Redirect).

use std::time::{Duration, Instant};

use phoenix_gui::thread_model::{Hiding, ThreadData, visible_rows};
use phoenix_gui::thread_source::{ArchivePolicy, CoreFetcher, LoadOutcome, run_load};
use phoenix_gui::thread_update::{MIN_INTERVAL_SECS, diff_thread, splice_plan};

#[tokio::main]
async fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let board = args.first().cloned().unwrap_or_else(|| "v".to_owned());
    let polls: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(4);
    let dir = std::env::temp_dir().join(format!("phoenix-update-smoke-{}", std::process::id()));
    let core = app_core::AppCore::open(&dir).map_err(|e| e.to_string())?;

    let thread_no = match args
        .get(1)
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|n| *n > 0)
    {
        Some(n) => n,
        None => {
            let cat = core.get_catalog(board.clone(), true).await?;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            cat.pages
                .first()
                .into_iter()
                .flat_map(|p| p.threads.iter())
                .filter(|t| t.sticky != Some(1))
                // the busiest thread: most replies per hour, bumped within the last minute
                .filter(|t| now.saturating_sub(t.last_modified.unwrap_or(0)) < 60)
                .max_by_key(|t| {
                    let age_min = (now.saturating_sub(t.time) / 60).max(1);
                    u64::from(t.replies.unwrap_or(0)) * 1000 / age_min
                })
                .map(|t| t.no)
                .ok_or("empty catalog")?
        }
    };

    let fetcher = CoreFetcher(core.clone());
    let t0 = Instant::now();
    let outcome = run_load(
        &fetcher,
        &board,
        thread_no,
        false,
        ArchivePolicy::OnNotFound { redirect: true },
    )
    .await;
    let LoadOutcome::Live { payload, .. } = outcome else {
        return Err(format!("/{board}/{thread_no}: not live: {outcome:?}"));
    };
    let fetch_ms = t0.elapsed().as_millis();
    let t1 = Instant::now();
    let mut data =
        ThreadData::from_posts(&board, thread_no, &payload.posts, payload.fetched_at, None);
    println!(
        "/{board}/ thread {thread_no}: {} posts, fetch {fetch_ms} ms, parse {} ms",
        data.posts.len(),
        t1.elapsed().as_millis()
    );
    let hiding = Hiding::default();
    let none = Default::default();
    let mut rows = visible_rows(&data, &hiding, &none);

    for i in 0..polls {
        tokio::time::sleep(Duration::from_secs(u64::from(MIN_INTERVAL_SECS))).await;
        let t = Instant::now();
        let p = core.get_thread(board.clone(), thread_no, false, None).await;
        let net = t.elapsed();
        let p = match p {
            Ok(p) => p,
            Err(e) => {
                println!("poll {}: error {e}", i + 1);
                continue;
            }
        };
        let t = Instant::now();
        let mut next = data.clone();
        let clone = t.elapsed();
        let t = Instant::now();
        let delta = diff_thread(&next, &p.posts);
        let applied = next.apply_delta(delta, p.fetched_at);
        let fold = t.elapsed();
        let t = Instant::now();
        let new_rows = visible_rows(&next, &hiding, &none);
        let plan = splice_plan(&rows, &new_rows);
        let rows_t = t.elapsed();
        println!(
            "poll {}: http {} ms (304: {}), +{} new, {} deleted, {} file deleted, {} redrawn; clone {:.2} ms, diff+apply {:.2} ms, rows+splice plan {:.2} ms -> {:?}",
            i + 1,
            net.as_millis(),
            p.not_modified,
            applied.new_nos.len(),
            applied.newly_deleted.len(),
            applied.file_deleted.len(),
            applied.touched.len(),
            clone.as_secs_f64() * 1e3,
            fold.as_secs_f64() * 1e3,
            rows_t.as_secs_f64() * 1e3,
            plan
        );
        data = next;
        rows = new_rows;
    }
    let s = data.stats();
    println!(
        "stats: {} (sticky {}, closed {}, archived {})",
        s.text(),
        s.sticky,
        s.closed,
        s.archived
    );

    if let Some(dead) = args.get(3).and_then(|s| s.parse::<u64>().ok()) {
        let t = Instant::now();
        let outcome = run_load(
            &fetcher,
            &board,
            dead,
            false,
            ArchivePolicy::OnNotFound { redirect: true },
        )
        .await;
        match outcome {
            LoadOutcome::Archived {
                payload,
                live_not_found,
            } => println!(
                "404 fallback /{board}/{dead}: {} posts from {:?} (4chan 404: {live_not_found}) in {} ms",
                payload.posts.len(),
                payload.archive_name,
                t.elapsed().as_millis()
            ),
            other => println!("404 fallback /{board}/{dead}: {other:?}"),
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
