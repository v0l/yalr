//! Request-side conversions: OpenAI chat format -> Anthropic Messages API.

use crate::providers::*;

/// Convert OpenAI chat messages to Anthropic native format.
/// Returns (optional system prompt, message list).
pub(super) fn convert_messages(
    messages: &[ChatCompletionRequestMessage],
) -> (Option<String>, Vec<async_anthropic::types::Message>) {
        let mut system = String::new();
        let mut anthropic_messages: Vec<async_anthropic::types::Message> = Vec::new();

        for msg in messages {
            match msg {
                ChatCompletionRequestMessage::System(sys_msg) => {
                    match &sys_msg.content {
                        ChatCompletionRequestSystemMessageContent::Text(text) => {
                            if !system.is_empty() {
                                system.push('\n');
                            }
                            system.push_str(text);
                        }
                        ChatCompletionRequestSystemMessageContent::Array(parts) => {
                            for part in parts {
                                match part {
                                    async_openai::types::chat::ChatCompletionRequestSystemMessageContentPart::Text(text_part) => {
                                        if !system.is_empty() {
                                            system.push('\n');
                                        }
                                        system.push_str(&text_part.text);
                                    }
                                }
                            }
                        }
                    }
                }
                ChatCompletionRequestMessage::User(user_msg) => {
                    let blocks = match &user_msg.content {
                        ChatCompletionRequestUserMessageContent::Text(text) => vec![text_block(text.clone())],
                        ChatCompletionRequestUserMessageContent::Array(parts) => user_blocks(parts),
                    };
                    let message = async_anthropic::types::Message {
                        role: async_anthropic::types::MessageRole::User,
                        content: async_anthropic::types::MessageContentList(blocks),
                    };
                    anthropic_messages.push(message);
                }
                ChatCompletionRequestMessage::Assistant(assistant_msg) => {
                    let text = match &assistant_msg.content {
                        Some(async_openai::types::chat::ChatCompletionRequestAssistantMessageContent::Text(t)) => t.clone(),
                        Some(async_openai::types::chat::ChatCompletionRequestAssistantMessageContent::Array(parts)) => {
                            parts
                                .iter()
                                .filter_map(|p| match p {
                                    async_openai::types::chat::ChatCompletionRequestAssistantMessageContentPart::Text(t) => Some(t.text.clone()),
                                    _ => None,
                                })
                                .collect::<Vec<_>>()
                                .join("")
                        }
                        None => String::new(),
                    };

                    let mut blocks: Vec<async_anthropic::types::MessageContent> = Vec::new();
                    if !text.is_empty() {
                        blocks.push(async_anthropic::types::MessageContent::Text(
                            async_anthropic::types::Text { text, ..Default::default() },
                        ));
                    }

                    // Preserve assistant tool calls as Anthropic tool_use blocks so
                    // subsequent tool_result messages can reference them.
                    if let Some(tool_calls) = &assistant_msg.tool_calls {
                        for call in tool_calls {
                            if let async_openai::types::chat::ChatCompletionMessageToolCalls::Function(f) = call {
                                let input: serde_json::Value =
                                    serde_json::from_str(&f.function.arguments)
                                        .unwrap_or(serde_json::Value::Object(Default::default()));
                                blocks.push(async_anthropic::types::MessageContent::ToolUse(
                                    async_anthropic::types::ToolUse {
                                        id: f.id.clone(),
                                        name: f.function.name.clone(),
                                        input,
                                        ..Default::default()
                                    },
                                ));
                            }
                        }
                    }

                    // Anthropic rejects empty content lists; emit a single empty
                    // text block when an assistant turn has neither text nor tools.
                    if blocks.is_empty() {
                        blocks.push(async_anthropic::types::MessageContent::Text(
                            async_anthropic::types::Text { text: String::new(), ..Default::default() },
                        ));
                    }

                    anthropic_messages.push(async_anthropic::types::Message {
                        role: async_anthropic::types::MessageRole::Assistant,
                        content: async_anthropic::types::MessageContentList(blocks),
                    });
                }
                ChatCompletionRequestMessage::Tool(tool_msg) => {
                    let content = match &tool_msg.content {
                        async_openai::types::chat::ChatCompletionRequestToolMessageContent::Text(t) => t.clone(),
                        async_openai::types::chat::ChatCompletionRequestToolMessageContent::Array(parts) => {
                            parts.iter().filter_map(|p| match p {
                                async_openai::types::chat::ChatCompletionRequestToolMessageContentPart::Text(t) => Some(t.text.clone()),
                            }).collect::<Vec<_>>().join("\n")
                        }
                    };
                    let tool_result = async_anthropic::types::MessageContent::ToolResult(
                        async_anthropic::types::ToolResult {
                            tool_use_id: tool_msg.tool_call_id.clone(),
                            content: Some(content),
                            is_error: false,
                            ..Default::default()
                        },
                    );

                    // Anthropic requires tool_result blocks to live in a user
                    // message. Merge consecutive tool results into one user turn.
                    match anthropic_messages.last_mut() {
                        Some(last)
                            if last.role == async_anthropic::types::MessageRole::User
                                && last
                                    .content
                                    .iter()
                                    .all(|c| matches!(c, async_anthropic::types::MessageContent::ToolResult(_))) =>
                        {
                            last.content.push(tool_result);
                        }
                        _ => {
                            anthropic_messages.push(async_anthropic::types::Message {
                                role: async_anthropic::types::MessageRole::User,
                                content: async_anthropic::types::MessageContentList(vec![tool_result]),
                            });
                        }
                    }
                }
                ChatCompletionRequestMessage::Developer(dev_msg) => {
                    match &dev_msg.content {
                        async_openai::types::chat::ChatCompletionRequestDeveloperMessageContent::Text(text) => {
                            if !system.is_empty() {
                                system.push('\n');
                            }
                            system.push_str(text);
                        }
                        async_openai::types::chat::ChatCompletionRequestDeveloperMessageContent::Array(parts) => {
                            for part in parts {
                                match part {
                                    async_openai::types::chat::ChatCompletionRequestDeveloperMessageContentPart::Text(text_part) => {
                                        if !system.is_empty() {
                                            system.push('\n');
                                        }
                                        system.push_str(&text_part.text);
                                    }
                                }
                            }
                        }
                    }
                }
                ChatCompletionRequestMessage::Function(_) => {
                    tracing::debug!("Skipping unsupported function message type");
                }
            }
        }

        let system = if system.is_empty() {
            None
        } else {
            Some(system)
        };

        (system, anthropic_messages)
    }

