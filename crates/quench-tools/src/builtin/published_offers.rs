//! Bounded, passive extraction of publisher-provided schema.org offers.
//! Never fetch schema contexts, dereference IDs, run scripts or infer missing terms.
use serde_json::Value;

const MAX_OFFERS: usize = 12;

fn label(value: Option<&Value>) -> Option<String> {
    let s = match value? {
        Value::String(s) => s.trim().to_owned(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    (!s.is_empty()
        && s.chars().count() <= 120
        && s.chars().all(|c| super::safe_char(c) && !c.is_control()))
    .then_some(s)
}

fn is_type(v: &Value, expected: &str) -> bool {
    let eq = |s: &str| {
        s.strip_prefix("https://schema.org/")
            .or_else(|| s.strip_prefix("http://schema.org/"))
            .unwrap_or(s)
            == expected
    };
    match &v["@type"] {
        Value::String(s) => eq(s),
        Value::Array(a) => a.iter().filter_map(Value::as_str).any(eq),
        _ => false,
    }
}

fn numeric(v: Option<&Value>) -> Option<String> {
    let s = label(v)?;
    (s.len() <= 32
        && !s.starts_with('.')
        && !s.ends_with('.')
        && s.matches('.').count() <= 1
        && s.bytes().all(|c| c.is_ascii_digit() || c == b'.'))
    .then_some(s)
}

pub(super) fn extract(json: &str) -> Vec<String> {
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };
    fn walk(v: &Value, name: Option<&str>, nodes: &mut usize, out: &mut Vec<String>, depth: usize) {
        if *nodes >= 200 || out.len() >= MAX_OFFERS || depth >= 10 {
            return;
        }
        *nodes += 1;
        if let Some(values) = v.as_array() {
            for n in values.iter().take(200) {
                walk(n, name, nodes, out, depth + 1);
            }
            return;
        }
        if !v.is_object() {
            return;
        }
        let own_name = label(v.get("name"));
        let product = own_name.as_deref().or(name);
        if (is_type(v, "Product") || is_type(v, "Service") || is_type(v, "ProductGroup"))
            && let Some(offers) = v.get("offers")
        {
            walk(offers, product, nodes, out, depth + 1);
        }
        if is_type(v, "Offer") {
            let spec = &v["priceSpecification"];
            let direct = numeric(v.get("price"));
            let from_spec = direct.is_none() && is_type(spec, "UnitPriceSpecification");
            let source = if from_spec { spec } else { v };
            if let (Some(price), Some(currency)) = (
                numeric(source.get("price")),
                label(source.get("priceCurrency")),
            ) && currency.len() == 3
                && currency.bytes().all(|c| c.is_ascii_uppercase())
            {
                let mut row = format!(
                    "Publisher offer (structured metadata; confirm on visible page): {} | {price} {currency}",
                    product.unwrap_or("unspecified plan")
                );
                for (key, val) in [
                    ("unit", source.get("unitText")),
                    ("unit code", source.get("unitCode")),
                    ("billing duration", source.get("billingDuration")),
                    ("billing increment", source.get("billingIncrement")),
                    ("region", v.get("eligibleRegion")),
                    ("availability", v.get("availability")),
                    ("valid through", v.get("priceValidUntil")),
                ] {
                    if let Some(value) = label(val) {
                        row.push_str(&format!(" | {key}: {value}"));
                    }
                }
                if !out.contains(&row) {
                    out.push(row);
                }
            }
        }
        if let Some(graph) = v.get("@graph") {
            walk(graph, None, nodes, out, depth + 1);
        }
    }
    let mut rows = Vec::new();
    walk(&root, None, &mut 0, &mut rows, 0);
    rows
}
