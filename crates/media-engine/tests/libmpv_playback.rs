//! Playback tests against the real libmpv. Each test is skipped (passes with a note) when libmpv
//! cannot be loaded; codec tests additionally need `ffmpeg` on PATH to synthesize clips into a
//! temporary directory (no media files are stored in the repository).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use media_engine::video::SoundSync;
use media_engine::{
    FramePixelFormat, MpvPlayer, PlaybackState, PlayerOptions, SeekMode, SoundPostPlayer,
    VideoPlayerBackend, libmpv_available,
};

const TIMEOUT: Duration = Duration::from_secs(15);

fn mpv_or_skip(test: &str) -> bool {
    let ok = libmpv_available();
    if !ok {
        eprintln!(
            "skipping {test}: libmpv not available (set PHOENIX_LIBMPV_DIR or run scripts/fetch-libmpv.ps1)"
        );
    }
    ok
}

fn test_options() -> PlayerOptions {
    PlayerOptions {
        audio_output: Some("null".into()),
        ..PlayerOptions::default()
    }
}

fn wait_for(
    player: &dyn VideoPlayerBackend,
    pred: impl Fn(&PlaybackState) -> bool,
) -> PlaybackState {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let st = player.state();
        if pred(&st) || Instant::now() >= deadline {
            return st;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Synthetic clips made once per test process with ffmpeg (`None` when ffmpeg is missing).
struct Clips {
    vp9: PathBuf,
    h264: PathBuf,
    av1: Option<PathBuf>,
    silent_vp9: PathBuf,
    sound: PathBuf,
}

fn ffmpeg(args: &[&str], out: &Path) -> bool {
    Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(args)
        .arg(out)
        .status()
        .is_ok_and(|s| s.success())
}

fn clips() -> Option<&'static Clips> {
    static CLIPS: OnceLock<Option<Clips>> = OnceLock::new();
    CLIPS
        .get_or_init(|| {
            let dir = std::env::temp_dir().join("phoenix-media-engine-test-clips");
            std::fs::create_dir_all(&dir).ok()?;
            let video = ["-f", "lavfi", "-i", "testsrc2=size=320x240:rate=30"];
            let tone = ["-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000"];
            let vp9 = dir.join("vp9.webm");
            let h264 = dir.join("h264.mp4");
            let av1 = dir.join("av1.webm");
            let silent_vp9 = dir.join("silent.webm");
            let sound = dir.join("sound.ogg");
            let vp9_codec = [
                "-c:v",
                "libvpx-vp9",
                "-deadline",
                "realtime",
                "-cpu-used",
                "8",
            ];
            let ok = ffmpeg(
                &[
                    &video[..],
                    &tone,
                    &["-t", "3"],
                    &vp9_codec,
                    &["-c:a", "libopus"],
                ]
                .concat(),
                &vp9,
            ) && ffmpeg(
                &[
                    &video[..],
                    &tone,
                    &[
                        "-t", "3", "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p",
                        "-c:a", "aac",
                    ],
                ]
                .concat(),
                &h264,
            ) && ffmpeg(
                &[&video[..], &["-t", "2", "-an"], &vp9_codec].concat(),
                &silent_vp9,
            ) && ffmpeg(
                &[&tone[..], &["-t", "5", "-c:a", "libopus"]].concat(),
                &sound,
            );
            if !ok {
                return None;
            }
            let av1_ok = ffmpeg(
                &[
                    &video[..],
                    &[
                        "-t",
                        "2",
                        "-c:v",
                        "libsvtav1",
                        "-preset",
                        "12",
                        "-pix_fmt",
                        "yuv420p",
                    ],
                ]
                .concat(),
                &av1,
            );
            Some(Clips {
                vp9,
                h264,
                av1: av1_ok.then_some(av1),
                silent_vp9,
                sound,
            })
        })
        .as_ref()
}

fn clips_or_skip(test: &str) -> Option<&'static Clips> {
    let c = clips();
    if c.is_none() {
        eprintln!("skipping {test}: ffmpeg not available to synthesize test clips");
    }
    c
}

fn path_str(p: &Path) -> &str {
    p.to_str().expect("utf-8 temp path")
}

