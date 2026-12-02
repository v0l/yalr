use super::full_name_tests::{add_owned, world, Listed};
use super::*;
use crate::router::preference::Preference;

const MODEL: &str = "acme/m-1";

async fn rate_limit(w: &super::full_name_tests::World, provider: &str) {
    w.metrics
        .record(crate::metrics::ProviderMetrics {
            provider: provider.to_string(),
            model: MODEL.to_string(),
            timestamp_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64,
            event: crate::metrics::MetricsEvent::Failure(crate::metrics::FailureDetails {
                error_type: crate::metrics::ErrorType::RateLimit,
                error_code: None,
                error_message: "429".to_string(),
                retry_after_ms: Some(60_000),
                status_code: Some(429),
                ..Default::default()
            }),
            user: None,
        })
        .await;
}

#[tokio::test]
async fn a_sticky_pin_is_recorded_on_the_served_candidate() {
    let w = world().await;
    let a = Listed::new("a", &["x"]);
    let b = Listed::new("b", &["x"]);
    w.router.add_provider(a.clone()).await;
    w.router.add_provider(b.clone()).await;
    w.router.register_route("code", vec![a, b]).await;
    let key = SessionKey::new(None, "code", Some("s")).unwrap();
    w.router.sticky.pin(&key, "b");
    let ranked = w.router.collect_routed("code", Some(&key), None).await.unwrap();
    let selection = ranked[0].selection.clone().unwrap();
    assert_eq!(ranked[0].provider.name(), "b");
    assert!(selection.pinned);
    assert_eq!(selection.strategy, "round_robin");
    assert_eq!(selection.position, 0);
    assert!(!ranked[1].selection.clone().unwrap().pinned);
}

#[tokio::test]
async fn a_floor_request_records_the_preference_with_source_request() {
    let w = world().await;
    for (name, price) in [("dear", 3_000_000), ("cheap", 1_000_000)] {
        add_owned(&w, None, &Listed::new(name, &[MODEL]), MODEL, Some(price)).await;
    }
    let ranked = w.router.collect_routed_preferring(MODEL, None, None, Some(Preference::Cheapest)).await.unwrap();
    let preference = ranked[0].selection.clone().unwrap().preference.unwrap();
    assert_eq!((preference.value.as_str(), preference.source.as_str()), ("cheapest", "request"));
    let ranked = w.router.collect_routed_preferring(MODEL, None, None, None).await.unwrap();
    let preference = ranked[0].selection.clone().unwrap().preference.unwrap();
    assert_eq!((preference.value.as_str(), preference.source.as_str()), ("balanced", "default"));
}

#[tokio::test]
async fn a_cooling_provider_is_listed_as_skipped_with_its_reason() {
    let w = world().await;
    let sick = Listed::new("sick", &["x"]);
    let well = Listed::new("well", &["x"]);
    w.router.add_provider(sick.clone()).await;
    w.router.add_provider(well.clone()).await;
    w.router.register_route("code", vec![sick, well]).await;
    rate_limit(&w, "sick").await;
    let ranked = w.router.collect_routed("code", None, None).await.unwrap();
    assert_eq!(ranked[0].provider.name(), "well");
    let skipped = ranked[0].selection.clone().unwrap().skipped;
    assert_eq!(skipped.len(), 1);
    assert_eq!(skipped[0].provider, "sick");
    assert!(skipped[0].reason.starts_with("cooling"), "{}", skipped[0].reason);
}

#[tokio::test]
async fn a_degraded_provider_is_listed_as_skipped_with_reason_degraded() {
    let w = world().await;
    let poor = Listed::new("poor", &["x"]);
    let well = Listed::new("well", &["x"]);
    w.router.add_provider(poor.clone()).await;
    w.router.add_provider(well.clone()).await;
    w.router.register_route("code", vec![poor, well]).await;
    w.metrics
        .record(crate::metrics::ProviderMetrics {
            provider: "poor".to_string(),
            model: String::new(),
            timestamp_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64,
            event: crate::metrics::MetricsEvent::Balance(crate::providers::CurrencyAmount::Msats(0)),
            user: None,
        })
        .await;
    let ranked = w.router.collect_routed("code", None, None).await.unwrap();
    assert_eq!(ranked[0].provider.name(), "well");
    let skipped = ranked[0].selection.clone().unwrap().skipped;
    assert_eq!(skipped, vec![crate::router::selection::Skipped::new("poor", "degraded")]);
}

#[tokio::test]
async fn the_chat_trace_carries_the_selection_of_the_serving_provider() {
    let w = world().await;
    let a = Listed::new("a", &["x"]);
    w.router.add_provider(a.clone()).await;
    w.router.register_route("code", vec![a]).await;
    let trace = crate::request_log::Trace::new();
    w.router.chat_completions(&super::full_name_tests::chat("code", &trace), None).await.unwrap();
    let selection = trace.selection().unwrap();
    assert_eq!(selection.strategy, "round_robin");
    assert_eq!(selection.position, 0);
}
