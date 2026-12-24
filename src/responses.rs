//! The OpenAI Responses API, as used with a ChatGPT plan: request bodies built
//! from Whim's chat-style messages, and streamed events assembled back into a
//! [`ModelResponse`].
//!
//! Plan usage requires `store: false` and `stream: true`, so the whole history
//! is sent each time, including the encrypted reasoning items that came with
//! earlier tool calls. It refuses `temperature`, `max_output_tokens` and most
//! other tuning parameters, and takes function tools inside a namespace.

use serde_json::{Value, json};

use crate::message::ToolCall;
use crate::message::{Message, Reasoning, Role};
use crate::provider::{MAX_ID_BYTES, MAX_NAME_BYTES, MAX_TOOL_CALLS, ModelResponse};
use crate::provider::{Progress, ProviderError, Usage};
use crate::repetition::{Loop, RepetitionDetector};
use crate::text;

/// The namespace Whim's tools are declared in.
const NAMESPACE: &str = "whim";

/// The request body for `POST /responses`.
pub(crate) fn build_payload(
    model: &str,
    effort: Option<&str>,
    messages: &[Message],
    tools: &[Value],
) -> Value {
    let mut instructions = "";
    let mut input = Vec::new();
    for (i, m) in messages.iter().enumerate() {
        let text = m.content.as_deref().unwrap_or("");
        match m.role {
            Role::System if i == 0 => instructions = text,
            // Explicit system items are refused.
            Role::System => input.push(json!({"role": "developer", "content": text})),
            Role::User if m.images.is_empty() => {
                input.push(json!({"role": "user", "content": text}));
            }
            Role::User => {
                let mut parts = vec![json!({"type": "input_text", "text": text})];
                parts.extend(m.images.iter().map(|image| {
                    json!({"type": "input_image", "image_url": image.part()["image_url"]["url"]})
                }));
                input.push(json!({"role": "user", "content": parts}));
            }
            Role::Assistant => {
                if let Some(Reasoning::Items(items)) = &m.reasoning
                    && let Ok(items) = serde_json::from_str::<Vec<Value>>(items)
                {
                    input.extend(items);
                }
                if !text.is_empty() {
                    input.push(json!({"role": "assistant", "content": text}));
                }
                for call in &m.tool_calls {
                    input.push(json!({
                        "type": "function_call",
                        "call_id": call.id,
                        "namespace": NAMESPACE,
                        "name": call.function.name,
                        "arguments": call.function.arguments,
                    }));
                }
            }
            Role::Tool => input.push(json!({
                "type": "function_call_output",
                "call_id": m.tool_call_id,
                "output": text,
            })),
        }
    }
    let mut payload = json!({
        "model": model,
        "instructions": instructions,
        "input": input,
        "store": false,
        "stream": true,
        "include": ["reasoning.encrypted_content"],
    });
    if !tools.is_empty() {
        // Chat-completions schemas nest under "function"; this API does not.
        let functions: Vec<Value> = tools
            .iter()
            .map(|t| {
                let f = t.get("function").unwrap_or(t);
                json!({
                    "type": "function",
                    "name": f["name"],
                    "description": f["description"],
                    "parameters": f["parameters"],
                    "strict": false,
                })
            })
            .collect();
        payload["tools"] = json!([{
            "type": "namespace",
            "name": NAMESPACE,
            "description": "Tools for working in the user's workspace.",
            "tools": functions,
        }]);
        payload["tool_choice"] = json!("auto");
    }
    if let Some(effort) = effort {
        payload["reasoning"] = json!({"effort": effort});
    }
    payload
}

/// An error the API reported inside the stream, under its HTTP-like status.
fn stream_error(error: &Value) -> ProviderError {
    let code = error["code"].as_str().unwrap_or("");
    let message = error["message"].as_str().unwrap_or("the request failed");
    let status = match code {
        "subscription_sharing_usage_limit_exceeded" | "rate_limit_exceeded" => 429,
        "subscription_sharing_usage_unavailable"
        | "subscription_sharing_user_unavailable"
        | "server_is_overloaded" => 503,
        "subscription_sharing_user_not_eligible" => 403,
        "context_length_exceeded" | "subscription_sharing_unsupported_capability" => 400,
        _ => 500,
    };
    ProviderError::Http {
        status,
        detail: text::clip(&format!("{code}: {message}"), 500),
    }
}

