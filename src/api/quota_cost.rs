use std::sync::Arc;

use axum::{
    extract::{Path, Query, State},
    http::header,
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};

use crate::api::tenant::{bad_request, internal, Scope, TenantError};
use crate::auth::admin::UserExtractor;
use crate::db::QuotaCostRow;
use crate::quota_units::UnitWeights;
use crate::state::AppState;

const DAY_MS: i64 = 86_400_000;

#[derive(Deserialize)]
pub struct CostQuery {
    pub window: Option<String>,
    pub days: Option<i64>,
    pub format: Option<String>,
}

#[derive(Serialize)]
pub struct CostLine {
    #[serde(flatten)]
    pub row: QuotaCostRow,
    pub cost_usd_per_pct: Option<f64>,
    pub units_per_pct: Option<f64>,
}

#[derive(Serialize)]
pub struct CostReport {
    pub window: String,
    pub days: i64,
    pub rows: Vec<CostLine>,
}

const CSV_HEADER: &str = "provider,model,requests,fresh_tokens,cache_write_tokens,cache_read_tokens,output_tokens,list_cost_usd,quota_units,window_pct,cost_usd_per_pct,units_per_pct";

fn csv_cell(value: &str) -> String {
    if value.contains([',', '"', '\n']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

fn optional(value: Option<f64>) -> String {
    value.map(|v| format!("{v:.6}")).unwrap_or_default()
}

pub fn to_csv(rows: &[CostLine]) -> String {
    let mut out = String::from(CSV_HEADER);
    out.push('\n');
    for line in rows {
        let r = &line.row;
        out.push_str(&format!(
            "{},{},{},{},{},{},{},{:.6},{:.3},{:.6},{},{}\n",
            csv_cell(&r.provider),
            csv_cell(&r.model),
            r.requests,
            r.fresh_tokens,
            r.cache_write_tokens,
            r.cache_read_tokens,
            r.output_tokens,
            r.list_cost_usd_micro as f64 / 1_000_000.0,
            r.quota_units,
            r.window_pct,
            optional(line.cost_usd_per_pct),
            optional(line.units_per_pct),
        ));
    }
    out
}

pub async fn quota_costs(
    State(state): State<Arc<AppState>>,
    user: UserExtractor,
    Query(query): Query<CostQuery>,
) -> Result<Response, TenantError> {
    let scope = Scope::from(user);
    let window = query.window.unwrap_or_else(|| "7d".to_string());
    let days = query.days.unwrap_or(7).clamp(1, 90);
    let since_ms = chrono::Utc::now().timestamp_millis() - days * DAY_MS;
    let visible: std::collections::HashSet<String> =
        scope.providers(&state).await?.into_iter().map(|p| p.name).collect();
    let rows = state.db.quota_cost_rows(since_ms, &window).await.map_err(internal)?;
    let rows: Vec<CostLine> = rows
        .into_iter()
        .filter(|r| visible.contains(&r.provider))
        .map(|row| CostLine { cost_usd_per_pct: row.cost_usd_per_pct(), units_per_pct: row.units_per_pct(), row })
        .collect();
    match query.format.as_deref() {
        None | Some("json") => Ok(Json(CostReport { window, days, rows }).into_response()),
        Some("csv") => Ok(([(header::CONTENT_TYPE, "text/csv; charset=utf-8")], to_csv(&rows)).into_response()),
        Some(other) => Err(bad_request(&format!("unknown format {other}"))),
    }
}

#[derive(Serialize)]
pub struct WeightsResponse {
    #[serde(flatten)]
    pub weights: UnitWeights,
    pub is_default: bool,
}

pub async fn get_weights(
    State(state): State<Arc<AppState>>,
    user: UserExtractor,
    Path(slug): Path<String>,
) -> Result<Json<WeightsResponse>, TenantError> {
    let provider = Scope::from(user).provider(&state, &slug).await?;
    let stored = state.db.unit_weights(provider.id).await.map_err(internal)?;
    Ok(Json(WeightsResponse { is_default: stored.is_none(), weights: stored.unwrap_or_default() }))
}

pub async fn put_weights(
    State(state): State<Arc<AppState>>,
    user: UserExtractor,
    Path(slug): Path<String>,
    Json(weights): Json<UnitWeights>,
) -> Result<Json<WeightsResponse>, TenantError> {
    let provider = Scope::from(user).provider(&state, &slug).await?;
    if !weights.is_valid() {
        return Err(bad_request("weights must be finite numbers, zero or more"));
    }
    state.db.set_unit_weights(provider.id, &weights).await.map_err(internal)?;
    crate::api::providers::reload(&state).await?;
    Ok(Json(WeightsResponse { weights, is_default: false }))
}

pub async fn delete_weights(
    State(state): State<Arc<AppState>>,
    user: UserExtractor,
    Path(slug): Path<String>,
) -> Result<Json<WeightsResponse>, TenantError> {
    let provider = Scope::from(user).provider(&state, &slug).await?;
    state.db.reset_unit_weights(provider.id).await.map_err(internal)?;
    crate::api::providers::reload(&state).await?;
    Ok(Json(WeightsResponse { weights: UnitWeights::default(), is_default: true }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tenant_tests::tenancy;
    use crate::db::Record;

    fn line(provider: &str, model: &str, pct: f64) -> CostLine {
        let row = QuotaCostRow {
            provider: provider.into(),
            model: model.into(),
            requests: 2,
            fresh_tokens: 10,
            cache_write_tokens: 20,
            cache_read_tokens: 30,
            output_tokens: 40,
            list_cost_usd_micro: 1_500_000,
            quota_units: 300.0,
            window_pct: pct,
            metered_requests: 2,
        };
        CostLine { cost_usd_per_pct: row.cost_usd_per_pct(), units_per_pct: row.units_per_pct(), row }
    }

    #[test]
    fn csv_has_a_header_quotes_commas_and_leaves_unmetered_ratios_empty() {
        let csv = to_csv(&[line("A, Inc", "m\"x", 0.5), line("B", "m", 0.0)]);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[0], CSV_HEADER);
        assert_eq!(lines[1], "\"A, Inc\",\"m\"\"x\",2,10,20,30,40,1.500000,300.000,0.500000,3.000000,600.000000");
        assert_eq!(lines[2], "B,m,2,10,20,30,40,1.500000,300.000,0.000000,,");
    }

    #[tokio::test]
    async fn weights_are_owner_scoped_validated_and_reset_to_default() {
        let t = tenancy().await;
        let slug = t.alice_provider().await;
        let uri = format!("/api/providers/{slug}/unit-weights");
        let (status, body) = t.get(&t.alice, &uri).await;
        assert_eq!((status, body["is_default"].clone(), body["cache_read"].clone()), (200, true.into(), 0.1.into()));
        let put = r#"{"input":1,"cache_write":1.5,"cache_read":0.2,"output":6,"request":0,"per_second":0}"#;
        let (status, body) = t.call(&t.alice, "PUT", &uri, put).await;
        assert_eq!((status, body["is_default"].clone()), (200, false.into()));
        assert_eq!(t.get(&t.alice, &uri).await.1["output"], 6.0);
        assert_eq!(t.call(&t.bob, "PUT", &uri, put).await.0, 404);
        let bad = r#"{"input":-1,"cache_write":1,"cache_read":1,"output":1,"request":0,"per_second":0}"#;
        assert_eq!(t.call(&t.alice, "PUT", &uri, bad).await.0, 400);
        let (_, body) = t.call(&t.alice, "DELETE", &uri, "").await;
        assert_eq!(body["is_default"], true);
    }

    #[tokio::test]
    async fn the_cost_report_lists_only_visible_providers_and_serves_csv() {
        let t = tenancy().await;
        let slug = t.alice_provider().await;
        let name = t.state.db.get_provider_by_slug(&slug).await.unwrap().unwrap().name;
        let now = chrono::Utc::now().timestamp_millis();
        for (id, provider) in [("x1", name.as_str()), ("x2", "someone-else")] {
            t.state
                .db
                .insert_request_log(Record {
                    request_id: id.into(),
                    started_at_ms: now,
                    endpoint: "/v1/messages".into(),
                    model: "m".into(),
                    provider: Some(provider.into()),
                    status: "ok".into(),
                    attempts: 1,
                    prompt_tokens: Some(100),
                    completion_tokens: Some(5),
                    cost_usd_micro: Some(1000),
                    quota_units: Some(7.0),
                    quota_window: Some("7d".into()),
                    quota_pct_at_start: Some(1.0),
                    quota_pct_at_end: Some(1.25),
                    ..Default::default()
                })
                .await
                .unwrap();
        }
        let (status, body) = t.get(&t.alice, "/api/quota-costs?window=7d&days=1").await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["rows"].as_array().unwrap().len(), 1);
        assert_eq!(body["rows"][0]["window_pct"], 0.25);
        assert_eq!(body["rows"][0]["cost_usd_per_pct"], 0.004);
        let (status, body) = t.get(&t.admin, "/api/quota-costs?format=csv").await;
        assert_eq!(status, 200);
        assert!(body.as_str().unwrap().starts_with("provider,model,requests"), "{body}");
        assert_eq!(t.get(&t.alice, "/api/quota-costs?format=xml").await.0, 400);
    }
}
