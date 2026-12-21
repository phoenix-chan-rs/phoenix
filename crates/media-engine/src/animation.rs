//! Animated image playback state (GIF / animated WebP / APNG) and a viewport-aware scheduler.
//!
//! Time is always passed in explicitly (`now: Instant`), so playback is deterministic and
//! testable without real sleeps; [`Clock`] / [`ManualClock`] are provided for callers that want
//! an injectable time source.
//!
//! Off-screen animations are never evaluated: [`AnimationScheduler`] only iterates its visible set,
//! and hidden animations contribute no wake deadline, so they cost zero CPU/GPU ticks. When an
//! animation becomes visible again it resumes with the time that was left on its current frame.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::decoder::DecodedMedia;

/// Browsers clamp 0-delay frames to 100ms; we do the same for any zero delay that slips through.
const ZERO_DELAY_FALLBACK: Duration = Duration::from_millis(100);

/// Injectable monotonic time source.
pub trait Clock: Send + Sync {
    fn now(&self) -> Instant;
}

/// Real monotonic clock.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// Manually advanced clock for tests and deterministic replays.
#[derive(Debug, Clone)]
pub struct ManualClock {
    now: Arc<Mutex<Instant>>,
}

impl Default for ManualClock {
    fn default() -> Self {
        Self::new(Instant::now())
    }
}

impl ManualClock {
    pub fn new(start: Instant) -> Self {
        Self {
            now: Arc::new(Mutex::new(start)),
        }
    }

    pub fn advance(&self, by: Duration) {
        *self.now.lock().unwrap() += by;
    }

    pub fn set(&self, to: Instant) {
        *self.now.lock().unwrap() = to;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        *self.now.lock().unwrap()
    }
}

/// Playback state for one animated image: frame delay queue, current frame, and visibility.
#[derive(Debug, Clone)]
pub struct AnimatedImageState {
    delays: Vec<Duration>,
    current: usize,
    /// When the current frame ends (only `Some` while visible and animating).
    deadline: Option<Instant>,
    /// Time left on the current frame when it was hidden (resumed on show).
    paused_remaining: Option<Duration>,
    visible: bool,
    /// Number of times [`Self::tick`] evaluated this animation (for profiling / tests).
    ticks: u64,
}

impl AnimatedImageState {
    /// Creates a hidden animation at frame 0 from per-frame delays.
    pub fn new(delays: impl IntoIterator<Item = Duration>) -> Self {
        let delays: Vec<Duration> = delays
            .into_iter()
            .map(|d| if d.is_zero() { ZERO_DELAY_FALLBACK } else { d })
            .collect();
        Self {
            delays,
            current: 0,
            deadline: None,
            paused_remaining: None,
            visible: false,
            ticks: 0,
        }
    }

    /// Builds playback state from decoded media (static media yields a single, never-ticking frame).
    pub fn from_media(media: &DecodedMedia) -> Self {
        match media {
            DecodedMedia::Static(_) => Self::new([Duration::ZERO]),
            DecodedMedia::Animated { frames, .. } => Self::new(
                frames
                    .iter()
                    .map(|f| Duration::from_millis(u64::from(f.delay_ms))),
            ),
        }
    }

    pub fn frame_count(&self) -> usize {
        self.delays.len()
    }

