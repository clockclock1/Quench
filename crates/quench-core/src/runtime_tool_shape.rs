//! Verify the provider's complete batch against the exact per-step catalog before committing any call.
//! No alias lookup, argument coercion, or reconstruction of a call from provider-controlled text.
use super::{LlmRequest, ToolCall};
use serde_json::Value;

#[derive(Clone)]
pub(super) struct InvalidShape {
    pub message: &'static str,
    /// Only known tool/schema errors may propose a fresh, executable correction.
    /// An unknown name or ambiguous call identity permits explanation only.
    pub can_correct: bool,
    /// Bounded catalog-derived identifiers only. Never echo argument values,
    /// arbitrary unknown names, or unsafe provider-controlled strings.
    pub schema_hint: Option<String>,
}

impl InvalidShape {
    pub fn known(message: &'static str) -> Self {
        Self {
            message,
            can_correct: true,
            schema_hint: None,
        }
    }

    fn known_schema(
        message: &'static str,
        spec: &quench_tools::ToolSpec,
        field: Option<&str>,
    ) -> Self {
        let schema = &spec.parameters_schema;
        let fields = schema["properties"]
            .as_object()
            .into_iter()
            .flat_map(|p| p.keys().map(String::as_str));
        let required = schema["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str);
        let schema_hint = safe_identifier(&spec.name).then(|| {
            let mut hint = format!(
                "Exact advertised tool: {}; advertised keys: {}; required keys: {}.",
                spec.name,
                bounded_keys(fields),
                bounded_keys(required)
            );
            if schema["additionalProperties"] == false {
                hint.push_str(" Additional fields are forbidden.");
            }
            if let Some(field) = field.filter(|field| safe_identifier(field)) {
                hint.push_str(&format!(" Problem field identifier: {field}."));
            }
            hint
        });
        Self {
            message,
            can_correct: true,
            schema_hint,
        }
    }

    fn ambiguous(message: &'static str) -> Self {
        Self {
            message,
            can_correct: false,
            schema_hint: None,
        }
    }
}

fn safe_identifier(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn bounded_keys<'a>(keys: impl Iterator<Item = &'a str>) -> String {
    let mut keys = keys.filter(|key| safe_identifier(key)).collect::<Vec<_>>();
    keys.sort_unstable();
    let mut out = String::new();
    for key in keys {
        if out.len().saturating_add(key.len()).saturating_add(2) > 320 {
            out.push_str(", ...");
            break;
        }
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(key);
    }
    if out.is_empty() {
        out.push_str("(none safely listed)");
    }
    out
}

pub(super) fn invalid(request: &LlmRequest, calls: &[ToolCall]) -> Option<InvalidShape> {
    let mut ids = std::collections::HashSet::new();
    for c in calls {
        if c.id.is_empty() || !ids.insert(&c.id) {
            return Some(InvalidShape::ambiguous(
                "Tool call ID is missing or duplicated",
            ));
        }
        if !request.tools.iter().any(|t| t.name == c.name) {
            return Some(InvalidShape::ambiguous(
                "Invalid tool name: use an exact name from this step's tool catalog, not query text or JSON",
            ));
        }
    }
    // Identity ambiguity anywhere in the complete batch takes priority over
    // an earlier known schema error. Never infer permission to regenerate a
    // mixed batch just from its first well-known tool.
    for c in calls {
        let spec = request
            .tools
            .iter()
            .find(|t| t.name == c.name)
            .expect("validated tool identity");
        let Ok(Value::Object(args)) = serde_json::from_str(&c.arguments) else {
            return Some(InvalidShape::known_schema(
                "Tool arguments must be a JSON object separate from the tool name",
                spec,
                None,
            ));
        };
        let schema = &spec.parameters_schema;
        if let Some(missing) = schema["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .find(|key| !args.contains_key(*key))
        {
            return Some(InvalidShape::known_schema(
                "Tool call is missing a required argument from its advertised schema",
                spec,
                Some(missing),
            ));
        }
        if let Some(props) = schema["properties"].as_object() {
            for (key, v) in &args {
                if let Some(prop) = props.get(key) {
                    let valid = match prop["type"].as_str() {
                        Some("string") => v.is_string(),
                        Some("array") => v.is_array(),
                        Some("object") => v.is_object(),
                        Some("integer") => {
                            v.is_i64() || v.is_u64() || v.as_f64().is_some_and(|n| n.fract() == 0.0)
                        }
                        Some("number") => v.is_number(),
                        Some("boolean") => v.is_boolean(),
                        Some("null") => v.is_null(),
                        _ => true, // compound/extension schemas remain the tool's responsibility.
                    };
                    if !valid {
                        return Some(InvalidShape::known_schema(
                            "Tool argument has the wrong JSON type for its advertised schema",
                            spec,
                            Some(key),
                        ));
                    }
                } else if schema["additionalProperties"] == false {
                    return Some(InvalidShape::known_schema(
                        "Tool arguments include a field not supported by this tool",
                        spec,
                        Some(key),
                    ));
                }
            }
        }
        if c.name == "web_search" && (args.contains_key("query") == args.contains_key("queries")) {
            return Some(InvalidShape::known_schema(
                "web_search expects either query (one string) or queries (an array), not both",
                spec,
                None,
            ));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request() -> LlmRequest {
        LlmRequest::new(
            "fixture",
            vec![],
            vec![quench_tools::ToolSpec {
                name: "known".into(),
                description: "test".into(),
                parameters_schema: json!({"type":"object","properties":{"label":{"type":"string"}},"required":["label"],"additionalProperties":false}),
            }],
        )
    }
    #[test]
    fn batch_identity_is_checked_before_any_schema_failure() {
        for (id, name) in [("", "known"), ("same", "known"), ("other", "unknown")] {
            let a = ToolCall::new("same", "known", r#"{"label":"yes","extra":1}"#);
            let b = ToolCall::new(id, name, r#"{"label":"valid"}"#);
            for calls in [vec![a.clone(), b.clone()], vec![b.clone(), a.clone()]] {
                let invalid = invalid(&request(), &calls).unwrap();
                assert!(!invalid.can_correct);
                assert!(invalid.schema_hint.is_none());
            }
        }
    }
    #[test]
    fn shape_hint_is_bounded_and_never_repeats_argument_value_or_unsafe_field() {
        let hint = invalid(
            &request(),
            &[ToolCall::new(
                "c",
                "known",
                r#"{"label":"SENSITIVE_VALUE","invalid\nINJECT":"DO_NOT_ECHO"}"#,
            )],
        )
        .unwrap();
        assert!(hint.can_correct);
        let hint = hint.schema_hint.unwrap();
        assert!(hint.contains(
            "Exact advertised tool: known; advertised keys: label; required keys: label."
        ));
        assert!(
            !hint.contains("INJECT")
                && !hint.contains("SENSITIVE_VALUE")
                && !hint.contains("DO_NOT_ECHO")
        );
        assert!(hint.len() < 1024);
    }
}
