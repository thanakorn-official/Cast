//! How many pictures the device shows, and how long they take to get there.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// What `Stats::snapshot` covers.
const WINDOW: Duration = Duration::from_secs(2);
/// Until this much time has passed, a rate would mostly be noise.
const SHORTEST: Duration = Duration::from_secs(1);
/// Answers to pings that `DeviceClock` chooses from. At one a second they are recent enough
/// for two clocks that do not run equally fast.
const ANSWERS: usize = 16;

/// Zero where there is nothing to measure.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct StatsSnapshot {
    /// Pictures shown per second.
    pub fps: f32,
    /// From capturing an image to showing it: half are faster than this.
    pub latency_ms_p50: f32,
    /// 95 % are faster than this.
    pub latency_ms_p95: f32,
}

/// One picture shown on the device.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    /// When this PC heard of it.
    pub at: Instant,
    /// From capture to display. `None` if the picture repeats an earlier one.
    pub latency: Option<Duration>,
}

/// Sums up `samples`, which were taken over `period`.
pub fn summarize<'a>(
    samples: impl IntoIterator<Item = &'a Sample>,
    period: Duration,
) -> StatsSnapshot {
    let mut shown = 0;
    let mut latencies: Vec<Duration> = Vec::new();
    for sample in samples {
        shown += 1;
        latencies.extend(sample.latency);
    }
    latencies.sort_unstable();
    let percentile = |percent: usize| {
        let rank = (latencies.len() * percent).div_ceil(100);
        let latency = rank.checked_sub(1).map(|i| latencies[i]);
        latency.unwrap_or_default().as_secs_f32() * 1000.0
    };
    StatsSnapshot {
        fps: shown as f32 / period.as_secs_f32(),
        latency_ms_p50: percentile(50),
        latency_ms_p95: percentile(95),
    }
}

/// Collects samples, and forgets them after a while unless told otherwise.
#[derive(Default)]
pub struct Stats {
    first: Option<Instant>,
    recent: VecDeque<Sample>,
    history: Option<Vec<Sample>>,
}

impl Stats {
    pub fn rendered(&mut self, sample: Sample) {
        self.first.get_or_insert(sample.at);
        self.forget_before(sample.at);
        self.recent.push_back(sample);
        if let Some(history) = &mut self.history {
            history.push(sample);
        }
    }

    /// The last few seconds.
    pub fn snapshot(&mut self, now: Instant) -> StatsSnapshot {
        self.forget_before(now);
        let since_first = self
            .first
            .map_or(WINDOW, |first| now.saturating_duration_since(first));
        summarize(&self.recent, since_first.clamp(SHORTEST, WINDOW))
    }

    /// Keeps every sample from now on, for `history`.
    pub fn keep_history(&mut self) {
        self.history.get_or_insert_default();
    }

    pub fn history(&self) -> &[Sample] {
        self.history.as_deref().unwrap_or_default()
    }

    fn forget_before(&mut self, now: Instant) {
        while self.recent.front().is_some_and(|s| s.at + WINDOW <= now) {
            self.recent.pop_front();
        }
    }
}

/// Converts the device's time to this PC's. Both are in microseconds, each from a moment of
/// its own.
#[derive(Default)]
pub struct DeviceClock {
    /// Round trip, and how far the device's clock is ahead. Oldest first.
    answers: VecDeque<(i64, i64)>,
}

impl DeviceClock {
    /// The ping of `sent_us` was answered at `device_us`, and that arrived at `received_us`.
    pub fn answered(&mut self, sent_us: i64, device_us: i64, received_us: i64) {
        if self.answers.len() == ANSWERS {
            self.answers.pop_front();
        }
        // As if both ways took equally long. The error is at most half the round trip.
        let ahead = device_us - (sent_us + received_us) / 2;
        self.answers.push_back((received_us - sent_us, ahead));
    }

    /// `None` before the first answer.
    pub fn to_host(&self, device_us: i64) -> Option<i64> {
        let (_, ahead) = self.answers.iter().min_by_key(|(trip, _)| *trip)?;
        Some(device_us - ahead)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// One sample every 20 ms from `start`, with these latencies.
    fn samples(start: Instant, latencies: impl IntoIterator<Item = Option<u64>>) -> Vec<Sample> {
        let at = (0..).map(|i| start + ms(20) * i);
        let latencies = latencies.into_iter().map(|l| l.map(ms));
        at.zip(latencies)
            .map(|(at, latency)| Sample { at, latency })
            .collect()
    }

    #[test]
    fn summarizes_rate_and_percentiles() {
        let latencies = (1..=100).rev().map(Some);
        let s = summarize(&samples(Instant::now(), latencies), ms(2000));
        assert_eq!(s.fps, 50.0);
        assert_eq!((s.latency_ms_p50, s.latency_ms_p95), (50.0, 95.0));
    }

    #[test]
    fn pictures_without_a_latency_count_only_for_the_rate() {
        let s = summarize(
            &samples(Instant::now(), [None, Some(30), None, None]),
            ms(1000),
        );
        assert_eq!(s.fps, 4.0);
        assert_eq!((s.latency_ms_p50, s.latency_ms_p95), (30.0, 30.0));
        assert_eq!(summarize(&[], ms(1000)), StatsSnapshot::default());
    }

    #[test]
    fn covers_only_the_recent_past() {
        let start = Instant::now();
        let mut stats = Stats::default();
        for sample in samples(start, [Some(500); 250]) {
            stats.rendered(sample);
        }
        // 5 seconds later it got better.
        for sample in samples(start + ms(5000), [Some(20); 250]) {
            stats.rendered(sample);
        }
        let now = start + ms(10_000);
        let s = stats.snapshot(now);
        assert!((49.0..=50.0).contains(&s.fps), "{s:?}");
        assert_eq!(s.latency_ms_p95, 20.0);
        assert_eq!(stats.snapshot(now + ms(5000)), StatsSnapshot::default());
        assert!(stats.recent.is_empty());
        assert_eq!(stats.history(), []);
    }

    #[test]
    fn the_rate_is_right_soon_after_the_start() {
        let start = Instant::now();
        let mut stats = Stats::default();
        for sample in samples(start, [None; 60]) {
            stats.rendered(sample);
        }
        assert!((49.0..=51.0).contains(&stats.snapshot(start + ms(1200)).fps));
    }

    #[test]
    fn keeps_everything_only_when_asked_to() {
        let start = Instant::now();
        let mut stats = Stats::default();
        stats.keep_history();
        let all = samples(start, [Some(1); 500]);
        for &sample in &all {
            stats.rendered(sample);
        }
        assert_eq!(stats.history(), all);
    }

    #[test]
    fn clock_uses_the_fastest_answer() {
        let mut clock = DeviceClock::default();
        assert_eq!(clock.to_host(5_000_000), None);
        // The device's clock is 1 s behind. This answer spent 9 ms on the way back.
        clock.answered(2_000_000, 1_000_500, 2_010_000);
        clock.answered(3_000_000, 2_000_500, 3_001_000);
        clock.answered(4_000_000, 3_015_000, 4_020_000);
        assert_eq!(clock.to_host(5_000_000), Some(6_000_000));
    }

    /// Two clocks never run equally fast.
    #[test]
    fn clock_forgets_old_answers() {
        let mut clock = DeviceClock::default();
        clock.answered(0, 1_000_000, 0);
        for i in 1..=20 {
            let host = i * 1_000_000;
            clock.answered(host, host + 1_500_500, host + 1_000);
        }
        assert_eq!(clock.to_host(21_500_000), Some(20_000_000));
    }
}
