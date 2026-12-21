//! Live timing bench against a.4cdn.org (respects the 1 req/s rate limit).
//!
//! Run with `cargo run -p chan-api --example live_bench [board]` (dev profile) or
//! add `--release` to compare. Prints wall time for each network call plus the
//! CPU cost of JSON parsing and of re-serializing the IPC payload.

use std::time::{Duration, Instant};

use chan_api::{CatalogPage, ChanClient, Post};

fn ms(d: Duration) -> String {
    format!("{:.2} ms", d.as_secs_f64() * 1000.0)
}

fn time<T>(label: &str, iters: u32, mut f: impl FnMut() -> T) -> T {
    let mut out = f();
    let start = Instant::now();
    for _ in 0..iters {
        out = f();
    }
    println!("{label:<44} {}", ms(start.elapsed() / iters));
    out
}

#[tokio::main(flavor = "multi_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let board = std::env::args().nth(1).unwrap_or_else(|| "g".to_owned());
    let profile = if cfg!(debug_assertions) {
        "dev"
    } else {
        "release"
    };
    println!("profile: {profile}, board: /{board}/");

    let chan = ChanClient::new()?;

    let t = Instant::now();
    let boards = chan.boards(false).await?;
    println!("{:<44} {}", "boards (network + parse)", ms(t.elapsed()));
    println!("  boards: {}", boards.data.len());

    let t = Instant::now();
    let catalog = chan.catalog(&board, false).await?;
    println!("{:<44} {}", "catalog (network + parse)", ms(t.elapsed()));

    let threads: usize = catalog.data.iter().map(|p| p.threads.len()).sum();
    let raw_catalog = serde_json::to_vec(catalog.data.as_ref())?;
    println!(
        "  threads: {threads}, catalog JSON: {} KiB",
        raw_catalog.len() / 1024
    );
    time("catalog parse (serde_json::from_slice)", 20, || {
        serde_json::from_slice::<Vec<CatalogPage>>(&raw_catalog).unwrap()
    });

    let cached_catalog = time("catalog (cache hit)", 20, || {
        futures_block(chan.catalog(&board, false)).unwrap()
    });
    let ipc = time("catalog IPC serialize (to_vec)", 20, || {
        serde_json::to_vec(cached_catalog.data.as_ref()).unwrap()
    });
    println!("  catalog IPC payload: {} KiB", ipc.len() / 1024);

    let biggest = catalog
        .data
        .iter()
        .flat_map(|p| p.threads.iter())
        .filter(|p| p.sticky.unwrap_or(0) == 0)
        .max_by_key(|p| p.replies.unwrap_or(0))
        .map(|p| p.no)
        .ok_or("empty catalog")?;

    let t = Instant::now();
    let thread = chan.thread(&board, biggest, false).await?;
    println!("{:<44} {}", "thread (network + parse)", ms(t.elapsed()));
    let raw_thread = serde_json::to_vec(thread.data.as_ref())?;
    println!(
        "  thread #{biggest}: {} posts, JSON {} KiB",
        thread.data.len(),
        raw_thread.len() / 1024
    );
    time("thread parse (serde_json::from_slice)", 20, || {
        serde_json::from_slice::<Vec<Post>>(&raw_thread).unwrap()
    });
    time("thread IPC serialize (to_vec)", 20, || {
        serde_json::to_vec(thread.data.as_ref()).unwrap()
    });

    // Thumbnail fetches through the media path used by the `chanmedia` protocol.
    let tims: Vec<u64> = thread.data.iter().filter_map(|p| p.tim).take(40).collect();
    let t = Instant::now();
    let mut set = tokio::task::JoinSet::new();
    for tim in &tims {
        let chan = chan.clone();
        let url = format!("{}/{board}/{tim}s.jpg", chan_api::MEDIA_BASE);
        set.spawn(async move { chan.fetch_media(&url).await.map(|(b, _)| b.len()) });
    }
    let mut bytes = 0usize;
    while let Some(res) = set.join_next().await {
        bytes += res?.unwrap_or(0);
    }
    println!(
        "{:<44} {} ({} thumbs, {} KiB)",
        "media: concurrent thumbnail fetch",
        ms(t.elapsed()),
        tims.len(),
        bytes / 1024
    );

    let t = Instant::now();
    let again = chan.thread(&board, biggest, true).await?;
    println!(
        "{:<44} {} (not_modified={})",
        "thread forced revalidate (rate-limited)",
        ms(t.elapsed()),
        again.not_modified
    );

    Ok(())
}

/// Polls a future that is known to complete without awaiting I/O (cache hit).
fn futures_block<F: std::future::Future>(fut: F) -> F::Output {
    tokio::task::block_in_place(|| tokio::runtime::Handle::current().block_on(fut))
}
