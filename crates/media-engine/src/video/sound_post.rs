//! XT sound posts: a `[sound=URL]` audio track is the master clock and a muted video (if any)
//! follows it (`Audio.setupSync` in 4chan XT / `syncVideoToAudio` in `src/media_extras.ts`).
//!
//! The policy lives in the pure [`SoundSync`] state machine so it is unit-testable;
//! [`SoundPostPlayer`] wires it to two [`MpvPlayer`]s (an audio-only player for the URL and a
//! muted, audio-less player for the video) by re-evaluating it on every state change of either.

use std::sync::{Arc, Mutex, PoisonError, Weak};

use super::mpv_player::{MpvPlayer, StateListener};
use super::{
    PlaybackState, PlayerCallback, PlayerOptions, SeekMode, VideoFrame, VideoPlayerBackend,
};
use crate::MediaError;
use crate::metadata::parse_sound_post_url;

/// Command for the follower (video) player.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SyncAction {
    /// Absolute seek in seconds.
    Seek(f64),
    Play,
    Pause,
}

/// Updates after which an unconfirmed follower seek stops suppressing drift checks.
const PENDING_SEEK_MAX_UPDATES: u32 = 40;

/// Keeps a looping video aligned with a looping master audio track.
///
/// Rules (XT parity): when the audio starts playing the video jumps to
/// `audio_position % video_duration` and plays; when the audio pauses the video pauses (and is
/// re-aligned if the audio is buffering); audio seeks and loop wraps re-align the video. On top of
/// XT, independent clock drift beyond [`Self::drift_tolerance`] is corrected while playing; drift
/// checks are suspended until the follower confirms the previous seek (a `playback-restart`).
#[derive(Debug, Clone)]
pub struct SoundSync {
    /// Maximum tolerated |video - target| in seconds before re-seeking.
    pub drift_tolerance: f64,
    was_playing: Option<bool>,
    audio_restarts: u64,
    pending_seek: Option<(u64, u32)>,
}

impl Default for SoundSync {
    fn default() -> Self {
        Self::new()
    }
}

impl SoundSync {
    pub fn new() -> Self {
        Self {
            drift_tolerance: 0.3,
            was_playing: None,
            audio_restarts: 0,
            pending_seek: None,
        }
    }

    /// Where the video should be for an audio position: `audio % video_duration`.
    pub fn target(audio_position: Option<f64>, video_duration: Option<f64>) -> Option<f64> {
        let pos = audio_position.filter(|p| p.is_finite())?;
        let dur = video_duration.filter(|d| d.is_finite() && *d > 0.0)?;
        Some(pos.max(0.0).rem_euclid(dur))
    }

    /// Shortest distance between two positions on a loop of length `duration`.
    pub fn loop_distance(a: f64, b: f64, duration: f64) -> f64 {
        let d = (a - b).rem_euclid(duration);
        d.min(duration - d)
    }

    /// Evaluates the policy for the latest master (`audio`) and follower (`video`) states.
    pub fn update(&mut self, audio: &PlaybackState, video: &PlaybackState) -> Vec<SyncAction> {
        let mut out = Vec::new();
        if !video.loaded {
            // Nothing to drive yet; act on the audio state as soon as the video is loaded.
            return out;
        }
        let playing = audio.is_playing();
        let target = Self::target(audio.position, video.duration);
        let seek = |out: &mut Vec<SyncAction>, this: &mut Self| {
            if let Some(t) = target {
                out.push(SyncAction::Seek(t));
                this.pending_seek = Some((video.restarts, 0));
            }
        };

        if let Some((restarts, updates)) = self.pending_seek {
            self.pending_seek = (video.restarts <= restarts && updates < PENDING_SEEK_MAX_UPDATES)
                .then_some((restarts, updates + 1));
        }

        if self.was_playing != Some(playing) {
            if playing {
                seek(&mut out, self);
                out.push(SyncAction::Play);
            } else {
                if audio.buffering {
                    seek(&mut out, self);
                }
                out.push(SyncAction::Pause);
            }
            self.was_playing = Some(playing);
        } else if audio.restarts != self.audio_restarts {
            // Audio seeked or wrapped around its loop.
            seek(&mut out, self);
        } else if playing {
            if self.pending_seek.is_none()
                && let (Some(t), Some(vp), Some(dur)) = (target, video.position, video.duration)
                && Self::loop_distance(vp, t, dur) > self.drift_tolerance
            {
                seek(&mut out, self);
            }
            if video.paused {
                out.push(SyncAction::Play);
            }
        } else if !video.paused {
            out.push(SyncAction::Pause);
        }
        self.audio_restarts = audio.restarts;
        out
    }
}

/// Whether to play a sound post for `filename`: XT plays `[sound=URL]` audio only with both
/// "Enable sound posts" and "Allow Sound" on. Returns the validated audio URL.
pub fn sound_post_url_for(filename: &str, sound_posts: bool, allow_sound: bool) -> Option<String> {
    (sound_posts && allow_sound)
        .then(|| parse_sound_post_url(filename))
        .flatten()
}

