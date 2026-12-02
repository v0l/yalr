use super::Database;
use crate::providers::provider_trait::QuotaSnapshot;

pub const QUOTA_HISTORY_KEEP_MS: i64 = 90 * 24 * 3600 * 1000;
pub const RESET_STATUS: &str = "reset";

#[derive(Debug, Clone, PartialEq, sqlx::FromRow)]
pub struct QuotaReading {
    pub provider: String,
    pub window: String,
    pub sampled_at_ms: i64,
    pub used_pct: f64,
    pub remaining: Option<i64>,
    pub limit_units: Option<i64>,
    pub resets_at_ms: Option<i64>,
    pub status: String,
}

impl QuotaReading {
    pub fn from_snapshot(provider: &str, q: &QuotaSnapshot, sampled_at_ms: i64) -> Option<Self> {
        let used = crate::providers::quota::quota_used_pct(q)?;
        Some(Self {
            provider: provider.to_string(),
            window: q.window.clone().unwrap_or_default(),
            sampled_at_ms,
            used_pct: used.to_string().parse().ok()?,
            remaining: q.remaining,
            limit_units: q.limit,
            resets_at_ms: q.resets_at,
            status: q.status.clone().unwrap_or_default(),
        })
    }

    fn same_state(&self, other: &Self) -> bool {
        self.used_pct == other.used_pct && self.resets_at_ms == other.resets_at_ms && self.status == other.status
    }
}

const COLUMNS: &str = "provider, `window`, sampled_at_ms, used_pct, remaining, limit_units, resets_at_ms, status";

