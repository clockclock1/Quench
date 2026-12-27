//! Verify the provider's complete batch against the exact per-step catalog before committing any call.
//! Safe canonicalization only resolves unambiguous whitespace, common model namespace prefixes,
//! unique case/separator variants of advertised tools, and well-formed wrapped JSON arguments.
use super::{LlmRequest, ToolCall};
use serde_json::Value;

const TOOL_NAMESPACE_PREFIXES: &[&str] = &["functions.", "default_api:", "tools.", "tool."];

/// Canonicalizes minor model formatting quirks against the exact currently advertised catalog.
///
/// Never invents aliases, never guesses among multiple candidates, never touches hidden/denied
/// tools outside `request.tools`, and never coerces truncated or broken JSON arguments.
pub(super) fn normalize_calls(request: &LlmRequest, calls: &mut [ToolCall]) {
    let has_activate = request
        .tools
        .iter()
        .any(|t| t.name == crate::tool_budget::ACTIVATE_TOOLS_NAME);
    for call in calls {
        let trimmed_id = call.id.trim();
        if trimmed_id != call.id {
            call.id = trimmed_id.to_owned();
        }
        if has_activate && is_tool_search_alias(request, &call.name) {
            if let Some(mapped) = map_tool_search_args(&call.arguments) {
                tracing::debug!(raw = %call.name, "normalized ToolSearch alias to activate_tools");
                call.name = crate::tool_budget::ACTIVATE_TOOLS_NAME.to_owned();
                call.arguments = mapped;
                continue;
            }
        }
        if let Some(canonical) = resolve_advertised_name(&request.tools, &call.name)
            && canonical != call.name
        {
            tracing::debug!(raw = %call.name, canonical = %canonical, "normalized tool call name against advertised catalog");
            call.name = canonical.to_owned();
        }
        let normalized_args = crate::llm::normalize_tool_arguments(&call.arguments);
        if normalized_args != call.arguments {
            tracing::debug!(tool = %call.name, "normalized tool call arguments");
            call.arguments = normalized_args;
        }
    }
}

/// Returns `true` when `raw` is a `ToolSearch` / `tool_search` hallucination that does not
/// match any actually advertised tool in `request.tools`.
pub(super) fn is_tool_search_alias(request: &LlmRequest, raw: &str) -> bool {
    let trimmed = raw.trim();
    if request.tools.iter().any(|t| t.name == trimmed) {
        return false;
    }
    trimmed.eq_ignore_ascii_case("ToolSearch") || trimmed.eq_ignore_ascii_case("tool_search")
}

fn map_tool_search_args(raw_args: &str) -> Option<String> {
    let Value::Object(map) = serde_json::from_str::<Value>(raw_args).ok()? else {
        return None;
    };
    let mut out = serde_json::Map::new();
    let names_val = map.get("names").or_else(|| map.get("tool_names"));
    if let Some(val) = names_val {
        match val {
            Value::Array(items) => {
                let strings: Vec<Value> = items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|s| Value::String(s.to_owned()))
                    .collect();
                if !strings.is_empty() {
                    out.insert("names".into(), Value::Array(strings));
                }
            }
            Value::String(single) if !single.trim().is_empty() => {
                out.insert(
                    "names".into(),
                    Value::Array(vec![Value::String(single.trim().to_owned())]),
                );
            }
            _ => {}
        }
    }
    if let Some(query) = map.get("query").and_then(Value::as_str)
        && !query.trim().is_empty()
    {
        out.insert("query".into(), Value::String(query.trim().to_owned()));
    }
    if out.is_empty() {
        return None;
    }
    serde_json::to_string(&Value::Object(out)).ok()
}

