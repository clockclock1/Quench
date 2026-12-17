use stock_batch::{Adjustment, BatchError, Stock};

fn add(sku: &str, units: u32) -> Adjustment {
    Adjustment::Add {
        sku: sku.into(),
        units,
    }
}

fn remove(sku: &str, units: u32) -> Adjustment {
    Adjustment::Remove {
        sku: sku.into(),
        units,
    }
}

#[test]
fn late_error_rolls_back_new_and_existing_skus() {
    let mut stock = Stock::default();
    stock
        .apply_batch(&[add("held", 10), add("untouched", 7)])
        .unwrap();
    assert_eq!(
        stock.apply_batch(&[add("new", 3), remove("held", 5), remove("absent", 1)]),
        Err(BatchError::Insufficient { index: 2 }),
    );
    assert_eq!(stock.amount("held"), Some(10));
    assert_eq!(stock.amount("new"), None);
    assert_eq!(stock.amount("absent"), None);
    assert_eq!(stock.amount("untouched"), Some(7));
}

#[test]
fn overflow_at_the_first_invalid_adjustment_also_rolls_back() {
    let mut stock = Stock::default();
    stock
        .apply_batch(&[add("cap", u32::MAX), add("a", 3)])
        .unwrap();
    assert_eq!(
        stock.apply_batch(&[remove("a", 2), add("cap", 1), remove("missing", 9)]),
        Err(BatchError::Overflow { index: 1 }),
    );
    assert_eq!(stock.amount("cap"), Some(u32::MAX));
    assert_eq!(stock.amount("a"), Some(3));
    assert_eq!(stock.amount("missing"), None);
}

#[test]
fn zero_is_not_a_new_sku_but_known_zero_is_preserved() {
    let mut stock = Stock::default();
    stock.apply_batch(&[]).unwrap();
    stock
        .apply_batch(&[
            add("zero-a", 0),
            remove("zero-b", 0),
            add("used", 6),
            remove("used", 6),
        ])
        .unwrap();
    assert_eq!(stock.amount("zero-a"), None);
    assert_eq!(stock.amount("zero-b"), None);
    assert_eq!(stock.amount("used"), Some(0));
}

#[test]
fn must_apply_repeated_sku_adjustments_in_input_order() {
    let mut stock = Stock::default();
    assert_eq!(
        stock.apply_batch(&[remove("z", 1), add("z", 5)]),
        Err(BatchError::Insufficient { index: 0 }),
    );
    assert_eq!(stock.amount("z"), None);
    stock
        .apply_batch(&[add("z", 8), remove("z", 3), add("z", 1), remove("z", 2)])
        .unwrap();
    assert_eq!(stock.amount("z"), Some(4));
}