pub(super) fn build_client(
    base_url: &str,
    api_key: Option<&str>,
    http: Option<reqwest_openai::Client>,
) -> async_anthropic::Client {
    // Simplify: build client chaining setters inline
    let mut builder = async_anthropic::Client::builder();
    if let Some(http) = http {
        builder.http_client(http);
    }
    // The builder's field-level `#[builder(default)]` falls back to the field
    // type's Default (empty String), NOT the struct's `impl Default`. Without an
    // explicit version the `anthropic-version` header is empty and Anthropic
    // silently ignores `cache_control`, so prompt caching never engages.
    builder.version("2023-06-01".to_string());
    if let Some(key) = api_key {
        if !key.is_empty() {
            builder.api_key(key.to_string());
        }
    }
    if !base_url.is_empty() {
        builder.base_url(base_url.to_string());
    }
    builder.build().unwrap_or_default()
}

/// Process-wide prompt-cache toggle, sourced from `anthropic.prompt_cache` in
/// the config file (default on). Set once at startup by
/// [`set_prompt_cache_enabled`].
static PROMPT_CACHE_ENABLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

/// Configure whether to inject Anthropic prompt-cache breakpoints. Driven by the
/// `anthropic.prompt_cache` setting in the main config file; disable for purely
/// one-shot traffic where the cache-write premium wouldn't pay off.
pub fn set_prompt_cache_enabled(enabled: bool) {
    PROMPT_CACHE_ENABLED.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

/// Whether to inject Anthropic prompt-cache breakpoints. Shared by the native
/// and OAuth Anthropic providers so both honour the single config toggle.
pub fn prompt_cache_enabled() -> bool {
    PROMPT_CACHE_ENABLED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Serializes tests that mutate the process-global cache toggle so they don't
/// race each other (across both the native and OAuth provider test modules).
#[cfg(test)]
pub static CACHE_TOGGLE_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn text_block(text: String) -> async_anthropic::types::MessageContent {
    async_anthropic::types::MessageContent::Text(async_anthropic::types::Text { text, ..Default::default() })
}

fn user_blocks(
    parts: &[async_openai::types::chat::ChatCompletionRequestUserMessageContentPart],
) -> Vec<async_anthropic::types::MessageContent> {
    use crate::providers::anthropic_media::{media_block, MediaBlock};
    use async_anthropic::types::{Media, MessageContent};
    use async_openai::types::chat::ChatCompletionRequestUserMessageContentPart as Part;

    let mut blocks = Vec::new();
    for part in parts {
        if let Part::Text(t) = part {
            blocks.push(text_block(t.text.clone()));
            continue;
        }
        let media = |source| Media { source, cache_control: None };
        match media_block(part) {
            Ok(Some(MediaBlock::Image(source))) => blocks.push(MessageContent::Image(media(source))),
            Ok(Some(MediaBlock::Document(source))) => blocks.push(MessageContent::Document(media(source))),
            _ => {}
        }
    }
    if blocks.is_empty() {
        blocks.push(text_block(String::new()));
    }
    blocks
}

/// Attach an ephemeral cache breakpoint to a message content block.
fn set_cache_breakpoint(block: &mut async_anthropic::types::MessageContent) {
    use async_anthropic::types::{CacheControl, MessageContent};
    let cc = Some(CacheControl::ephemeral());
    match block {
        MessageContent::Text(t) => t.cache_control = cc,
        MessageContent::ToolUse(t) => t.cache_control = cc,
        MessageContent::ToolResult(t) => t.cache_control = cc,
        MessageContent::Image(m) | MessageContent::Document(m) => m.cache_control = cc,
        MessageContent::Thinking(_) | MessageContent::RedactedThinking(_) => {}
    }
}

/// Build an Anthropic create messages request from the OpenAI-format request.
pub(super) fn build_anthropic_request(
    system: Option<String>,
    mut messages: Vec<async_anthropic::types::Message>,
    request: &ChatRequest,
    max_tokens: u32,
) -> async_anthropic::types::CreateMessagesRequest {
    let plan = crate::providers::anthropic_thinking::ThinkingPlan::for_request(request);
    let mut builder = async_anthropic::types::CreateMessagesRequestBuilder::default();
    builder.model(&request.model);

    // Incremental conversation caching: mark the last content block of the last
    // message with a cache breakpoint. Each turn's breakpoint reads the prior
    // cached prefix and extends it, so a growing multi-turn conversation is
    // served largely from cache. Combined with the system-prompt breakpoint
    // this stays within Anthropic's 4-breakpoint limit (2 used).
    if prompt_cache_enabled() {
        if let Some(last_block) = messages.last_mut().and_then(|m| m.content.last_mut()) {
            set_cache_breakpoint(last_block);
        }
    }

    builder.messages(messages);
    builder.max_tokens(plan.max_tokens(max_tokens) as i32);

    if let Some(thinking) = plan.thinking_value() {
        builder.thinking(thinking);
    }
    if let Some(output_config) = plan.output_config_value() {
        builder.output_config(output_config);
    }

    if let Some(temp) = request.temperature.filter(|_| plan.mode.is_none()) {
        if !crate::providers::anthropic_oauth::rejects_sampling_params(&request.model) {
            builder.temperature(temp);
        }
    }

    if let Some(ref stop) = request.stop {
        match stop {
            async_openai::types::chat::StopConfiguration::String(s) => {
                builder.stop_sequences(vec![s.clone()]);
            }
            async_openai::types::chat::StopConfiguration::StringArray(arr) => {
                builder.stop_sequences(arr.clone());
            }
        }
    }

    if let Some(ref metadata) = request.metadata {
        // Convert Metadata struct to serde_json Map
        let map = serde_json::to_value(metadata)
            .ok()
            .and_then(|v| v.as_object().cloned());
        if let Some(m) = map {
            builder.metadata(m);
        }
    }

    if let Some(system_content) = system {
        // Mark the system prompt with an ephemeral cache breakpoint. Anthropic
        // renders tools -> system -> messages, so a breakpoint on the system
        // block caches the tool definitions and system prompt together — the
        // large, stable prefix that repeats across requests. Prefixes below the
        // model's minimum cacheable size are silently ignored by the provider.
        if prompt_cache_enabled() {
            builder.system(async_anthropic::types::SystemPrompt::cached(system_content));
        } else {
            builder.system(system_content);
        }
    }

    if let Some(tools) = convert_tools(request) {
        builder.tools(tools);
    }

    if let Some(tool_choice) = convert_tool_choice(request) {
        builder.tool_choice(tool_choice);
    }

    builder.build().expect("Failed to build Anthropic messages request")
}

/// Convert OpenAI tool definitions to Anthropic tool definitions.
/// Anthropic expects `{ name, description, input_schema }` per tool.
fn convert_tools(
    request: &CreateChatCompletionRequest,
) -> Option<Vec<serde_json::Map<String, serde_json::Value>>> {
    let tools = request.tools.as_ref()?;
    let mut out = Vec::new();
    for tool in tools {
        if let async_openai::types::chat::ChatCompletionTools::Function(f) = tool {
            let mut map = serde_json::Map::new();
            map.insert(
                "name".to_string(),
                serde_json::Value::String(f.function.name.clone()),
            );
            if let Some(desc) = &f.function.description {
                map.insert(
                    "description".to_string(),
                    serde_json::Value::String(desc.clone()),
                );
            }
            let schema = f.function.parameters.clone().unwrap_or_else(|| {
                serde_json::json!({ "type": "object", "properties": {} })
            });
            map.insert("input_schema".to_string(), schema);
            out.push(map);
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Convert an OpenAI tool_choice option to Anthropic's tool_choice.
fn convert_tool_choice(
    request: &CreateChatCompletionRequest,
) -> Option<async_anthropic::types::ToolChoice> {
    use async_openai::types::chat::{ChatCompletionToolChoiceOption, ToolChoiceOptions};
    match request.tool_choice.as_ref()? {
        ChatCompletionToolChoiceOption::Mode(ToolChoiceOptions::Auto) => {
            Some(async_anthropic::types::ToolChoice::Auto)
        }
        ChatCompletionToolChoiceOption::Mode(ToolChoiceOptions::Required) => {
            Some(async_anthropic::types::ToolChoice::Any)
        }
        ChatCompletionToolChoiceOption::Mode(ToolChoiceOptions::None) => None,
        ChatCompletionToolChoiceOption::Function(named) => {
            Some(async_anthropic::types::ToolChoice::Tool(named.function.name.clone()))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_convert_messages_simple_user() {
        let messages = vec![ChatCompletionRequestMessage::User(
            async_openai::types::chat::ChatCompletionRequestUserMessage {
                content: ChatCompletionRequestUserMessageContent::Text("Hello world".to_string()),
                name: None,
            },
        )];

        let (system, msgs) = convert_messages(&messages);
        assert!(system.is_none());
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].role, async_anthropic::types::MessageRole::User);
        assert_eq!(msgs[0].text().as_deref(), Some("Hello world"));
    }

    #[tokio::test]
    async fn test_convert_messages_with_system() {
        let messages = vec![
            ChatCompletionRequestMessage::System(
                async_openai::types::chat::ChatCompletionRequestSystemMessage {
                    content: ChatCompletionRequestSystemMessageContent::Text(
                        "You are helpful".to_string(),
                    ),
                    name: None,
                },
            ),
            ChatCompletionRequestMessage::User(
                async_openai::types::chat::ChatCompletionRequestUserMessage {
                    content: ChatCompletionRequestUserMessageContent::Text("Hi".to_string()),
                    name: None,
                },
            ),
        ];

        let (system, msgs) = convert_messages(&messages);
        assert_eq!(system, Some("You are helpful".to_string()));
        assert_eq!(msgs.len(), 1);
    }

    #[tokio::test]
    async fn test_convert_assistant_tool_calls_and_tool_result() {
        let messages = vec![
            ChatCompletionRequestMessage::Assistant(
                async_openai::types::chat::ChatCompletionRequestAssistantMessage {
                    content: None,
                    refusal: None,
                    name: None,
                    audio: None,
                    tool_calls: Some(vec![
                        async_openai::types::chat::ChatCompletionMessageToolCalls::Function(
                            async_openai::types::chat::ChatCompletionMessageToolCall {
                                id: "call_1".to_string(),
                                function: async_openai::types::chat::FunctionCall {
                                    name: "get_weather".to_string(),
                                    arguments: "{\"city\":\"Paris\"}".to_string(),
                                },
                            },
                        ),
                    ]),
                    #[allow(deprecated)]
                    function_call: None,
                },
            ),
            ChatCompletionRequestMessage::Tool(
                async_openai::types::chat::ChatCompletionRequestToolMessage {
                    content:
                        async_openai::types::chat::ChatCompletionRequestToolMessageContent::Text(
                            "Sunny, 20C".to_string(),
                        ),
                    tool_call_id: "call_1".to_string(),
                },
            ),
        ];

        let (_system, msgs) = convert_messages(&messages);
        assert_eq!(msgs.len(), 2);

        let tool_uses = msgs[0].tool_uses();
        assert_eq!(tool_uses.len(), 1);
        assert_eq!(tool_uses[0].id, "call_1");
        assert_eq!(tool_uses[0].name, "get_weather");
        assert_eq!(tool_uses[0].input["city"], "Paris");

        assert_eq!(msgs[1].role, async_anthropic::types::MessageRole::User);
        match msgs[1].content.first() {
            Some(async_anthropic::types::MessageContent::ToolResult(tr)) => {
                assert_eq!(tr.tool_use_id, "call_1");
                assert_eq!(tr.content.as_deref(), Some("Sunny, 20C"));
            }
            _ => panic!("Expected tool_result content block"),
        }
    }

    #[tokio::test]
    async fn test_convert_multiple_tool_results_merge() {
        let tool = |id: &str| {
            ChatCompletionRequestMessage::Tool(
                async_openai::types::chat::ChatCompletionRequestToolMessage {
                    content:
                        async_openai::types::chat::ChatCompletionRequestToolMessageContent::Text(
                            "ok".to_string(),
                        ),
                    tool_call_id: id.to_string(),
                },
            )
        };
        let (_s, msgs) = convert_messages(&[tool("a"), tool("b")]);
        assert_eq!(msgs.len(), 1);
        assert_eq!(msgs[0].content.len(), 2);
    }

    // Toggles the process-global cache env var, so it must not run concurrently
    // with anything else that reads it — keep all assertions in one test.
    #[tokio::test]
    async fn test_system_prompt_cache_breakpoint_toggle() {
        let _guard = CACHE_TOGGLE_TEST_LOCK.lock().unwrap();
        let request = ChatRequest::from(CreateChatCompletionRequest {
            model: "claude-3-5-sonnet-20241022".to_string(),
            messages: vec![],
            ..Default::default()
        });

        let two_user_msgs = || {
            convert_messages(&[
                ChatCompletionRequestMessage::User(
                    async_openai::types::chat::ChatCompletionRequestUserMessage {
                        content: ChatCompletionRequestUserMessageContent::Text("first".to_string()),
                        name: None,
                    },
                ),
                ChatCompletionRequestMessage::User(
                    async_openai::types::chat::ChatCompletionRequestUserMessage {
                        content: ChatCompletionRequestUserMessageContent::Text("second".to_string()),
                        name: None,
                    },
                ),
            ])
            .1
        };

        // Enabled (default + explicit): system becomes a cached text block, and
        // the last content block of the last message gets a cache breakpoint
        // while earlier blocks do not.
        set_prompt_cache_enabled(true);
        let built = build_anthropic_request(Some("You are helpful".to_string()), two_user_msgs(), &request, 4096);
        match built.system.expect("system should be set") {
            async_anthropic::types::SystemPrompt::Blocks(blocks) => {
                assert_eq!(blocks.len(), 1);
                assert_eq!(blocks[0].text, "You are helpful");
                let cc = blocks[0].cache_control.as_ref().expect("cache_control present");
                assert_eq!(cc.cache_type, "ephemeral");
            }
            other => panic!("expected cached system blocks, got {other:?}"),
        }
        let cache_of = |m: &async_anthropic::types::Message| match m.content.last() {
            Some(async_anthropic::types::MessageContent::Text(t)) => t.cache_control.clone(),
            other => panic!("expected text block, got {other:?}"),
        };
        assert!(cache_of(&built.messages[0]).is_none(), "earlier message must not be marked");
        assert!(cache_of(&built.messages[1]).is_some(), "last message must be marked");

        // Disabled: system stays a plain string and no message is marked.
        set_prompt_cache_enabled(false);
        let built = build_anthropic_request(Some("You are helpful".to_string()), two_user_msgs(), &request, 4096);
        assert!(matches!(
            built.system,
            Some(async_anthropic::types::SystemPrompt::Text(_))
        ));
        assert!(cache_of(&built.messages[1]).is_none(), "no message marked when disabled");
        // Restore the default so other tests in this binary aren't affected.
        set_prompt_cache_enabled(true);
    }

    #[tokio::test]
    async fn test_build_request_includes_tools() {
        let request = ChatRequest::from(CreateChatCompletionRequest {
            model: "claude-3-haiku-20240307".to_string(),
            messages: vec![],
            tools: Some(vec![
                async_openai::types::chat::ChatCompletionTools::Function(
                    async_openai::types::chat::ChatCompletionTool {
                        function: async_openai::types::chat::FunctionObject {
                            name: "get_weather".to_string(),
                            description: Some("Get weather".to_string()),
                            parameters: Some(serde_json::json!({
                                "type": "object",
                                "properties": { "city": { "type": "string" } }
                            })),
                            strict: None,
                        },
                    },
                ),
            ]),
            tool_choice: Some(
                async_openai::types::chat::ChatCompletionToolChoiceOption::Mode(
                    async_openai::types::chat::ToolChoiceOptions::Required,
                ),
            ),
            ..Default::default()
        });

        let built = build_anthropic_request(None, vec![], &request, 4096);
        let tools = built.tools.expect("tools should be set");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "get_weather");
        assert!(tools[0].contains_key("input_schema"));
        assert!(matches!(
            built.tool_choice,
            Some(async_anthropic::types::ToolChoice::Any)
        ));
    }

    #[test]
    fn max_tokens_and_generation_five_temperature() {
        let request: crate::providers::ChatRequest = serde_json::from_str(
            r#"{"model":"claude-opus-5-5","max_tokens":20,"temperature":0.7,"messages":[{"role":"user","content":"hi"}]}"#,
        )
        .unwrap();
        let (system, messages) = convert_messages(&request.messages);
        let body = serde_json::to_value(build_anthropic_request(system, messages, &request, request.required_max_tokens(None))).unwrap();
        assert_eq!(body["max_tokens"], 20);
        assert!(body.get("temperature").is_none());

        let request: crate::providers::ChatRequest = serde_json::from_str(
            r#"{"model":"claude-haiku-4-5","temperature":0.7,"messages":[{"role":"user","content":"hi"}]}"#,
        )
        .unwrap();
        let (system, messages) = convert_messages(&request.messages);
        let body = serde_json::to_value(build_anthropic_request(system, messages, &request, request.required_max_tokens(None))).unwrap();
        assert!((body["temperature"].as_f64().unwrap() - 0.7).abs() < 1e-6);
    }

    fn thinking_body(json: &str) -> serde_json::Value {
        let request: crate::providers::ChatRequest = serde_json::from_str(json).unwrap();
        let (system, messages) = convert_messages(&request.messages);
        serde_json::to_value(build_anthropic_request(system, messages, &request, request.required_max_tokens(None))).unwrap()
    }

    #[test]
    fn reasoning_effort_reaches_adaptive_models() {
        let body = thinking_body(r#"{"model":"claude-opus-5-5","reasoning_effort":"high","messages":[{"role":"user","content":"hi"}]}"#);
        assert_eq!(body["thinking"]["type"], "adaptive");
        assert_eq!(body["output_config"]["effort"], "high");
    }

    #[test]
    fn reasoning_effort_becomes_a_budget_on_older_models() {
        let body = thinking_body(r#"{"model":"claude-sonnet-4-20250514","max_tokens":20000,"temperature":0.5,"reasoning_effort":"medium","messages":[{"role":"user","content":"hi"}]}"#);
        assert_eq!(body["thinking"]["type"], "enabled");
        assert_eq!(body["thinking"]["budget_tokens"], 4096);
        assert!(body.get("output_config").is_none());
        assert!(body.get("temperature").is_none());
        assert_eq!(body["max_tokens"], 20000);
    }

    #[test]
    fn client_thinking_object_passes_through_with_room_above_the_budget() {
        let body = thinking_body(r#"{"model":"claude-sonnet-4-5","max_tokens":2000,"thinking":{"type":"enabled","budget_tokens":5000},"messages":[{"role":"user","content":"hi"}]}"#);
        assert_eq!(body["thinking"]["type"], "enabled");
        assert_eq!(body["thinking"]["budget_tokens"], 5000);
        assert!(body["max_tokens"].as_u64().unwrap() > 5000);
    }

    #[test]
    fn no_thinking_fields_without_a_request_for_them() {
        let body = thinking_body(r#"{"model":"claude-opus-5-5","messages":[{"role":"user","content":"hi"}]}"#);
        assert!(body.get("thinking").is_none());
        assert!(body.get("output_config").is_none());
    }

    fn max_tokens_sent(body: &str, configured: Option<u32>) -> serde_json::Value {
        let request: crate::providers::ChatRequest = serde_json::from_str(body).unwrap();
        let request = request.with_model_max_output(configured);
        let (system, messages) = convert_messages(&request.messages);
        let max_tokens = request.required_max_tokens(None);
        serde_json::to_value(build_anthropic_request(system, messages, &request, max_tokens)).unwrap()["max_tokens"].clone()
    }

    #[test]
    fn missing_max_tokens_uses_the_model_maximum() {
        let bare = r#"{"model":"any-model","messages":[{"role":"user","content":"hi"}]}"#;
        assert_eq!(max_tokens_sent(bare, Some(128_000)), 128_000);
        assert_eq!(max_tokens_sent(bare, None), 128_000);
        let asked = r#"{"model":"any-model","max_tokens":20,"messages":[{"role":"user","content":"hi"}]}"#;
        assert_eq!(max_tokens_sent(asked, Some(128_000)), 20);
        let above = r#"{"model":"any-model","max_completion_tokens":200000,"messages":[{"role":"user","content":"hi"}]}"#;
        assert_eq!(max_tokens_sent(above, Some(128_000)), 200_000);
        assert_eq!(max_tokens_sent(bare, Some(9_000)), 9_000);
    }

}
