use super::*;
use futures::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const REQUEST: &str = r#"{"model":"resp","input":"hi","stream":true}"#;

const CREATED: &str = "event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\"}}\n\n";
const DELTA: &str = "event: response.output_text.delta\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"he\"}\n\n";
const COMPLETED: &str = "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\
    \"usage\":{\"input_tokens\":1000,\"output_tokens\":500,\"total_tokens\":1500,\
    \"input_tokens_details\":{\"cached_tokens\":0},\"output_tokens_details\":{\"reasoning_tokens\":0}}}}\n\n";

fn events() -> String {
    format!("{CREATED}{DELTA}{COMPLETED}")
}

async fn mount_sse(h: &Harness, body: String) {
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(body, "text/event-stream"))
        .mount(&h.upstream)
        .await;
}

#[tokio::test]
async fn a_streamed_response_reaches_the_client_in_order_and_is_billed_once() {
    let h = harness("resp").await;
    mount_sse(&h, events()).await;
    let (status, body) = h.json("/v1/responses", REQUEST).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let text = String::from_utf8(body).unwrap();
    let created = text.find("response.created").unwrap();
    let delta = text.find("response.output_text.delta").unwrap();
    let completed = text.find("response.completed").unwrap();
    assert!(created < delta && delta < completed);
    let row = h.logged("/v1/responses").await;
    assert!(row.stream);
    assert_eq!((row.status.as_str(), row.provider.as_deref()), ("ok", Some("up")));
    assert_eq!((row.prompt_tokens, row.completion_tokens), (Some(1000), Some(500)));
    let cost = token_cost_msat(1000, 500);
    assert_eq!((row.cost_msat, h.spent_msat().await), (Some(cost), cost));
}

#[tokio::test]
async fn the_first_event_arrives_before_the_upstream_finishes() {
    let h = harness("resp").await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let release = Arc::new(tokio::sync::Notify::new());
    let gate = release.clone();
    tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 8192];
        let mut seen = 0;
        loop {
            seen += socket.read(&mut buf[seen..]).await.unwrap();
            if String::from_utf8_lossy(&buf[..seen]).contains("\"stream\":true") {
                break;
            }
        }
        let head = "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n";
        socket.write_all(head.as_bytes()).await.unwrap();
        let chunk = |s: &str| format!("{:x}\r\n{s}\r\n", s.len());
        socket.write_all(chunk(CREATED).as_bytes()).await.unwrap();
        gate.notified().await;
        socket.write_all(chunk(&format!("{DELTA}{COMPLETED}")).as_bytes()).await.unwrap();
        socket.write_all(b"0\r\n\r\n").await.unwrap();
    });
    let slow: Arc<dyn crate::providers::Provider> =
        Arc::new(OpenAiProvider::new("slow", Some("slow"), &format!("http://{addr}/v1"), Some("k")));
    h.state.config.router.add_provider(slow.clone()).await;
    h.state.config.router.register_route("resp", vec![slow]).await;
    let request = Request::builder()
        .method("POST")
        .uri("/v1/responses")
        .header("authorization", format!("Bearer {KEY}"))
        .header("content-type", "application/json")
        .body(Body::from(REQUEST))
        .unwrap();
    let response = create_test_app(h.state.clone()).await.oneshot(request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let mut stream = response.into_body().into_data_stream();
    let first = tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
        .await
        .expect("first event before upstream finishes")
        .unwrap()
        .unwrap();
    assert!(String::from_utf8_lossy(&first).contains("response.created"));
    release.notify_one();
    let mut rest = Vec::new();
    while let Some(chunk) = stream.next().await {
        rest.extend_from_slice(&chunk.unwrap());
    }
    assert!(String::from_utf8_lossy(&rest).contains("response.completed"));
    let row = h.logged("/v1/responses").await;
    assert_eq!((row.prompt_tokens, row.completion_tokens), (Some(1000), Some(500)));
}

#[tokio::test]
async fn a_pool_without_responses_streaming_is_skipped_without_a_health_penalty() {
    let h = harness("resp").await;
    mount_sse(&h, events()).await;
    let plain: Arc<dyn crate::providers::Provider> = Arc::new(NoResponsesStream);
    let up: Arc<dyn crate::providers::Provider> =
        Arc::new(OpenAiProvider::new("up", Some("up"), &format!("{}/v1", h.upstream.uri()), Some("k")));
    h.state.config.router.add_provider(plain.clone()).await;
    h.state.config.router.register_route("resp", vec![plain, up]).await;
    let (status, body) = h.json("/v1/responses", REQUEST).await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let row = h.logged("/v1/responses").await;
    assert_eq!(row.provider.as_deref(), Some("up"));
    assert_eq!(row.cost_msat, Some(token_cost_msat(1000, 500)));
}

struct NoResponsesStream;

#[async_trait::async_trait]
impl crate::providers::Provider for NoResponsesStream {
    fn name(&self) -> &str {
        "plain"
    }
    fn slug(&self) -> &str {
        "plain"
    }
    async fn list_models(&self) -> Result<Vec<async_openai::types::models::Model>, crate::ProviderError> {
        Ok(vec![])
    }
    async fn chat_completions(
        &self,
        _: &crate::providers::ChatRequest,
    ) -> Result<crate::providers::ChatResponse, crate::ProviderError> {
        Err(crate::ProviderError::Unsupported("stub".into()))
    }
    fn chat_completions_stream(
        &self,
        _: &crate::providers::ChatRequest,
    ) -> Result<futures::stream::BoxStream<'static, Result<crate::providers::StreamingChunk, crate::ProviderError>>, crate::ProviderError> {
        Err(crate::ProviderError::Unsupported("stub".into()))
    }
    async fn health_check(&self) -> Result<bool, crate::ProviderError> {
        Ok(true)
    }
}

#[tokio::test]
async fn a_failed_responses_stream_is_not_charged() {
    let h = harness("resp").await;
    Mock::given(method("POST"))
        .and(path("/v1/responses"))
        .respond_with(ResponseTemplate::new(400).set_body_raw(r#"{"error":{"message":"bad"}}"#, "application/json"))
        .mount(&h.upstream)
        .await;
    let (status, _) = h.json("/v1/responses", REQUEST).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let row = h.logged("/v1/responses").await;
    assert_eq!(row.status, "error");
    assert_eq!(h.spent_msat().await, 0);
}
