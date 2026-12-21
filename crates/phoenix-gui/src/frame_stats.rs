//! Frame interval statistics for scroll performance logs (`PHOENIX_FRAME_LOG=1`).

use std::time::{Duration, Instant};

/// Environment variable that turns on catalog frame timing logs.
pub const FRAME_LOG_ENV: &str = "PHOENIX_FRAME_LOG";
/// Environment variable that makes the catalog scroll itself (perf smoke test): the number
/// of seconds to scroll down and back up once the catalog has loaded.
pub const AUTOSCROLL_ENV: &str = "PHOENIX_AUTOSCROLL";
/// Environment variable that makes a thread view press `[Expand All]` once it has loaded
/// (Step 4.3 perf smoke test with expanded images, GIFs and videos).
pub const EXPAND_ALL_ENV: &str = "PHOENIX_EXPAND_ALL";

/// Summary of a batch of frame intervals.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameSummary {
    pub frames: usize,
    pub avg_ms: f64,
    pub p95_ms: f64,
    pub max_ms: f64,
    /// Frames slower than 1/60 s (with 10% slack for timer jitter).
    pub over_budget: usize,
    /// Average per-frame CPU time spent building the view (render), if recorded.
    pub avg_build_ms: f64,
}

impl FrameSummary {
    pub fn fps(&self) -> f64 {
        if self.avg_ms > 0.0 {
            1000.0 / self.avg_ms
        } else {
            0.0
        }
    }

    pub fn line(&self, label: &str) -> String {
        format!(
            "[phoenix-gui] {label}: {} frames, avg {:.2} ms ({:.0} fps), p95 {:.2} ms, max {:.2} ms, {} over 18.3 ms, view build avg {:.2} ms",
            self.frames,
            self.avg_ms,
            self.fps(),
            self.p95_ms,
            self.max_ms,
            self.over_budget,
            self.avg_build_ms
        )
    }
}

/// Collects intervals between consecutive frames while something (scrolling) is going on.
#[derive(Debug, Default)]
pub struct FrameStats {
    last: Option<Instant>,
    intervals: Vec<Duration>,
    builds: Vec<Duration>,
}

/// Gaps longer than this end a burst instead of counting as a slow frame (idle time).
const IDLE_GAP: Duration = Duration::from_millis(250);

impl FrameStats {
    /// Records a frame at `now`; idle gaps are not counted.
    pub fn frame(&mut self, now: Instant) {
        if let Some(prev) = self.last {
            let d = now.saturating_duration_since(prev);
            if d < IDLE_GAP {
                self.intervals.push(d);
            }
        }
        self.last = Some(now);
    }

    /// Records how long building the view took in this frame.
    pub fn build_time(&mut self, d: Duration) {
        self.builds.push(d);
    }

    pub fn len(&self) -> usize {
        self.intervals.len()
    }

    pub fn is_empty(&self) -> bool {
        self.intervals.is_empty()
    }

    /// Summarizes and clears the collected intervals.
    pub fn take_summary(&mut self) -> Option<FrameSummary> {
        let s = summarize(&self.intervals, &self.builds);
        self.intervals.clear();
        self.builds.clear();
        self.last = None;
        s
    }
}

pub fn summarize(intervals: &[Duration], builds: &[Duration]) -> Option<FrameSummary> {
    if intervals.is_empty() {
        return None;
    }
    let mut ms: Vec<f64> = intervals.iter().map(|d| d.as_secs_f64() * 1000.0).collect();
    ms.sort_by(f64::total_cmp);
    let n = ms.len();
    let avg = ms.iter().sum::<f64>() / n as f64;
    let p95 = ms[((n as f64 * 0.95).ceil() as usize).clamp(1, n) - 1];
    let build_avg = if builds.is_empty() {
        0.0
    } else {
        builds.iter().map(|d| d.as_secs_f64() * 1000.0).sum::<f64>() / builds.len() as f64
    };
    Some(FrameSummary {
        frames: n,
        avg_ms: avg,
        p95_ms: p95,
        max_ms: ms[n - 1],
        over_budget: ms.iter().filter(|m| **m > 1000.0 / 60.0 * 1.1).count(),
        avg_build_ms: build_avg,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_math() {
        let ms = |v: u64| Duration::from_millis(v);
        let s = summarize(&[ms(16), ms(17), ms(16), ms(40)], &[ms(2), ms(4)]).unwrap();
        assert_eq!(s.frames, 4);
        assert!((s.avg_ms - 22.25).abs() < 1e-9);
        assert_eq!(s.p95_ms, 40.0);
        assert_eq!(s.max_ms, 40.0);
        assert_eq!(s.over_budget, 1);
        assert!((s.avg_build_ms - 3.0).abs() < 1e-9);
        assert!((s.fps() - 1000.0 / 22.25).abs() < 1e-9);
        assert!(summarize(&[], &[]).is_none());
        assert!(s.line("catalog").contains("4 frames"));
    }

    #[test]
    fn idle_gaps_are_not_frames() {
        let t0 = Instant::now();
        let mut f = FrameStats::default();
        f.frame(t0);
        f.frame(t0 + Duration::from_millis(16));
        f.frame(t0 + Duration::from_secs(2));
        f.frame(t0 + Duration::from_millis(2016));
        assert_eq!(f.len(), 2);
        let s = f.take_summary().unwrap();
        assert_eq!(s.frames, 2);
        assert!(f.is_empty());
    }
}
