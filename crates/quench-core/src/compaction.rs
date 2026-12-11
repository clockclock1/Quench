//! Context budgeting and history compaction.
//!
//! Long sessions eventually exceed the model's context window. Instead of failing the turn, the
//! runtime replaces the oldest complete turns with a structured summary produced by the model
//! itself, keeping the system prompt and the most recent turns verbatim.
//!
//! Splitting is only ever allowed on a `user` message boundary, so a tool call batch and its
//! results are never separated.

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::conversation::{Conversation, Message, Role};
use crate::error::LlmError;
use crate::llm::{LlmProvider, LlmRequest, LlmStreamEvent};

/// Number of most recent user turns kept verbatim by default.
pub const DEFAULT_KEEP_RECENT_TURNS: usize = 2;

/// Per-message overhead (role markers, separators) added to the character estimate.
const MESSAGE_OVERHEAD_TOKENS: u64 = 4;

/// Per-tool-call overhead added to the character estimate.
const TOOL_CALL_OVERHEAD_TOKENS: u64 = 8;

/// Number of characters of the summary exposed in [`CompactionOutcome::summary_preview`].
const PREVIEW_CHARS: usize = 160;

/// Prefix used for the synthetic summary message that replaces the dropped history.
pub const SUMMARY_PREFIX: &str = "[Conversation Summary]";

/// Assistant acknowledgement that follows the synthetic summary message.
pub const SUMMARY_ACK: &str = "Understood. Continuing from the compacted conversation summary.";

/// Estimated context usage of a transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct ContextBudget {
    /// Tokens the transcript is estimated to occupy.
    pub estimated_tokens: u64,
    /// Configured context window of the model.
    pub context_window_tokens: u32,
    /// Fraction of the window that is currently used (`estimated_tokens / context_window_tokens`).
    pub ratio: f32,
}

/// Rough token estimate of one message (`chars / 4` plus structural overhead).
pub fn estimate_message_tokens(message: &Message) -> u64 {
    let mut total = message.content.chars().count() as u64 / 4 + MESSAGE_OVERHEAD_TOKENS;
    if let Some(reasoning) = &message.reasoning_content {
        total += reasoning.chars().count() as u64 / 4;
    }
    for call in &message.tool_calls {
        total += call.name.chars().count() as u64 / 4
            + call.arguments.chars().count() as u64 / 4
            + TOOL_CALL_OVERHEAD_TOKENS;
    }
    total
}

/// Sum of [`estimate_message_tokens`] over `messages`.
fn estimate_messages(messages: &[Message]) -> u64 {
    messages.iter().map(estimate_message_tokens).sum()
}

/// Estimates how much of the context window the transcript already occupies.
///
/// When the provider reported usage for a prefix of `messages`, the reported prompt token count is
/// reused and only the messages appended after it are estimated. This keeps the estimate accurate
/// across turns without re-tokenizing the whole transcript.
pub fn estimate_context_budget(
    messages: &[Message],
    last_prompt_tokens: Option<(u32, usize)>,
    context_window_tokens: u32,
) -> ContextBudget {
    let estimated_tokens = match last_prompt_tokens {
        Some((tokens, reported_len)) if reported_len <= messages.len() => {
            let reported = u64::from(tokens);
            let appended = estimate_messages(&messages[reported_len..]);
            // Never report less than the messages we can actually see.
            reported.saturating_add(appended)
        }
        _ => estimate_messages(messages),
    };
    let window = u64::from(context_window_tokens.max(1));
    let ratio = (estimated_tokens as f64 / window as f64).min(1.0) as f32;
    ContextBudget {
        estimated_tokens,
        context_window_tokens,
        ratio,
    }
}

/// Finds the index where the transcript may be split so that `keep_recent_turns` user turns stay
/// verbatim.
///
/// `messages[0]` is the system prompt and is never dropped. Every user message starts a new turn
/// and every tool call batch plus its results lives between two user messages, so a split on a
/// user index can never separate a tool call from its result.
///
/// Returns `None` when there is nothing worth compacting.
pub fn find_safe_compaction_split(messages: &[Message], keep_recent_turns: usize) -> Option<usize> {
    if messages.len() < 2 || messages[0].role != Role::System {
        return None;
    }
    let user_indices: Vec<usize> = messages
        .iter()
        .enumerate()
        .skip(1)
        .filter(|(_, message)| message.role == Role::User)
        .map(|(index, _)| index)
        .collect();
    let keep = keep_recent_turns.max(1);
    if user_indices.len() <= keep {
        return None;
    }
    let split = user_indices[user_indices.len() - keep];
    // There must be real history between the system prompt and the split point.
    if split <= 1 {
        return None;
    }
    debug_assert_eq!(messages[split].role, Role::User);
    Some(split)
}

