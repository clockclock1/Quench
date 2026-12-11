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
    /// For tool messages: the call they answer.
    pub tool_call_id: Option<String>,
    /// For tool messages: the tool name.
    pub name: Option<String>,
}

impl Message {
    /// System prompt message.
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: content.into(),
            tool_calls: Vec::new(),
            reasoning_content: None,
            tool_call_id: None,
            name: None,
        }
    }

    /// User message.
    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            tool_calls: Vec::new(),
            reasoning_content: None,
            tool_call_id: None,
            name: None,
        }
    }

    /// Assistant message, optionally with tool calls.
    pub fn assistant(content: impl Into<String>, tool_calls: Vec<ToolCall>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            tool_calls,
            reasoning_content: None,
            tool_call_id: None,
            name: None,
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
            tool_call_id: None,
            name: None,
        }
    }

    /// Tool result message answering `call`.
    pub fn tool(call: &ToolCall, content: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            tool_calls: Vec::new(),
            reasoning_content: None,
            tool_call_id: Some(call.id.clone()),
            name: Some(call.name.clone()),
        }
    }

    /// Projects the message into the OpenAI chat-completions wire format.
    pub fn to_openai(&self) -> Value {
        match self.role {
            Role::System => json!({ "role": "system", "content": self.content }),
            Role::User => json!({ "role": "user", "content": self.content }),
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
                let mut value = json!({ "role": "tool", "content": self.content });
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
}
