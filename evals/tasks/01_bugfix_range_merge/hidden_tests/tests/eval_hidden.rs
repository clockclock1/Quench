use eval_task_01::{Interval, merge_intervals};

#[test]
fn hidden_merges_unsorted_with_gaps() {
    let merged = merge_intervals(&[
        Interval::new(20, 25),
        Interval::new(1, 1),
        Interval::new(2, 2),
        Interval::new(10, 12),
        Interval::new(11, 15),
    ]);
    assert_eq!(
        merged,
        vec![
            Interval::new(1, 2),
            Interval::new(10, 15),
            Interval::new(20, 25),
        ]
    );
}

#[test]
fn hidden_handles_negative_and_single_points() {
    let merged = merge_intervals(&[
        Interval::new(-5, -3),
        Interval::new(-2, 0),
        Interval::new(7, 7),
        Interval::new(7, 9),
    ]);
    assert_eq!(
        merged,
        vec![Interval::new(-5, 0), Interval::new(7, 9)]
    );
}

#[test]
fn hidden_absorbs_contained_intervals() {
    let merged = merge_intervals(&[
        Interval::new(0, 100),
        Interval::new(10, 20),
        Interval::new(90, 95),
        Interval::new(200, 201),
    ]);
    assert_eq!(
        merged,
        vec![Interval::new(0, 100), Interval::new(200, 201)]
    );
}

#[test]
fn hidden_single_interval_is_unchanged() {
    assert_eq!(
        merge_intervals(&[Interval::new(4, 8)]),
        vec![Interval::new(4, 8)]
    );
}
