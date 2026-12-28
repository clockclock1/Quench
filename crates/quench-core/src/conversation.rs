//! Conversation history and its OpenAI chat-completions projection.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Role of one message in the transcript.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// System prompt.
    System,
    /// User message.
    User,
    /// Assistant message (may carry tool calls).
    Assistant,
    /// Tool result.
    Tool,
}

/// One tool call requested by the assistant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    /// Provider-assigned identifier echoed back with the result.
    pub id: String,
    /// Tool name.
    pub name: String,
    /// Raw JSON argument string exactly as the provider emitted it.
    pub arguments: String,
}

impl ToolCall {
    /// Builds a tool call.
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        arguments: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            arguments: arguments.into(),
        }
    }

    /// Parses [`ToolCall::arguments`] into a JSON object, falling back to a JSON string value.
    pub fn arguments_value(&self) -> Value {
        match serde_json::from_str::<Value>(&self.arguments) {
            Ok(value @ Value::Object(_)) => value,
            Ok(other) => json!({ "value": other }),
            Err(_) => json!({ "raw": self.arguments }),
        }
    }
}

/// Opaque, provider-native continuation for the active runtime only.
/// Never serialized into portable transcripts or shown as assistant text.
#[derive(Clone, PartialEq)]
pub struct ProviderContinuation {
    /// Wire family that supplied the continuation.
    pub provider: String,
    /// Exact model identifier the provider was asked to run.
    pub model: String,
    /// Exact normalized API route, without credentials.
    pub endpoint: String,
    /// Ordered provider-native input items for the next round.
    pub items: Vec<Value>,
}

impl std::fmt::Debug for ProviderContinuation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderContinuation")
            .field("provider", &self.provider)
            .field("item_count", &self.items.len())
            .finish_non_exhaustive()
    }
}

/// One entry of the transcript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// Who authored the message.
    pub role: Role,
    /// Text body; empty for assistant messages that only call tools.
    pub content: String,
    /// Tool calls emitted by an assistant message.
    pub tool_calls: Vec<ToolCall>,
    /// Hidden reasoning emitted by a thinking model for this assistant message.
    ///
    /// Only echoed back to the provider for assistant messages that carry tool calls; other
    /// roles and reasoning-free messages omit the key entirely.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    /// Opaque provider-only state for same-route follow-up requests in memory.
    #[serde(skip)]
    pub provider_continuation: Option<ProviderContinuation>,
    /// For tool messages: the call they answer.
    pub tool_call_id: Option<String>,
    /// For tool messages: the tool name.
    pub name: Option<String>,
    /// Inline images as `data:` URLs. User attachments appear in saved history.
    /// Native screenshot observations exist only on ephemeral provider-request tool
    /// messages and are never persisted as user input.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<String>,
}

