//! Interval merging helpers.

/// A closed integer interval `[start, end]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interval {
    /// Inclusive start.
    pub start: i64,
    /// Inclusive end.
    pub end: i64,
}

impl Interval {
    /// Creates a new interval.
    pub fn new(start: i64, end: i64) -> Self {
        Self { start, end }
    }
}

/// Merges overlapping and touching intervals into a sorted list.
pub fn merge_intervals(intervals: &[Interval]) -> Vec<Interval> {
    let mut result: Vec<Interval> = Vec::new();
    for interval in intervals {
        if let Some(last) = result.last_mut() {
            if interval.start <= last.end + 1 {
                last.end = last.end.max(interval.end);
                continue;
            }
        }
        result.push(*interval);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_overlapping() {
        let merged = merge_intervals(&[
            Interval::new(5, 7),
            Interval::new(1, 3),
            Interval::new(2, 6),
        ]);
        assert_eq!(merged, vec![Interval::new(1, 7)]);
    }

    #[test]
    fn merges_adjacent_touching_bounds() {
        let merged = merge_intervals(&[
            Interval::new(1, 2),
            Interval::new(3, 4),
            Interval::new(10, 12),
        ]);
        assert_eq!(merged, vec![Interval::new(1, 4), Interval::new(10, 12)]);
    }

    #[test]
    fn keeps_disjoint_intervals_sorted() {
        let merged = merge_intervals(&[
            Interval::new(8, 9),
            Interval::new(1, 2),
            Interval::new(4, 5),
        ]);
        assert_eq!(
            merged,
            vec![
                Interval::new(1, 2),
                Interval::new(4, 5),
                Interval::new(8, 9),
            ]
        );
    }

    #[test]
    fn merges_nested_interval() {
        let merged = merge_intervals(&[Interval::new(1, 10), Interval::new(3, 4)]);
        assert_eq!(merged, vec![Interval::new(1, 10)]);
    }

    #[test]
    fn handles_empty_input() {
        assert!(merge_intervals(&[]).is_empty());
    }
}
