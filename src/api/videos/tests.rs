use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use tower::util::ServiceExt;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

use crate::api::server::build_app;
use crate::auth::admin::SessionStore;
use crate::db::{Database, NewUser, ProviderType, UserType};
use crate::metrics::MetricsStore;
use crate::providers::video::VideoCall;
use crate::providers::{OpenAiProvider, Provider};
use crate::state::AppState;

mod billing;

async fn app(upstreams: &[(&str, &MockServer)]) -> (axum::Router, Vec<String>) {
    let (state, tokens) = app_state(upstreams, Database::test().await, None).await;
    (build_app(state), tokens)
}

async fn app_state(
    upstreams: &[(&str, &MockServer)],
    db: Database,
    payments: Option<crate::payments::PaymentsState>,
) -> (Arc<AppState>, Vec<String>) {
    let metrics_store = MetricsStore::new(1000);
    let router = Arc::new(crate::router::engine::Router::new(metrics_store.clone(), Arc::new(db.clone())));
    let mut providers: Vec<Arc<dyn Provider>> = Vec::new();
    for (name, server) in upstreams {
        let provider = Arc::new(OpenAiProvider::new(name, Some(name), &server.uri(), Some("k")));
        router.add_provider(provider.clone()).await;
        providers.push(provider);
    }
    router.register_route("veo", providers).await;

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
        payments_state: payments.map(Arc::new),
        oauth_pending: Default::default(),
        model_cache: Default::default(),
        modality_cache: Default::default(),
        limits_cache: Default::default(),
        public_cache: Default::default(),
    });
    let mut tokens = Vec::new();
    for username in ["owner", "other"] {
        state
            .db
            .create_user(NewUser {
                username: Some(username),
                password_hash: Some("x"),
                external_id: None,
                user_type: UserType::Internal,
                is_admin: true,
            })
            .await
            .unwrap();
        tokens.push(session_store.create(username, true, 86400).await);
    }
    (state, tokens)
}

async fn send(app: &axum::Router, token: &str, verb: &str, uri: &str, body: &str) -> (StatusCode, String, Vec<u8>) {
    let request = Request::builder()
        .method(verb)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .header("host", "yalr.test")
        .header("x-forwarded-proto", "https")
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = app.clone().oneshot(request).await.unwrap();
    let status = response.status();
    let content_type = response
        .headers()
        .get("content-type")
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default();
    let body = axum::body::to_bytes(response.into_body(), 1 << 20).await.unwrap();
    (status, content_type, body.to_vec())
}

#[tokio::test]
async fn a_job_fails_over_on_submit_and_stays_on_the_provider_that_took_it() {
    let chat_only = MockServer::start().await;
    let video = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/videos"))
        .respond_with(ResponseTemplate::new(202).set_body_raw(
            r#"{"id":"up 1","polling_url":"https://up.example/videos/up1","status":"pending"}"#,
            "application/json",
        ))
        .expect(1)
        .mount(&video)
        .await;
    Mock::given(method("GET"))
        .and(path("/videos/up%201"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(
            r#"{"id":"up 1","status":"completed","unsigned_urls":["https://up.example/a.mp4"],"usage":{"cost":0.5}}"#,
            "application/json",
        ))
        .mount(&video)
        .await;
    Mock::given(method("GET"))
        .and(path("/videos/up%201/content"))
        .and(query_param("index", "0"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("MP4DATA", "video/mp4"))
        .mount(&video)
        .await;
    let (app, tokens) = app(&[("chat", &chat_only), ("video", &video)]).await;

    let (status, _, body) = send(&app, &tokens[0], "POST", "/v1/videos", r#"{"model":"veo","prompt":"waves","duration":4}"#).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{}", String::from_utf8_lossy(&body));
    let job: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let id = job["id"].as_str().unwrap().to_string();
    assert!(id.starts_with("video-"));
    assert_eq!(job["polling_url"], format!("https://yalr.test/v1/videos/{id}"));
    assert_eq!(job["status"], "pending");

    let (status, _, body) = send(&app, &tokens[0], "GET", &format!("/v1/videos/{id}"), "").await;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let job: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(job["id"], id.as_str());
    assert_eq!(job["unsigned_urls"][0], format!("https://yalr.test/v1/videos/{id}/content?index=0"));
    assert_eq!(job["usage"]["cost"], 0.5);

    let (status, content_type, body) =
        send(&app, &tokens[0], "GET", &format!("/v1/videos/{id}/content?index=0"), "").await;
    assert_eq!((status, content_type.as_str(), body.as_slice()), (StatusCode::OK, "video/mp4", b"MP4DATA".as_slice()));

    let (status, _, _) = send(&app, &tokens[1], "GET", &format!("/v1/videos/{id}"), "").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn no_video_backend_is_reported_as_unsupported() {
    let chat_only = MockServer::start().await;
    let (app, tokens) = app(&[("chat", &chat_only)]).await;

    let (status, _, body) = send(&app, &tokens[0], "POST", "/v1/videos", r#"{"model":"veo","prompt":"waves"}"#).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(String::from_utf8_lossy(&body).contains("model_not_supported"));
}

#[tokio::test]
async fn every_openai_compatible_provider_forwards_video_calls() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("{}", "application/json"))
        .mount(&server)
        .await;

    for kind in [
        ProviderType::OpenAi,
        ProviderType::LlamaCpp,
        ProviderType::Vllm,
        ProviderType::Ollama,
        ProviderType::OpenRouter,
        ProviderType::Ppq,
        ProviderType::Routstr,
    ] {
        let provider = crate::providers::create_provider("p", None, &server.uri(), Some("k"), kind).unwrap();
        let call = VideoCall::Status { job: "j".into() };
        assert!(provider.videos(&call).await.is_ok(), "{kind:?} does not forward video calls");
    }
}