/// Incrementally assembles the events of one streamed response.
#[derive(Debug, Default)]
pub(crate) struct Assembler {
    content: String,
    calls: Vec<ToolCall>,
    reasoning_items: Vec<Value>,
    usage: Usage,
    /// Set by the event that ends a successful or cut-off response.
    finish_reason: Option<&'static str>,
    max_bytes: usize,
    bytes: usize,
    tool_bytes: usize,
    repeat_content: RepetitionDetector,
    repeat_args: RepetitionDetector,
}

impl Assembler {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            max_bytes,
            ..Default::default()
        }
    }

    pub fn is_complete(&self) -> bool {
        self.finish_reason.is_some()
    }

    pub fn progress(&self) -> Progress {
        Progress {
            reasoning_bytes: 0,
            tool_bytes: self.tool_bytes,
        }
    }

    pub fn repetition(&self) -> Option<Loop> {
        self.repeat_content.hit().or(self.repeat_args.hit())
    }

    fn count(&mut self, bytes: usize) -> Result<(), ProviderError> {
        self.bytes += bytes;
        if self.max_bytes > 0 && self.bytes > self.max_bytes {
            return Err(ProviderError::Malformed(format!(
                "streamed response exceeded {} bytes",
                self.max_bytes
            )));
        }
        Ok(())
    }

    /// Feed one event; returns the answer text to display, if any.
    pub fn feed(&mut self, event: &Value) -> Result<Option<String>, ProviderError> {
        let delta = || event["delta"].as_str().unwrap_or("");
        match event["type"].as_str().unwrap_or("") {
            "response.output_text.delta" | "response.refusal.delta" => {
                let delta = delta();
                self.count(delta.len())?;
                self.repeat_content.push(delta);
                self.content.push_str(delta);
                return Ok((!delta.is_empty()).then(|| delta.to_string()));
            }
            "response.function_call_arguments.delta" => {
                let delta = delta();
                self.count(delta.len())?;
                self.tool_bytes += delta.len();
                self.repeat_args.push(delta);
            }
            "response.output_item.done" => self.item(&event["item"])?,
            "response.completed" => {
                self.read_usage(&event["response"]["usage"]);
                self.finish_reason = Some(if self.calls.is_empty() {
                    "stop"
                } else {
                    "tool_calls"
                });
            }
            "response.incomplete" => {
                self.read_usage(&event["response"]["usage"]);
                let reason = &event["response"]["incomplete_details"]["reason"];
                if reason != "max_output_tokens" {
                    return Err(ProviderError::Malformed(format!(
                        "the response was cut short: {reason}"
                    )));
                }
                self.finish_reason = Some("length");
            }
            "response.failed" => return Err(stream_error(&event["response"]["error"])),
            "error" => {
                let error = event.get("error").unwrap_or(event);
                return Err(stream_error(error));
            }
            _ => {}
        }
        Ok(None)
    }

    fn item(&mut self, item: &Value) -> Result<(), ProviderError> {
        match item["type"].as_str() {
            Some("reasoning") if item["encrypted_content"].is_string() => {
                self.count(item.to_string().len())?;
                self.reasoning_items.push(item.clone());
            }
            Some("function_call") => {
                if self.calls.len() >= MAX_TOOL_CALLS {
                    return Err(ProviderError::Malformed(format!(
                        "more than {MAX_TOOL_CALLS} tool calls in one response"
                    )));
                }
                let id = item["call_id"].as_str().unwrap_or("");
                let name = item["name"].as_str().unwrap_or("").trim();
                let name = name.strip_prefix("whim.").unwrap_or(name);
                if id.is_empty() || id.len() > MAX_ID_BYTES {
                    return Err(ProviderError::Malformed("bad tool call id".into()));
                }
                if name.is_empty() || name.len() > MAX_NAME_BYTES {
                    return Err(ProviderError::Malformed("bad tool name".into()));
                }
                let arguments = item["arguments"].as_str().unwrap_or("");
                // Already counted if it arrived as deltas.
                if self.tool_bytes == 0 {
                    self.count(arguments.len())?;
                }
                self.calls.push(ToolCall::from_raw(id, name, arguments));
            }
            _ => {}
        }
        Ok(())
    }

    fn read_usage(&mut self, usage: &Value) {
        let n = |v: &Value| v.as_u64().unwrap_or(0);
        self.usage = Usage {
            prompt_tokens: n(&usage["input_tokens"]),
            completion_tokens: n(&usage["output_tokens"]),
            cache_n: n(&usage["input_tokens_details"]["cached_tokens"]),
            prompt_n: 0,
        };
    }

    pub fn finish(self) -> ModelResponse {
        let reasoning_items = if self.reasoning_items.is_empty() {
            String::new()
        } else {
            Value::Array(self.reasoning_items).to_string()
        };
        ModelResponse {
            content: self.content,
            tool_calls: self.calls,
            usage: self.usage,
            finish_reason: self.finish_reason.unwrap_or("stop").to_string(),
            reasoning_items,
            ..Default::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::Message;

    #[test]
    fn history_becomes_input_items() {
        let mut call =
            Message::assistant(None, vec![ToolCall::from_raw("c1", "read", "{}").to_msg()]);
        call.reasoning = Some(Reasoning::Items(
            r#"[{"type":"reasoning","encrypted_content":"x"}]"#.into(),
        ));
        let messages = [
            Message::system("rules"),
            Message::user("hi"),
            call,
            Message::tool("c1", "body"),
            Message::system("note"),
        ];
        let tools = [json!({"type": "function", "function": {
            "name": "read", "description": "Read", "parameters": {"type": "object"}}})];
        let p = build_payload("m", Some("low"), &messages, &tools);
        assert_eq!(p["instructions"], "rules");
        assert_eq!(p["store"], false);
        assert_eq!(p["stream"], true);
        assert_eq!(p["reasoning"]["effort"], "low");
        assert!(p.get("temperature").is_none() && p.get("max_output_tokens").is_none());
        let kinds: Vec<&str> = p["input"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["type"].as_str().or(i["role"].as_str()).unwrap())
            .collect();
        assert_eq!(
            kinds,
            [
                "user",
                "reasoning",
                "function_call",
                "function_call_output",
                "developer"
            ]
        );
        assert_eq!(p["input"][2]["namespace"], "whim");
        assert_eq!(p["tools"][0]["type"], "namespace");
        assert_eq!(p["tools"][0]["tools"][0]["name"], "read");
    }

    #[test]
    fn events_become_a_response() {
        let mut a = Assembler::new(1 << 20);
        let events = [
            json!({"type": "response.output_item.done",
                   "item": {"type": "reasoning", "encrypted_content": "x"}}),
            json!({"type": "response.output_text.delta", "delta": "Reading."}),
            json!({"type": "response.output_item.done", "item": {"type": "function_call",
                   "call_id": "c1", "name": "read", "arguments": "{\"path\":\"a\"}"}}),
            json!({"type": "response.completed", "response": {"usage": {
                   "input_tokens": 10, "output_tokens": 4,
                   "input_tokens_details": {"cached_tokens": 6}}}}),
        ];
        for e in &events {
            a.feed(e).unwrap();
        }
        assert!(a.is_complete());
        let r = a.finish();
        assert_eq!(r.content, "Reading.");
        assert_eq!(r.tool_calls[0].name, "read");
        assert_eq!(r.finish_reason, "tool_calls");
        assert_eq!((r.usage.prompt_tokens, r.usage.cache_n), (10, 6));
        assert!(r.reasoning_items.contains("encrypted_content"));
    }

    #[test]
    fn failures_keep_their_meaning() {
        let failed = json!({"type": "response.failed", "response": {"error": {
            "code": "subscription_sharing_usage_limit_exceeded", "message": "limit"}}});
        let err = Assembler::new(0).feed(&failed).unwrap_err();
        assert!(matches!(err, ProviderError::Http { status: 429, .. }));
        let cut = json!({"type": "response.incomplete",
            "response": {"incomplete_details": {"reason": "content_filter"}}});
        assert!(Assembler::new(0).feed(&cut).is_err());
    }
}