    pub fn current_frame(&self) -> usize {
        self.current
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    /// Whether this has more than one frame (single-frame media never needs waking).
    pub fn is_animated(&self) -> bool {
        self.delays.len() > 1
    }

    pub fn tick_count(&self) -> u64 {
        self.ticks
    }

    /// When the next frame flip is due; `None` while hidden or for single-frame media.
    pub fn next_deadline(&self) -> Option<Instant> {
        self.deadline
    }

    fn current_delay(&self) -> Duration {
        self.delays
            .get(self.current)
            .copied()
            .unwrap_or(ZERO_DELAY_FALLBACK)
    }

    /// Shows or hides the animation. Hiding freezes the remaining time on the current frame;
    /// showing resumes from it.
    pub fn set_visible(&mut self, visible: bool, now: Instant) {
        if visible == self.visible {
            return;
        }
        self.visible = visible;
        if !self.is_animated() {
            self.deadline = None;
            return;
        }
        if visible {
            let remaining = self
                .paused_remaining
                .take()
                .unwrap_or_else(|| self.current_delay());
            self.deadline = Some(now + remaining);
        } else {
            self.paused_remaining = self
                .deadline
                .take()
                .map(|d| d.saturating_duration_since(now));
        }
    }

    /// Rewinds to frame 0 (as if freshly loaded), keeping visibility.
    pub fn restart(&mut self, now: Instant) {
        self.current = 0;
        self.paused_remaining = None;
        self.deadline = (self.visible && self.is_animated()).then(|| now + self.current_delay());
    }

    /// The image was opened (expanded inline or shown in the gallery). Matches XT's
    /// "Restart when Opened": when `restart_when_opened` is set playback restarts from frame 0,
    /// otherwise it continues where it was. Opening always makes the animation visible.
    pub fn on_open(&mut self, now: Instant, restart_when_opened: bool) {
        self.set_visible(true, now);
        if restart_when_opened {
            self.restart(now);
        }
    }

    /// Advances frames whose deadlines have passed. Returns `true` if the displayed frame changed.
    ///
    /// Keeps a drift-free cadence (each deadline is the previous one plus the frame delay); if
    /// the caller fell more than a full loop behind it resynchronises to `now` instead of
    /// spinning through every missed frame.
    pub fn tick(&mut self, now: Instant) -> bool {
        self.ticks += 1;
        let Some(mut deadline) = self.deadline else {
            return false;
        };
        if now < deadline {
            return false;
        }
        let n = self.delays.len();
        let mut steps = 0usize;
        while now >= deadline {
            self.current = (self.current + 1) % n;
            deadline += self.current_delay();
            steps += 1;
            if steps >= n && now >= deadline {
                // More than one full loop behind (e.g. the app was suspended): resync.
                deadline = now + self.current_delay();
                break;
            }
        }
        self.deadline = Some(deadline);
        true
    }
}

/// Viewport-aware scheduler for many animations, keyed by a caller-chosen id (e.g. post number).
///
/// Only visible animations are evaluated on [`AnimationScheduler::tick`] and only they contribute
/// to [`AnimationScheduler::next_wake`], so the GUI can sleep until the earliest visible frame flip
/// and off-screen animations consume zero ticks.
#[derive(Debug)]
pub struct AnimationScheduler<Id> {
    states: HashMap<Id, AnimatedImageState>,
    visible: HashSet<Id>,
}

impl<Id> Default for AnimationScheduler<Id> {
    fn default() -> Self {
        Self {
            states: HashMap::new(),
            visible: HashSet::new(),
        }
    }
}

impl<Id: Eq + Hash + Clone> AnimationScheduler<Id> {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an animation, keeping its current visibility. Replaces any previous state for `id`.
    pub fn insert(&mut self, id: Id, state: AnimatedImageState) {
        if state.is_visible() && state.is_animated() {
            self.visible.insert(id.clone());
        } else {
            self.visible.remove(&id);
        }
        self.states.insert(id, state);
    }

    pub fn remove(&mut self, id: &Id) -> Option<AnimatedImageState> {
        self.visible.remove(id);
        self.states.remove(id)
    }

    pub fn get(&self, id: &Id) -> Option<&AnimatedImageState> {
        self.states.get(id)
    }

    pub fn len(&self) -> usize {
        self.states.len()
    }

    pub fn is_empty(&self) -> bool {
        self.states.is_empty()
    }

    pub fn visible_count(&self) -> usize {
        self.visible.len()
    }

    /// Shows or hides one animation.
    pub fn set_visible(&mut self, id: &Id, visible: bool, now: Instant) {
        let Some(state) = self.states.get_mut(id) else {
            return;
        };
        state.set_visible(visible, now);
        if visible && state.is_animated() {
            self.visible.insert(id.clone());
        } else {
            self.visible.remove(id);
        }
    }

