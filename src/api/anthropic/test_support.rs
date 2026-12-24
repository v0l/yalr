use crate::api::server::create_test_app;
use crate::auth::admin::SessionStore;
use crate::db::{Database, NewApiKey};
use crate::metrics::MetricsStore;
use crate::providers::OpenAiProvider;
use crate::state::AppState;
use std::sync::Arc;

pub const KEY: &str = "sk-anthropic-test";
pub const FUNDS_MSAT: i64 = 10_000_000;

pub struct Fixture {
    pub base: String,
    pub state: Arc<AppState>,
    pub user_id: i64,
}

pub async fn serve(upstream: Option<&str>, billed: bool) -> Fixture {
    use crate::config::{DefaultPricingConfig, PaymentsConfig};
    use crate::payments::{balance::BalanceService, pricing::PricingResolver, PaymentsState};
    let db = Arc::new(Database::test().await);
    let metrics_store = Arc::new(MetricsStore::new(100));
    let router = Arc::new(crate::router::engine::Router::new((*metrics_store).clone(), db.clone()));
    if let Some(upstream) = upstream {
        let provider = Arc::new(OpenAiProvider::new("slow", Some("slow"), upstream, Some("k")));
        router.add_provider(provider.clone()).await;
        router.register_route("slow", vec![provider]).await;
    }
    let balance_service = Arc::new(BalanceService::new(db.clone()));
    let payments_state = billed.then(|| {
        Arc::new(PaymentsState {
            config: PaymentsConfig::default(),
            balance_service: balance_service.clone(),
            pricing_resolver: Arc::new(PricingResolver::new(db.clone(), DefaultPricingConfig::default())),
            gateway: None,
            lnd: None,
            rates: None,
        })
    });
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
        payments_state,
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
    if billed {
        db.execute_raw(
            "INSERT INTO model_pricing (model_name, is_advertised, price_per_1m_input_sats, price_per_1m_output_sats, \
             price_per_request_sats) VALUES ('slow', 1, 1000, 4000, 2)",
        )
        .await
        .unwrap();
        balance_service.credit(user.id, FUNDS_MSAT, "deposit", "seed").await.unwrap();
    }
    let app = create_test_app(state.clone()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.ok() });
    Fixture { base: format!("http://{addr}"), state, user_id: user.id }
}
