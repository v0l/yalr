use serde_json::Value;

use super::oai::*;
use super::wire::*;

pub fn effort_for_budget(budget: u32) -> &'static str {
    match budget {
        0..=4096 => "low",
        4097..=16384 => "medium",
        _ => "high",
    }
}

pub fn stop_reason(finish: Option<&str>) -> &'static str {
    match finish {
        Some("length") => "max_tokens",
        Some("tool_calls") | Some("function_call") | Some("tool_use") => "tool_use",
        Some("content_filter") => "refusal",
        _ => "end_turn",
    }
}

fn text_of(blocks: &[Block]) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            Block::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn tool_result_text(content: &Option<ToolResultContent>) -> String {
    match content {
        None => String::new(),
        Some(ToolResultContent::Text(text)) => text.clone(),
        Some(ToolResultContent::Blocks(blocks)) => text_of(blocks),
    }
}

fn image_url(source: &ImageSource) -> String {
    match source {
        ImageSource::Base64 { media_type, data } => format!("data:{media_type};base64,{data}"),
        ImageSource::Url { url } => url.clone(),
    }
}

fn plain(role: &'static str, text: String) -> OaiMessage {
    OaiMessage {
        role,
        content: Some(OaiContent::Text(text)),
        tool_calls: Vec::new(),
        tool_call_id: None,
        reasoning_content: None,
    }
}

fn user_messages(content: &Content) -> Vec<OaiMessage> {
    let blocks = match content {
        Content::Text(text) => return vec![plain("user", text.clone())],
        Content::Blocks(blocks) => blocks,
    };
    let mut out = Vec::new();
    for block in blocks {
        if let Block::ToolResult { tool_use_id, content } = block {
            let mut message = plain("tool", tool_result_text(content));
            message.tool_call_id = Some(tool_use_id.clone());
            out.push(message);
        }
    }
    let has_image = blocks.iter().any(|b| matches!(b, Block::Image { .. }));
    if has_image {
        let parts = blocks
            .iter()
            .filter_map(|b| match b {
                Block::Text { text } => Some(OaiPart::Text { text: text.clone() }),
                Block::Image { source } => Some(OaiPart::ImageUrl { image_url: OaiImageUrl { url: image_url(source) } }),
                _ => None,
            })
            .collect();
        out.push(OaiMessage {
            role: "user",
            content: Some(OaiContent::Parts(parts)),
            tool_calls: Vec::new(),
            tool_call_id: None,
            reasoning_content: None,
        });
    } else if blocks.iter().any(|b| matches!(b, Block::Text { .. })) {
        out.push(plain("user", text_of(blocks)));
    }
    out
}

fn assistant_message(content: &Content) -> OaiMessage {
    let blocks = match content {
        Content::Text(text) => return plain("assistant", text.clone()),
        Content::Blocks(blocks) => blocks,
    };
    let text = text_of(blocks);
    let thinking: Vec<&str> = blocks
        .iter()
        .filter_map(|b| match b {
            Block::Thinking { thinking } => Some(thinking.as_str()),
            _ => None,
        })
        .collect();
    let tool_calls = blocks
        .iter()
        .filter_map(|b| match b {
            Block::ToolUse { id, name, input } => Some(OaiCall {
                id: id.clone(),
                kind: "function",
                function: OaiCallFunction { name: name.clone(), arguments: input.to_string() },
            }),
            _ => None,
        })
        .collect::<Vec<_>>();
    OaiMessage {
        role: "assistant",
        content: if text.is_empty() && !tool_calls.is_empty() { None } else { Some(OaiContent::Text(text)) },
        tool_calls,
        tool_call_id: None,
        reasoning_content: (!thinking.is_empty()).then(|| thinking.join("\n")),
    }
}

