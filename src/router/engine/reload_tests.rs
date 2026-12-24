use super::*;
use crate::db::{NewProvider, ProviderType, UpdateProvider};
use std::future::Future;
use std::sync::atomic::AtomicUsize;
use tokio::sync::watch;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const HANG_GUARD: Duration = Duration::from_secs(60);
const NEVER: Duration = Duration::from_secs(600);

fn listing(ids: &[&str]) -> serde_json::Value {
    let data: Vec<serde_json::Value> = ids
        .iter()
        .map(|id| serde_json::json!({"id": id, "object": "model", "created": 0, "owned_by": "x"}))
        .collect();
    serde_json::json!({"object": "list", "data": data})
}

async fn backend(ids: &[&str]) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(listing(ids)))
        .mount(&server)
        .await;
    Mock::given(method("GET")).and(path("/health")).respond_with(ResponseTemplate::new(200)).mount(&server).await;
    server
}

async fn model_calls(server: &MockServer) -> usize {
    server.received_requests().await.unwrap().iter().filter(|r| r.url.path() == "/v1/models").count()
}

struct Gated {
    uri: String,
    arrived: Arc<AtomicUsize>,
    held: Arc<AtomicUsize>,
    gate: watch::Sender<bool>,
}

impl Gated {
    fn arrived(&self) -> usize {
        self.arrived.load(Ordering::SeqCst)
    }

    fn held(&self) -> usize {
        self.held.load(Ordering::SeqCst)
    }

    fn release(&self) {
        self.gate.send_replace(true);
    }
}

struct Held(Arc<AtomicUsize>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn gated(ids: &'static [&'static str]) -> Gated {
    let arrived = Arc::new(AtomicUsize::new(0));
    let held = Arc::new(AtomicUsize::new(0));
    let (gate, opened) = watch::channel(false);
    let (on_arrival, on_hold) = (arrived.clone(), held.clone());
    let models = move || {
        let (arrived, held, mut opened) = (on_arrival.clone(), on_hold.clone(), opened.clone());
        async move {
            held.fetch_add(1, Ordering::SeqCst);
            let _held = Held(held);
            arrived.fetch_add(1, Ordering::SeqCst);
            let _ = opened.wait_for(|open| *open).await;
            axum::Json(listing(ids))
        }
    };
    let app = axum::Router::new()
        .route("/v1/models", axum::routing::get(models))
        .route("/health", axum::routing::get(|| async {}));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let uri = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    Gated { uri, arrived, held, gate }
}