/// Plays a sound post: the external audio (master) plus an optional muted video that follows it.
/// For a static image pass no video and draw the image as usual.
///
/// Implements [`VideoPlayerBackend`]: transport controls (pause, seek, volume, mute, loop) act on
/// the audio, frames come from the video, and [`VideoPlayerBackend::state`] reports the audio's
/// transport state with the video's size / hwdec / frame counters.
pub struct SoundPostPlayer {
    audio: Arc<MpvPlayer>,
    video: Option<Arc<MpvPlayer>>,
}

impl SoundPostPlayer {
    /// Starts `audio_url` (looping) with `options` (volume, mute, autoplay via `paused`, audio
    /// output) and, if given, `video_source` muted, audio-less and slaved to it.
    pub fn new(
        audio_url: &str,
        video_source: Option<&str>,
        options: PlayerOptions,
    ) -> Result<Self, MediaError> {
        let audio = Arc::new(MpvPlayer::new(PlayerOptions {
            video: false,
            audio: true,
            loop_file: true,
            ..options.clone()
        })?);
        let video = match video_source {
            Some(_) => Some(Arc::new(MpvPlayer::new(PlayerOptions {
                video: true,
                audio: false,
                muted: true,
                paused: true,
                loop_file: true,
                ..options
            })?)),
            None => None,
        };

        if let Some(video) = &video {
            let sync = Arc::new(Mutex::new(SoundSync::new()));
            let (wa, wv) = (Arc::downgrade(&audio), Arc::downgrade(video));
            let step: StateListener = Arc::new(move |_| sync_step(&wa, &wv, &sync));
            audio.set_state_listener(Some(Arc::clone(&step)));
            video.set_state_listener(Some(step));
        }

        if let (Some(video), Some(src)) = (&video, video_source) {
            video.load(src)?;
        }
        audio.load(audio_url)?;
        Ok(Self { audio, video })
    }

    /// The master audio player.
    pub fn audio(&self) -> &MpvPlayer {
        &self.audio
    }

    /// The follower video player, if any.
    pub fn video(&self) -> Option<&MpvPlayer> {
        self.video.as_deref()
    }
}

fn sync_step(audio: &Weak<MpvPlayer>, video: &Weak<MpvPlayer>, sync: &Mutex<SoundSync>) {
    let (Some(audio), Some(video)) = (audio.upgrade(), video.upgrade()) else {
        return;
    };
    let actions = sync
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .update(&audio.state(), &video.state());
    for action in actions {
        let _ = match action {
            SyncAction::Seek(t) => video.seek(t, SeekMode::Absolute),
            SyncAction::Play => video.set_paused(false),
            SyncAction::Pause => video.set_paused(true),
        };
    }
}

impl VideoPlayerBackend for SoundPostPlayer {
    /// Replaces the video (the audio keeps playing and the new video aligns to it).
    fn load(&self, source: &str) -> Result<(), MediaError> {
        match &self.video {
            Some(video) => video.load(source),
            None => Err(MediaError::Video(
                "sound post was created without a video".into(),
            )),
        }
    }

    fn stop(&self) -> Result<(), MediaError> {
        self.audio.stop()?;
        if let Some(video) = &self.video {
            video.stop()?;
        }
        Ok(())
    }

    fn set_paused(&self, paused: bool) -> Result<(), MediaError> {
        self.audio.set_paused(paused)
    }

    fn set_muted(&self, muted: bool) -> Result<(), MediaError> {
        self.audio.set_muted(muted)
    }

    fn set_volume(&self, volume: f64) -> Result<(), MediaError> {
        self.audio.set_volume(volume)
    }

    fn set_looping(&self, looping: bool) -> Result<(), MediaError> {
        self.audio.set_looping(looping)
    }

    fn seek(&self, secs: f64, mode: SeekMode) -> Result<(), MediaError> {
        self.audio.seek(secs, mode)
    }

    fn state(&self) -> PlaybackState {
        let mut st = self.audio.state();
        if let Some(video) = &self.video {
            let v = video.state();
            st.width = v.width;
            st.height = v.height;
            st.hwdec_current = v.hwdec_current;
            st.frames_rendered = v.frames_rendered;
            if st.error.is_none() {
                st.error = v.error;
            }
        }
        st
    }

    fn take_frame(&self) -> Option<VideoFrame> {
        self.video.as_ref().and_then(|v| v.take_frame())
    }

