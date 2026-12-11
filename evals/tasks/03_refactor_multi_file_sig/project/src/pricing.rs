//! Price maths.

/// Total price for `qty` units at `price_cents` each.
pub fn compute_total(price_cents: u64, qty: u32) -> u64 {
    price_cents * u64::from(qty)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn totals_simple_quantity() {
        assert_eq!(compute_total(250, 4), 1000);
    }

    #[test]
    fn totals_zero_quantity() {
        assert_eq!(compute_total(999, 0), 0);
    }
}