#[test]
fn renders_bounded_opaque_frames_from_lavfi_source() {
    if !mpv_or_skip("renders_bounded_opaque_frames_from_lavfi_source") {
        return;
    }
    let player = MpvPlayer::new(PlayerOptions {
        max_frame_size: Some((160, 160)),
        pixel_format: FramePixelFormat::Bgra,
        ..test_options()
    })
    .expect("player");
    let notified = Arc::new(AtomicU64::new(0));
    let n = Arc::clone(&notified);
    player.set_frame_listener(Some(Arc::new(move || {
        n.fetch_add(1, Ordering::Relaxed);
    })));
    player
        .load("av://lavfi:testsrc2=size=320x240:rate=30")
        .expect("load");

    let st = wait_for(&player, |s| s.frames_rendered >= 10);
    assert!(st.frames_rendered >= 10, "state: {st:?}");
    assert_eq!((st.width, st.height), (320, 240));
    assert!(st.loaded);
    assert!(notified.load(Ordering::Relaxed) >= 10);
    assert!(player.retained_frame_buffers() <= 2);

    let frame = player.take_frame().expect("frame");
    assert_eq!(frame.dimensions(), (160, 120));
    assert_eq!(frame.format, FramePixelFormat::Bgra);
    assert_eq!(frame.frame.rgba.len(), 160 * 120 * 4);
    assert!(
        frame
            .frame
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .all(|p| p[3] == 255)
    );
    assert!(frame.frame.rgba.iter().any(|&b| b != 0 && b != 255));
    player.shutdown();
}

#[test]
fn mute_volume_wheel_and_pause_apply() {
    if !mpv_or_skip("mute_volume_wheel_and_pause_apply") {
        return;
    }
    let player = MpvPlayer::new(PlayerOptions {
        volume: 80.0,
        ..test_options()
    })
    .expect("player");
    player
        .load("av://lavfi:testsrc2=size=64x64:rate=30")
        .expect("load");
    wait_for(&player, |s| s.frames_rendered > 0);
    assert_eq!(player.state().volume, 80.0);

    player.set_volume(250.0).unwrap();
    player.set_muted(true).unwrap();
    let st = wait_for(&player, |s| s.muted && s.volume == 100.0);
    assert!(st.muted && st.volume == 100.0, "state: {st:?}");

    player.set_volume(37.0).unwrap();
    let v = player.wheel_volume(1.0).unwrap();
    assert!(v < 37.0);
    let st = wait_for(&player, |s| (s.volume - v).abs() < 0.01);
    assert!((st.volume - v).abs() < 0.01, "state: {st:?}");

    player.set_paused(true).unwrap();
    let st = wait_for(&player, |s| s.paused);
    assert!(st.paused);
    std::thread::sleep(Duration::from_millis(200));
    let frames = player.state().frames_rendered;
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        player.state().frames_rendered <= frames + 1,
        "frames advanced while paused"
    );
    player.shutdown();
}

#[test]
fn missing_file_reports_error() {
    if !mpv_or_skip("missing_file_reports_error") {
        return;
    }
    let player = MpvPlayer::new(test_options()).expect("player");
    player
        .load("Z:/definitely/not/here/phoenix-missing.webm")
        .expect("queue load");
    let st = wait_for(&player, |s| s.error.is_some());
    assert!(st.error.is_some());
    assert!(!st.loaded);
    player.shutdown();
}

fn check_codec(name: &str, path: &Path) -> PlaybackState {
    let player = MpvPlayer::new(test_options()).expect("player");
    player.load(path_str(path)).expect("load");
    let st = wait_for(&player, |s| {
        (s.frames_rendered >= 15 && s.hwdec_current.is_some()) || s.error.is_some()
    });
    eprintln!(
        "{name}: hwdec-current={:?} {}x{} frames={}",
        st.hwdec_current, st.width, st.height, st.frames_rendered
    );
    assert!(st.error.is_none(), "{name}: {st:?}");
    assert!(st.frames_rendered >= 15, "{name}: {st:?}");
    assert_eq!((st.width, st.height), (320, 240));
    player.shutdown();
    st
}

#[test]
fn decodes_vp9_h264_and_av1_with_hwdec_fallback() {
    if !mpv_or_skip("decodes_vp9_h264_and_av1_with_hwdec_fallback") {
        return;
    }
    let Some(c) = clips_or_skip("decodes_vp9_h264_and_av1_with_hwdec_fallback") else {
        return;
    };
    for (name, path) in [("vp9", &c.vp9), ("h264", &c.h264)] {
        let st = check_codec(name, path);
        // Either the D3D11VA copy-back decoder or a fallback, never an empty string.
        assert!(!st.hwdec_current.unwrap().is_empty());
    }
    if let Some(av1) = &c.av1 {
        check_codec("av1", av1);
    }
}