impl Message {
    /// System prompt message.
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: content.into(),
            tool_calls: Vec::new(),
            reasoning_content: None,
            provider_continuation: None,
            tool_call_id: None,
            name: None,
            images: Vec::new(),
        }
    }

    /// Plain user message.
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            tool_calls: Vec::new(),
            reasoning_content: None,
            provider_continuation: None,
            tool_call_id: None,
            name: None,
            images: Vec::new(),
        }
    }

    /// User message carrying inline images as `data:` URLs alongside its text.
    pub fn user_with_images(content: impl Into<String>, images: Vec<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            tool_calls: Vec::new(),
            reasoning_content: None,
            provider_continuation: None,
            tool_call_id: None,
            name: None,
            images,
        }
    }

    /// Assistant message, optionally with tool calls.
    pub fn assistant(content: impl Into<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            tool_calls,
            reasoning_content: None,
            provider_continuation: None,
            tool_call_id: None,
            name: None,
            images: Vec::new(),
        }
    }

    /// Assistant message that also carries the model's hidden reasoning.
    ///
    /// `reasoning_content` is stored verbatim and only replayed to the provider when the message
    /// has tool calls, which is what thinking models require for multi-turn tool use.
    pub fn assistant_with_reasoning(
        content: impl Into<String>,
        reasoning_content: Option<String>,
        tool_calls: Vec<ToolCall>,
    ) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            tool_calls,
            reasoning_content,
            provider_continuation: None,
            tool_call_id: None,
            name: None,
            images: Vec::new(),
        }
    }

    /// Carries forward opaque provider state without persisting it as transcript data.
    pub fn with_provider_continuation(mut self, value: Option<ProviderContinuation>) -> Self {
        self.provider_continuation = value;
        self
    }

    /// Tool result message answering `call`.
    pub fn tool(call: &ToolCall, content: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            tool_calls: Vec::new(),
            reasoning_content: None,
            provider_continuation: None,
            tool_call_id: Some(call.id.clone()),
            name: Some(call.name.clone()),
            images: Vec::new(),
        }
    }

    /// Projects the message into the OpenAI chat-completions wire format.
    pub fn to_openai(&self) -> Value {
        match self.role {
            Role::System => json!({ "role": "system", "content": self.content }),
            Role::User => {
                if self.images.is_empty() {
                    json!({ "role": "user", "content": self.content })
                } else {
                    let mut parts: Vec<Value> = Vec::with_capacity(self.images.len() + 1);
                    if !self.content.is_empty() {
                        parts.push(json!({ "type": "text", "text": self.content }));
                    }
                    for image in &self.images {
                        parts.push(json!({
                            "type": "image_url",
                            "image_url": { "url": image },
                        }));
                    }
                    json!({ "role": "user", "content": parts })
                }
            }
            Role::Assistant => {
                let mut value = json!({ "role": "assistant", "content": self.content });
                if !self.tool_calls.is_empty() {
                    let calls: Vec<Value> = self
                        .tool_calls
                        .iter()
                        .map(|call| {
                            json!({
                                "id": call.id,
                                "type": "function",
                                "function": { "name": call.name, "arguments": call.arguments },
                            })
                        })
                        .collect();
                    value["tool_calls"] = Value::Array(calls);
                    if let Some(reasoning) = &self.reasoning_content {
                        if !reasoning.is_empty() {
                            value["reasoning_content"] = Value::String(reasoning.clone());
                        }
                    }
                }
                value
            }
            Role::Tool => {
                let content = if self.images.is_empty() {
                    Value::String(self.content.clone())
                } else {
                    let mut parts: Vec<Value> = Vec::with_capacity(self.images.len() + 1);
                    if !self.content.is_empty() {
                        parts.push(json!({ "type": "text", "text": self.content }));
                    }
                    for image in &self.images {
                        parts.push(json!({
                            "type": "image_url",
                            "image_url": { "url": image },
                        }));
                    }
                    Value::Array(parts)
                };
                let mut value = json!({ "role": "tool", "content": content });
                if let Some(id) = &self.tool_call_id {
                    value["tool_call_id"] = Value::String(id.clone());
                }
                value
            }
        }
    }

    /// Short one-line description used in logs and errors.
    pub fn summary(&self) -> String {
        let mut text: String = self.content.chars().take(60).collect();
        if self.content.chars().count() > 60 {
            text.push('…');
        }
        format!("{:?}: {}", self.role, text.replace('\n', " "))
    }
}

/// Ordered transcript of one session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Conversation {
    messages: Vec<Message>,
}

impl Conversation {
    /// Creates a conversation seeded with a system prompt.
    pub fn new(system_prompt: impl Into<String>) -> Self {
        Self {
            messages: vec![Message::system(system_prompt)],
        }
    }

    /// Rebuilds a conversation from an existing message list.
    ///
    /// Used by context compaction to wrap a snapshot before summarizing it.
    pub fn from_messages(messages: Vec<Message>) -> Self {
        Self { messages }
    }

    /// All messages, oldest first.
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// Number of messages.
    pub fn len(&self) -> usize {
        self.messages.len()
    }

    /// Whether the transcript is empty (it never is once a system prompt exists).
    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    /// Appends a message.
    pub fn push(&mut self, message: Message) {
        self.messages.push(message);
    }

    /// Drops every message beyond `len`, keeping the prefix intact.
    pub fn truncate_to(&mut self, len: usize) {
        if len < self.messages.len() {
            self.messages.truncate(len);
        }
    }

    /// Replaces the system prompt, keeping the rest of the transcript.
    pub fn set_system_prompt(&mut self, prompt: impl Into<String>) {
        match self.messages.first_mut() {
            Some(first) if first.role == Role::System => first.content = prompt.into(),
            _ => self.messages.insert(0, Message::system(prompt)),
        }
    }

    /// Clone of the whole transcript.
    pub fn snapshot(&self) -> Vec<Message> {
        self.messages.clone()
    }