/// Result of compacting a conversation.
#[derive(Debug, Clone, PartialEq)]
pub struct CompactionOutcome {
    /// Summary of the dropped messages.
    pub summary: String,
    /// Short preview of the summary, suitable for an event.
    pub summary_preview: String,
    /// Messages kept verbatim after the summary.
    pub kept_messages: Vec<Message>,
    /// Number of messages before compaction.
    pub before_messages: usize,
    /// Number of messages after compaction.
    pub after_messages: usize,
    /// The compacted transcript, ready to replace the live conversation.
    pub compacted_conversation: Conversation,
}

/// Builds the summarization prompt from the dropped messages.
fn summary_prompt(messages: &[Message]) -> String {
    let mut transcript = String::new();
    for message in messages {
        match message.role {
            Role::System => continue,
            Role::User => {
                transcript.push_str("### User\n");
                transcript.push_str(&message.content);
                transcript.push_str("\n\n");
            }
            Role::Assistant => {
                transcript.push_str("### Assistant\n");
                if !message.content.trim().is_empty() {
                    transcript.push_str(&message.content);
                    transcript.push('\n');
                }
                for call in &message.tool_calls {
                    transcript.push_str(&format!(
                        "[tool call] {} {} {}\n",
                        call.id, call.name, call.arguments
                    ));
                }
                transcript.push('\n');
            }
            Role::Tool => {
                transcript.push_str("### Tool result");
                if let Some(name) = &message.name {
                    transcript.push_str(&format!(" ({name})"));
                }
                transcript.push('\n');
                transcript.push_str(&message.content);
                transcript.push_str("\n\n");
            }
        }
    }

    format!(
        "Summarize the following coding-session transcript so the work can continue without it.\n\
         Preserve, in compact bullet points:\n\
         - every file created, modified or deleted (full paths),\n\
         - key decisions and their rationale,\n\
         - constraints and conventions discovered,\n\
         - verification commands already run and their outcome,\n\
         - open issues and the next concrete step.\n\
         Do not invent details. Reply with the summary only.\n\n\
         {transcript}"
    )
}

