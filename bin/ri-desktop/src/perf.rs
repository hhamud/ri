use std::time::Duration;

pub const MEDIAN_BUDGET_MS: f64 = 20.0;

pub const P90_BUDGET_MS: f64 = 25.0;

const WARMUP_SAMPLES: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameStats {
    pub samples: usize,
    pub median_ms: f64,
    pub p90_ms: f64,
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

    #[test]
    fn nothing_measured_returns_none() {
        assert!(frame_stats(&[]).is_none());
        assert!(frame_stats(&frames(&[10.0, 10.0])).is_none());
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

    #[test]
    fn sixty_fps_passes() {
        let body = [16.67, 16.7, 16.6, 17.2, 16.7];
        let mut all: Vec<f64> = std::iter::repeat_n(1.0, WARMUP_SAMPLES).collect();
        all.extend_from_slice(&body);
        let stats = frame_stats(&frames(&all)).unwrap();
        assert!(budget_failure(&stats).is_none(), "{stats:?}");
        assert!((stats.fps() - 60.0).abs() < 1.0);
    }

    #[test]
    fn thirty_fps_fails() {
        let body = [33.3, 33.4, 33.2, 33.5, 33.4];
        let mut all: Vec<f64> = std::iter::repeat_n(1.0, WARMUP_SAMPLES).collect();
        all.extend_from_slice(&body);
        let stats = frame_stats(&frames(&all)).unwrap();
        let failure = budget_failure(&stats).expect("30 fps must fail the budget");
        assert!(failure.contains("median"), "{failure}");
    }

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