    /// Projection into the OpenAI `messages` array.
    pub fn to_openai(&self) -> Vec<Value> {
        self.messages.iter().map(Message::to_openai).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_call_arguments_fall_back_gracefully() {
        let parsed = ToolCall::new("c1", "read_file", r#"{"path":"a.txt"}"#);
        assert_eq!(parsed.arguments_value()["path"], json!("a.txt"));

        let broken = ToolCall::new("c2", "read_file", "{not json");
        assert_eq!(broken.arguments_value()["raw"], json!("{not json"));
    }

    #[test]
    fn assistant_tool_call_projection_matches_openai() {
        let call = ToolCall::new("call_1", "edit_file", "{}");
        let message = Message::assistant("", vec![call]);
        let value = message.to_openai();
        assert_eq!(value["role"], json!("assistant"));
        assert_eq!(value["tool_calls"][0]["type"], json!("function"));
        assert_eq!(
            value["tool_calls"][0]["function"]["name"],
            json!("edit_file")
        );
        assert_eq!(value["tool_calls"][0]["id"], json!("call_1"));
    }

    #[test]
    fn assistant_with_reasoning_projects_reasoning_only_with_tool_calls() {
        let call = ToolCall::new("call_1", "read_file", "{}");
        let with_calls = Message::assistant_with_reasoning(
            "",
            Some("checking the file first".to_string()),
            vec![call],
        );
        let value = with_calls.to_openai();
        assert_eq!(value["role"], json!("assistant"));
        assert_eq!(value["reasoning_content"], json!("checking the file first"));
        assert_eq!(value["tool_calls"][0]["id"], json!("call_1"));

        let without_calls = Message::assistant_with_reasoning(
            "done",
            Some("thought that must be dropped".to_string()),
            Vec::new(),
        );
        let value = without_calls.to_openai();
        assert!(
            value.get("reasoning_content").is_none(),
            "reasoning must not be sent for assistant messages without tool calls"
        );

        let no_reasoning = Message::assistant_with_reasoning(
            "",
            None,
            vec![ToolCall::new("call_2", "read_file", "{}")],
        );
        let value = no_reasoning.to_openai();
        assert!(
            value.get("reasoning_content").is_none(),
            "absent reasoning must not add the key"
        );
    }

    #[test]
    fn tool_message_carries_call_id() {
        let call = ToolCall::new("call_9", "read_file", "{}");
        let value = Message::tool(&call, "hello").to_openai();
        assert_eq!(value["role"], json!("tool"));
        assert_eq!(value["tool_call_id"], json!("call_9"));
        assert_eq!(value["content"], json!("hello"));
    }

    #[test]
    fn truncate_to_keeps_prefix() {
        let mut conversation = Conversation::new("sys");
        conversation.push(Message::user("hi"));
        conversation.push(Message::assistant("hello", Vec::new()));
        assert_eq!(conversation.len(), 3);
        conversation.truncate_to(2);
        assert_eq!(conversation.len(), 2);
        assert_eq!(conversation.messages()[1].content, "hi");
        conversation.truncate_to(99);
        assert_eq!(conversation.len(), 2);
    }

    #[test]
    fn openai_projection_preserves_order() {
        let mut conversation = Conversation::new("sys");
        conversation.push(Message::user("u1"));
        conversation.push(Message::assistant("a1", Vec::new()));
        let projected = conversation.to_openai();
        assert_eq!(projected.len(), 3);
        assert_eq!(projected[0]["role"], json!("system"));
        assert_eq!(projected[1]["role"], json!("user"));
        assert_eq!(projected[2]["role"], json!("assistant"));
    }

    #[test]
    fn user_images_project_as_content_parts() {
        let message = Message::user_with_images(
            "what is this",
            vec!["data:image/png;base64,AAA".to_string()],
        );
        let value = message.to_openai();
        assert_eq!(value["role"], json!("user"));
        let parts = value["content"].as_array().expect("content must be parts");
        assert_eq!(parts.len(), 2, "text part plus one image part");
        assert_eq!(parts[0]["type"], json!("text"));
        assert_eq!(parts[0]["text"], json!("what is this"));
        assert_eq!(parts[1]["type"], json!("image_url"));
        assert_eq!(
            parts[1]["image_url"]["url"],
            json!("data:image/png;base64,AAA")
        );
    }

    #[test]
    fn image_only_message_omits_the_empty_text_part() {
        let message = Message::user_with_images("", vec!["data:image/png;base64,BBB".to_string()]);
        let value = message.to_openai();
        let parts = value["content"].as_array().expect("content must be parts");
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0]["type"], json!("image_url"));
    }

    #[test]
    fn text_only_user_message_stays_a_plain_string() {
        let value = Message::user("just text").to_openai();
        assert_eq!(value["content"], json!("just text"));
    }

    #[test]
    fn images_are_skipped_when_empty_on_the_wire() {
        let message = Message::user("hi");
        assert!(message.images.is_empty());
        let serialized = serde_json::to_value(&message).expect("serialize");
        assert!(
            serialized.get("images").is_none(),
            "empty image list must not appear in the transcript"
        );
    }

    #[test]
    fn tool_images_project_as_content_parts_and_plain_string_when_empty() {
        let c1 = ToolCall::new("call-1", "screenshot", "{}");
        let plain = Message::tool(&c1, "saved ok").to_openai();
        assert_eq!(plain["content"], json!("saved ok"));
        assert_eq!(plain["tool_call_id"], json!("call-1"));

        let c2 = ToolCall::new("call-2", "screenshot", "{}");
        let mut with_img = Message::tool(&c2, "saved ok");
        with_img.images.push("data:image/png;base64,CCC".into());
        let wire = with_img.to_openai();
        assert_eq!(wire["role"], json!("tool"));
        assert_eq!(wire["tool_call_id"], json!("call-2"));
        let parts = wire["content"].as_array().expect("content must be parts");
        assert_eq!(parts.len(), 2);
        assert_eq!(parts[0], json!({ "type": "text", "text": "saved ok" }));
        assert_eq!(
            parts[1],
            json!({
                "type": "image_url",
                "image_url": { "url": "data:image/png;base64,CCC" },
            })
        );
    }
}