/// Summarizes the older half of `conversation` and returns the compacted transcript.
///
/// Returns `Ok(None)` when the conversation is too short to compact.
pub async fn compact_conversation(
    conversation: &Conversation,
    llm: &dyn LlmProvider,
    model: &str,
    cancel: CancellationToken,
    keep_recent_turns: usize,
) -> Result<Option<CompactionOutcome>, LlmError> {
    let messages = conversation.messages();
    let Some(split) = find_safe_compaction_split(messages, keep_recent_turns) else {
        return Ok(None);
    };

    let prompt = summary_prompt(&messages[1..split]);
    let request = LlmRequest::new(model, vec![Message::user(prompt)], Vec::new());
    let (tx, mut rx) = mpsc::unbounded_channel::<LlmStreamEvent>();

    let stream = llm.stream(request, cancel.clone(), tx);
    tokio::pin!(stream);

    let mut summary = String::new();
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(LlmError::Cancelled),
            result = &mut stream => {
                result?;
                break;
            }
            event = rx.recv() => match event {
                None => break,
                Some(LlmStreamEvent::TextDelta(delta)) => summary.push_str(&delta),
                Some(LlmStreamEvent::Done) => break,
                Some(_) => {}
            },
        }
    }
    // Drain whatever the provider already pushed before the stream future resolved.
    while let Ok(event) = rx.try_recv() {
        if let LlmStreamEvent::TextDelta(delta) = event {
            summary.push_str(&delta);
        }
    }

    let summary = summary.trim().to_string();
    if summary.is_empty() {
        return Err(LlmError::Api(
            "the provider returned an empty compaction summary".to_string(),
        ));
    }

    let kept_messages: Vec<Message> = messages[split..].to_vec();
    let before_messages = messages.len();
    let mut compacted_conversation = Conversation::new(messages[0].content.clone());
    compacted_conversation.push(Message::user(format!("{SUMMARY_PREFIX}\n\n{summary}")));
    compacted_conversation.push(Message::assistant(SUMMARY_ACK, Vec::new()));
    for message in &kept_messages {
        compacted_conversation.push(message.clone());
    }
    let after_messages = compacted_conversation.len();
    let summary_preview: String = summary.chars().take(PREVIEW_CHARS).collect();

    Ok(Some(CompactionOutcome {
        summary,
        summary_preview,
        kept_messages,
        before_messages,
        after_messages,
        compacted_conversation,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::conversation::ToolCall;
    use async_trait::async_trait;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Provider that answers every request with a fixed summary.
    struct ScriptedLlm {
        reply: String,
        calls: Arc<AtomicUsize>,
    }

    impl ScriptedLlm {
        fn new(reply: impl Into<String>) -> (Self, Arc<AtomicUsize>) {
            let calls = Arc::new(AtomicUsize::new(0));
            (
                Self {
                    reply: reply.into(),
                    calls: Arc::clone(&calls),
                },
                calls,
            )
        }
    }

    #[async_trait]
    impl LlmProvider for ScriptedLlm {
        async fn stream(
            &self,
            _request: LlmRequest,
            _cancel: CancellationToken,
            sink: mpsc::UnboundedSender<LlmStreamEvent>,
        ) -> Result<(), LlmError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let _ = sink.send(LlmStreamEvent::TextDelta(self.reply.clone()));
            let _ = sink.send(LlmStreamEvent::Done);
            Ok(())
        }
    }

    fn conversation_with_turns(turns: usize) -> Conversation {
        let mut conversation = Conversation::new("system prompt");
        for turn in 0..turns {
            conversation.push(Message::user(format!("user turn {turn}")));
            let call = ToolCall::new(format!("call_{turn}"), "read_file", "{\"path\":\"a.txt\"}");
            conversation.push(Message::assistant("", vec![call.clone()]));
            conversation.push(Message::tool(&call, "file body"));
            conversation.push(Message::assistant("done", Vec::new()));
        }
        conversation
    }

    #[test]
    fn message_estimate_counts_content_and_tool_calls() {
        let plain = Message::user("a".repeat(400));
        assert_eq!(
            estimate_message_tokens(&plain),
            100 + MESSAGE_OVERHEAD_TOKENS
        );

        let call = ToolCall::new("c1", "read_file", "{\"path\":\"a.txt\"}");
        let with_call = Message::assistant("", vec![call]);
        assert!(estimate_message_tokens(&with_call) > MESSAGE_OVERHEAD_TOKENS);
    }

    #[test]
    fn budget_uses_reported_prompt_tokens_plus_appended_messages() {
        let messages = [
            Message::system("sys"),
            Message::user("a".repeat(400)),
            Message::assistant("b".repeat(400), Vec::new()),
        ];
        let reported = estimate_context_budget(&messages, Some((1_000, 2)), 10_000);
        let fresh = estimate_context_budget(&messages, None, 10_000);
        assert_eq!(fresh.estimated_tokens, estimate_messages(&messages));
        assert_eq!(
            reported.estimated_tokens,
            1_000 + estimate_message_tokens(&messages[2])
        );
        assert!(reported.estimated_tokens > 1_000);
        assert_eq!(reported.context_window_tokens, 10_000);
        assert!(reported.ratio > 0.0 && reported.ratio <= 1.0);
    }

    #[test]
    fn split_keeps_recent_turns_and_never_breaks_tool_pairs() {
        let conversation = conversation_with_turns(4);
        let messages = conversation.messages();
        let split = find_safe_compaction_split(messages, 2).expect("split expected");
        assert_eq!(messages[split].role, Role::User);
        assert!(split > 1);
        // Everything after the split must contain exactly the two most recent turns.
        let kept_users = messages[split..]
            .iter()
            .filter(|message| message.role == Role::User)
            .count();
        assert_eq!(kept_users, 2);
        // The dropped history must end right before a user message.
        assert_eq!(messages[split - 1].role, Role::Assistant);
    }

    #[test]
    fn split_is_none_when_history_is_too_short() {
        let conversation = conversation_with_turns(1);
        assert_eq!(find_safe_compaction_split(conversation.messages(), 2), None);
        assert_eq!(find_safe_compaction_split(&[], 2), None);
        assert_eq!(
            find_safe_compaction_split(&[Message::user("only")], 2),
            None,
            "a transcript without a system prompt is never split"
        );
    }

    #[test]
    fn compaction_rebuilds_the_transcript() {
        let conversation = conversation_with_turns(3);
        let (llm, calls) = ScriptedLlm::new("Summary of earlier work.");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let outcome = runtime
            .block_on(compact_conversation(
                &conversation,
                &llm,
                "test-model",
                CancellationToken::new(),
                2,
            ))
            .expect("compaction succeeds")
            .expect("compaction is possible");

        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(outcome.before_messages, conversation.len());
        let messages = outcome.compacted_conversation.messages();
        assert_eq!(messages[0].role, Role::System);
        assert_eq!(messages[0].content, "system prompt");
        assert!(messages[1].content.starts_with(SUMMARY_PREFIX));
        assert!(messages[1].content.contains("Summary of earlier work."));
        assert_eq!(messages[2].content, SUMMARY_ACK);
        assert_eq!(outcome.after_messages, messages.len());
        assert!(outcome.after_messages < outcome.before_messages);
        assert_eq!(outcome.kept_messages.len(), messages.len() - 3);
        assert!(outcome.summary_preview.contains("Summary of earlier work."));
    }

    #[test]
    fn compaction_is_a_no_op_for_short_conversations() {
        let conversation = conversation_with_turns(1);
        let (llm, calls) = ScriptedLlm::new("unused");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let outcome = runtime
            .block_on(compact_conversation(
                &conversation,
                &llm,
                "test-model",
                CancellationToken::new(),
                2,
            ))
            .expect("no error");
        assert!(outcome.is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 0, "the model is never called");
    }

    #[test]
    fn empty_summary_is_rejected() {
        let conversation = conversation_with_turns(3);
        let (llm, _) = ScriptedLlm::new("   ");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let result = runtime.block_on(compact_conversation(
            &conversation,
            &llm,
            "test-model",
            CancellationToken::new(),
            2,
        ));
        assert!(matches!(result, Err(LlmError::Api(_))));
    }
}
