//! End to end check that `/v1/chat/completions` with `stream: true` forwards
//! chunks as the upstream produces them rather than all at once at the end.

use crate::api::server::create_test_app;
use crate::auth::admin::SessionStore;
use crate::db::{Database, NewUser, UserType};
use crate::metrics::MetricsStore;
use crate::providers::OpenAiProvider;
use crate::state::AppState;
use axum::{body::Body, routing::post};
use futures::StreamExt;
use std::sync::Arc;
use std::time::{Duration, Instant};

const GAP: Duration = Duration::from_millis(400);
const CHUNKS: usize = 5;

fn sse(delta: &str) -> String {
    format!(
        "data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"slow\",\"choices\":[{{\"index\":0,\"delta\":{{{delta}}},\"finish_reason\":null}}]}}\n\n"
    )
}

/// Upstream that emits one SSE event every `GAP`, then `[DONE]`.
async fn slow_upstream() -> String {
    let handler = || async {
        let events = futures::stream::unfold(0usize, |i| async move {
            if i > CHUNKS {
                return None;
            }
            if i > 0 {
                tokio::time::sleep(GAP).await;
            }
            let body = match i {
                0 => sse(r#""role":"assistant","content":"""#),
                i if i < CHUNKS => sse(&format!(r#""reasoning_content":"t{i} ""#)),
                _ => "data: [DONE]\n\n".to_string(),
            };
            Some((Ok::<_, std::convert::Infallible>(body), i + 1))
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
    format!("http://{addr}/v1")
}

async fn serve_router(upstream: &str) -> (String, String) {
    let db = Database::test().await;
    let metrics_store = MetricsStore::new(1000);
    let router = Arc::new(crate::router::engine::Router::new(metrics_store.clone(), Arc::new(db.clone())));
    let provider = Arc::new(OpenAiProvider::new("slow", Some("slow"), upstream, None));
    router.add_provider(provider.clone()).await;
    router.register_route("slow", vec![provider]).await;

    let session_store = Arc::new(SessionStore::new());
    let state = Arc::new(AppState {
        config: crate::config::AppConfig {
            db: Arc::new(db.clone()),
            router,
            auth_config: crate::auth::nip98::AuthConfig::default(),
            payments_config: None,
            discovery_config: None,
            admin_ui_path: "/app/admin/dist".to_string(),
            host: "0.0.0.0".to_string(),
            port: 3000,
        },
        metrics_emitter: metrics_store.emitter().clone(),
        metrics_store: metrics_store.clone().into(),
        session_store: session_store.clone(),
        db: Arc::new(db),
        payments_state: None,
        oauth_pending: Default::default(),
        model_cache: Default::default(),
        modality_cache: Default::default(),
        limits_cache: Default::default(),
        public_cache: Default::default(),
    });
    state
        .db
        .create_user(NewUser {
            username: Some("admin"),
            password_hash: Some("x"),
            external_id: None,
            user_type: UserType::Internal,
            is_admin: true,
        })
        .await
        .unwrap();
    let token = session_store.create("admin", true, 86400).await;

    let app = create_test_app(state).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.ok() });
    (format!("http://{addr}"), token)
}

const KEY: &str = "sk-disconnect-test";
const FUNDS_MSAT: i64 = 10_000_000;
const PER_REQUEST_MSAT: i64 = 2_000;

fn token_cost_msat(input: i64, output: i64) -> i64 {
    (input * 1000 + output * 4000 + 999) / 1000 + PER_REQUEST_MSAT
}

fn usage_chunk(content: &str) -> String {
    format!(
        "data: {{\"id\":\"c1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"slow\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":\"{content}\"}},\"finish_reason\":null}}],\"usage\":{{\"prompt_tokens\":2000,\"completion_tokens\":100,\"total_tokens\":2100}}}}\n\n"
    )
}

async fn hanging_upstream(first: Option<String>, delay: Duration, whole: Option<String>) -> String {
    let handler = move || {
        let first = first.clone();
        let whole = whole.clone();
        async move {
            if let Some(whole) = whole {
                tokio::time::sleep(delay).await;
                return axum::response::Response::builder()
                    .header("content-type", "application/json")
                    .body(Body::from(whole))
                    .unwrap();
            }
            let events = futures::stream::unfold(0usize, move |i| {
                let first = first.clone();
                async move {
                    match i {
                        0 => match first {
                            Some(first) => Some((Ok::<_, std::convert::Infallible>(first), 1)),
                            None => {
                                tokio::time::sleep(delay).await;
                                None
                            }
                        },
                        _ => {
                            tokio::time::sleep(delay).await;
                            None
                        }
                    }
                }
            });
            axum::response::Response::builder()
                .header("content-type", "text/event-stream")
                .body(Body::from_stream(events))
                .unwrap()
        }
    };
    let app = axum::Router::new().route("/v1/chat/completions", post(handler));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.ok() });
    format!("http://{addr}/v1")
}

struct Billed {
    base: String,
    state: Arc<AppState>,
    user_id: i64,
}

async fn serve_billed(upstream: &str) -> Billed {
    use crate::config::{DefaultPricingConfig, PaymentsConfig};
    use crate::db::NewApiKey;
    use crate::payments::{balance::BalanceService, pricing::PricingResolver, PaymentsState};
    let db = Arc::new(Database::test().await);
    let metrics_store = Arc::new(MetricsStore::new(100));
    let router = Arc::new(crate::router::engine::Router::new((*metrics_store).clone(), db.clone()));
    let provider = Arc::new(OpenAiProvider::new("slow", Some("slow"), upstream, Some("k")));
    router.add_provider(provider.clone()).await;
    router.register_route("slow", vec![provider]).await;
    let balance_service = Arc::new(BalanceService::new(db.clone()));
    let payments = PaymentsState {
        config: PaymentsConfig::default(),
        balance_service: balance_service.clone(),
        pricing_resolver: Arc::new(PricingResolver::new(db.clone(), DefaultPricingConfig::default())),
        gateway: None,
        lnd: None,
        rates: None,
    };
    let state = Arc::new(AppState {
        config: crate::config::AppConfig {
            db: db.clone(),
            router,
            auth_config: Default::default(),
            payments_config: None,
            discovery_config: None,
            admin_ui_path: String::new(),
            host: String::new(),
            port: 0,
        },
        metrics_emitter: metrics_store.emitter().clone(),
        metrics_store,
        session_store: Arc::new(SessionStore::new()),
        db: db.clone(),
        payments_state: Some(Arc::new(payments)),
        oauth_pending: Default::default(),
        model_cache: Default::default(),
        modality_cache: Default::default(),
        limits_cache: Default::default(),
        public_cache: Default::default(),
    });
    let user = db.add_test_user("buyer", false).await;
    db.create_api_key(NewApiKey {
        key_hash: &crate::auth::api_key::hash_api_key(KEY),
        name: "main",
        user_id: user.id,
        last_four: "test",
        expires_at: None,
    })
    .await
    .unwrap();
    db.execute_raw(
        "INSERT INTO model_pricing (model_name, is_advertised, price_per_1m_input_sats, price_per_1m_output_sats, \
         price_per_request_sats) VALUES ('slow', 1, 1000, 4000, 2)",
    )
    .await
    .unwrap();
    balance_service.credit(user.id, FUNDS_MSAT, "deposit", "seed").await.unwrap();
    let app = create_test_app(state.clone()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.ok() });
    Billed { base: format!("http://{addr}"), state, user_id: user.id }
}

impl Billed {
    async fn spent_msat(&self) -> i64 {
        let balance = &self.state.payments_state.as_ref().unwrap().balance_service;
        FUNDS_MSAT - balance.get_balance(self.user_id).await.unwrap()
    }

    async fn logged(&self) -> crate::db::Summary {
        for _ in 0..100 {
            let filter = crate::db::Filter { endpoint: Some("/v1/chat/completions"), ..Default::default() };
            if let Some(row) = self.state.db.list_request_logs(10, filter).await.unwrap().into_iter().next() {
                if row.cost_msat.is_some() {
                    return row;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("no settled request log row");
    }

    async fn usage_rows(&self) -> i64 {
        for _ in 0..100 {
            let usage = self.state.db.api_key_usage_for_user(self.user_id).await.unwrap();
            let tokens: i64 = usage.values().map(|u| u.prompt_tokens + u.completion_tokens).sum();
            if tokens > 0 {
                return tokens;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        0
    }
}

#[tokio::test]
async fn a_client_that_drops_a_chat_stream_is_billed_for_what_was_seen() {
    let upstream = hanging_upstream(Some(usage_chunk("hi")), Duration::from_secs(30), None).await;
    let b = serve_billed(&upstream).await;
    let response = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", b.base))
        .bearer_auth(KEY)
        .json(&serde_json::json!({"model": "slow", "stream": true, "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await
        .unwrap();
    let mut body = response.bytes_stream();
    let first = body.next().await.unwrap().unwrap();
    assert!(first.windows(5).any(|w| w == b"data:"));
    drop(body);
    let row = b.logged().await;
    assert_eq!(row.status, "error");
    assert_eq!(row.error.as_deref(), Some("client disconnected"));
    let cost = token_cost_msat(2000, 100);
    assert_eq!((row.cost_msat, b.spent_msat().await), (Some(cost), cost));
    assert_eq!(b.usage_rows().await, 2100);
}

#[tokio::test]
async fn a_client_that_drops_before_any_chunk_is_not_billed() {
    let upstream = hanging_upstream(None, Duration::from_secs(30), None).await;
    let b = serve_billed(&upstream).await;
    let request = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", b.base))
        .bearer_auth(KEY)
        .timeout(Duration::from_millis(500))
        .json(&serde_json::json!({"model": "slow", "stream": true, "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await;
    assert!(request.is_err() || request.unwrap().bytes().await.is_err());
    let row = b.logged().await;
    assert_eq!(row.error.as_deref(), Some("client disconnected"));
    assert_eq!((row.cost_msat, b.spent_msat().await), (Some(0), 0));
}

#[tokio::test]
async fn a_client_that_drops_a_non_stream_chat_request_is_still_billed() {
    let whole = r#"{"id":"c1","object":"chat.completion","created":0,"model":"slow","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}],"usage":{"prompt_tokens":2000,"completion_tokens":100,"total_tokens":2100}}"#;
    let upstream = hanging_upstream(None, Duration::from_secs(3), Some(whole.to_string())).await;
    let b = serve_billed(&upstream).await;
    let result = reqwest::Client::new()
        .post(format!("{}/v1/chat/completions", b.base))
        .bearer_auth(KEY)
        .timeout(Duration::from_millis(500))
        .json(&serde_json::json!({"model": "slow", "messages": [{"role": "user", "content": "hi"}]}))
        .send()
        .await;
    assert!(result.is_err());
    let row = b.logged().await;
    assert_eq!(row.error.as_deref(), Some("client disconnected"));
    assert_eq!((row.cost_msat, b.spent_msat().await), (Some(PER_REQUEST_MSAT), PER_REQUEST_MSAT));
}

#[tokio::test]
async fn first_chunk_arrives_before_the_upstream_finishes() {
    let upstream = slow_upstream().await;
    let (base, token) = serve_router(&upstream).await;

    let started = Instant::now();
    let response = reqwest::Client::new()
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(token)
        .header("accept-encoding", "gzip, br, zstd")
        .json(&serde_json::json!({
            "model": "slow",
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}],
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(response.headers()["content-type"].to_str().unwrap().starts_with("text/event-stream"));

    let mut body = response.bytes_stream();
    let mut arrivals = Vec::new();
    while let Some(piece) = body.next().await {
        let piece = piece.unwrap();
        if piece.windows(5).any(|w| w == b"data:") {
            arrivals.push(started.elapsed());
        }
    }
    let total = started.elapsed();

    assert!(arrivals.len() >= CHUNKS, "expected several pieces, got {arrivals:?}");
    let first = arrivals[0];
    assert!(
        first < total.saturating_sub(GAP * 2),
        "first chunk at {first:?} but the stream only ended at {total:?}: the response was buffered ({arrivals:?})"
    );
    assert!(
        arrivals[arrivals.len() - 1] - first >= GAP * 2,
        "chunks were not spread out: {arrivals:?}"
    );
}

#[tokio::test]
async fn a_40mb_inference_body_is_not_rejected_with_413() {
    let upstream = slow_upstream().await;
    let (base, token) = serve_router(&upstream).await;

    // 40 MiB of message content. Past the old 32 MB limit; the body limit
    // buffers the whole request before routing, so anything other than 413
    // proves the limit no longer rejects it.
    let payload = format!(
        "{{\"model\":\"slow\",\"stream\":false,\"messages\":[{{\"role\":\"user\",\"content\":\"{}\"}}]}}",
        "x".repeat(40 * 1024 * 1024)
    );
    let response = reqwest::Client::new()
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(token)
        .header("content-type", "application/json")
        .body(payload)
        .send()
        .await
        .unwrap();
    assert_ne!(response.status(), 413);
}

#[tokio::test]
async fn body_over_the_limit_is_an_openai_json_error_with_the_limit() {
    let upstream = slow_upstream().await;
    let (base, token) = serve_router(&upstream).await;

    let limit = crate::api::server::INFERENCE_BODY_LIMIT_BYTES;
    let payload = format!(
        "{{\"model\":\"slow\",\"stream\":false,\"messages\":[{{\"role\":\"user\",\"content\":\"{}\"}}]}}",
        "x".repeat(limit + 1024)
    );
    let response = reqwest::Client::new()
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(token)
        .header("content-type", "application/json")
        .body(payload)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 413);
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body["error"]["type"], "invalid_request_error");
    assert_eq!(body["error"]["code"], "request_too_large");
    assert_eq!(body["error"]["message"], "request body is over the 64 MiB limit");
    assert_eq!(body["error"]["limit_bytes"], limit);
}
