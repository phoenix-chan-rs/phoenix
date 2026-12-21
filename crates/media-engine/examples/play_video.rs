//! Headless libmpv playback check: decodes a local video through `MpvPlayer`'s software frame
//! path and reports the hardware decoder in use, the video size and how many frames were rendered,
//! then exercises the transport controls.
//!
//! ```powershell
//! cargo run -p media-engine --example play_video -- clip.webm
//! cargo run -p media-engine --example play_video -- clip.mp4 --seconds 5 --hwdec auto-copy-safe
//! cargo run -p media-engine --example play_video -- still.webm --sound tune.ogg   # sound post
//! ```
//!
//! Flags: `--seconds N` (default 3), `--hwdec VALUE` (raw mpv value; default D3D11VA with fallback),
//! `--ao-null` (no audio device), `--max W,H` (frame bounds), `--verbose` (mpv log).
//! libmpv is located as described in `media_engine::video` (`PHOENIX_LIBMPV_DIR`, the executable's
//! folder, or `vendor/libmpv` from `scripts/fetch-libmpv.ps1`).

use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use media_engine::video::{libmpv_info, libmpv_search_paths};
use media_engine::{
    HwDecode, MpvPlayer, PlaybackState, PlayerOptions, SeekMode, SoundPostPlayer,
    VideoPlayerBackend,
};

struct Args {
    path: String,
    seconds: f64,
    hwdec: Option<String>,
    ao_null: bool,
    max: Option<(u32, u32)>,
    sound: Option<String>,
    verbose: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut it = std::env::args().skip(1);
    let mut args = Args {
        path: String::new(),
        seconds: 3.0,
        hwdec: None,
        ao_null: false,
        max: None,
        sound: None,
        verbose: false,
    };
    while let Some(a) = it.next() {
        match a.as_str() {
            "--seconds" => {
                args.seconds = it
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or("--seconds needs a number")?;
            }
            "--hwdec" => args.hwdec = Some(it.next().ok_or("--hwdec needs a value")?),
            "--ao-null" => args.ao_null = true,
            "--verbose" => args.verbose = true,
            "--sound" => args.sound = Some(it.next().ok_or("--sound needs a path or URL")?),
            "--max" => {
                let v = it.next().ok_or("--max needs W,H")?;
                let (w, h) = v.split_once(',').ok_or("--max needs W,H")?;
                args.max = Some((
                    w.parse().map_err(|_| "bad --max width")?,
                    h.parse().map_err(|_| "bad --max height")?,
                ));
            }
            _ if a.starts_with("--") => return Err(format!("unknown flag {a}")),
            _ => args.path = a,
        }
    }
    if args.path.is_empty() {
        return Err("usage: play_video <file> [--seconds N] [--hwdec V] [--ao-null] [--max W,H] [--sound AUDIO] [--verbose]".into());
    }
    Ok(args)
}

