use super::Database;
use serde::Serialize;

#[derive(Debug, Clone, Serialize, sqlx::FromRow, PartialEq)]
pub struct QuotaCostRow {
    pub provider: String,
    pub model: String,
    pub requests: i64,
    pub fresh_tokens: i64,
    pub cache_write_tokens: i64,
    pub cache_read_tokens: i64,
    pub output_tokens: i64,
    pub list_cost_usd_micro: i64,
    pub quota_units: f64,
    pub window_pct: f64,
    pub metered_requests: i64,
}

impl QuotaCostRow {
    pub fn cost_usd_per_pct(&self) -> Option<f64> {
        (self.window_pct > 0.0).then(|| self.list_cost_usd_micro as f64 / 1_000_000.0 / self.window_pct)
    }

    pub fn units_per_pct(&self) -> Option<f64> {
        (self.window_pct > 0.0).then(|| self.quota_units / self.window_pct)
    }
}

impl Database {
    pub async fn quota_cost_rows(&self, since_ms: i64, window: &str) -> Result<Vec<QuotaCostRow>, sqlx::Error> {
        sqlx::query_as(
            "SELECT provider, model,
                CAST(COUNT(*) AS SIGNED) AS requests,
                CAST(COALESCE(SUM(GREATEST(prompt_tokens - COALESCE(cached_tokens, 0) - COALESCE(cache_write_tokens, 0), 0)), 0) AS SIGNED) AS fresh_tokens,
                CAST(COALESCE(SUM(cache_write_tokens), 0) AS SIGNED) AS cache_write_tokens,
                CAST(COALESCE(SUM(cached_tokens), 0) AS SIGNED) AS cache_read_tokens,
                CAST(COALESCE(SUM(completion_tokens), 0) AS SIGNED) AS output_tokens,
                CAST(COALESCE(SUM(cost_usd_micro), 0) AS SIGNED) AS list_cost_usd_micro,
                COALESCE(SUM(quota_units), 0) AS quota_units,
                COALESCE(SUM(CASE WHEN quota_window = ? AND quota_pct_at_end >= quota_pct_at_start
                    THEN quota_pct_at_end - quota_pct_at_start END), 0) AS window_pct,
                CAST(COALESCE(SUM(quota_window = ? AND quota_pct_at_end >= quota_pct_at_start), 0) AS SIGNED) AS metered_requests
             FROM request_log
             WHERE started_at_ms >= ? AND status = 'ok' AND provider IS NOT NULL AND prompt_tokens IS NOT NULL
             GROUP BY provider, model ORDER BY provider, model",
        )
        .bind(window)
        .bind(window)
        .bind(since_ms)
        .fetch_all(&self.pool)
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Record;

    fn row(id: &str, provider: &str, model: &str, window: Option<&str>, start: Option<f64>, end: Option<f64>) -> Record {
        Record {
            request_id: id.into(),
            started_at_ms: 10_000,
            endpoint: "/v1/messages".into(),
            model: model.into(),
            provider: Some(provider.into()),
            status: "ok".into(),
            attempts: 1,
            prompt_tokens: Some(1000),
            completion_tokens: Some(10),
            cached_tokens: Some(800),
            cache_write_tokens: Some(100),
            cost_usd_micro: Some(2_000_000),
            quota_units: Some(50.0),
            quota_window: window.map(Into::into),
            quota_pct_at_start: start,
            quota_pct_at_end: end,
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn rows_sum_tokens_cost_units_and_window_percent_per_provider_and_model() {
        let db = Database::test().await;
        for r in [
            row("a", "P", "m1", Some("7d"), Some(1.0), Some(1.5)),
            row("b", "P", "m1", Some("7d"), Some(1.5), Some(2.0)),
            row("c", "P", "m1", Some("5h"), Some(10.0), Some(20.0)),
            row("d", "P", "m2", None, None, None),
            row("e", "Q", "m1", Some("7d"), Some(5.0), Some(5.0)),
        ] {
            db.insert_request_log(r).await.unwrap();
        }
        let rows = db.quota_cost_rows(0, "7d").await.unwrap();
        assert_eq!(rows.len(), 3);
        let p_m1 = &rows[0];
        assert_eq!((p_m1.provider.as_str(), p_m1.model.as_str(), p_m1.requests), ("P", "m1", 3));
        assert_eq!((p_m1.fresh_tokens, p_m1.cache_write_tokens, p_m1.cache_read_tokens, p_m1.output_tokens), (300, 300, 2400, 30));
        assert_eq!(p_m1.list_cost_usd_micro, 6_000_000);
        assert_eq!(p_m1.quota_units, 150.0);
        assert!((p_m1.window_pct - 1.0).abs() < 1e-9);
        assert_eq!(p_m1.metered_requests, 2);
        assert!((p_m1.cost_usd_per_pct().unwrap() - 6.0).abs() < 1e-9);
        assert_eq!(rows[1].window_pct, 0.0);
        assert_eq!(rows[1].cost_usd_per_pct(), None);
    }
}
