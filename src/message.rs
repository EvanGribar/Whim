//! Chat message types in OpenAI-compatible wire format.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::image::Image;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionCall {
    pub name: String,
    /// Raw JSON argument text exactly as the model produced it.
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallMsg {
    pub id: String,
    #[serde(rename = "type", default = "function_type")]
    pub kind: String,
    pub function: FunctionCall,
}

fn function_type() -> String {
    "function".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Message {
    pub role: Role,
    /// `null` is meaningful for assistant messages that only carry tool calls.
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tool_calls: Vec<ToolCallMsg>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    /// Reasoning that led to these tool calls, sent back while the task runs.
    #[serde(flatten)]
    pub reasoning: Option<Reasoning>,
    /// Images sent with this user message. The provider turns them into
    /// content parts; this field itself never reaches a server.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Image>,
}

/// Reasoning text under the field name the provider used for it, so it can be
/// returned the same way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reasoning {
    /// llama.cpp and DeepSeek-style servers.
    #[serde(rename = "reasoning_content")]
    Content(String),
    /// vLLM, Ollama and OpenRouter.
    #[serde(rename = "reasoning")]
    Plain(String),
    /// The Responses API's encrypted reasoning items, as a JSON array. Never
    /// sent to a chat-completions server.
    #[serde(rename = "reasoning_items")]
    Items(String),
}

impl Reasoning {
    pub fn text(&self) -> &str {
        match self {
            Reasoning::Content(t) | Reasoning::Plain(t) | Reasoning::Items(t) => t,
        }
    }

    pub fn map(&self, f: impl FnOnce(&str) -> String) -> Self {
        match self {
            Reasoning::Content(t) => Reasoning::Content(f(t)),
            Reasoning::Plain(t) => Reasoning::Plain(f(t)),
            // Ciphertext: editing it would make the server refuse the request.
            Reasoning::Items(t) => Reasoning::Items(t.clone()),
        }
    }
}

impl Message {
    pub fn system(text: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: Some(text.into()),
            tool_calls: vec![],
            tool_call_id: None,
            reasoning: None,
            images: vec![],
        }
    }
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: Some(text.into()),
            tool_calls: vec![],
            tool_call_id: None,
            reasoning: None,
            images: vec![],
        }
    }
    pub fn assistant(text: Option<String>, tool_calls: Vec<ToolCallMsg>) -> Self {
        Self {
            role: Role::Assistant,
            content: text,
            tool_calls,
            tool_call_id: None,
            reasoning: None,
            images: vec![],
        }
    }
    pub fn tool(id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: Some(text.into()),
            tool_calls: vec![],
            tool_call_id: Some(id.into()),
            reasoning: None,
            images: vec![],
        }
    }
}

/// A tool call parsed from a model response.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// Parsed arguments (always a JSON object when `parse_error` is None).
    pub arguments: Value,
    pub raw_arguments: String,
    /// Set when the model's argument text was not a JSON object.
    pub parse_error: Option<String>,
}

impl ToolCall {
    /// Build a call from raw argument text, recording (not hiding) parse failures.
    pub fn from_raw(id: impl Into<String>, name: impl Into<String>, raw: &str) -> Self {
        let trimmed = raw.trim();
        let (arguments, parse_error) = if trimmed.is_empty() {
            (Value::Object(Default::default()), None)
        } else {
            match serde_json::from_str::<Value>(trimmed) {
                Ok(v @ Value::Object(_)) => (v, None),
                Ok(other) => (
                    Value::Object(Default::default()),
                    Some(format!(
                        "arguments must be a JSON object, got {}",
                        json_kind(&other)
                    )),
                ),
                Err(e) => (
                    Value::Object(Default::default()),
                    Some(format!("arguments are not valid JSON: {e}")),
                ),
            }
        };
        Self {
            id: id.into(),
            name: name.into(),
            arguments,
            raw_arguments: raw.to_string(),
            parse_error,
        }
    }

    /// Build a call from already-structured arguments (tests, scripted providers).
    pub fn new(id: impl Into<String>, name: impl Into<String>, arguments: Value) -> Self {
        let raw = serde_json::to_string(&arguments).unwrap_or_default();
        Self::from_raw(id, name, &raw)
    }

    /// The call as it is replayed in the conversation history. Arguments that
    /// failed to parse are replayed as `{}`: servers such as llama.cpp parse
    /// the history and reject the whole request (HTTP 500) when an earlier
    /// call's arguments are not valid JSON. The tool result already tells the
    /// model what was wrong.
    pub fn to_msg(&self) -> ToolCallMsg {
        let arguments = if self.raw_arguments.trim().is_empty() || self.parse_error.is_some() {
            "{}".to_string()
        } else {
            self.raw_arguments.clone()
        };
        ToolCallMsg {
            id: self.id.clone(),
            kind: function_type(),
            function: FunctionCall {
                name: self.name.clone(),
                arguments,
            },
        }
    }
}

pub fn json_kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unparseable_arguments_replay_as_empty_object() {
        let tc = ToolCall::from_raw("c1", "write", r#"{"path": "a", "content": "cut"#);
        assert!(tc.parse_error.is_some());
        assert_eq!(tc.raw_arguments, r#"{"path": "a", "content": "cut"#);
        assert_eq!(tc.to_msg().function.arguments, "{}");

        let ws = ToolCall::from_raw("c_ws", "read", "   \n\t  ");
        assert!(ws.parse_error.is_none());
        assert_eq!(ws.raw_arguments, "   \n\t  ");
        assert_eq!(ws.to_msg().function.arguments, "{}");

        let ok = ToolCall::from_raw("c2", "read", r#"{"path": "a"}"#);
        assert_eq!(ok.to_msg().function.arguments, r#"{"path": "a"}"#);
    }

    #[test]
    fn reasoning_goes_back_under_the_field_it_came_from() {
        let mut m = Message::assistant(None, vec![]);
        assert!(!serde_json::to_string(&m).unwrap().contains("reasoning"));
        for (r, field) in [
            (Reasoning::Content("why".into()), "reasoning_content"),
            (Reasoning::Plain("why".into()), "reasoning"),
        ] {
            m.reasoning = Some(r);
            let v = serde_json::to_value(&m).unwrap();
            assert_eq!(v[field], "why");
            assert_eq!(serde_json::from_value::<Message>(v).unwrap(), m);
        }
    }

    #[test]
    fn wire_format() {
        let m = Message::assistant(
            None,
            vec![ToolCall::new("c1", "read", json!({"path": "a"})).to_msg()],
        );
        let v = serde_json::to_value(&m).unwrap();
        assert_eq!(v["content"], Value::Null);
        assert_eq!(v["tool_calls"][0]["type"], "function");
        assert_eq!(
            v["tool_calls"][0]["function"]["arguments"],
            "{\"path\":\"a\"}"
        );
        let t = serde_json::to_value(Message::tool("c1", "ok")).unwrap();
        assert_eq!(
            t,
            json!({"role": "tool", "content": "ok", "tool_call_id": "c1"})
        );
    }

    #[test]
    fn parse_errors_are_kept() {
        assert!(
            ToolCall::from_raw("a", "read", "{\"path\": ")
                .parse_error
                .is_some()
        );
        assert!(
            ToolCall::from_raw("a", "read", "[1,2]")
                .parse_error
                .is_some()
        );
        assert!(ToolCall::from_raw("a", "read", "").parse_error.is_none());
    }
}
