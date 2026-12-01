//! Summary statistics over samples in nanoseconds.
//!
//! Percentiles are exact over the recorded samples, using the nearest-rank definition: with the
//! `n` samples sorted ascending, the `p`-th percentile is the sample at 1-based rank
//! `ceil(p / 100 * n)`. It is always one of the recorded values, never an interpolation, and
//! p100 is the maximum.

/// Upper bounds (exclusive) of the histogram buckets, in nanoseconds: 1-2-5 steps from 1 µs to
/// 1 s. Bucket `i` holds samples `v` with `BOUNDS[i - 1] <= v < BOUNDS[i]`; bucket 0 starts at 0
/// and the last bucket has no upper bound.
pub const HISTOGRAM_BOUNDS_NS: [u64; 19] = [
    1_000,
    2_000,
    5_000,
    10_000,
    20_000,
    50_000,
    100_000,
    200_000,
    500_000,
    1_000_000,
    2_000_000,
    5_000_000,
    10_000_000,
    20_000_000,
    50_000_000,
    100_000_000,
    200_000_000,
    500_000_000,
    1_000_000_000,
];

pub const HISTOGRAM_BUCKETS: usize = HISTOGRAM_BOUNDS_NS.len() + 1;

/// A coarse log-scale histogram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Histogram {
    pub counts: [u64; HISTOGRAM_BUCKETS],
}

impl Histogram {
    pub fn new() -> Histogram {
        Histogram {
            counts: [0; HISTOGRAM_BUCKETS],
        }
    }

    /// The bucket a sample falls into.
    pub fn bucket_index(ns: u64) -> usize {
        HISTOGRAM_BOUNDS_NS.partition_point(|bound| *bound <= ns)
    }

    /// `[low, high)` of a bucket in nanoseconds; `high` is `None` for the last bucket.
    pub fn bucket_range(index: usize) -> (u64, Option<u64>) {
        let low = if index == 0 {
            0
        } else {
            HISTOGRAM_BOUNDS_NS[index - 1]
        };
        (low, HISTOGRAM_BOUNDS_NS.get(index).copied())
    }

    pub fn record(&mut self, ns: u64) {
        self.counts[Histogram::bucket_index(ns)] += 1;
    }

    /// Indices of the first and last non-empty buckets.
    pub fn occupied(&self) -> Option<(usize, usize)> {
        let first = self.counts.iter().position(|c| *c > 0)?;
        let last = self.counts.iter().rposition(|c| *c > 0)?;
        Some((first, last))
    }
}

impl Default for Histogram {
    fn default() -> Self {
        Histogram::new()
    }
}

/// The nearest-rank percentile of ascending `sorted`, with the percentile given in hundredths of
/// a percent (`5000` is p50, `9990` is p99.9). `None` when there are no samples.
pub fn nearest_rank(sorted: &[u64], per_myriad: u32) -> Option<u64> {
    if sorted.is_empty() {
        return None;
    }
    let n = sorted.len() as u128;
    let rank = (n * u128::from(per_myriad.min(10_000))).div_ceil(10_000);
    let rank = rank.clamp(1, n) as usize;
    Some(sorted[rank - 1])
}

/// Summary of one set of samples. All fields are zero when `count` is zero.
#[derive(Debug, Clone, PartialEq)]
pub struct Stats {
    pub count: usize,
    pub sum_ns: u64,
    pub min_ns: u64,
    pub mean_ns: f64,
    pub p50_ns: u64,
    pub p90_ns: u64,
    pub p99_ns: u64,
    pub p999_ns: u64,
    pub max_ns: u64,
    pub histogram: Histogram,
}

