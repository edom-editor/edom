//! Summary statistics for latency samples.

use std::time::Duration;

/// Distribution of a set of durations, in whole microseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Summary {
    pub count: usize,
    pub min_us: u64,
    pub p50_us: u64,
    pub p90_us: u64,
    pub p99_us: u64,
    pub max_us: u64,
    pub mean_us: u64,
}

impl Summary {
    /// Summarise `samples`. An empty slice gives all zeros.
    pub fn of(samples: &[Duration]) -> Summary {
        let mut micros: Vec<u64> = samples.iter().map(|d| d.as_micros() as u64).collect();
        micros.sort_unstable();
        let (Some(min), Some(max)) = (micros.first(), micros.last()) else {
            return Summary::default();
        };
        let sum: u128 = micros.iter().map(|us| u128::from(*us)).sum();
        Summary {
            count: micros.len(),
            min_us: *min,
            p50_us: percentile(&micros, 50.0),
            p90_us: percentile(&micros, 90.0),
            p99_us: percentile(&micros, 99.0),
            max_us: *max,
            mean_us: (sum / micros.len() as u128) as u64,
        }
    }

    /// The fields as JSON object members (no braces), each key prefixed with `prefix`.
    pub fn json_fields(&self, prefix: &str) -> String {
        format!(
            "\"{prefix}count\":{},\"{prefix}min_us\":{},\"{prefix}p50_us\":{},\
             \"{prefix}p90_us\":{},\"{prefix}p99_us\":{},\"{prefix}max_us\":{},\
             \"{prefix}mean_us\":{}",
            self.count,
            self.min_us,
            self.p50_us,
            self.p90_us,
            self.p99_us,
            self.max_us,
            self.mean_us
        )
    }
}

/// Nearest-rank percentile of an ascending slice: the smallest value with at least `p` percent
/// of the samples at or below it. Zero for an empty slice.
pub fn percentile(sorted: &[u64], p: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (p.clamp(0.0, 100.0) / 100.0 * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn us(values: &[u64]) -> Vec<Duration> {
        values.iter().map(|v| Duration::from_micros(*v)).collect()
    }

    // spec: shell/app#R64
    #[test]
    fn empty_is_all_zero() {
        assert_eq!(Summary::of(&[]), Summary::default());
        assert_eq!(percentile(&[], 99.0), 0);
    }

    // spec: shell/app#R64
    #[test]
    fn single_sample() {
        let s = Summary::of(&us(&[42]));
        assert_eq!(s.count, 1);
        assert_eq!((s.min_us, s.p50_us, s.p90_us), (42, 42, 42));
        assert_eq!((s.p99_us, s.max_us, s.mean_us), (42, 42, 42));
    }

    // spec: shell/app#R64
    #[test]
    fn nearest_rank_on_one_to_a_hundred() {
        // Unsorted on purpose.
        let values: Vec<u64> = (1..=100).rev().collect();
        let s = Summary::of(&us(&values));
        assert_eq!(s.count, 100);
        assert_eq!((s.min_us, s.p50_us, s.p90_us), (1, 50, 90));
        assert_eq!((s.p99_us, s.max_us, s.mean_us), (99, 100, 50));
    }

    // spec: shell/app#R64
    #[test]
    fn p99_of_a_small_sample_is_the_maximum() {
        let s = Summary::of(&us(&[10, 20, 30, 40, 1000]));
        assert_eq!(s.p50_us, 30);
        assert_eq!(s.p90_us, 1000);
        assert_eq!(s.p99_us, 1000);
    }

    // spec: shell/app#R64
    #[test]
    fn percentile_bounds() {
        let sorted = [1, 2, 3, 4];
        assert_eq!(percentile(&sorted, 0.0), 1);
        assert_eq!(percentile(&sorted, 25.0), 1);
        assert_eq!(percentile(&sorted, 26.0), 2);
        assert_eq!(percentile(&sorted, 100.0), 4);
        assert_eq!(percentile(&sorted, 250.0), 4);
    }

    // spec: shell/app#R64
    #[test]
    fn json_fields_are_prefixed() {
        let s = Summary::of(&us(&[5, 7]));
        assert_eq!(
            s.json_fields("render_"),
            "\"render_count\":2,\"render_min_us\":5,\"render_p50_us\":5,\"render_p90_us\":7,\
             \"render_p99_us\":7,\"render_max_us\":7,\"render_mean_us\":6"
        );
    }
}
