use eval_task_03::{checkout_summary, compute_total, format_report};

#[test]
fn totals_without_discount() {
    assert_eq!(compute_total(125, 4), 500);
}

#[test]
fn summary_matches_total() {
    assert_eq!(checkout_summary(99, 2), "2 x 99 cents = 198 cents");
}

#[test]
fn report_lists_every_row() {
    let report = format_report(&[(10, 3), (7, 2)]);
    assert_eq!(report, "3 x 10 = 30\n2 x 7 = 14\ngrand total: 44\n");
}
