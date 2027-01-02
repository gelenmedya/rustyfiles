//! Which frame is due at a moment. The film's time is the wall clock's: a frame that comes late is left out, and the next one is shown
//! when it should be, so the tempo never changes.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub struct Clock {
    pub start: Instant,
    /// The slot at `start`.
    pub from: usize,
    pub fps: f32,
}

impl Clock {
    /// The slot due at `now` in a loop of `n`, and how many times the end has been passed.
    pub fn due(&self, now: Instant, n: usize) -> (usize, u64) {
        let n = n.max(1) as u64;
        // (a hair is added: a tick that comes exactly on a frame's time is that frame, not the one before)
        let passed = (now.saturating_duration_since(self.start).as_secs_f64() * f64::from(self.fps) + 1e-4) as u64;
        let at = self.from as u64 + passed;
        ((at % n) as usize, at / n)
    }

    /// When the next slot after `now` is due.
    pub fn next(&self, now: Instant) -> Instant {
        let fps = f64::from(self.fps.max(0.1));
        let passed = (now.saturating_duration_since(self.start).as_secs_f64() * fps + 1e-4).floor();
        self.start + Duration::from_secs_f64((passed + 1.) / fps)
    }
}

/// How many different frames came to the screen in the last second.
#[derive(Default)]
pub struct Rate {
    shown: VecDeque<Instant>,
    since: Option<Instant>,
}

impl Rate {
    pub fn restart(&mut self, now: Instant) {
        self.shown.clear();
        self.since = Some(now);
    }

    pub fn count(&mut self, now: Instant) {
        self.shown.push_back(now);
        self.forget(now);
    }

    fn forget(&mut self, now: Instant) {
        while self.shown.front().is_some_and(|t| now.saturating_duration_since(*t) > Duration::from_secs(1)) {
            self.shown.pop_front();
        }
    }

    /// The usual and the longest time between two frames of the last second, in milliseconds.
    pub fn gaps(&self) -> Option<(f32, f32)> {
        let mut gaps: Vec<f32> = self.shown.iter().zip(self.shown.iter().skip(1)).map(|(a, b)| b.duration_since(*a).as_secs_f32() * 1000.).collect();
        gaps.sort_unstable_by(f32::total_cmp);
        Some((*gaps.get(gaps.len() / 2)?, *gaps.last()?))
    }

    /// `None` until a whole second has been watched.
    pub fn per_second(&mut self, now: Instant) -> Option<usize> {
        self.forget(now);
        self.since.filter(|t| now.saturating_duration_since(*t) >= Duration::from_secs(1)).map(|_| self.shown.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_due_follows_the_wall_clock_and_loops() {
        let start = Instant::now();
        let c = Clock { start, from: 5, fps: 24. };
        let at = |ms: u64| c.due(start + Duration::from_millis(ms), 10);
        assert_eq!([at(0), at(41), at(42), at(200), at(1000)], [(5, 0), (5, 0), (6, 0), (9, 0), (9, 2)]);
        // an hour later it has not drifted: 86400 frames
        assert_eq!(at(3_600_000), (5, 8640));
        assert_eq!(Clock { fps: 23.976, ..c }.due(start + Duration::from_secs(3600), 100_000).0, 5 + 86_313);
    }

    #[test]
    fn every_tick_lands_on_the_next_frame() {
        let start = Instant::now();
        for fps in [12., 23.976, 24., 25., 29.97, 30., 60.] {
            let c = Clock { start, from: 0, fps };
            let mut now = start;
            for i in 1..500 {
                now = c.next(now);
                assert_eq!(c.due(now, usize::MAX).0, i, "{fps}");
            }
        }
    }

    #[test]
    fn the_rate_counts_the_last_second() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut r = Rate::default();
        r.restart(start);
        (0..40).for_each(|i| r.count(at(i * 50)));
        assert_eq!(r.per_second(at(1950)), Some(21));
        r.count(at(2070));
        let (usual, longest) = r.gaps().unwrap();
        assert!((usual - 50.).abs() < 0.1 && (longest - 120.).abs() < 0.1, "{usual} {longest}");
        r.restart(at(2000));
        assert_eq!(r.per_second(at(2500)), None);
    }
}