    /// Replaces the visible set with exactly the ids in `on_screen` (others are paused).
    pub fn set_viewport<'a>(&mut self, on_screen: impl IntoIterator<Item = &'a Id>, now: Instant)
    where
        Id: 'a,
    {
        let next: HashSet<Id> = on_screen
            .into_iter()
            .filter(|id| self.states.get(*id).is_some_and(|s| s.is_animated()))
            .cloned()
            .collect();
        let hidden: Vec<Id> = self.visible.difference(&next).cloned().collect();
        for id in hidden {
            if let Some(s) = self.states.get_mut(&id) {
                s.set_visible(false, now);
            }
        }
        for id in &next {
            if let Some(s) = self.states.get_mut(id) {
                s.set_visible(true, now);
            }
        }
        self.visible = next;
    }

    /// Forwards an "opened" event (see [`AnimatedImageState::on_open`]).
    pub fn on_open(&mut self, id: &Id, now: Instant, restart_when_opened: bool) {
        let Some(state) = self.states.get_mut(id) else {
            return;
        };
        state.on_open(now, restart_when_opened);
        if state.is_animated() {
            self.visible.insert(id.clone());
        }
    }

    /// Earliest frame flip among visible animations; `None` means nothing needs waking.
    pub fn next_wake(&self) -> Option<Instant> {
        self.visible
            .iter()
            .filter_map(|id| self.states.get(id)?.next_deadline())
            .min()
    }

