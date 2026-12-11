//! Multi-line reports.

use crate::pricing::compute_total;

/// Renders a report for `(price_cents, qty)` rows.
pub fn format_report(items: &[(u64, u32)]) -> String {
    let mut out = String::new();
    let mut grand: u64 = 0;
    for (price, qty) in items {
        let total = compute_total(*price, *qty);
        grand += total;
        out.push_str(&format!("{qty} x {price} = {total}\n"));
    }
    out.push_str(&format!("grand total: {grand}\n"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_sums_rows() {
        let report = format_report(&[(100, 2), (50, 1)]);
        assert!(report.contains("2 x 100 = 200"));
        assert!(report.contains("grand total: 250"));
    }
}
