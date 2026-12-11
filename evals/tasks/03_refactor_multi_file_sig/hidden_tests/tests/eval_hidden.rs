use eval_task_03::{PricingError, checkout_summary, compute_total, format_report};

#[test]
fn hidden_discount_is_applied() {
    assert_eq!(compute_total(100, 3, 0), Ok(300));
    assert_eq!(compute_total(100, 3, 2500), Ok(225));
    assert_eq!(compute_total(100, 3, 3333), Ok(201));
    assert_eq!(compute_total(100, 3, 10_000), Ok(0));
}

#[test]
fn hidden_rejects_out_of_range_discount() {
    assert_eq!(
        compute_total(100, 3, 10_001),
        Err(PricingError::InvalidDiscount(10_001))
    );
    assert_eq!(
        compute_total(0, 0, 65_535),
        Err(PricingError::InvalidDiscount(65_535))
    );
}

#[test]
fn hidden_checkout_summary_uses_discounted_total() {
    assert_eq!(
        checkout_summary(100, 3, 2500),
        Ok("3 x 100 cents = 225 cents".to_string())
    );
    assert!(checkout_summary(100, 3, 20_000).is_err());
}

#[test]
fn hidden_report_sums_discounted_rows() {
    let report = format_report(&[(100, 2, 0), (50, 1, 5000)]).expect("valid discounts");
    assert_eq!(report, "2 x 100 = 200\n1 x 50 = 25\ngrand total: 225\n");
}

#[test]
fn hidden_report_propagates_errors() {
    let err = format_report(&[(10, 1, 0), (10, 1, 12_000)]).expect_err("discount too large");
    assert_eq!(err, PricingError::InvalidDiscount(12_000));
}

#[test]
fn hidden_error_displays() {
    let message = PricingError::InvalidDiscount(10_001).to_string();
    assert!(
        message.contains("10001"),
        "display should mention the offending value, got `{message}`"
    );
}
