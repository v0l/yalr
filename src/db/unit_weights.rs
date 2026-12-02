use super::Database;
use crate::quota_units::UnitWeights;
use std::collections::HashMap;

impl Database {
    pub async fn unit_weights(&self, provider_id: i64) -> Result<Option<UnitWeights>, sqlx::Error> {
        sqlx::query_as(
            "SELECT input, cache_write, cache_read, `output`, request, per_second FROM provider_unit_weights WHERE provider_id = ?",
        )
        .bind(provider_id)
        .fetch_optional(&self.pool)
        .await
    }

    pub async fn set_unit_weights(&self, provider_id: i64, w: &UnitWeights) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO provider_unit_weights (provider_id, input, cache_write, cache_read, `output`, request, per_second) \
             VALUES (?, ?, ?, ?, ?, ?, ?) \
             ON DUPLICATE KEY UPDATE input = VALUES(input), cache_write = VALUES(cache_write), \
             cache_read = VALUES(cache_read), `output` = VALUES(`output`), request = VALUES(request), \
             per_second = VALUES(per_second)",
        )
        .bind(provider_id)
        .bind(w.input)
        .bind(w.cache_write)
        .bind(w.cache_read)
        .bind(w.output)
        .bind(w.request)
        .bind(w.per_second)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn reset_unit_weights(&self, provider_id: i64) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM provider_unit_weights WHERE provider_id = ?")
            .bind(provider_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn unit_weights_by_provider_name(&self) -> Result<HashMap<String, UnitWeights>, sqlx::Error> {
        let rows: Vec<(String, f64, f64, f64, f64, f64, f64)> = sqlx::query_as(
            "SELECT p.name, w.input, w.cache_write, w.cache_read, w.`output`, w.request, w.per_second \
             FROM provider_unit_weights w JOIN providers p ON p.id = w.provider_id",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(name, input, cache_write, cache_read, output, request, per_second)| {
                (name, UnitWeights { input, cache_write, cache_read, output, request, per_second })
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn weights_round_trip_and_reset_to_nothing() {
        let db = Database::test().await;
        assert_eq!(db.unit_weights(7).await.unwrap(), None);
        let w = UnitWeights { input: 2.0, cache_write: 2.5, cache_read: 0.2, output: 9.0, request: 1.0, per_second: 0.5 };
        db.set_unit_weights(7, &w).await.unwrap();
        assert_eq!(db.unit_weights(7).await.unwrap(), Some(w));
        let w2 = UnitWeights { output: 4.0, ..w };
        db.set_unit_weights(7, &w2).await.unwrap();
        assert_eq!(db.unit_weights(7).await.unwrap(), Some(w2));
        db.reset_unit_weights(7).await.unwrap();
        assert_eq!(db.unit_weights(7).await.unwrap(), None);
    }

    #[tokio::test]
    async fn weights_are_listed_by_provider_name() {
        let db = Database::test().await;
        let p = db
            .create_provider(crate::db::NewProvider {
                name: "Claude A",
                slug: "claude-a",
                base_url: "https://x.example",
                api_key: None,
                provider_type: None,
            })
            .await
            .unwrap();
        let w = UnitWeights { output: 7.0, ..Default::default() };
        db.set_unit_weights(p.id, &w).await.unwrap();
        let map = db.unit_weights_by_provider_name().await.unwrap();
        assert_eq!(map.get("Claude A"), Some(&w));
    }
}