fn tool_choice(choice: &ToolChoice) -> OaiToolChoice {
    match choice {
        ToolChoice::Auto => OaiToolChoice::Mode("auto"),
        ToolChoice::Any => OaiToolChoice::Mode("required"),
        ToolChoice::None => OaiToolChoice::Mode("none"),
        ToolChoice::Tool { name } => OaiToolChoice::Named { r#type: "function", function: OaiToolName { name: name.clone() } },
    }
}

pub fn to_oai(request: &MessagesRequest) -> OaiRequest {
    let mut messages = Vec::new();
    match &request.system {
        Some(System::Text(text)) if !text.is_empty() => messages.push(plain("system", text.clone())),
        Some(System::Blocks(blocks)) => {
            let text = text_of(blocks);
            if !text.is_empty() {
                messages.push(plain("system", text));
            }
        }
        _ => {}
    }
    for message in &request.messages {
        if message.role == "assistant" {
            messages.push(assistant_message(&message.content));
        } else {
            messages.extend(user_messages(&message.content));
        }
    }
    let enabled = request.thinking.as_ref().filter(|t| t.kind != "disabled");
    OaiRequest {
        model: request.model.clone(),
        messages,
        max_tokens: request.max_tokens,
        stream: request.stream.unwrap_or(false),
        stream_options: request.stream.unwrap_or(false).then_some(OaiStreamOptions { include_usage: true }),
        stop: request.stop_sequences.clone(),
        temperature: request.temperature,
        top_p: request.top_p,
        top_k: request.top_k,
        tools: request
            .tools
            .iter()
            .map(|t| OaiTool {
                kind: "function",
                function: OaiToolFunction {
                    name: t.name.clone(),
                    description: t.description.clone(),
                    parameters: t.input_schema.clone(),
                },
            })
            .collect(),
        tool_choice: if request.tools.is_empty() { None } else { request.tool_choice.as_ref().map(tool_choice) },
        reasoning_effort: enabled.and_then(|t| t.budget_tokens).map(effort_for_budget),
        thinking: enabled.cloned(),
        user: request.metadata.as_ref().and_then(|m| m.user_id.clone()),
    }
}

pub fn to_chat_request(request: &MessagesRequest) -> Result<crate::providers::ChatRequest, serde_json::Error> {
    let value = serde_json::to_value(to_oai(request))?;
    crate::providers::ChatRequest::from_value(value)
}

pub fn message_id(id: &str) -> String {
    let tail = id.trim_start_matches("chatcmpl-");
    format!("msg_{}", if tail.is_empty() { uuid::Uuid::new_v4().simple().to_string() } else { tail.to_string() })
}

pub fn usage_of(usage: Option<&OaiUsage>) -> Usage {
    match usage {
        None => Usage::default(),
        Some(u) => {
            let cached = u.prompt_tokens_details.as_ref().and_then(|d| d.cached_tokens).unwrap_or(0);
            Usage {
                input_tokens: u.prompt_tokens.saturating_sub(cached),
                output_tokens: u.completion_tokens,
                cache_read_input_tokens: cached,
                cache_creation_input_tokens: 0,
            }
        }
    }
}

pub fn to_message(response: OaiResponse, model: &str) -> MessageResponse {
    let usage = usage_of(response.usage.as_ref());
    let id = message_id(&response.id);
    let choice = response.choices.into_iter().next();
    let finish = choice.as_ref().and_then(|c| c.finish_reason.clone());
    let mut content = Vec::new();
    if let Some(choice) = choice {
        let message = choice.message;
        if let Some(thinking) = message.reasoning_content.filter(|t| !t.is_empty()) {
            content.push(OutBlock::Thinking { thinking, signature: String::new() });
        }
        if let Some(text) = message.content.filter(|t| !t.is_empty()) {
            content.push(OutBlock::Text { text });
        }
        for call in message.tool_calls.unwrap_or_default() {
            let input = serde_json::from_str::<Value>(&call.function.arguments)
                .unwrap_or_else(|_| Value::Object(Default::default()));
            content.push(OutBlock::ToolUse { id: call.id, name: call.function.name, input });
        }
    }
    MessageResponse {
        id,
        kind: "message",
        role: "assistant",
        model: model.to_string(),
        content,
        stop_reason: Some(stop_reason(finish.as_deref())),
        stop_sequence: None,
        usage,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse(value: Value) -> MessagesRequest {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn stop_reasons_map_from_finish_reasons() {
        assert_eq!(stop_reason(Some("stop")), "end_turn");
        assert_eq!(stop_reason(Some("length")), "max_tokens");
        assert_eq!(stop_reason(Some("tool_calls")), "tool_use");
        assert_eq!(stop_reason(Some("content_filter")), "refusal");
        assert_eq!(stop_reason(None), "end_turn");
    }

    #[test]
    fn max_tokens_is_required() {
        let missing = serde_json::from_value::<MessagesRequest>(json!({"model": "m", "messages": []}));
        assert!(missing.is_err());
    }

    #[test]
    fn tool_use_and_tool_result_round_trip_into_chat_messages() {
        let request = parse(json!({
            "model": "m", "max_tokens": 64, "system": [{"type": "text", "text": "be brief"}],
            "tools": [{"name": "weather", "description": "d", "input_schema": {"type": "object"}}],
            "tool_choice": {"type": "tool", "name": "weather"},
            "messages": [
                {"role": "user", "content": "weather in Paris?"},
                {"role": "assistant", "content": [
                    {"type": "thinking", "thinking": "need a tool", "signature": "s"},
                    {"type": "text", "text": "checking"},
                    {"type": "tool_use", "id": "toolu_1", "name": "weather", "input": {"city": "Paris"}}
                ]},
                {"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "toolu_1", "content": [{"type": "text", "text": "sunny"}]},
                    {"type": "text", "text": "thanks"}
                ]}
            ]
        }));
        let chat = to_chat_request(&request).unwrap();
        let wire = serde_json::to_value(&*chat).unwrap();
        let roles: Vec<&str> = wire["messages"].as_array().unwrap().iter().map(|m| m["role"].as_str().unwrap()).collect();
        assert_eq!(roles, ["system", "user", "assistant", "tool", "user"]);
        let assistant = &wire["messages"][2];
        assert_eq!(assistant["tool_calls"][0]["id"], "toolu_1");
        assert_eq!(assistant["tool_calls"][0]["function"]["arguments"], "{\"city\":\"Paris\"}");
        assert_eq!(wire["messages"][3]["tool_call_id"], "toolu_1");
        assert_eq!(wire["messages"][3]["content"], "sunny");
        assert_eq!(wire["tool_choice"]["function"]["name"], "weather");
        assert_eq!(chat.assistant_extras()[0]["reasoning_content"], "need a tool");
    }

    #[test]
    fn thinking_budget_maps_to_effort_and_stays_in_extra_fields() {
        let request = parse(json!({
            "model": "m", "max_tokens": 64, "messages": [{"role": "user", "content": "hi"}],
            "thinking": {"type": "enabled", "budget_tokens": 8000}
        }));
        let chat = to_chat_request(&request).unwrap();
        assert_eq!(chat.extra_fields()["reasoning_effort"], "medium");
        assert_eq!(chat.extra_fields()["thinking"]["budget_tokens"], 8000);
        assert_eq!(chat.extra_fields()["thinking"]["type"], "enabled");
    }

    #[test]
    fn disabled_thinking_adds_nothing() {
        let request = parse(json!({
            "model": "m", "max_tokens": 64, "messages": [{"role": "user", "content": "hi"}],
            "thinking": {"type": "disabled"}
        }));
        let chat = to_chat_request(&request).unwrap();
        assert!(chat.extra_fields().get("thinking").is_none());
        assert!(chat.extra_fields().get("reasoning_effort").is_none());
    }

    #[test]
    fn images_become_data_urls_and_stop_sequences_become_stop() {
        let request = parse(json!({
            "model": "m", "max_tokens": 64, "stop_sequences": ["END"], "metadata": {"user_id": "u1"},
            "messages": [{"role": "user", "content": [
                {"type": "text", "text": "what is this"},
                {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}}
            ]}]
        }));
        let chat = to_chat_request(&request).unwrap();
        let wire = serde_json::to_value(&*chat).unwrap();
        assert_eq!(wire["messages"][0]["content"][1]["image_url"]["url"], "data:image/png;base64,AAAA");
        assert_eq!(wire["stop"], json!(["END"]));
        assert_eq!(wire["user"], "u1");
    }

    #[test]
    fn response_converts_to_an_anthropic_message() {
        let response: OaiResponse = serde_json::from_value(json!({
            "id": "chatcmpl-abc", "model": "m",
            "choices": [{"message": {"role": "assistant", "content": "ok", "reasoning_content": "hm",
                "tool_calls": [{"id": "call_1", "type": "function", "function": {"name": "f", "arguments": "{\"a\":1}"}}]},
                "finish_reason": "tool_calls"}],
            "usage": {"prompt_tokens": 100, "completion_tokens": 7, "prompt_tokens_details": {"cached_tokens": 40}}
        }))
        .unwrap();
        let message = serde_json::to_value(to_message(response, "m")).unwrap();
        assert_eq!(message["type"], "message");
        assert_eq!(message["id"], "msg_abc");
        assert_eq!(message["stop_reason"], "tool_use");
        assert_eq!(message["content"][0]["type"], "thinking");
        assert_eq!(message["content"][1]["text"], "ok");
        assert_eq!(message["content"][2]["input"]["a"], 1);
        assert_eq!(message["usage"]["input_tokens"], 60);
        assert_eq!(message["usage"]["cache_read_input_tokens"], 40);
        assert_eq!(message["usage"]["output_tokens"], 7);
    }
}
