use std::time::Duration;

use axum::{body::Body, routing::post};
use futures::StreamExt;
use serde_json::{json, Value};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::test_support::{serve, Fixture, FUNDS_MSAT, KEY};

const COMPLETION: &str = r#"{"id":"chatcmpl-9","object":"chat.completion","created":0,"model":"slow","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":2000,"completion_tokens":100,"total_tokens":2100}}"#;

async fn upstream_with(template: ResponseTemplate) -> (MockServer, String) {
    let server = MockServer::start().await;
    Mock::given(method("POST")).and(path("/v1/chat/completions")).respond_with(template).mount(&server).await;
    let url = format!("{}/v1", server.uri());
    (server, url)
}

fn json_template(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_raw(body.to_string(), "application/json")
}

fn sse_template(frames: &[Value]) -> ResponseTemplate {
    let mut body: String = frames.iter().map(|f| format!("data: {f}\n\n")).collect();
    body.push_str("data: [DONE]\n\n");
    ResponseTemplate::new(200).set_body_raw(body, "text/event-stream")
}

fn messages_body(stream: bool) -> Value {
    json!({"model": "slow", "max_tokens": 128, "stream": stream, "messages": [{"role": "user", "content": "hi"}]})
}

async fn call(f: &Fixture, body: &Value) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{}/v1/messages", f.base))
        .header("x-api-key", KEY)
        .header("anthropic-version", "2023-06-01")
        .json(body)
        .send()
        .await
        .unwrap()
}

async fn spent(f: &Fixture) -> i64 {
    let balance = &f.state.payments_state.as_ref().unwrap().balance_service;
    FUNDS_MSAT - balance.get_balance(f.user_id).await.unwrap()
}

fn events(text: &str) -> Vec<(String, Value)> {
    text.split("\n\n")
        .filter(|f| !f.trim().is_empty())
        .map(|frame| {
            let name = frame.lines().find_map(|l| l.strip_prefix("event: ")).unwrap().to_string();
            let data = frame.lines().find_map(|l| l.strip_prefix("data: ")).unwrap();
            (name, serde_json::from_str(data).unwrap())
        })
        .collect()
}

#[tokio::test]
async fn a_tool_use_and_tool_result_conversation_reaches_the_upstream_and_answers_tool_use() {
    let reply = r#"{"id":"chatcmpl-1","object":"chat.completion","created":0,"model":"slow","choices":[{"index":0,"message":{"role":"assistant","content":null,"tool_calls":[{"id":"call_2","type":"function","function":{"name":"weather","arguments":"{\"city\":\"Rome\"}"}}]},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}"#;
    let (server, url) = upstream_with(json_template(reply)).await;
    let f = serve(Some(&url), false).await;
    let body = json!({
        "model": "slow", "max_tokens": 64,
        "tools": [{"name": "weather", "input_schema": {"type": "object"}}],
        "messages": [
            {"role": "user", "content": "weather in Paris?"},
            {"role": "assistant", "content": [
                {"type": "tool_use", "id": "toolu_1", "name": "weather", "input": {"city": "Paris"}}
            ]},
            {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "toolu_1", "content": "sunny"}
            ]}
        ]
    });
    let response = call(&f, &body).await;
    assert_eq!(response.status(), 200);
    assert!(response.headers().contains_key("request-id"));
    let message: Value = response.json().await.unwrap();
    assert_eq!(message["type"], "message");
    assert_eq!(message["role"], "assistant");
    assert_eq!(message["stop_reason"], "tool_use");
    assert_eq!(message["content"][0]["type"], "tool_use");
    assert_eq!(message["content"][0]["id"], "call_2");
    assert_eq!(message["content"][0]["input"]["city"], "Rome");
    assert_eq!(message["usage"]["input_tokens"], 10);

    let requests = server.received_requests().await.unwrap();
    let sent: Value = requests.iter().find(|r| r.method == wiremock::http::Method::Post).unwrap().body_json().unwrap();
    let messages = sent["messages"].as_array().unwrap();
    assert_eq!(messages[1]["tool_calls"][0]["id"], "toolu_1");
    assert_eq!(messages[2]["role"], "tool");
    assert_eq!(messages[2]["tool_call_id"], "toolu_1");
    assert_eq!(messages[2]["content"], "sunny");
    assert_eq!(sent["tools"][0]["function"]["name"], "weather");
}