/// Polls `player` (as a GUI would on repaint) until `pred` holds or `timeout` passes.
fn wait_for(
    player: &dyn VideoPlayerBackend,
    timeout: Duration,
    pred: impl Fn(&PlaybackState) -> bool,
) -> PlaybackState {
    let deadline = Instant::now() + timeout;
    loop {
        let st = player.state();
        if pred(&st) || Instant::now() >= deadline {
            return st;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    match libmpv_info() {
        Ok((path, api)) => println!(
            "libmpv: {} (client API {}.{})",
            path.display(),
            api >> 16,
            api & 0xffff
        ),
        Err(e) => {
            eprintln!("{e}");
            eprintln!("searched: {:?}", libmpv_search_paths());
            return ExitCode::FAILURE;
        }
    }

    let options = PlayerOptions {
        hwdec: args
            .hwdec
            .clone()
            .map_or(HwDecode::D3d11va, HwDecode::Custom),
        audio_output: args.ao_null.then(|| "null".to_owned()),
        max_frame_size: args.max,
        terminal_log: args.verbose,
        ..PlayerOptions::default()
    };
    println!("hwdec requested: {}", options.hwdec.mpv_value());

    let player: Box<dyn VideoPlayerBackend> = match &args.sound {
        Some(sound) => match SoundPostPlayer::new(sound, Some(&args.path), options) {
            Ok(p) => Box::new(p),
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
        },
        None => {
            let p = match MpvPlayer::new(options) {
                Ok(p) => p,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::FAILURE;
                }
            };
            if let Err(e) = p.load(&args.path) {
                eprintln!("{e}");
                return ExitCode::FAILURE;
            }
            Box::new(p)
        }
    };

    let notified = Arc::new(AtomicU64::new(0));
    {
        let notified = Arc::clone(&notified);
        player.set_frame_listener(Some(Arc::new(move || {
            notified.fetch_add(1, Ordering::Relaxed);
        })));
    }

    let st = wait_for(&*player, Duration::from_secs(10), |s| {
        s.frames_rendered > 0 || s.error.is_some()
    });
    if let Some(e) = &st.error {
        eprintln!("error: {e}");
        return ExitCode::FAILURE;
    }
    if st.frames_rendered == 0 {
        eprintln!("error: no frame rendered within 10 s");
        return ExitCode::FAILURE;
    }

    // Play for the requested time, taking frames like a GUI would.
    let start = Instant::now();
    let frames0 = player.state().frames_rendered;
    let mut taken = 0u64;
    let mut last = None;
    while start.elapsed().as_secs_f64() < args.seconds {
        if let Some(f) = player.take_frame() {
            taken += 1;
            last = Some(f);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let st = player.state();
    let elapsed = start.elapsed().as_secs_f64();
    println!(
        "hwdec-current: {}",
        st.hwdec_current.as_deref().unwrap_or("(unknown)")
    );
    println!("video: {}x{}", st.width, st.height);
    println!(
        "duration: {:.2}s, position: {:.2}s, restarts (loops/seeks): {}",
        st.duration.unwrap_or(0.0),
        st.position.unwrap_or(0.0),
        st.restarts
    );
    println!(
        "frames rendered: {} ({:.1} fps over {:.1}s), taken by consumer: {}, listener calls: {}",
        st.frames_rendered,
        (st.frames_rendered - frames0) as f64 / elapsed,
        elapsed,
        taken,
        notified.load(Ordering::Relaxed)
    );
    if let Some(f) = &last {
        let (w, h) = f.dimensions();
        let px = &f.frame.rgba;
        let mean = px.iter().map(|&b| u64::from(b)).sum::<u64>() as f64 / px.len().max(1) as f64;
        println!(
            "last frame: #{} {}x{} {:?}, {} bytes, mean byte {:.1}",
            f.seq,
            w,
            h,
            f.format,
            px.len(),
            mean
        );
    }

    // Transport controls.
    let ok = |b: bool| if b { "ok" } else { "FAILED" };
    let _ = player.set_volume(37.0);
    let _ = player.set_muted(true);
    let s = wait_for(&*player, Duration::from_secs(3), |s| {
        s.muted && (s.volume - 37.0).abs() < 0.5
    });
    println!(
        "volume 37 + mute: {}",
        ok(s.muted && (s.volume - 37.0).abs() < 0.5)
    );
    let v = player.wheel_volume(-1.0).unwrap_or(-1.0);
    println!("wheel up from 37 -> {v}");
    let _ = player.set_muted(false);

    let _ = player.set_paused(true);
    let s = wait_for(&*player, Duration::from_secs(3), |s| s.paused);
    let paused_at_frames = s.frames_rendered;
    std::thread::sleep(Duration::from_millis(300));
    let s2 = player.state();
    println!(
        "pause: {} (frames while paused: {})",
        ok(s.paused),
        s2.frames_rendered.saturating_sub(paused_at_frames)
    );

    let dur = st.duration.unwrap_or(0.0);
    let target = (dur / 2.0).max(0.0);
    let before = player.state().restarts;
    let _ = player.seek(target, SeekMode::Absolute);
    let s = wait_for(&*player, Duration::from_secs(3), |s| {
        s.restarts > before && s.position.is_some_and(|p| (p - target).abs() < 0.25)
    });
    println!(
        "seek to {target:.2}s: {} (position {:.2})",
        ok(s.position.is_some_and(|p| (p - target).abs() < 0.25)),
        s.position.unwrap_or(-1.0)
    );

    let before = s.restarts;
    let _ = player.reopen(true);
    let s = wait_for(&*player, Duration::from_secs(3), |s| {
        s.restarts > before && !s.paused
    });
    println!(
        "restart-on-open: {} (position {:.2}, playing {})",
        ok(s.restarts > before && s.position.is_some_and(|p| p < 0.5) && !s.paused),
        s.position.unwrap_or(-1.0),
        !s.paused
    );

    if dur > 0.0 {
        let before = player.state().restarts;
        let s = wait_for(&*player, Duration::from_secs_f64(dur + 3.0), |s| {
            s.restarts > before
        });
        println!(
            "loop-file=inf wrap: {}",
            ok(s.restarts > before && s.loaded)
        );
    }
    ExitCode::SUCCESS
}
