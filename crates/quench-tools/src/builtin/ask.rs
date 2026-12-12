//! `ask` — ask the user one or more questions and wait for their answers.
//!
//! The tool is deliberately approval-free: it does not touch the workspace, it only
//! surfaces a form. It returns `NeedsExecutionApproval`-free output so a sub-agent can
//! use it too — the answer travels back through the normal tool-result channel.

use async_trait::async_trait;
use serde_json::{Value, json};

use super::optional_str;
use crate::error::ToolError;
use crate::tool::{Tool, ToolContext, ToolOutput, ToolPreparation, ToolSpec};

/// Maximum number of questions a single `ask` call may carry.
pub const MAX_ASK_QUESTIONS: usize = 6;
/// Maximum number of selectable options per question.
pub const MAX_ASK_OPTIONS: usize = 8;
/// Maximum length of a question or option label, in characters.
pub const MAX_ASK_LABEL_CHARS: usize = 400;

/// One question in an `ask` form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AskQuestion {
    /// The question text shown to the user.
    pub question: String,
    /// Optional short choices; an empty list means free-form input.
    pub options: Vec<String>,
    /// Whether more than one option may be selected.
    pub multi_select: bool,
}

/// Parses the raw `questions` argument into validated questions.
///
/// Accepts either an array of strings (free-form questions) or an array of objects
/// with `question`, `options` and `multi_select`. Empty questions are dropped, and the
/// list is clamped to [`MAX_ASK_QUESTIONS`].
pub fn parse_ask_questions(input: &Value) -> Result<Vec<AskQuestion>, ToolError> {
    let Some(raw) = input.get("questions") else {
        return Err(ToolError::InvalidInput(
            "missing required `questions`".to_string(),
        ));
    };
    let Some(items) = raw.as_array() else {
        return Err(ToolError::InvalidInput(
            "`questions` must be an array".to_string(),
        ));
    };

    let mut questions = Vec::new();
    for item in items {
        let question = match item {
            Value::String(text) => AskQuestion {
                question: clamp_chars(text.trim(), MAX_ASK_LABEL_CHARS),
                options: Vec::new(),
                multi_select: false,
            },
            Value::Object(map) => {
                let question = map
                    .get("question")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                let options = map
                    .get("options")
                    .and_then(Value::as_array)
                    .map(|options| {
                        options
                            .iter()
                            .filter_map(Value::as_str)
                            .map(|option| clamp_chars(option.trim(), MAX_ASK_LABEL_CHARS))
                            .filter(|option| !option.is_empty())
                            .take(MAX_ASK_OPTIONS)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                let multi_select = map
                    .get("multi_select")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                AskQuestion {
                    question: clamp_chars(&question, MAX_ASK_LABEL_CHARS),
                    options,
                    multi_select,
                }
            }
            _ => {
                return Err(ToolError::InvalidInput(
                    "each entry of `questions` must be a string or an object".to_string(),
                ));
            }
        };
        if question.question.is_empty() {
            continue;
        }
        questions.push(question);
        if questions.len() == MAX_ASK_QUESTIONS {
            break;
        }
    }

    if questions.is_empty() {
        return Err(ToolError::InvalidInput(
            "`questions` must contain at least one non-empty question".to_string(),
        ));
    }
    Ok(questions)
}

/// Truncates `text` to at most `limit` characters, appending an ellipsis when cut.
fn clamp_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut out: String = text.chars().take(limit.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Renders the questions as the single-line summary shown in the approval UI.
pub fn ask_summary(questions: &[AskQuestion]) -> String {
    match questions {
        [] => String::new(),
        [only] => only.question.clone(),
        [first, rest @ ..] => format!("{} (+{})", first.question, rest.len()),
    }
}

/// Asks the user for clarification instead of guessing.
pub struct AskTool;

#[async_trait]
impl Tool for AskTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "ask".to_string(),
            description: "Ask the user one or more questions and wait for the answers. Use this \
                          when a decision cannot be derived from the workspace — preferred over \
                          guessing. Each question may offer options, in which case the user picks \
                          from them instead of typing free text."
                .to_string(),
            parameters_schema: json!({
                "type": "object",
                "properties": {
                    "questions": {
                        "type": "array",
                        "description": "Between 1 and 6 questions",
                        "items": {
                            "type": [
                                "string",
                                "object"
                            ],
                            "properties": {
                                "question": {
                                    "type": "string",
                                    "description": "The question to show the user"
                                },
                                "options": {
                                    "type": "array",
                                    "items": {
                                        "type": "string"
                                    },
                                    "description": "Optional short choices (max 8)"
                                },
                                "multi_select": {
                                    "type": "boolean",
                                    "description": "Whether more than one option may be selected"
                                }
                            }
                        }
                    },
                    "header": {
                        "type": "string",
                        "description": "Short title for the whole form"
                    }
                },
                "required": ["questions"],
                "additionalProperties": false
            }),
        }
    }

    async fn prepare(
        &self,
        input: &Value,
        _ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        // Validate eagerly so a malformed form never reaches the user.
        parse_ask_questions(input)?;
        Ok(ToolPreparation::Ready)
    }

    async fn execute(
        &self,
        input: Value,
        _preparation: ToolPreparation,
        _ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let questions = parse_ask_questions(&input)?;
        let header = optional_str(&input, "header")?
            .map(str::trim)
            .filter(|header| !header.is_empty())
            .unwrap_or("Question");

        let mut content = String::new();
        content.push_str(header);
        content.push('\n');
        for (index, question) in questions.iter().enumerate() {
            content.push_str(&format!("{}. {}\n", index + 1, question.question));
            for option in &question.options {
                content.push_str(&format!("   - {option}\n"));
            }
        }
        content.push_str(
            "\n[waiting for the user's answer — this tool records the question; the answer \
             arrives as the next user message]",
        );

        Ok(ToolOutput {
            content,
            is_error: false,
            metadata: Some(json!({
                "kind": "ask",
                "header": header,
                "summary": ask_summary(&questions),
                "questions": questions
                    .iter()
                    .map(|question| json!({
                        "question": question.question,
                        "options": question.options,
                        "multi_select": question.multi_select,
                    }))
                    .collect::<Vec<_>>(),
            })),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::WorkspaceRoot;
    use crate::tool::Tool;
    use tokio_util::sync::CancellationToken;

    fn context(dir: &std::path::Path) -> ToolContext {
        ToolContext {
            call_id: "call-ask".to_string(),
            workspace: WorkspaceRoot::new(dir).expect("workspace root"),
            cancel: CancellationToken::new(),
            output_tx: None,
        }
    }

    #[test]
    fn plain_string_questions_are_accepted() {
        let parsed = parse_ask_questions(&json!({ "questions": ["Which file?", "Then what?"] }))
            .expect("parsed");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].question, "Which file?");
        assert!(parsed[0].options.is_empty());
        assert!(!parsed[0].multi_select);
    }

    #[test]
    fn object_questions_carry_options_and_multi_select() {
        let parsed = parse_ask_questions(&json!({
            "questions": [{
                "question": "Pick targets",
                "options": ["a", "b", " "],
                "multi_select": true
            }]
        }))
        .expect("parsed");
        assert_eq!(parsed[0].options, vec!["a", "b"]);
        assert!(parsed[0].multi_select);
    }

    #[test]
    fn empty_and_excess_questions_are_dropped_or_clamped() {
        let mut list: Vec<Value> = vec![json!(""), json!("   ")];
        for index in 0..10 {
            list.push(json!(format!("q{index}")));
        }
        let parsed = parse_ask_questions(&json!({ "questions": list })).expect("parsed");
        assert_eq!(parsed.len(), MAX_ASK_QUESTIONS);
        assert_eq!(parsed[0].question, "q0");
    }

    #[test]
    fn a_form_with_no_usable_question_is_a_hard_error() {
        let error = parse_ask_questions(&json!({ "questions": [" ", ""] }));
        assert!(matches!(error, Err(ToolError::InvalidInput(_))));
        let missing = parse_ask_questions(&json!({}));
        assert!(matches!(missing, Err(ToolError::InvalidInput(_))));
    }

    #[test]
    fn question_labels_are_clamped() {
        let long = "x".repeat(MAX_ASK_LABEL_CHARS * 2);
        let parsed = parse_ask_questions(&json!({ "questions": [long] })).expect("parsed");
        assert_eq!(
            parsed[0].question.chars().count(),
            MAX_ASK_LABEL_CHARS,
            "clamped labels keep their ellipsis within the budget"
        );
        assert!(parsed[0].question.ends_with('…'));
    }

    #[test]
    fn the_summary_counts_extra_questions() {
        let parsed =
            parse_ask_questions(&json!({ "questions": ["one", "two", "three"] })).expect("parsed");
        assert_eq!(ask_summary(&parsed), "one (+2)");
        assert_eq!(ask_summary(&parsed[..1]), "one");
        assert_eq!(ask_summary(&[]), "");
    }

    #[tokio::test]
    async fn executing_returns_the_questions_and_metadata() {
        let dir = tempfile::tempdir().expect("temp dir");
        let ctx = context(dir.path());
        let output = AskTool
            .execute(
                json!({
                    "header": "Setup",
                    "questions": [{ "question": "Which runtime?", "options": ["tokio", "async-std"] }]
                }),
                ToolPreparation::Ready,
                &ctx,
            )
            .await
            .expect("output");
        assert!(!output.is_error);
        assert!(output.content.contains("Setup"));
        assert!(output.content.contains("tokio"));
        let metadata = output.metadata.expect("metadata");
        assert_eq!(metadata["kind"], "ask");
        assert_eq!(metadata["questions"][0]["options"][1], "async-std");
    }

    #[tokio::test]
    async fn prepare_rejects_a_malformed_form_without_side_effects() {
        let dir = tempfile::tempdir().expect("temp dir");
        let ctx = context(dir.path());
        let result = AskTool.prepare(&json!({ "questions": "nope" }), &ctx).await;
        assert!(matches!(result, Err(ToolError::InvalidInput(_))));
    }
}
