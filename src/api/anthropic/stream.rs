use std::collections::HashMap;

use super::convert::{message_id, stop_reason, usage_of};
use super::oai::OaiChunk;
use super::wire::*;

#[derive(Clone, Copy, PartialEq)]
enum Open {
    None,
    Thinking,
    Text,
    Tool(usize),
}

pub struct StreamConverter {
    model: String,
    started: bool,
    next_index: usize,
    open: Open,
    open_index: usize,
    tools: HashMap<usize, usize>,
    finish: Option<String>,
    usage: Usage,
    id: String,
    done: bool,
}

impl StreamConverter {
    pub fn new(model: &str) -> Self {
        Self {
            model: model.to_string(),
            started: false,
            next_index: 0,
            open: Open::None,
            open_index: 0,
            tools: HashMap::new(),
            finish: None,
            usage: Usage::default(),
            id: String::new(),
            done: false,
        }
    }

    fn start(&mut self, out: &mut Vec<StreamEvent>) {
        if self.started {
            return;
        }
        self.started = true;
        out.push(StreamEvent::MessageStart {
            message: MessageResponse {
                id: message_id(&self.id),
                kind: "message",
                role: "assistant",
                model: self.model.clone(),
                content: Vec::new(),
                stop_reason: None,
                stop_sequence: None,
                usage: Usage::default(),
            },
        });
        out.push(StreamEvent::Ping);
    }

    fn close(&mut self, out: &mut Vec<StreamEvent>) {
        if self.open != Open::None {
            out.push(StreamEvent::ContentBlockStop { index: self.open_index });
            self.open = Open::None;
        }
    }

    fn open_block(&mut self, kind: Open, block: BlockStart, out: &mut Vec<StreamEvent>) {
        self.close(out);
        self.open = kind;
        self.open_index = self.next_index;
        self.next_index += 1;
        out.push(StreamEvent::ContentBlockStart { index: self.open_index, content_block: block });
    }

    fn text(&mut self, text: String, out: &mut Vec<StreamEvent>) {
        if self.open != Open::Text {
            self.open_block(Open::Text, BlockStart::Text { text: String::new() }, out);
        }
        out.push(StreamEvent::ContentBlockDelta { index: self.open_index, delta: Delta::TextDelta { text } });
    }

    fn thinking(&mut self, thinking: String, out: &mut Vec<StreamEvent>) {
        if self.open != Open::Thinking {
            let block = BlockStart::Thinking { thinking: String::new(), signature: String::new() };
            self.open_block(Open::Thinking, block, out);
        }
        out.push(StreamEvent::ContentBlockDelta { index: self.open_index, delta: Delta::ThinkingDelta { thinking } });
    }

    fn tool(&mut self, call: super::oai::OaiChunkCall, out: &mut Vec<StreamEvent>) {
        let function = call.function;
        let name = function.as_ref().and_then(|f| f.name.clone());
        let arguments = function.and_then(|f| f.arguments).filter(|a| !a.is_empty());
        let known = self.tools.get(&call.index).copied();
        if known.is_none() || call.id.is_some() && self.open != Open::Tool(call.index) {
            if known.is_none() {
                let block = BlockStart::ToolUse {
                    id: call.id.clone().unwrap_or_else(|| format!("toolu_{}", uuid::Uuid::new_v4().simple())),
                    name: name.unwrap_or_default(),
                    input: Default::default(),
                };
                self.open_block(Open::Tool(call.index), block, out);
                self.tools.insert(call.index, self.open_index);
            }
        }
        if let Some(partial_json) = arguments {
            let index = self.tools[&call.index];
            out.push(StreamEvent::ContentBlockDelta { index, delta: Delta::InputJsonDelta { partial_json } });
        }
    }

