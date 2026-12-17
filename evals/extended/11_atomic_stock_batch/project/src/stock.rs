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
        for (index, adjustment) in adjustments.iter().enumerate() {
            match adjustment {
                Adjustment::Add { sku, units } => {
                    let entry = self.entries.entry(sku.clone()).or_default();
                    *entry = entry
                        .checked_add(*units)
                        .ok_or(BatchError::Overflow { index })?;
                }
                Adjustment::Remove { sku, units } => {
                    let entry = self.entries.entry(sku.clone()).or_default();
                    *entry = entry
                        .checked_sub(*units)
                        .ok_or(BatchError::Insufficient { index })?;
                }
            }
        }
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
