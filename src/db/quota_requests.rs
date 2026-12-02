use super::Database;
use crate::payments::biller::TokenUsage;
use crate::quota_fit::RequestUse;
use crate::quota_units::TokenMix;

impl Database {
    pub async fn quota_request_uses(&self, provider: &str, since_ms: i64) -> Result<Vec<RequestUse>, sqlx::Error> {
        let rows: Vec<(i64, i64, i64, i64, i64, i64)> = sqlx::query_as(
            "SELECT started_at_ms, total_ms, \
             CAST(COALESCE(prompt_tokens, 0) AS SIGNED), CAST(COALESCE(completion_tokens, 0) AS SIGNED), \
             CAST(COALESCE(cached_tokens, 0) AS SIGNED), CAST(COALESCE(cache_write_tokens, 0) AS SIGNED) \
             FROM request_log WHERE provider = ? AND started_at_ms >= ? AND status = 'ok' AND prompt_tokens IS NOT NULL \
             ORDER BY started_at_ms",
        )
        .bind(provider)
        .bind(since_ms)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(start, total, prompt, completion, cached, written)| {
                let usage = TokenUsage {
                    prompt_tokens: prompt.max(0) as u32,
                    completion_tokens: completion.max(0) as u32,
                    cached_tokens: cached.max(0) as u32,
                    cache_write_tokens: written.max(0) as u32,
                };
                RequestUse { completed_ms: start + total.max(0), mix: TokenMix::from_usage(&usage, total) }
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Record;

    #[tokio::test]
    async fn request_uses_count_ok_rows_of_one_provider_and_end_at_completion() {
        let db = Database::test().await;
        let row = |id: &str, provider: &str, status: &str, at: i64| Record {
            request_id: id.into(),
            started_at_ms: at,
            endpoint: "/v1/messages".into(),
            model: "m".into(),
            provider: Some(provider.into()),
            status: status.into(),
            attempts: 1,
            total_ms: 2000,
            prompt_tokens: Some(1000),
            completion_tokens: Some(10),
            cached_tokens: Some(900),
            cache_write_tokens: Some(50),
            ..Default::default()
        };
        for r in [row("a", "P", "ok", 10_000), row("b", "P", "error", 11_000), row("c", "Q", "ok", 12_000), row("d", "P", "ok", 1)] {
            db.insert_request_log(r).await.unwrap();
        }
        let uses = db.quota_request_uses("P", 5_000).await.unwrap();
        assert_eq!(uses.len(), 1);
        assert_eq!(uses[0].completed_ms, 12_000);
        assert_eq!((uses[0].mix.fresh, uses[0].mix.cache_read, uses[0].mix.cache_write, uses[0].mix.output), (50.0, 900.0, 50.0, 10.0));
        assert_eq!(uses[0].mix.seconds, 2.0);
    }
}
