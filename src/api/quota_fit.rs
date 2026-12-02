use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    Json,
};
use serde::{Deserialize, Serialize};

use crate::api::tenant::{bad_request, internal, Scope, TenantError};
use crate::auth::admin::UserExtractor;
use crate::quota_fit::{build_intervals, fit, Column, FitOptions, FitResult};
use crate::state::AppState;

const DAY_MS: i64 = 86_400_000;
const DEFAULT_DAYS: i64 = 14;
const MAX_DAYS: i64 = 90;

#[derive(Deserialize)]
pub struct FitQuery {
    pub window: Option<String>,
    pub days: Option<i64>,
    pub extra: Option<String>,
}

#[derive(Serialize)]
pub struct QuotaFitResponse {
    pub slug: String,
    pub window: String,
    pub days: i64,
    pub readings: usize,
    #[serde(flatten)]
    pub fit: FitResult,
}

pub async fn quota_fit(
    State(state): State<Arc<AppState>>,
    user: UserExtractor,
    Path(slug): Path<String>,
    Query(query): Query<FitQuery>,
) -> Result<Json<QuotaFitResponse>, TenantError> {
    let provider = Scope::from(user).provider(&state, &slug).await?;
    let window = query.window.unwrap_or_else(|| "7d".to_string());
    let days = query.days.unwrap_or(DEFAULT_DAYS).clamp(1, MAX_DAYS);
    let since_ms = chrono::Utc::now().timestamp_millis() - days * DAY_MS;
    let mut columns = Column::TOKENS.to_vec();
    for name in query.extra.as_deref().unwrap_or_default().split(',').filter(|s| !s.is_empty()) {
        columns.push(Column::parse(name).ok_or_else(|| bad_request(&format!("unknown extra column {name}")))?);
    }
    let readings = state.db.quota_readings(&provider.name, &window, since_ms).await.map_err(internal)?;
    let uses = state.db.quota_request_uses(&provider.name, since_ms).await.map_err(internal)?;
    let intervals = build_intervals(&readings, &uses);
    let options = FitOptions { columns: &columns, min_intervals: crate::quota_fit::MIN_INTERVALS, max_condition: crate::quota_fit::MAX_CONDITION };
    Ok(Json(QuotaFitResponse { slug: provider.slug, window, days, readings: readings.len(), fit: fit(&intervals, options) }))
}

#[cfg(test)]
mod tests {
    use crate::api::tenant_tests::tenancy;
    use crate::db::QuotaReading;

    fn reading(provider: &str, at: i64, pct: f64) -> QuotaReading {
        QuotaReading {
            provider: provider.into(),
            window: "7d".into(),
            sampled_at_ms: at,
            used_pct: pct,
            remaining: None,
            limit_units: None,
            resets_at_ms: Some(i64::MAX / 4),
            status: "allowed".into(),
        }
    }

    #[tokio::test]
    async fn routing_config_quota_settings_default_off_and_round_trip() {
        let t = tenancy().await;
        let made = r#"{"name":"q","strategy":"round_robin","health_check_enabled":false,"health_check_interval_seconds":30,"health_check_timeout_seconds":5}"#;
        let (status, body) = t.call(&t.admin, "POST", "/api/routing-configs", made).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["quota_tiebreak"], false);
        assert!(body["quota_warn_hours"].is_null());
        let id = body["id"].as_i64().unwrap();
        let (status, body) = t
            .call(&t.admin, "PUT", &format!("/api/routing-configs/{id}"), r#"{"quota_tiebreak":true,"quota_warn_hours":6.5}"#)
            .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!((body["quota_tiebreak"].clone(), body["quota_warn_hours"].clone()), (true.into(), 6.5.into()));
        let (status, _) = t.call(&t.admin, "PUT", &format!("/api/routing-configs/{id}"), r#"{"quota_warn_hours":-1}"#).await;
        assert_eq!(status, 400);
    }

    #[tokio::test]
    async fn provider_health_quota_carries_the_exhaustion_fields() {
        let t = tenancy().await;
        let slug = t.alice_provider().await;
        let name = t.state.db.get_provider_by_slug(&slug).await.unwrap().unwrap().name;
        let now = chrono::Utc::now().timestamp_millis();
        let reset = now + 10 * 3_600_000;
        let snap = |pct: f32| crate::providers::provider_trait::QuotaSnapshot {
            used_pct: Some(pct),
            window: Some("7d".into()),
            status: Some("allowed".into()),
            resets_at: Some(reset),
            ..Default::default()
        };
        let state = t.state.clone();
        state.db.record_quota_snapshots(&name, &[snap(40.0)], now - 3_600_000).await.unwrap();
        state.db.record_quota_snapshots(&name, &[snap(50.0)], now).await.unwrap();
        state.metrics_emitter.emit_quota(&name, vec![snap(50.0)], None);
        let (status, body) = t.get(&t.alice, "/api/providers").await;
        assert_eq!(status, 200, "{body}");
        let quota = &body["providers"][0]["health"]["quota"];
        assert_eq!(quota["used_pct"], 50.0);
        assert!(quota["burn_pct_per_hour"].as_f64().unwrap() > 9.0);
        assert!(quota["exhausts_at_ms"].as_i64().unwrap() > now);
        assert!(quota["spare_pct_at_reset"].as_f64().unwrap() < 0.0);
        assert!(quota["exhausts_hours_before_reset"].as_f64().unwrap() > 4.0);
        assert_eq!(quota["exhaustion_warning"], false);
        let config = state
            .db
            .create_routing_config(crate::db::NewRoutingConfig {
                name: "w".into(),
                strategy: "round_robin".into(),
                health_check_enabled: false,
                health_check_interval_seconds: 30,
                health_check_timeout_seconds: 5,
            })
            .await
            .unwrap();
        state.db.set_routing_config_quota_settings(config.id, false, Some(2.0)).await.unwrap();
        let (_, body) = t.get(&t.alice, "/api/providers").await;
        assert_eq!(body["providers"][0]["health"]["quota"]["exhaustion_warning"], true);
    }

    #[tokio::test]
    async fn the_endpoint_warns_on_a_thin_history_and_is_owner_scoped() {
        let t = tenancy().await;
        let slug = t.alice_provider().await;
        let name = t.state.db.get_provider_by_slug(&slug).await.unwrap().unwrap().name;
        let now = chrono::Utc::now().timestamp_millis();
        for (i, pct) in [1.0, 2.0, 3.0].into_iter().enumerate() {
            t.state.db.record_quota_reading(&reading(&name, now - 10_000 + i as i64 * 1000, pct)).await.unwrap();
        }
        let (status, body) = t.get(&t.alice, &format!("/api/providers/{slug}/quota-fit?window=7d&days=14")).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["readings"], 3);
        assert_eq!(body["intervals"], 2);
        assert!(body["weights"].is_null());
        assert!(body["warnings"][0].as_str().unwrap().contains("usable intervals"));
        assert_eq!(t.get(&t.bob, &format!("/api/providers/{slug}/quota-fit")).await.0, 404);
        let (bad, _) = t.get(&t.alice, &format!("/api/providers/{slug}/quota-fit?extra=bogus")).await;
        assert_eq!(bad, 400);
    }
}