async fn until<F: Future<Output = bool>>(what: &str, mut done: impl FnMut() -> F) {
    let poll = async {
        while !done().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    assert!(tokio::time::timeout(HANG_GUARD, poll).await.is_ok(), "never happened: {what}");
}

async fn requests_reach(server: &MockServer, count: usize) {
    until("backend requests", || async move { server.received_requests().await.unwrap().len() >= count }).await;
}

async fn add(db: &Database, slug: &str, uri: &str) -> i64 {
    let url = format!("{uri}/v1");
    db.create_provider(NewProvider {
        name: slug,
        slug,
        base_url: &url,
        api_key: Some("k"),
        provider_type: Some(ProviderType::LlamaCpp),
    })
    .await
    .unwrap()
    .id
}

async fn edit(db: &Database, id: i64, base_url: Option<&str>, api_key: Option<&str>) {
    db.update_provider(
        id,
        UpdateProvider { name: None, slug: None, base_url, api_key: api_key.map(Some), provider_type: None },
    )
    .await
    .unwrap();
}

async fn setup(timeout: Duration) -> (Router, Arc<Database>) {
    let db = Arc::new(Database::test().await);
    let router = Router::new(MetricsStore::new(100), db.clone()).with_list_timeout(timeout);
    (router, db)
}

async fn reload(router: &Router) {
    let done = tokio::time::timeout(HANG_GUARD, router.reload_config()).await;
    done.expect("reload waited for a model list").unwrap();
}

#[tokio::test]
async fn reload_returns_before_a_hung_provider_answers_its_model_list() {
    let (router, db) = setup(NEVER).await;
    let hung = gated(&["acme/slow"]).await;
    add(&db, "hung", &hung.uri).await;
    reload(&router).await;
    assert_eq!(router.index_refreshes_running(), 1);
    assert!(router.full_name_models().await.is_empty());
    assert_eq!(router.get_providers().await.len(), 1);
}

#[tokio::test]
async fn the_old_index_answers_while_the_new_one_is_listed_in_the_background() {
    let (router, db) = setup(NEVER).await;
    let fast = backend(&["acme/a"]).await;
    add(&db, "fast", &fast.uri()).await;
    router.reload_config().await.unwrap();
    router.settle_background().await;
    assert_eq!(router.full_name_models().await, vec!["acme/a".to_string()]);

    let slow = gated(&["acme/b"]).await;
    add(&db, "slow", &slow.uri).await;
    reload(&router).await;
    assert_eq!(router.full_name_models().await, vec!["acme/a".to_string()]);

    slow.release();
    router.settle_background().await;
    assert_eq!(router.full_name_models().await, vec!["acme/a".to_string(), "acme/b".to_string()]);
}

#[tokio::test]
async fn an_unchanged_provider_keeps_its_models_cache_across_a_reload() {
    let (router, db) = setup(full_name::LIST_TIMEOUT).await;
    let kept = backend(&["acme/a"]).await;
    add(&db, "kept", &kept.uri()).await;
    router.reload_config().await.unwrap();
    router.settle_background().await;
    assert_eq!(model_calls(&kept).await, 1);

    let other = backend(&["acme/b"]).await;
    add(&db, "other", &other.uri()).await;
    router.reload_config().await.unwrap();
    router.settle_background().await;
    assert_eq!(model_calls(&kept).await, 1);
    assert_eq!(model_calls(&other).await, 1);
    assert_eq!(router.full_name_models().await, vec!["acme/a".to_string(), "acme/b".to_string()]);
}

#[tokio::test]
async fn a_provider_that_times_out_keeps_its_previous_listing() {
    let (mut router, db) = setup(NEVER).await;
    let first = backend(&["acme/a"]).await;
    let id = add(&db, "flaky", &first.uri()).await;
    router.reload_config().await.unwrap();
    router.settle_background().await;
    assert_eq!(router.full_name_models().await, vec!["acme/a".to_string()]);

    router.list_timeout = Duration::from_secs(2);
    let hung = gated(&["acme/a"]).await;
    edit(&db, id, Some(&format!("{}/v1", hung.uri)), None).await;
    router.reload_config().await.unwrap();
    router.settle_background().await;
    assert_eq!(hung.arrived(), 1);
    assert_eq!(router.full_name_models().await, vec!["acme/a".to_string()]);
}

#[tokio::test]
async fn back_to_back_reloads_run_one_refresh_and_the_latest_config_wins() {
    let (router, db) = setup(NEVER).await;
    let hung = gated(&["acme/hung"]).await;
    add(&db, "hung", &hung.uri).await;
    let old = gated(&["acme/old"]).await;
    let id = add(&db, "moving", &old.uri).await;
    reload(&router).await;
    until("first refresh lists both", || async { hung.arrived() == 1 && old.arrived() == 1 }).await;

    let new = gated(&["acme/new"]).await;
    edit(&db, id, Some(&format!("{}/v1", new.uri)), None).await;
    reload(&router).await;
    until("second refresh lists both", || async { hung.arrived() == 2 && new.arrived() == 1 }).await;
    until("first refresh is dropped", || async { hung.held() == 1 && old.held() == 0 }).await;
    assert_eq!(router.index_refreshes_running(), 1);

    old.release();
    new.release();
    hung.release();
    router.settle_background().await;
    assert_eq!(router.index_refreshes_running(), 0);
    assert_eq!(router.full_name_models().await, vec!["acme/hung".to_string(), "acme/new".to_string()]);
}

#[tokio::test]
async fn reloading_one_provider_keeps_the_running_health_loop() {
    let (router, db) = setup(full_name::LIST_TIMEOUT).await;
    let a = backend(&["acme/a"]).await;
    let b = backend(&["acme/b"]).await;
    let id = add(&db, "a", &a.uri()).await;
    add(&db, "b", &b.uri()).await;
    router.reload_config().await.unwrap();
    router.settle_background().await;
    assert_eq!(router.health_loops_started(), 1);

    edit(&db, id, None, Some("k2")).await;
    router.reload_config().await.unwrap();
    router.settle_background().await;
    assert_eq!(router.health_loops_started(), 1);
    assert_eq!(model_calls(&b).await, 1);
    assert_eq!(model_calls(&a).await, 2);
}

#[tokio::test]
async fn a_pending_user_provider_is_never_polled_in_the_background() {
    let db = Arc::new(Database::test().await);
    let router = Router::new(MetricsStore::new(100), db.clone())
        .with_list_timeout(full_name::LIST_TIMEOUT)
        .with_egress(crate::providers::egress::Egress::loopback_for_tests());
    let alice = db.add_test_user("alice", false).await;
    db.create_routing_config(crate::db::NewRoutingConfig {
        name: "fast".into(),
        strategy: "round_robin".into(),
        health_check_enabled: true,
        health_check_interval_seconds: 1,
        health_check_timeout_seconds: 1,
    })
    .await
    .unwrap();
    let catcher = backend(&["acme/a"]).await;
    let platform = backend(&["acme/b"]).await;
    let url = format!("http://callback-catcher.invalid:{}/v1", catcher.address().port());
    let record = db
        .create_owned_provider(
            alice.id,
            NewProvider { name: "alice/probe", slug: "u1-probe", base_url: &url, api_key: None, provider_type: Some(ProviderType::OpenAi) },
        )
        .await
        .unwrap();
    assert_eq!(record.status, crate::db::PENDING);
    add(&db, "plat", &platform.uri()).await;

    router.reload_config().await.unwrap();
    router.settle_background().await;
    router.refresh_full_name_index().await;
    requests_reach(&platform, 4).await;
    assert_eq!(catcher.received_requests().await.unwrap().len(), 0);

    db.set_provider_status(record.id, crate::db::APPROVED, None, false).await.unwrap();
    router.reload_config().await.unwrap();
    router.settle_background().await;
    requests_reach(&catcher, 2).await;
}

#[derive(Clone, Default)]
struct Captured(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Captured {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

#[tokio::test]
async fn a_pending_provider_with_an_underscore_slug_leaves_no_health_rows() {
    let captured = Captured::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    tracing::callsite::rebuild_interest_cache();
    let db = Arc::new(Database::test().await);
    let router = Router::new(MetricsStore::new(100), db.clone())
        .with_list_timeout(full_name::LIST_TIMEOUT)
        .with_egress(crate::providers::egress::Egress::loopback_for_tests());
    let alice = db.add_test_user("alice", false).await;
    db.create_routing_config(crate::db::NewRoutingConfig {
        name: "fast".into(),
        strategy: "round_robin".into(),
        health_check_enabled: true,
        health_check_interval_seconds: 1,
        health_check_timeout_seconds: 1,
    })
    .await
    .unwrap();
    let platform = backend(&["acme/b"]).await;
    let record = db
        .create_owned_provider(
            alice.id,
            NewProvider {
                name: "alice/pen_test",
                slug: "u1-pen_test",
                base_url: "http://callback-catcher.invalid:9/v1",
                api_key: None,
                provider_type: Some(ProviderType::OpenAi),
            },
        )
        .await
        .unwrap();
    add(&db, "plat", &platform.uri()).await;

    router.reload_config().await.unwrap();
    router.settle_background().await;
    requests_reach(&platform, 5).await;
    tracing::warn!("capture control");
    let log = captured.text();
    assert!(log.contains("capture control"), "capture saw nothing: {log}");
    assert!(!log.contains("pen_test"), "pending provider was logged: {log}");
    let rows = db.health_uptime(0, 0).await.unwrap();
    assert!(rows.iter().all(|r| r.provider_id != record.id), "pending provider got health rows");
}
