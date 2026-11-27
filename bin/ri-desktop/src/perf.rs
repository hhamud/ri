//! Frame-budget policy for the chat transcript.
//!
//! The budget policy lives here as ordinary functions with tests, so a regression
//! fails a test rather than living in an untested constant.

use std::time::Duration;

/// Frame period budget, in milliseconds.
///
/// 16.67 ms is one 60 Hz vsync interval, which is also the frame limiter, so a median
/// at or below that means the budget is met and the real work is somewhere underneath.
/// The threshold is set above it to allow ordinary scheduling jitter while still
/// failing the moment the budget is genuinely blown, which shows up as a median of two
/// intervals (~33 ms).
///
/// **The measured median is vsync-bound, so its absolute value belongs to the display
/// it was taken on.** On a 60 Hz panel it reads ~16.67 ms; on a 120 Hz panel the same
/// build reads ~8.33 ms, because the limiter is the panel, not the app. Perf numbers
/// recorded in `PERF_PLAN.md` / `DESIGN_PLAN.md` are 60 Hz numbers. This budget is
/// absolute on purpose - it is the "cannot keep up with a 60 Hz display" floor, and it
/// stays meaningful on a faster panel, where it can only be met more easily.
pub const MEDIAN_BUDGET_MS: f64 = 20.0;

/// Ceiling for the 90th percentile frame.
///
/// Deliberately not the maximum. A single long frame happens from OS scheduling and cold
/// page caches - one was measured at 66 ms on the first run after a build while the median
/// stayed at 16.67 - and gating on the maximum made the gate fail at random, which is how a
/// gate gets ignored.
///
/// Set between one vsync interval (16.67 ms) and two (33.3 ms). That matters: a bound of
/// 45 ms would *pass* a p90 of 33.3 ms, i.e. a third of frames taking two intervals is
/// exactly the stutter this is meant to catch. At 25 ms, ordinary jitter passes and
/// sustained double-interval frames fail.
pub const P90_BUDGET_MS: f64 = 25.0;

/// Samples to discard before measuring.
///
/// The first frames include font loading, first layout, and shader compilation, which
/// are not steady state and are large enough to blow the worst-frame ceiling on their
/// own. Two was not enough: a real run showed a 125 ms frame landing after the warmup
/// window, which made the gate fail intermittently. A gate that fails at random is
/// worse than no gate, so the window is generous.
const WARMUP_SAMPLES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameStats {
    pub samples: usize,
    pub median_ms: f64,
    /// Only used to catch sustained stutter; a lone outlier is expected and not gated.
    pub p90_ms: f64,
    /// Reported for information. Not a pass/fail criterion.
    pub worst_ms: f64,
}

impl FrameStats {
    pub fn fps(&self) -> f64 {
        if self.median_ms > 0.0 {
            1000.0 / self.median_ms
        } else {
            f64::INFINITY
        }
    }
}

/// Summarize frame periods. Returns `None` when there is nothing to measure after
/// warmup, so callers cannot accidentally treat "no data" as "fast".
pub fn frame_stats(samples: &[Duration]) -> Option<FrameStats> {
    let mut ms: Vec<f64> = samples
        .iter()
        .skip(WARMUP_SAMPLES)
        .map(|d| d.as_secs_f64() * 1000.0)
        .collect();
    if ms.is_empty() {
        return None;
    }
    ms.sort_by(|a, b| a.partial_cmp(b).expect("frame periods are finite"));
    let median_ms = if ms.len().is_multiple_of(2) {
        (ms[ms.len() / 2 - 1] + ms[ms.len() / 2]) / 2.0
    } else {
        ms[ms.len() / 2]
    };
    // Nearest-rank, so p90 is always an observed frame rather than an interpolation.
    let p90_index = ((ms.len() as f64 * 0.9).ceil() as usize)
        .saturating_sub(1)
        .min(ms.len() - 1);
    Some(FrameStats {
        samples: ms.len(),
        median_ms,
        p90_ms: ms[p90_index],
        worst_ms: ms[ms.len() - 1],
    })
}

