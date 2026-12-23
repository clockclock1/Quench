//! Verify the provider's complete batch against the exact per-step catalog before committing any call.
//! No alias lookup, argument coercion, or reconstruction of a call from provider-controlled text.
use super::{LlmRequest, ToolCall};
use serde_json::Value;

pub(super) fn invalid(request: &LlmRequest, calls: &[ToolCall]) -> Option<&'static str> {
    let mut ids = std::collections::HashSet::new();
    for c in calls {
        if c.id.is_empty() || !ids.insert(&c.id) {
            return Some("Tool call ID is missing or duplicated");
        }
        let Some(spec) = request.tools.iter().find(|t| t.name == c.name) else {
            return Some(
                "Invalid tool name: use an exact name from this step's tool catalog, not query text or JSON",
            );
        };
        let Ok(Value::Object(args)) = serde_json::from_str(&c.arguments) else {
            return Some("Tool arguments must be a JSON object separate from the tool name");
        };
        let schema = &spec.parameters_schema;
        if schema["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .any(|key| !args.contains_key(key))
        {
            return Some("Tool call is missing a required argument from its advertised schema");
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
                        return Some(
                            "Tool argument has the wrong JSON type for its advertised schema",
                        );
                    }
                } else if schema["additionalProperties"] == false {
                    return Some("Tool arguments include a field not supported by this tool");
                }
            }
        }
        if c.name == "web_search" && (args.contains_key("query") == args.contains_key("queries")) {
            return Some(
                "web_search expects either query (one string) or queries (an array), not both",
            );
        }
    }
    None
}
