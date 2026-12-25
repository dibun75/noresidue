//! Percentiles and crossover detection.

#[derive(Debug, Clone, Copy)]
pub struct Summary {
    pub n: usize,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
    pub max: f64,
    pub mean: f64,
}

/// Linear interpolation between the two nearest ranks. `sorted` must be
/// non-empty and ascending, `p` in `0.0..=100.0`.
pub fn percentile(sorted: &[f64], p: f64) -> f64 {
    let rank = p / 100.0 * (sorted.len() - 1) as f64;
    let low = rank.floor() as usize;
    let high = rank.ceil() as usize;
    sorted[low] + (sorted[high] - sorted[low]) * (rank - low as f64)
}

/// `values` must be non-empty.
pub fn summarize(values: &[f64]) -> Summary {
    assert!(!values.is_empty(), "no samples to summarize");
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    Summary {
        n: sorted.len(),
        p50: percentile(&sorted, 50.0),
        p95: percentile(&sorted, 95.0),
        p99: percentile(&sorted, 99.0),
        max: sorted[sorted.len() - 1],
        mean: sorted.iter().sum::<f64>() / sorted.len() as f64,
    }
}

/// Where dirty-page restore stops being cheaper than a full restore.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Crossover {
    /// Cheaper at every measured point.
    NotReached { largest: u64 },
    /// Already not cheaper at the smallest point, so nothing brackets it.
    AtStart { smallest: u64 },
    /// Cheaper at `below`, not cheaper at `above`; both were measured.
    Between { below: u64, above: u64, interpolated: f64 },
    NoData,
}

/// `points` are `(dirty pages, incremental cost, full cost)`, ascending by pages.
/// Reports the first change of winner.
pub fn crossover(points: &[(u64, f64, f64)]) -> Crossover {
    let Some(&(smallest, inc, full)) = points.first() else {
        return Crossover::NoData;
    };
    if inc >= full {
        return Crossover::AtStart { smallest };
    }
    for pair in points.windows(2) {
        let ((a, a_inc, a_full), (b, b_inc, b_full)) = (pair[0], pair[1]);
        if b_inc >= b_full {
            let (da, db) = (a_inc - a_full, b_inc - b_full);
            let interpolated = a as f64 + (b - a) as f64 * (-da / (db - da));
            return Crossover::Between { below: a, above: b, interpolated };
        }
    }
    Crossover::NotReached { largest: points[points.len() - 1].0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles_interpolate() {
        let v = [10.0, 20.0, 30.0, 40.0, 50.0];
        assert_eq!(percentile(&v, 0.0), 10.0);
        assert_eq!(percentile(&v, 50.0), 30.0);
        assert_eq!(percentile(&v, 100.0), 50.0);
        assert!((percentile(&v, 95.0) - 48.0).abs() < 1e-9);
        assert_eq!(percentile(&[7.0], 99.0), 7.0);
        assert_eq!(percentile(&[1.0, 2.0], 50.0), 1.5);
    }

    #[test]
    fn summary_sorts_its_input() {
        let s = summarize(&[3.0, 1.0, 2.0]);
        assert_eq!((s.n, s.p50, s.max, s.mean), (3, 2.0, 3.0, 2.0));
    }

    #[test]
    fn crossover_is_bracketed_and_interpolated() {
        let points = [(0, 1.0, 10.0), (100, 5.0, 10.0), (200, 15.0, 10.0)];
        assert_eq!(
            crossover(&points),
            Crossover::Between { below: 100, above: 200, interpolated: 150.0 }
        );
    }

    #[test]
    fn crossover_is_never_extrapolated() {
        let points = [(0, 1.0, 10.0), (512, 9.9, 10.0)];
        assert_eq!(crossover(&points), Crossover::NotReached { largest: 512 });
        assert_eq!(crossover(&[(0, 11.0, 10.0)]), Crossover::AtStart { smallest: 0 });
        assert_eq!(crossover(&[]), Crossover::NoData);
    }

    #[test]
    fn a_tie_counts_as_crossed() {
        let points = [(1, 1.0, 2.0), (3, 2.0, 2.0)];
        assert_eq!(
            crossover(&points),
            Crossover::Between { below: 1, above: 3, interpolated: 3.0 }
        );
    }
}
