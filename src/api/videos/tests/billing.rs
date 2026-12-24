use std::sync::Arc;
use std::time::Duration;

use axum::http::StatusCode;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::{app_state, send};
use crate::api::server::build_app;
use crate::api::videos::billing::sweep;
use crate::config::{DefaultPricingConfig, GatewaySettings};
use crate::db::{Database, NewApiKey, NewUser, UserType};
use crate::payments::balance::BalanceService;
use crate::payments::gateway::fake::{FakeGateway, WEBHOOK_SECRET};
use crate::payments::gateway::{GatewaySecrets, GatewayService};
use crate::payments::pricing::PricingResolver;
use crate::payments::PaymentsState;
use crate::state::AppState;

const KEY: &str = "sk-video-billing";
const FUNDS: i64 = 10_000_000;

struct Harness {
    state: Arc<AppState>,
    app: axum::Router,
    buyer: i64,
    upstream: MockServer,
    gateway: FakeGateway,
}

async fn harness(currency: &str, btc_usd: Option<f64>, job: &str) -> Harness {
    let upstream = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/videos"))
        .respond_with(ResponseTemplate::new(202).set_body_raw(r#"{"id":"up","status":"pending"}"#, "application/json"))
        .mount(&upstream)
        .await;
    Mock::given(method("GET"))
        .and(path("/videos/up"))
        .respond_with(ResponseTemplate::new(200).set_body_raw(job.to_string(), "application/json"))
        .mount(&upstream)
        .await;
    Mock::given(method("GET"))
        .and(path("/videos/up/content"))
        .respond_with(ResponseTemplate::new(200).set_body_raw("MP4DATA", "video/mp4"))
        .mount(&upstream)
        .await;

    let gateway = FakeGateway::start().await;
    gateway.state.lock().unwrap().btc_usd = btc_usd;
    let db = Database::test().await;
    let shared = Arc::new(db.clone());
    let settings = GatewaySettings { url: gateway.url.clone(), sandbox: true, ..Default::default() };
    let secrets = GatewaySecrets { api_key: "pgw_test".into(), webhook_secret: WEBHOOK_SECRET.into() };
    let balances = Arc::new(BalanceService::new(shared.clone()));
    let payments = PaymentsState {
        config: Default::default(),
        balance_service: balances,
        pricing_resolver: Arc::new(PricingResolver::new(shared.clone(), DefaultPricingConfig::default())),
        gateway: Some(Arc::new(GatewayService::new(settings, secrets, shared).unwrap())),
        lnd: None,
    };
    let (state, _) = app_state(&[("video", &upstream)], db, Some(payments)).await;

    let buyer = state
        .db
        .create_user(NewUser {
            username: Some("buyer"),
            password_hash: Some("x"),
            external_id: None,
            user_type: UserType::Internal,
            is_admin: false,
        })
        .await
        .unwrap()
        .id;
    state
        .db
        .create_api_key(NewApiKey {
            key_hash: &crate::auth::api_key::hash_api_key(KEY),
            name: "main",
            user_id: buyer,
            last_four: "ling",
            expires_at: None,
        })
        .await
        .unwrap();
    let columns = if currency == "sats" { "price_per_request_sats" } else { "price_per_request_milli" };
    state
        .db
        .execute_raw(&format!(
            "INSERT INTO model_pricing (model_name, is_advertised, currency, {columns}) VALUES ('veo', 1, '{currency}', 2)"
        ))
        .await
        .unwrap();
    state.db.credit_currency(buyer, currency, FUNDS, "deposit", "seed", FUNDS).await.unwrap();
    let app = build_app(state.clone());
    Harness { state, app, buyer, upstream, gateway }
}

impl Harness {
    async fn submit(&self) -> String {
        let (status, _, body) = send(&self.app, KEY, "POST", "/v1/videos", r#"{"model":"veo","prompt":"waves"}"#).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{}", String::from_utf8_lossy(&body));
        serde_json::from_slice::<serde_json::Value>(&body).unwrap()["id"].as_str().unwrap().to_string()
    }

    async fn get(&self, uri: &str) -> StatusCode {
        send(&self.app, KEY, "GET", uri, "").await.0
    }

    async fn spent(&self, currency: &str) -> i64 {
        FUNDS - self.state.db.get_currency_balance(self.buyer, currency).await.unwrap()
    }
}

const COMPLETED: &str = r#"{"id":"up","status":"completed","unsigned_urls":["https://up.example/a.mp4"],"usage":{"cost":0.5}}"#;
const HALF_DOLLAR_MSAT: i64 = 500_000 + 2_000;

#[tokio::test]
async fn a_completed_job_is_billed_its_reported_cost_once() {
    let h = harness("sats", Some(100_000.0), COMPLETED).await;
    let id = h.submit().await;
    assert_eq!(h.spent("sats").await, 0, "nothing is due at submit");

    for _ in 0..2 {
        assert_eq!(h.get(&format!("/v1/videos/{id}")).await, StatusCode::OK);
        assert_eq!(h.spent("sats").await, HALF_DOLLAR_MSAT);
    }
    assert_eq!(h.get(&format!("/v1/videos/{id}/content")).await, StatusCode::OK);
    assert_eq!(h.spent("sats").await, HALF_DOLLAR_MSAT);
}

#[tokio::test]
async fn a_dollar_priced_model_is_billed_in_dollars() {
    let h = harness("usd", None, COMPLETED).await;
    let id = h.submit().await;
    assert_eq!(h.get(&format!("/v1/videos/{id}")).await, StatusCode::OK);
    assert_eq!(h.spent("usd").await, 50_000 + 2);
}

#[tokio::test]
async fn a_euro_priced_model_is_billed_at_the_gateway_rate() {
    let h = harness("eur", Some(100_000.0), COMPLETED).await;
    let id = h.submit().await;
    assert_eq!(h.get(&format!("/v1/videos/{id}")).await, StatusCode::OK);
    assert_eq!(h.spent("eur").await, 45_000 + 2);
}

#[tokio::test]
async fn downloading_without_polling_bills_once() {
    let h = harness("sats", Some(100_000.0), COMPLETED).await;
    let id = h.submit().await;
    for _ in 0..2 {
        assert_eq!(h.get(&format!("/v1/videos/{id}/content")).await, StatusCode::OK);
        assert_eq!(h.spent("sats").await, HALF_DOLLAR_MSAT);
    }
}

#[tokio::test]
async fn a_completed_video_is_not_served_until_it_is_billed() {
    let h = harness("sats", None, COMPLETED).await;
    let uri = format!("/v1/videos/{}/content", h.submit().await);
    assert_eq!(h.get(&uri).await, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(h.spent("sats").await, 0);
    h.gateway.state.lock().unwrap().btc_usd = Some(100_000.0);
    assert_eq!(h.get(&uri).await, StatusCode::OK);
    assert_eq!(h.spent("sats").await, HALF_DOLLAR_MSAT);
}

#[tokio::test]
async fn a_download_during_a_failing_charge_is_not_served() {
    let h = harness("sats", None, COMPLETED).await;
    let uri = format!("/v1/videos/{}/content", h.submit().await);
    h.gateway.state.lock().unwrap().rate_delay = Duration::from_secs(1);
    let later = async {
        tokio::time::sleep(Duration::from_millis(400)).await;
        h.get(&uri).await
    };
    let (first, second) = tokio::join!(h.get(&uri), later);
    assert_eq!((first, second), (StatusCode::SERVICE_UNAVAILABLE, StatusCode::SERVICE_UNAVAILABLE));
}

#[tokio::test]
async fn an_old_unbilled_job_is_still_swept() {
    let h = harness("sats", Some(100_000.0), COMPLETED).await;
    h.submit().await;
    h.state.db.execute_raw("UPDATE video_jobs SET created_at = '2020-01-01'").await.unwrap();
    sweep(&h.state).await;
    assert_eq!(h.spent("sats").await, HALF_DOLLAR_MSAT);
}

async fn status_answers(h: &Harness, status: u16) {
    h.upstream.reset().await;
    Mock::given(method("GET"))
        .and(path("/videos/up"))
        .respond_with(ResponseTemplate::new(status))
        .mount(&h.upstream)
        .await;
}

#[tokio::test]
async fn a_job_the_upstream_forgot_is_closed_unbilled() {
    for status in [404, 410] {
        let h = harness("sats", Some(100_000.0), COMPLETED).await;
        h.submit().await;
        status_answers(&h, status).await;
        sweep(&h.state).await;
        assert!(h.state.db.unsettled_video_jobs().await.unwrap().is_empty(), "{status}");
        assert_eq!(h.spent("sats").await, 0);
    }
}

#[tokio::test]
async fn a_job_stays_open_while_the_upstream_cannot_answer() {
    for status in [401, 405, 429, 500, 501, 503] {
        let h = harness("sats", Some(100_000.0), COMPLETED).await;
        h.submit().await;
        status_answers(&h, status).await;
        sweep(&h.state).await;
        assert_eq!(h.state.db.unsettled_video_jobs().await.unwrap().len(), 1, "{status}");
    }
}

#[tokio::test]
async fn polling_a_forgotten_job_answers_not_found() {
    let h = harness("sats", Some(100_000.0), COMPLETED).await;
    let uri = format!("/v1/videos/{}", h.submit().await);
    status_answers(&h, 404).await;
    assert_eq!(h.get(&uri).await, StatusCode::NOT_FOUND);
    assert!(h.state.db.unsettled_video_jobs().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_job_nobody_polls_is_billed_by_the_sweep() {
    let h = harness("sats", Some(100_000.0), COMPLETED).await;
    h.submit().await;
    sweep(&h.state).await;
    sweep(&h.state).await;
    assert_eq!(h.spent("sats").await, HALF_DOLLAR_MSAT);
}

#[tokio::test]
async fn concurrent_polls_bill_once() {
    let h = harness("sats", Some(100_000.0), COMPLETED).await;
    let uri = format!("/v1/videos/{}", h.submit().await);
    futures::future::join_all((0..8).map(|_| h.get(&uri))).await;
    assert_eq!(h.spent("sats").await, HALF_DOLLAR_MSAT);
}

#[tokio::test]
async fn a_client_that_hangs_up_mid_poll_is_still_billed() {
    let h = harness("sats", Some(100_000.0), COMPLETED).await;
    let uri = format!("/v1/videos/{}", h.submit().await);
    h.gateway.state.lock().unwrap().rate_delay = Duration::from_secs(1);
    assert!(tokio::time::timeout(Duration::from_millis(400), h.get(&uri)).await.is_err());
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(h.spent("sats").await, HALF_DOLLAR_MSAT);
}

#[tokio::test]
async fn a_job_waits_for_the_exchange_rate_before_it_is_billed() {
    let h = harness("sats", None, COMPLETED).await;
    let id = h.submit().await;
    assert_eq!(h.get(&format!("/v1/videos/{id}")).await, StatusCode::OK);
    assert_eq!(h.spent("sats").await, 0);
    h.gateway.state.lock().unwrap().btc_usd = Some(100_000.0);
    sweep(&h.state).await;
    assert_eq!(h.spent("sats").await, HALF_DOLLAR_MSAT);
}

#[tokio::test]
async fn a_completed_job_without_a_reported_cost_pays_the_request_price() {
    let h = harness("sats", Some(100_000.0), r#"{"id":"up","status":"completed"}"#).await;
    let id = h.submit().await;
    assert_eq!(h.get(&format!("/v1/videos/{id}")).await, StatusCode::OK);
    assert_eq!(h.spent("sats").await, 2_000);
}

#[tokio::test]
async fn a_user_owned_provider_cannot_set_the_charge() {
    let h = harness("sats", Some(100_000.0), COMPLETED).await;
    let owner = h.state.db.add_test_user("seller", false).await;
    h.state
        .db
        .execute_raw(&format!("UPDATE model_pricing SET owner_user_id = {} WHERE model_name = 'veo'", owner.id))
        .await
        .unwrap();
    let id = h.submit().await;
    assert_eq!(h.get(&format!("/v1/videos/{id}")).await, StatusCode::OK);
    assert_eq!(h.spent("sats").await, 2_000);
}

#[tokio::test]
async fn the_bill_shows_in_the_api_key_usage() {
    let h = harness("sats", Some(100_000.0), COMPLETED).await;
    let id = h.submit().await;
    assert_eq!(h.get(&format!("/v1/videos/{id}")).await, StatusCode::OK);
    for _ in 0..100 {
        let report = h.state.db.usage_report(crate::db::UsageScope::User(h.buyer), 24).await.unwrap();
        if report.total.requests == 1 && report.total.cost_msat == HALF_DOLLAR_MSAT {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("video cost never reached the usage report");
}

#[tokio::test]
async fn a_job_that_did_not_complete_is_not_billed() {
    for status in ["failed", "cancelled", "expired", "pending", "in_progress"] {
        let job = format!(r#"{{"id":"up","status":"{status}","usage":{{"cost":0.5}}}}"#);
        let h = harness("sats", Some(100_000.0), &job).await;
        let id = h.submit().await;
        assert_eq!(h.get(&format!("/v1/videos/{id}")).await, StatusCode::OK);
        assert_eq!(h.spent("sats").await, 0, "{status}");
    }
}