/// `Some(reason)` when the budget was exceeded, `None` when it was met.
pub fn budget_failure(stats: &FrameStats) -> Option<String> {
    if stats.median_ms > MEDIAN_BUDGET_MS {
        return Some(format!(
            "median {:.2} ms/frame exceeds the {MEDIAN_BUDGET_MS:.0} ms budget ({:.0} fps)",
            stats.median_ms,
            stats.fps()
        ));
    }
    if stats.p90_ms > P90_BUDGET_MS {
        return Some(format!(
            "p90 frame {:.2} ms exceeds the {P90_BUDGET_MS:.0} ms ceiling - sustained stutter",
            stats.p90_ms
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(ms: &[f64]) -> Vec<Duration> {
        ms.iter()
            .map(|m| Duration::from_secs_f64(m / 1000.0))
            .collect()
    }

    /// Warmup frames must not drag the median or blow the worst-frame ceiling, or a
    /// slow first paint would fail the gate at random.
    #[test]
    fn warmup_samples_are_excluded() {
        let mut heavy = vec![500.0, 500.0, 400.0, 300.0, 200.0, 150.0, 125.0, 100.0];
        heavy.extend_from_slice(&[16.0; 12]);
        let stats = frame_stats(&frames(&heavy)).expect("samples");

        assert_eq!(stats.samples, 12);
        assert_eq!(stats.median_ms, 16.0);
        assert_eq!(
            stats.worst_ms, 16.0,
            "a heavy startup frame must not leak in"
        );
        assert!(budget_failure(&stats).is_none(), "{stats:?}");
    }

    /// No data must not read as a pass; the caller has to tell them apart.
    #[test]
    fn nothing_measured_returns_none() {
        assert!(frame_stats(&[]).is_none());
        assert!(frame_stats(&frames(&[10.0, 10.0])).is_none());
        // Exactly the warmup window is still no data.
        let warmup_only: Vec<f64> = std::iter::repeat_n(16.0, WARMUP_SAMPLES).collect();
        assert!(frame_stats(&frames(&warmup_only)).is_none());
    }

    #[test]
    fn median_is_computed_for_odd_and_even_counts() {
        let pad: Vec<f64> = std::iter::repeat_n(1.0, WARMUP_SAMPLES).collect();
        let with_warmup = |body: &[f64]| {
            let mut all = pad.clone();
            all.extend_from_slice(body);
            frame_stats(&frames(&all)).unwrap().median_ms
        };
        assert_eq!(with_warmup(&[10.0, 20.0, 30.0]), 20.0);
        assert_eq!(with_warmup(&[10.0, 20.0, 30.0, 60.0]), 25.0);
    }

    /// Hitting the vsync cap is a pass: that is the target, not a failure.
    #[test]
    fn sixty_fps_passes() {
        let body = [16.67, 16.7, 16.6, 17.2, 16.7];
        let mut all: Vec<f64> = std::iter::repeat_n(1.0, WARMUP_SAMPLES).collect();
        all.extend_from_slice(&body);
        let stats = frame_stats(&frames(&all)).unwrap();
        assert!(budget_failure(&stats).is_none(), "{stats:?}");
        assert!((stats.fps() - 60.0).abs() < 1.0);
    }

    /// Blowing the budget shows up as two vsync intervals, and must fail.
    #[test]
    fn thirty_fps_fails() {
        let body = [33.3, 33.4, 33.2, 33.5, 33.4];
        let mut all: Vec<f64> = std::iter::repeat_n(1.0, WARMUP_SAMPLES).collect();
        all.extend_from_slice(&body);
        let stats = frame_stats(&frames(&all)).unwrap();
        let failure = budget_failure(&stats).expect("30 fps must fail the budget");
        assert!(failure.contains("median"), "{failure}");
    }

    /// A single scheduling blip must not fail a run, because failing at random makes a
    /// gate useless. A measured 66 ms frame is tolerated while the median stays at 60 fps.
    #[test]
    fn a_single_outlier_is_tolerated() {
        let mut blip: Vec<f64> = std::iter::repeat_n(1.0, WARMUP_SAMPLES).collect();
        blip.extend_from_slice(&[16.7, 16.7, 16.7, 16.7, 16.7, 16.7, 16.7, 16.7, 16.7, 66.6]);
        let stats = frame_stats(&frames(&blip)).unwrap();
        assert!(
            budget_failure(&stats).is_none(),
            "one 66 ms outlier among ten good frames must pass: {stats:?}"
        );
        assert!(
            (stats.worst_ms - 66.6).abs() < 0.01,
            "but it is still reported: {}",
            stats.worst_ms
        );
    }

    /// Sustained stutter must fail even when the median looks perfect. A fifth of frames
    /// at two vsync intervals leaves the median at 60 fps, so only the p90 ceiling can
    /// catch it - which is the reason that ceiling exists.
    #[test]
    fn sustained_stutter_fails_even_with_a_good_median() {
        let mut stuttery: Vec<f64> = std::iter::repeat_n(1.0, WARMUP_SAMPLES).collect();
        stuttery.extend_from_slice(&[16.7; 16]);
        stuttery.extend_from_slice(&[33.3; 4]);
        let stats = frame_stats(&frames(&stuttery)).unwrap();

        assert_eq!(stats.median_ms, 16.7, "the median alone would pass");
        let failure = budget_failure(&stats).expect("a p90 of 33 ms must fail");
        assert!(failure.contains("p90"), "{failure}");
    }
}