fn resolve_advertised_name<'a>(
    catalog: &'a [quench_tools::ToolSpec],
    raw: &str,
) -> Option<&'a str> {
    if catalog.iter().any(|t| t.name == raw) {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(exact) = catalog.iter().find(|t| t.name == trimmed) {
        return Some(&exact.name);
    }
    let stripped = TOOL_NAMESPACE_PREFIXES
        .iter()
        .find_map(|prefix| {
            let candidate = trimmed
                .get(..prefix.len())
                .filter(|head| head.eq_ignore_ascii_case(prefix))
                .map(|_| trimmed[prefix.len()..].trim())?;
            (!candidate.is_empty()).then_some(candidate)
        })
        .unwrap_or(trimmed);
    if let Some(exact) = catalog.iter().find(|t| t.name == stripped) {
        return Some(&exact.name);
    }
    let fold = |s: &str| {
        s.chars()
            .map(|c| match c {
                '-' => '_',
                other => other.to_ascii_lowercase(),
            })
            .collect::<String>()
    };
    let target = fold(stripped);
    let mut matches = catalog.iter().filter(|t| fold(&t.name) == target);
    let first = matches.next()?;
    matches.next().is_none().then_some(first.name.as_str())
}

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

    #[test]
    fn normalize_calls_resolves_only_unique_catalog_matches_and_safe_arguments() {
        let request = LlmRequest::new(
            "fixture",
            vec![],
            vec![
                quench_tools::ToolSpec {
                    name: "read_file".into(),
                    description: "test".into(),
                    parameters_schema: json!({"type":"object","properties":{"path":{"type":"string"}},"required":["path"]}),
                },
                quench_tools::ToolSpec {
                    name: "list_dir".into(),
                    description: "test".into(),
                    parameters_schema: json!({"type":"object","properties":{}}),
                },
            ],
        );
        let mut calls = vec![
            ToolCall::new(
                " c1 ",
                " functions.read_file ",
                "```json\n{\"path\":\"a.rs\",}\n```",
            ),
            ToolCall::new("c2", "default_api:Read-File", r#""{\"path\":\"b.rs\"}""#),
            ToolCall::new("c3", "tools.list_dir", "null"),
            ToolCall::new("c4", "missing_tool", "{}"),
            ToolCall::new("c5", "read_file", "{"),
        ];
        normalize_calls(&request, &mut calls);
        assert_eq!(calls[0].id, "c1");
        assert_eq!(calls[0].name, "read_file");
        assert_eq!(calls[0].arguments, r#"{"path":"a.rs"}"#);
        assert_eq!(calls[1].name, "read_file");
        assert_eq!(calls[1].arguments, r#"{"path":"b.rs"}"#);
        assert_eq!(calls[2].name, "list_dir");
        assert_eq!(calls[2].arguments, "{}");
        assert_eq!(calls[3].name, "missing_tool");
        assert_eq!(calls[4].arguments, "{");

        // Ambiguous case/hyphen collision must NOT guess.
        let ambiguous_request = LlmRequest::new(
            "fixture",
            vec![],
            vec![
                quench_tools::ToolSpec {
                    name: "foo_bar".into(),
                    description: "test".into(),
                    parameters_schema: json!({"type":"object"}),
                },
                quench_tools::ToolSpec {
                    name: "foo-bar".into(),
                    description: "test".into(),
                    parameters_schema: json!({"type":"object"}),
                },
            ],
        );
        let mut amb = vec![ToolCall::new("x", "FOO_BAR", "")];
        normalize_calls(&ambiguous_request, &mut amb);
        assert_eq!(amb[0].name, "FOO_BAR");
        assert_eq!(amb[0].arguments, "{}");
    }

    #[test]
    fn normalizes_tool_search_alias_only_when_activate_tools_advertised() {
        let req = LlmRequest::new(
            "fixture",
            vec![],
            vec![quench_tools::ToolSpec {
                name: crate::tool_budget::ACTIVATE_TOOLS_NAME.into(),
                description: "activate".into(),
                parameters_schema: json!({"type":"object"}),
            }],
        );
        let mut calls = vec![ToolCall::new(
            "dsml_1",
            "ToolSearch",
            r#"{"tool_names":["list_windows","click"]}"#,
        )];
        normalize_calls(&req, &mut calls);
        assert_eq!(calls[0].name, crate::tool_budget::ACTIVATE_TOOLS_NAME);
        assert_eq!(
            calls[0].arguments_value(),
            json!({"names": ["list_windows", "click"]})
        );

        // When a real ToolSearch tool is advertised, never rewrite it.
        let real = LlmRequest::new(
            "fixture",
            vec![],
            vec![
                quench_tools::ToolSpec {
                    name: crate::tool_budget::ACTIVATE_TOOLS_NAME.into(),
                    description: "activate".into(),
                    parameters_schema: json!({"type":"object"}),
                },
                quench_tools::ToolSpec {
                    name: "ToolSearch".into(),
                    description: "real mcp tool".into(),
                    parameters_schema: json!({"type":"object"}),
                },
            ],
        );
        let mut keep = vec![ToolCall::new("c1", "ToolSearch", r#"{"tool_names":["x"]}"#)];
        normalize_calls(&real, &mut keep);
        assert_eq!(keep[0].name, "ToolSearch");
        assert_eq!(keep[0].arguments_value(), json!({"tool_names": ["x"]}));
    }
}