    fn set_frame_listener(&self, listener: Option<PlayerCallback>) {
        if let Some(video) = &self.video {
            video.set_frame_listener(listener);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn audio(playing: bool, pos: f64, restarts: u64) -> PlaybackState {
        PlaybackState {
            loaded: true,
            paused: !playing,
            position: Some(pos),
            duration: Some(30.0),
            restarts,
            ..PlaybackState::default()
        }
    }

    fn video(paused: bool, pos: f64, restarts: u64) -> PlaybackState {
        PlaybackState {
            loaded: true,
            paused,
            position: Some(pos),
            duration: Some(4.0),
            restarts,
            ..PlaybackState::default()
        }
    }

    #[test]
    fn target_wraps_audio_position_onto_video_loop() {
        assert_eq!(SoundSync::target(Some(9.0), Some(4.0)), Some(1.0));
        assert_eq!(SoundSync::target(Some(3.5), Some(4.0)), Some(3.5));
        assert_eq!(SoundSync::target(Some(1.0), Some(0.0)), None);
        assert_eq!(SoundSync::target(None, Some(4.0)), None);
        assert_eq!(SoundSync::target(Some(f64::NAN), Some(4.0)), None);
        assert!((SoundSync::loop_distance(3.9, 0.1, 4.0) - 0.2).abs() < 1e-9);
        assert!((SoundSync::loop_distance(1.0, 2.5, 4.0) - 1.5).abs() < 1e-9);
    }

    #[test]
    fn waits_for_video_then_aligns_and_plays() {
        let mut s = SoundSync::new();
        let unloaded = PlaybackState::default();
        assert!(s.update(&audio(true, 5.0, 1), &unloaded).is_empty());
        assert_eq!(
            s.update(&audio(true, 5.0, 1), &video(true, 0.0, 0)),
            vec![SyncAction::Seek(1.0), SyncAction::Play]
        );
    }

    #[test]
    fn audio_pause_pauses_video_and_resume_realigns() {
        let mut s = SoundSync::new();
        s.update(&audio(true, 1.0, 1), &video(true, 0.0, 0));
        // Seek confirmed, video playing in sync: nothing to do.
        assert!(
            s.update(&audio(true, 1.1, 1), &video(false, 1.1, 1))
                .is_empty()
        );
        assert_eq!(
            s.update(&audio(false, 2.0, 1), &video(false, 2.0, 1)),
            vec![SyncAction::Pause]
        );
        assert!(
            s.update(&audio(false, 2.0, 1), &video(true, 2.0, 1))
                .is_empty()
        );
        assert_eq!(
            s.update(&audio(true, 6.5, 1), &video(true, 2.0, 1)),
            vec![SyncAction::Seek(2.5), SyncAction::Play]
        );
    }

    #[test]
    fn buffering_audio_pauses_and_realigns_video() {
        let mut s = SoundSync::new();
        s.update(&audio(true, 1.0, 1), &video(true, 0.0, 0));
        let mut a = audio(true, 3.0, 1);
        a.buffering = true;
        assert_eq!(
            s.update(&a, &video(false, 3.0, 1)),
            vec![SyncAction::Seek(3.0), SyncAction::Pause]
        );
    }

    #[test]
    fn audio_seek_or_loop_wrap_realigns() {
        let mut s = SoundSync::new();
        s.update(&audio(true, 1.0, 1), &video(true, 0.0, 0));
        s.update(&audio(true, 1.2, 1), &video(false, 1.2, 1));
        assert_eq!(
            s.update(&audio(true, 10.0, 2), &video(false, 1.3, 1)),
            vec![SyncAction::Seek(2.0)]
        );
    }

    #[test]
    fn drift_is_corrected_only_after_previous_seek_lands() {
        let mut s = SoundSync::new();
        s.update(&audio(true, 1.0, 1), &video(true, 0.0, 0));
        // Seek not confirmed yet (video restarts still 0): drift ignored.
        assert_eq!(
            s.update(&audio(true, 1.5, 1), &video(false, 0.0, 0)),
            Vec::<SyncAction>::new()
        );
        // Confirmed and within tolerance across the loop seam: nothing.
        assert!(
            s.update(&audio(true, 4.1, 1), &video(false, 3.95, 1))
                .is_empty()
        );
        // Drifted 0.5s: re-seek.
        assert_eq!(
            s.update(&audio(true, 5.0, 1), &video(false, 1.5, 1)),
            vec![SyncAction::Seek(1.0)]
        );
    }

    #[test]
    fn unconfirmed_seek_stops_blocking_drift_checks_eventually() {
        let mut s = SoundSync::new();
        s.update(&audio(true, 1.0, 1), &video(true, 0.0, 0));
        let mut acted = false;
        for _ in 0..=PENDING_SEEK_MAX_UPDATES + 1 {
            if !s
                .update(&audio(true, 2.0, 1), &video(false, 0.0, 0))
                .is_empty()
            {
                acted = true;
                break;
            }
        }
        assert!(acted);
    }

    #[test]
    fn paused_follower_is_restarted_while_audio_plays() {
        let mut s = SoundSync::new();
        s.update(&audio(true, 1.0, 1), &video(true, 0.0, 0));
        assert_eq!(
            s.update(&audio(true, 1.0, 1), &video(true, 1.0, 1)),
            vec![SyncAction::Play]
        );
    }

    #[test]
    fn sound_post_url_requires_both_settings() {
        let name = "clip[sound=files.catbox.moe%2Fabc.mp3].webm";
        assert_eq!(
            sound_post_url_for(name, true, true).as_deref(),
            Some("https://files.catbox.moe/abc.mp3")
        );
        assert_eq!(sound_post_url_for(name, false, true), None);
        assert_eq!(sound_post_url_for(name, true, false), None);
        assert_eq!(sound_post_url_for("plain.webm", true, true), None);
    }
}