impl Stats {
    pub fn from_samples(samples: &[u64]) -> Stats {
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        let mut histogram = Histogram::new();
        for sample in &sorted {
            histogram.record(*sample);
        }
        let sum_ns = sorted.iter().fold(0u64, |acc, s| acc.saturating_add(*s));
        let pick = |per_myriad| nearest_rank(&sorted, per_myriad).unwrap_or(0);
        Stats {
            count: sorted.len(),
            sum_ns,
            min_ns: sorted.first().copied().unwrap_or(0),
            mean_ns: if sorted.is_empty() {
                0.0
            } else {
                sum_ns as f64 / sorted.len() as f64
            },
            p50_ns: pick(5_000),
            p90_ns: pick(9_000),
            p99_ns: pick(9_900),
            p999_ns: pick(9_990),
            max_ns: sorted.last().copied().unwrap_or(0),
            histogram,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_rank_on_one_to_a_hundred() {
        let data: Vec<u64> = (1..=100).collect();
        assert_eq!(nearest_rank(&data, 5_000), Some(50));
        assert_eq!(nearest_rank(&data, 9_000), Some(90));
        assert_eq!(nearest_rank(&data, 9_900), Some(99));
        // ceil(0.999 * 100) = 100.
        assert_eq!(nearest_rank(&data, 9_990), Some(100));
        assert_eq!(nearest_rank(&data, 10_000), Some(100));
        assert_eq!(nearest_rank(&data, 0), Some(1));
        assert_eq!(nearest_rank(&data, 1), Some(1));
    }

    #[test]
    fn nearest_rank_never_interpolates() {
        // Ranks are ceil(p / 100 * 5).
        let data = [15, 20, 35, 40, 50];
        assert_eq!(nearest_rank(&data, 500), Some(15));
        assert_eq!(nearest_rank(&data, 3_000), Some(20));
        assert_eq!(nearest_rank(&data, 4_000), Some(20));
        assert_eq!(nearest_rank(&data, 5_000), Some(35));
        assert_eq!(nearest_rank(&data, 10_000), Some(50));
        // Two samples: p50 is the lower one, anything above it is the upper one.
        assert_eq!(nearest_rank(&[10, 20], 5_000), Some(10));
        assert_eq!(nearest_rank(&[10, 20], 5_001), Some(20));
    }

    // spec: engine/rendering#R57
    #[test]
    fn p99_of_a_thousand_samples_is_the_990th() {
        let data: Vec<u64> = (1..=1000).collect();
        assert_eq!(nearest_rank(&data, 9_900), Some(990));
        assert_eq!(nearest_rank(&data, 9_990), Some(999));
    }

    #[test]
    fn empty_input_gives_zeroes() {
        assert_eq!(nearest_rank(&[], 5_000), None);
        let stats = Stats::from_samples(&[]);
        assert!(stats.is_empty());
        assert_eq!(
            (stats.min_ns, stats.p50_ns, stats.p99_ns, stats.max_ns),
            (0, 0, 0, 0)
        );
        assert_eq!(stats.mean_ns, 0.0);
        assert_eq!(stats.histogram.occupied(), None);
    }

    #[test]
    fn a_single_sample_is_every_percentile() {
        let stats = Stats::from_samples(&[4_200]);
        assert_eq!(stats.count, 1);
        for value in [
            stats.min_ns,
            stats.p50_ns,
            stats.p90_ns,
            stats.p99_ns,
            stats.p999_ns,
            stats.max_ns,
        ] {
            assert_eq!(value, 4_200);
        }
        assert_eq!(stats.mean_ns, 4_200.0);
        assert_eq!(stats.sum_ns, 4_200);
    }

    #[test]
    fn stats_do_not_depend_on_input_order() {
        let stats = Stats::from_samples(&[30, 10, 20, 40]);
        assert_eq!(
            (stats.min_ns, stats.p50_ns, stats.max_ns, stats.sum_ns),
            (10, 20, 40, 100)
        );
        assert_eq!(stats.mean_ns, 25.0);
    }

    #[test]
    fn histogram_buckets_are_half_open() {
        assert_eq!(Histogram::bucket_index(0), 0);
        assert_eq!(Histogram::bucket_index(999), 0);
        assert_eq!(Histogram::bucket_index(1_000), 1);
        assert_eq!(Histogram::bucket_index(1_999), 1);
        assert_eq!(Histogram::bucket_index(2_000), 2);
        assert_eq!(Histogram::bucket_index(7_999_999), 12);
        assert_eq!(Histogram::bucket_index(10_000_000), 13);
        assert_eq!(Histogram::bucket_index(999_999_999), 18);
        assert_eq!(Histogram::bucket_index(1_000_000_000), 19);
        assert_eq!(Histogram::bucket_index(u64::MAX), HISTOGRAM_BUCKETS - 1);
        assert_eq!(Histogram::bucket_range(0), (0, Some(1_000)));
        assert_eq!(Histogram::bucket_range(12), (5_000_000, Some(10_000_000)));
        assert_eq!(Histogram::bucket_range(19), (1_000_000_000, None));
    }

    #[test]
    fn histogram_counts_every_sample_once() {
        let samples = [500, 1_500, 1_700, 3_000_000, 2_000_000_000];
        let stats = Stats::from_samples(&samples);
        assert_eq!(
            stats.histogram.counts.iter().sum::<u64>(),
            samples.len() as u64
        );
        assert_eq!(stats.histogram.counts[0], 1);
        assert_eq!(stats.histogram.counts[1], 2);
        assert_eq!(stats.histogram.counts[11], 1);
        assert_eq!(stats.histogram.counts[19], 1);
        assert_eq!(stats.histogram.occupied(), Some((0, 19)));
    }
}