    pub fn feed(&mut self, data: &str) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        if self.done {
            return out;
        }
        let data = data.trim();
        if data == "[DONE]" {
            return self.finish();
        }
        let Ok(chunk) = serde_json::from_str::<OaiChunk>(data) else { return out };
        if let Some(error) = chunk.error {
            self.start(&mut out);
            out.push(StreamEvent::Error {
                error: StreamError { kind: "api_error".to_string(), message: error.message },
            });
            return out;
        }
        if self.id.is_empty() {
            self.id = chunk.id.clone();
        }
        self.start(&mut out);
        if chunk.usage.is_some() {
            self.usage = usage_of(chunk.usage.as_ref());
        }
        for choice in chunk.choices {
            let delta = choice.delta;
            if let Some(thinking) = delta.reasoning_content.or(delta.reasoning).filter(|t| !t.is_empty()) {
                self.thinking(thinking, &mut out);
            }
            if let Some(text) = delta.content.filter(|t| !t.is_empty()) {
                self.text(text, &mut out);
            }
            for call in delta.tool_calls.unwrap_or_default() {
                self.tool(call, &mut out);
            }
            if choice.finish_reason.is_some() {
                self.finish = choice.finish_reason;
            }
        }
        out
    }

    pub fn finish(&mut self) -> Vec<StreamEvent> {
        let mut out = Vec::new();
        if self.done {
            return out;
        }
        self.done = true;
        self.start(&mut out);
        self.close(&mut out);
        out.push(StreamEvent::MessageDelta {
            delta: MessageDelta { stop_reason: Some(stop_reason(self.finish.as_deref())), stop_sequence: None },
            usage: self.usage.clone(),
        });
        out.push(StreamEvent::MessageStop);
        out
    }

    pub fn is_done(&self) -> bool {
        self.done
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chunk(delta: serde_json::Value, finish: Option<&str>) -> String {
        json!({"id": "chatcmpl-1", "model": "m", "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
            .to_string()
    }

    fn names(events: &[StreamEvent]) -> Vec<&'static str> {
        events.iter().map(StreamEvent::name).collect()
    }

    #[test]
    fn thinking_then_text_then_usage_streams_in_anthropic_order() {
        let mut c = StreamConverter::new("m");
        let mut events = Vec::new();
        events.extend(c.feed(&chunk(json!({"role": "assistant", "content": ""}), None)));
        events.extend(c.feed(&chunk(json!({"reasoning_content": "hm"}), None)));
        events.extend(c.feed(&chunk(json!({"reasoning_content": "mm"}), None)));
        events.extend(c.feed(&chunk(json!({"content": "hi"}), None)));
        events.extend(c.feed(&chunk(json!({}), Some("stop"))));
        events.extend(c.feed(
            &json!({"id": "chatcmpl-1", "model": "m", "choices": [], "usage": {"prompt_tokens": 9, "completion_tokens": 3}})
                .to_string(),
        ));
        events.extend(c.feed("[DONE]"));
        assert_eq!(
            names(&events),
            [
                "message_start", "ping", "content_block_start", "content_block_delta", "content_block_delta",
                "content_block_stop", "content_block_start", "content_block_delta", "content_block_stop",
                "message_delta", "message_stop"
            ]
        );
        let start = serde_json::to_value(&events[2]).unwrap();
        assert_eq!(start["content_block"]["type"], "thinking");
        let delta = serde_json::to_value(&events[3]).unwrap();
        assert_eq!(delta["delta"], json!({"type": "thinking_delta", "thinking": "hm"}));
        let last = serde_json::to_value(&events[9]).unwrap();
        assert_eq!(last["delta"]["stop_reason"], "end_turn");
        assert_eq!(last["usage"]["input_tokens"], 9);
        assert_eq!(last["usage"]["output_tokens"], 3);
        assert_eq!(serde_json::to_value(&events[6]).unwrap()["index"], 1);
    }

    #[test]
    fn tool_call_arguments_stream_as_input_json_deltas() {
        let mut c = StreamConverter::new("m");
        let mut events = Vec::new();
        events.extend(c.feed(&chunk(
            json!({"tool_calls": [{"index": 0, "id": "call_1", "type": "function", "function": {"name": "f", "arguments": ""}}]}),
            None,
        )));
        events.extend(c.feed(&chunk(json!({"tool_calls": [{"index": 0, "function": {"arguments": "{\"a\":"}}]}), None)));
        events.extend(c.feed(&chunk(json!({"tool_calls": [{"index": 0, "function": {"arguments": "1}"}}]}), None)));
        events.extend(c.feed(&chunk(json!({}), Some("tool_calls"))));
        events.extend(c.finish());
        let start = serde_json::to_value(&events[2]).unwrap();
        assert_eq!(start["content_block"]["type"], "tool_use");
        assert_eq!(start["content_block"]["id"], "call_1");
        let partials: Vec<String> = events
            .iter()
            .filter_map(|e| match e {
                StreamEvent::ContentBlockDelta { delta: Delta::InputJsonDelta { partial_json }, .. } => {
                    Some(partial_json.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(partials.concat(), "{\"a\":1}");
        let delta = serde_json::to_value(&events[events.len() - 2]).unwrap();
        assert_eq!(delta["delta"]["stop_reason"], "tool_use");
    }

    #[test]
    fn an_upstream_error_becomes_an_error_event() {
        let mut c = StreamConverter::new("m");
        let events = c.feed(&json!({"error": {"message": "boom", "type": "router_error"}}).to_string());
        let last = serde_json::to_value(events.last().unwrap()).unwrap();
        assert_eq!(last["type"], "error");
        assert_eq!(last["error"]["message"], "boom");
    }
}