#[test]
fn seek_restart_on_open_and_loop() {
    if !mpv_or_skip("seek_restart_on_open_and_loop") {
        return;
    }
    let Some(c) = clips_or_skip("seek_restart_on_open_and_loop") else {
        return;
    };
    let player = MpvPlayer::new(test_options()).expect("player");
    player.load(path_str(&c.vp9)).expect("load");
    let st = wait_for(&player, |s| s.duration.is_some() && s.frames_rendered > 0);
    let dur = st.duration.expect("duration");
    assert!((dur - 3.0).abs() < 0.2, "duration {dur}");

    player.set_paused(true).unwrap();
    wait_for(&player, |s| s.paused);
    let before = player.state().restarts;
    player.seek(2.0, SeekMode::Absolute).unwrap();
    let st = wait_for(&player, |s| {
        s.restarts > before && s.position.is_some_and(|p| (p - 2.0).abs() < 0.1)
    });
    assert!(st.position.is_some_and(|p| (p - 2.0).abs() < 0.1), "{st:?}");

    let before = st.restarts;
    player.seek(-0.5, SeekMode::Relative).unwrap();
    let st = wait_for(&player, |s| {
        s.restarts > before && s.position.is_some_and(|p| (p - 1.5).abs() < 0.1)
    });
    assert!(st.position.is_some_and(|p| (p - 1.5).abs() < 0.1), "{st:?}");

    // Re-showing without restart resumes where it was; with restart it goes back to 0.
    player.reopen(false).unwrap();
    let st = wait_for(&player, |s| !s.paused);
    assert!(st.position.is_some_and(|p| p >= 1.4), "{st:?}");
    player.set_paused(true).unwrap();
    wait_for(&player, |s| s.paused);
    let before = player.state().restarts;
    player.reopen(true).unwrap();
    let st = wait_for(&player, |s| s.restarts > before && !s.paused);
    assert!(!st.paused);
    assert!(st.position.is_some_and(|p| p < 0.5), "{st:?}");

    // loop-file=inf: playback wraps instead of ending.
    let before = st.restarts;
    let st = wait_for(&player, |s| s.restarts > before);
    assert!(st.restarts > before && st.loaded, "{st:?}");

    // Looping off: the file ends (idle player, nothing loaded).
    player.set_looping(false).unwrap();
    let st = wait_for(&player, |s| !s.loaded);
    assert!(!st.loaded, "{st:?}");
    player.shutdown();
}

#[test]
fn sound_post_video_follows_audio() {
    if !mpv_or_skip("sound_post_video_follows_audio") {
        return;
    }
    let Some(c) = clips_or_skip("sound_post_video_follows_audio") else {
        return;
    };
    let post = SoundPostPlayer::new(
        path_str(&c.sound),
        Some(path_str(&c.silent_vp9)),
        test_options(),
    )
    .expect("sound post");
    let video = post.video().expect("video player");
    let in_sync = |audio: &PlaybackState, video: &PlaybackState| match (
        SoundSync::target(audio.position, video.duration),
        video.position,
        video.duration,
    ) {
        (Some(t), Some(v), Some(d)) => SoundSync::loop_distance(v, t, d) < 0.4,
        _ => false,
    };

    // Playing past the 2 s video length: the video wraps with the 5 s audio and stays aligned.
    let st = wait_for(&post, |s| s.position.is_some_and(|p| p > 2.5));
    assert!(st.position.is_some_and(|p| p > 2.5), "{st:?}");
    assert!(post.take_frame().is_some());
    let vs = video.state();
    assert!(vs.muted, "sound-post video must be muted");
    assert!(!vs.paused);
    assert!(
        in_sync(&post.audio().state(), &vs),
        "audio {:?} video {vs:?}",
        post.audio().state()
    );

    // Audio pause pauses the video.
    post.set_paused(true).unwrap();
    let vs = wait_for(video, |s| s.paused);
    assert!(vs.paused);

    // Seeking the audio realigns the video (3.3 % 2.0 = 1.3).
    post.seek(3.3, SeekMode::Absolute).unwrap();
    let deadline = Instant::now() + TIMEOUT;
    while !(video
        .state()
        .position
        .is_some_and(|p| (p - 1.3).abs() < 0.15))
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    let vs = video.state();
    assert!(
        vs.position.is_some_and(|p| (p - 1.3).abs() < 0.15),
        "{vs:?}"
    );

    // Resume: both play again.
    post.set_paused(false).unwrap();
    let vs = wait_for(video, |s| !s.paused);
    assert!(!vs.paused);
    assert_eq!(post.state().width, 320);
}

#[test]
fn sound_post_for_static_image_plays_audio_only() {
    if !mpv_or_skip("sound_post_for_static_image_plays_audio_only") {
        return;
    }
    let Some(c) = clips_or_skip("sound_post_for_static_image_plays_audio_only") else {
        return;
    };
    let post = SoundPostPlayer::new(path_str(&c.sound), None, test_options()).expect("sound post");
    let st = wait_for(&post, |s| s.position.is_some_and(|p| p > 0.3));
    assert!(st.loaded && !st.paused, "{st:?}");
    assert!(post.take_frame().is_none());
    assert!(post.video().is_none());
    assert_eq!((st.width, st.height), (0, 0));
}