impl Database {
    async fn insert_quota_reading(&self, r: &QuotaReading) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT IGNORE INTO provider_quota_history \
             (provider, `window`, sampled_at_ms, used_pct, remaining, limit_units, resets_at_ms, status) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&r.provider)
        .bind(&r.window)
        .bind(r.sampled_at_ms)
        .bind(r.used_pct)
        .bind(r.remaining)
        .bind(r.limit_units)
        .bind(r.resets_at_ms)
        .bind(&r.status)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn last_quota_reading(&self, provider: &str, window: &str) -> Result<Option<QuotaReading>, sqlx::Error> {
        sqlx::query_as(&format!(
            "SELECT {COLUMNS} FROM provider_quota_history WHERE provider = ? AND `window` = ? \
             ORDER BY sampled_at_ms DESC LIMIT 1"
        ))
        .bind(provider)
        .bind(window)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn record_quota_reading(&self, reading: &QuotaReading) -> Result<bool, sqlx::Error> {
        let last = self.last_quota_reading(&reading.provider, &reading.window).await?;
        if let Some(last) = &last {
            if last.same_state(reading) {
                return Ok(false);
            }
            if let Some(reset_at) = last.resets_at_ms {
                let rolled = reading.resets_at_ms != last.resets_at_ms
                    && reset_at <= reading.sampled_at_ms
                    && reset_at > last.sampled_at_ms;
                if rolled {
                    let marker = QuotaReading {
                        sampled_at_ms: reset_at,
                        used_pct: 0.0,
                        status: RESET_STATUS.to_string(),
                        resets_at_ms: reading.resets_at_ms,
                        ..reading.clone()
                    };
                    self.insert_quota_reading(&marker).await?;
                }
            }
        }
        self.insert_quota_reading(reading).await?;
        Ok(true)
    }

    pub async fn record_quota_snapshots(&self, provider: &str, quotas: &[QuotaSnapshot], now_ms: i64) -> Result<u64, sqlx::Error> {
        let mut written = 0;
        for q in quotas {
            if let Some(reading) = QuotaReading::from_snapshot(provider, q, now_ms) {
                if self.record_quota_reading(&reading).await? {
                    written += 1;
                }
            }
        }
        Ok(written)
    }

    pub async fn prune_quota_history(&self, now_ms: i64) -> Result<u64, sqlx::Error> {
        let result = sqlx::query("DELETE FROM provider_quota_history WHERE sampled_at_ms < ?")
            .bind(now_ms - QUOTA_HISTORY_KEEP_MS)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }

    pub async fn quota_readings(
        &self,
        provider: &str,
        window: &str,
        since_ms: i64,
    ) -> Result<Vec<QuotaReading>, sqlx::Error> {
        sqlx::query_as(&format!(
            "SELECT {COLUMNS} FROM provider_quota_history WHERE provider = ? AND `window` = ? AND sampled_at_ms >= ? \
             ORDER BY sampled_at_ms"
        ))
        .bind(provider)
        .bind(window)
        .bind(since_ms)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn backfill_quota_history_from_snapshots(&self) -> Result<u64, sqlx::Error> {
        let existing: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM provider_quota_history")
            .fetch_one(&self.pool)
            .await?;
        if existing > 0 {
            return Ok(0);
        }
        let mut rows = self.recent_metrics_snapshots(1000).await?;
        rows.reverse();
        let mut written = 0;
        for (_, json) in rows {
            let Ok(snapshot) = serde_json::from_str::<crate::metrics::MetricsSnapshot>(&json) else { continue };
            for health in snapshot.provider_health {
                if let Some(q) = health.quota {
                    written += self
                        .record_quota_snapshots(&health.provider, &[q], snapshot.timestamp_ms as i64)
                        .await?;
                }
            }
        }
        Ok(written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(window: &str, pct: f32, status: &str, resets_at: i64) -> QuotaSnapshot {
        QuotaSnapshot {
            used_pct: Some(pct),
            window: Some(window.into()),
            status: Some(status.into()),
            resets_at: Some(resets_at),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn the_history_table_exists_after_migration() {
        let db = Database::test().await;
        assert!(db.quota_readings("p", "7d", 0).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_unchanged_reading_is_not_written_twice() {
        let db = Database::test().await;
        let q = [snap("7d", 10.0, "allowed", 900_000)];
        assert_eq!(db.record_quota_snapshots("p", &q, 1_000).await.unwrap(), 1);
        assert_eq!(db.record_quota_snapshots("p", &q, 2_000).await.unwrap(), 0);
        let q2 = [snap("7d", 11.5, "allowed", 900_000)];
        assert_eq!(db.record_quota_snapshots("p", &q2, 3_000).await.unwrap(), 1);
        let rows = db.quota_readings("p", "7d", 0).await.unwrap();
        assert_eq!(rows.iter().map(|r| r.sampled_at_ms).collect::<Vec<_>>(), vec![1_000, 3_000]);
        assert_eq!(rows[1].used_pct, 11.5);
    }

    #[tokio::test]
    async fn a_status_change_alone_writes_a_row() {
        let db = Database::test().await;
        db.record_quota_snapshots("p", &[snap("5h", 100.0, "allowed", 9_000)], 1_000).await.unwrap();
        let n = db.record_quota_snapshots("p", &[snap("5h", 100.0, "rejected", 9_000)], 2_000).await.unwrap();
        assert_eq!(n, 1);
    }

    #[tokio::test]
    async fn a_window_reset_writes_a_zero_row_at_the_reset_time() {
        let db = Database::test().await;
        db.record_quota_snapshots("p", &[snap("5h", 80.0, "allowed", 5_000)], 1_000).await.unwrap();
        db.record_quota_snapshots("p", &[snap("5h", 3.0, "allowed", 23_000)], 7_000).await.unwrap();
        let rows = db.quota_readings("p", "5h", 0).await.unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].sampled_at_ms, 5_000);
        assert_eq!(rows[1].used_pct, 0.0);
        assert_eq!(rows[1].status, RESET_STATUS);
        assert_eq!(rows[2].used_pct, 3.0);
    }

    #[tokio::test]
    async fn windows_and_providers_are_tracked_separately() {
        let db = Database::test().await;
        let both = [snap("5h", 1.0, "allowed", 9_000), snap("7d", 1.0, "allowed", 90_000)];
        assert_eq!(db.record_quota_snapshots("a", &both, 1_000).await.unwrap(), 2);
        assert_eq!(db.record_quota_snapshots("b", &both, 1_000).await.unwrap(), 2);
    }

    #[tokio::test]
    async fn prune_drops_rows_older_than_ninety_days_only() {
        let db = Database::test().await;
        let now = QUOTA_HISTORY_KEEP_MS * 2;
        db.record_quota_snapshots("p", &[snap("7d", 1.0, "allowed", now * 2)], 10).await.unwrap();
        db.record_quota_snapshots("p", &[snap("7d", 2.0, "allowed", now * 2)], now - 1_000).await.unwrap();
        assert_eq!(db.prune_quota_history(now).await.unwrap(), 1);
        assert_eq!(db.quota_readings("p", "7d", 0).await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn backfill_reads_provider_health_from_snapshots_once() {
        let db = Database::test().await;
        let json = |ts: u64, pct: f32| {
            serde_json::to_string(&crate::metrics::MetricsSnapshot {
                timestamp_ms: ts,
                providers: vec![],
                provider_health: vec![crate::metrics::ProviderHealthSnapshot {
                    provider: "p".into(),
                    balance: None,
                    quota: Some(snap("7d", pct, "allowed", 99_000)),
                    quotas: vec![],
                }],
            })
            .unwrap()
        };
        db.save_metrics_snapshot(1_000, &json(1_000, 5.0)).await.unwrap();
        db.save_metrics_snapshot(2_000, &json(2_000, 5.0)).await.unwrap();
        db.save_metrics_snapshot(3_000, &json(3_000, 6.0)).await.unwrap();
        assert_eq!(db.backfill_quota_history_from_snapshots().await.unwrap(), 2);
        assert_eq!(db.backfill_quota_history_from_snapshots().await.unwrap(), 0);
    }
}