#[tokio::test]
async fn a_thinking_block_is_streamed_before_the_text() {
    let chunk = |delta: Value, finish: Value| {
        json!({"id": "chatcmpl-3", "object": "chat.completion.chunk", "created": 1, "model": "slow",
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]})
    };
    let (_server, url) = upstream_with(sse_template(&[
        chunk(json!({"role": "assistant", "content": ""}), Value::Null),
        chunk(json!({"reasoning_content": "let me think"}), Value::Null),
        chunk(json!({"content": "answer"}), Value::Null),
        chunk(json!({}), json!("stop")),
        json!({"id": "chatcmpl-3", "object": "chat.completion.chunk", "created": 1, "model": "slow", "choices": [],
            "usage": {"prompt_tokens": 12, "completion_tokens": 4, "total_tokens": 16}}),
    ]))
    .await;
    let f = serve(Some(&url), false).await;
    let mut body = messages_body(true);
    body["thinking"] = json!({"type": "enabled", "budget_tokens": 2000});
    let response = call(&f, &body).await;
    assert_eq!(response.status(), 200);
    assert!(response.headers()["content-type"].to_str().unwrap().starts_with("text/event-stream"));
    let parsed = events(&response.text().await.unwrap());
    let names: Vec<&str> = parsed.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            "message_start", "ping", "content_block_start", "content_block_delta", "content_block_stop",
            "content_block_start", "content_block_delta", "content_block_stop", "message_delta", "message_stop"
        ]
    );
    assert_eq!(parsed[2].1["content_block"]["type"], "thinking");
    assert_eq!(parsed[3].1["delta"]["type"], "thinking_delta");
    assert_eq!(parsed[3].1["delta"]["thinking"], "let me think");
    assert_eq!(parsed[5].1["content_block"]["type"], "text");
    assert_eq!(parsed[8].1["delta"]["stop_reason"], "end_turn");
    assert_eq!(parsed[8].1["usage"]["output_tokens"], 4);
}

#[tokio::test]
async fn a_length_finish_answers_max_tokens() {
    let reply = COMPLETION.replace("\"stop\"", "\"length\"");
    let (_server, url) = upstream_with(json_template(&reply)).await;
    let f = serve(Some(&url), false).await;
    let message: Value = call(&f, &messages_body(false)).await.json().await.unwrap();
    assert_eq!(message["stop_reason"], "max_tokens");
}

#[tokio::test]
async fn a_content_filter_finish_answers_refusal() {
    let reply = COMPLETION.replace("\"stop\"", "\"content_filter\"");
    let (_server, url) = upstream_with(json_template(&reply)).await;
    let f = serve(Some(&url), false).await;
    let message: Value = call(&f, &messages_body(false)).await.json().await.unwrap();
    assert_eq!(message["stop_reason"], "refusal");
}

#[tokio::test]
async fn an_unfunded_user_gets_a_402_billing_error_in_anthropic_shape() {
    let (_server, url) = upstream_with(json_template(COMPLETION)).await;
    let f = serve(Some(&url), true).await;
    let poor = f.state.db.add_test_user("poor", false).await;
    f.state
        .db
        .create_api_key(crate::db::NewApiKey {
            key_hash: &crate::auth::api_key::hash_api_key("sk-poor"),
            name: "poor",
            user_id: poor.id,
            last_four: "poor",
            expires_at: None,
        })
        .await
        .unwrap();
    let response = reqwest::Client::new()
        .post(format!("{}/v1/messages", f.base))
        .header("x-api-key", "sk-poor")
        .json(&messages_body(false))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 402);
    let request_id = response.headers()["request-id"].to_str().unwrap().to_string();
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["type"], "error");
    assert_eq!(body["error"]["type"], "billing_error");
    assert_eq!(body["error"]["message"], "Insufficient funds");
    assert_eq!(body["request_id"], request_id);
}