    /// Advances due visible animations and returns the ids whose frame changed (need repaint).
    pub fn tick(&mut self, now: Instant) -> Vec<Id> {
        let mut changed = Vec::new();
        for id in &self.visible {
            if let Some(state) = self.states.get_mut(id)
                && state.next_deadline().is_some_and(|d| d <= now)
                && state.tick(now)
            {
                changed.push(id.clone());
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn frames_advance_exactly_on_their_delays() {
        let clock = ManualClock::default();
        let mut a = AnimatedImageState::new([ms(100), ms(50), ms(200)]);
        assert_eq!(
            a.next_deadline(),
            None,
            "hidden animations have no deadline"
        );
        a.set_visible(true, clock.now());
        let t0 = clock.now();
        assert_eq!(a.next_deadline(), Some(t0 + ms(100)));

        clock.advance(ms(99));
        assert!(!a.tick(clock.now()));
        assert_eq!(a.current_frame(), 0);

        clock.advance(ms(1));
        assert!(a.tick(clock.now()));
        assert_eq!(a.current_frame(), 1);
        assert_eq!(a.next_deadline(), Some(t0 + ms(150)));

        // Late tick: skips frame 2's start but keeps a drift-free cadence.
        clock.set(t0 + ms(360));
        assert!(a.tick(clock.now()));
        assert_eq!(
            a.current_frame(),
            0,
            "frame 2 ended at 350ms, loop back to 0"
        );
        assert_eq!(a.next_deadline(), Some(t0 + ms(450)));
    }

    #[test]
    fn resyncs_after_falling_more_than_a_loop_behind() {
        let start = Instant::now();
        let mut a = AnimatedImageState::new([ms(10), ms(10)]);
        a.set_visible(true, start);
        let late = start + Duration::from_secs(60);
        assert!(a.tick(late));
        let deadline = a.next_deadline().unwrap();
        assert!(deadline > late && deadline <= late + ms(10));
    }

    #[test]
    fn hiding_freezes_remaining_time_and_showing_resumes() {
        let clock = ManualClock::default();
        let mut a = AnimatedImageState::new([ms(100), ms(100)]);
        a.set_visible(true, clock.now());
        clock.advance(ms(70));
        a.set_visible(false, clock.now());
        assert_eq!(a.next_deadline(), None);

        clock.advance(Duration::from_secs(10));
        assert!(!a.tick(clock.now()), "hidden animations never advance");
        assert_eq!(a.current_frame(), 0);

        a.set_visible(true, clock.now());
        assert_eq!(a.next_deadline(), Some(clock.now() + ms(30)));
    }

    #[test]
    fn restart_when_opened_matches_xt() {
        let clock = ManualClock::default();
        let mut a = AnimatedImageState::new([ms(100), ms(100), ms(100)]);
        a.set_visible(true, clock.now());
        clock.advance(ms(150));
        a.tick(clock.now());
        assert_eq!(a.current_frame(), 1);

        // Option off: re-opening continues where it was.
        a.on_open(clock.now(), false);
        assert_eq!(a.current_frame(), 1);

        // Option on: re-opening rewinds to the first frame with a fresh delay.
        a.set_visible(false, clock.now());
        clock.advance(ms(500));
        a.on_open(clock.now(), true);
        assert!(a.is_visible());
        assert_eq!(a.current_frame(), 0);
        assert_eq!(a.next_deadline(), Some(clock.now() + ms(100)));
    }

    #[test]
    fn static_media_never_schedules_wakes() {
        let mut a = AnimatedImageState::new([ms(0)]);
        a.set_visible(true, Instant::now());
        assert!(!a.is_animated());
        assert_eq!(a.next_deadline(), None);
    }

    #[test]
    fn scheduler_only_wakes_visible_animations() {
        let clock = ManualClock::default();
        let mut sched = AnimationScheduler::new();
        sched.insert(1u64, AnimatedImageState::new([ms(100), ms(100)]));
        sched.insert(2u64, AnimatedImageState::new([ms(40), ms(40)]));
        sched.insert(3u64, AnimatedImageState::new([ms(30), ms(30)]));
        assert_eq!(sched.next_wake(), None, "nothing visible -> no wake");

        sched.set_viewport([&1, &2], clock.now());
        let t0 = clock.now();
        assert_eq!(sched.next_wake(), Some(t0 + ms(40)));

        // Simulate the GUI loop: sleep until next_wake, tick, repeat, for 1 second.
        let end = t0 + Duration::from_secs(1);
        let mut repaints: HashMap<u64, usize> = HashMap::new();
        while let Some(wake) = sched.next_wake() {
            if wake > end {
                break;
            }
            clock.set(wake);
            for id in sched.tick(clock.now()) {
                *repaints.entry(id).or_default() += 1;
            }
        }
        assert_eq!(repaints.get(&1), Some(&10));
        assert_eq!(repaints.get(&2), Some(&25));
        assert_eq!(repaints.get(&3), None);
        assert_eq!(
            sched.get(&3).unwrap().tick_count(),
            0,
            "off-screen animation consumed zero ticks"
        );
        // Visible animations are only evaluated when actually due (no busy polling).
        assert_eq!(sched.get(&1).unwrap().tick_count(), 10);
        assert_eq!(sched.get(&2).unwrap().tick_count(), 25);

        // Scroll: 2 leaves, 3 enters.
        sched.set_viewport([&1, &3], clock.now());
        assert_eq!(sched.visible_count(), 2);
        assert!(sched.get(&2).unwrap().next_deadline().is_none());
        assert_eq!(sched.next_wake(), Some(clock.now() + ms(30)));
    }

    #[test]
    fn scheduler_on_open_respects_restart_option() {
        let clock = ManualClock::default();
        let mut sched = AnimationScheduler::new();
        sched.insert("a", AnimatedImageState::new([ms(50), ms(50)]));
        sched.set_visible(&"a", true, clock.now());
        clock.advance(ms(60));
        sched.tick(clock.now());
        assert_eq!(sched.get(&"a").unwrap().current_frame(), 1);
        sched.set_visible(&"a", false, clock.now());
        assert_eq!(sched.next_wake(), None);

        sched.on_open(&"a", clock.now(), true);
        assert_eq!(sched.get(&"a").unwrap().current_frame(), 0);
        assert_eq!(sched.next_wake(), Some(clock.now() + ms(50)));
        assert!(sched.remove(&"a").is_some());
        assert_eq!(sched.next_wake(), None);
    }
}
