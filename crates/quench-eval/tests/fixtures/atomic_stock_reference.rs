use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Adjustment {
    Add { sku: String, units: u32 },
    Remove { sku: String, units: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchError {
    Insufficient { index: usize },
    Overflow { index: usize },
}

#[derive(Debug, Default)]
pub struct Stock {
    entries: BTreeMap<String, u32>,
}

impl Stock {
    pub fn amount(&self, sku: &str) -> Option<u32> {
        self.entries.get(sku).copied()
    }

    pub fn apply_batch(&mut self, adjustments: &[Adjustment]) -> Result<(), BatchError> {
        let mut pending: BTreeMap<&str, u32> = BTreeMap::new();
        for (index, adjustment) in adjustments.iter().enumerate() {
            let (sku, units, add) = match adjustment {
                Adjustment::Add { sku, units } => (sku.as_str(), *units, true),
                Adjustment::Remove { sku, units } => (sku.as_str(), *units, false),
            };
            if units == 0 {
                continue;
            }
            let previous = pending
                .get(sku)
                .copied()
                .or_else(|| self.amount(sku))
                .unwrap_or(0);
            let amount = if add {
                previous
                    .checked_add(units)
                    .ok_or(BatchError::Overflow { index })?
            } else {
                previous
                    .checked_sub(units)
                    .ok_or(BatchError::Insufficient { index })?
            };
            pending.insert(sku, amount);
        }
        self.entries.extend(
            pending
                .into_iter()
                .map(|(sku, amount)| (sku.to_owned(), amount)),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_one_addition_and_one_decrement() {
        let mut stock = Stock::default();
        stock
            .apply_batch(&[
                Adjustment::Add {
                    sku: "a".into(),
                    units: 13,
                },
                Adjustment::Remove {
                    sku: "a".into(),
                    units: 2,
                },
            ])
            .unwrap();
        assert_eq!(stock.amount("a"), Some(11));
    }
}