#[tokio::test]
async fn a_rate_limited_pool_gets_a_429_rate_limit_error_with_retry_after() {
    let limited = ResponseTemplate::new(429).set_body_json(json!({
        "error": {"message": "slow down", "code": 429, "metadata": {"retry_after_seconds": 1}}
    }));
    let (_server, url) = upstream_with(limited).await;
    let f = serve(Some(&url), false).await;
    let response = call(&f, &messages_body(false)).await;
    assert_eq!(response.status(), 429);
    assert!(response.headers().contains_key("retry-after"));
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["type"], "error");
    assert_eq!(body["error"]["type"], "rate_limit_error");
}

#[tokio::test]
async fn billing_equals_the_chat_endpoint_for_the_same_usage() {
    let (_server, url) = upstream_with(json_template(COMPLETION)).await;
    let f = serve(Some(&url), true).await;
    let chat = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", f.base))
        .bearer_auth(KEY)
        .json(&json!({"model": "slow", "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(chat.status(), 200);
    let chat_cost = spent(&f).await;
    assert!(chat_cost > 0);
    let response = call(&f, &messages_body(false)).await;
    assert_eq!(response.status(), 200);
    assert_eq!(spent(&f).await, chat_cost * 2);
}

#[tokio::test]
async fn a_dropped_messages_stream_is_still_billed_and_logged() {
    let chunk = r#"{"id":"c1","object":"chat.completion.chunk","created":1,"model":"slow","choices":[{"index":0,"delta":{"role":"assistant","content":"hi"},"finish_reason":null}],"usage":{"prompt_tokens":2000,"completion_tokens":100,"total_tokens":2100}}"#;
    let handler = move || async move {
        let events = futures::stream::unfold(0usize, move |i| async move {
            match i {
                0 => Some((Ok::<_, std::convert::Infallible>(format!("data: {chunk}\n\n")), 1)),
                _ => {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    None
                }
            }
        });
        axum::response::Response::builder()
            .header("content-type", "text/event-stream")
            .body(Body::from_stream(events))
            .unwrap()
    };
    let app = axum::Router::new().route("/v1/chat/completions", post(handler));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.ok() });
    let f = serve(Some(&format!("http://{addr}/v1")), true).await;

    let response = call(&f, &messages_body(true)).await;
    let mut stream = response.bytes_stream();
    let first = stream.next().await.unwrap().unwrap();
    assert!(first.windows(6).any(|w| w == b"event:"));
    drop(stream);

    for _ in 0..100 {
        let filter = crate::db::Filter { endpoint: Some("/v1/messages"), ..Default::default() };
        let rows = f.state.db.list_request_logs(10, filter).await.unwrap();
        if let Some(row) = rows.into_iter().find(|r| r.cost_msat.is_some()) {
            assert_eq!(row.error.as_deref(), Some("client disconnected"));
            assert!(spent(&f).await > 0);
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no settled request log row");
}

#[tokio::test]
async fn a_body_over_the_limit_is_an_anthropic_json_error() {
    let f = serve(None, false).await;
    let limit = crate::api::server::INFERENCE_BODY_LIMIT_BYTES;
    let payload = format!(
        "{{\"model\":\"slow\",\"max_tokens\":8,\"messages\":[{{\"role\":\"user\",\"content\":\"{}\"}}]}}",
        "x".repeat(limit + 1024)
    );
    let response = reqwest::Client::new()
        .post(format!("{}/v1/messages", f.base))
        .header("x-api-key", KEY)
        .header("content-type", "application/json")
        .body(payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 413);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["type"], "error");
    assert_eq!(body["error"]["type"], "request_too_large");
}

#[tokio::test]
async fn a_request_without_max_tokens_is_a_400_invalid_request_error() {
    let f = serve(None, false).await;
    let response = call(&f, &json!({"model": "slow", "messages": [{"role": "user", "content": "hi"}]})).await;
    assert_eq!(response.status(), 400);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["error"]["type"], "invalid_request_error");
}
