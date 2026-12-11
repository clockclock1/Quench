//! Checkout summaries.

use crate::pricing::compute_total;

/// One-line summary of a single line item.
pub fn checkout_summary(price_cents: u64, qty: u32) -> String {
    let total = compute_total(price_cents, qty);
    format!("{qty} x {price_cents} cents = {total} cents")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_mentions_total() {
        assert_eq!(checkout_summary(100, 3), "3 x 100 cents = 300 cents");
    }
}
