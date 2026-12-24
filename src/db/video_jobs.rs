use super::Database;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct VideoJobRecord {
    pub id: String,
    pub user_id: i64,
    pub provider_slug: String,
    pub upstream_id: String,
    pub model: String,
    pub api_key_id: Option<i64>,
    pub request_id: String,
    pub settled: bool,
}

const COLUMNS: &str =
    "id, user_id, provider_slug, upstream_id, model, api_key_id, request_id, settled_at IS NOT NULL AS settled";

impl Database {
    pub async fn insert_video_job(&self, job: &VideoJobRecord) -> Result<(), sqlx::Error> {
        sqlx::query(
            "INSERT INTO video_jobs (id, user_id, provider_slug, upstream_id, model, api_key_id, request_id) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&job.id)
        .bind(job.user_id)
        .bind(&job.provider_slug)
        .bind(&job.upstream_id)
        .bind(&job.model)
        .bind(job.api_key_id)
        .bind(&job.request_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn video_job(&self, id: &str, user_id: i64) -> Result<Option<VideoJobRecord>, sqlx::Error> {
        sqlx::query_as::<_, VideoJobRecord>(&format!("SELECT {COLUMNS} FROM video_jobs WHERE id = ? AND user_id = ?"))
            .bind(id)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await
    }

    pub async fn unsettled_video_jobs(&self, max_age_secs: i64) -> Result<Vec<VideoJobRecord>, sqlx::Error> {
        sqlx::query_as::<_, VideoJobRecord>(&format!(
            "SELECT {COLUMNS} FROM video_jobs WHERE settled_at IS NULL \
             AND created_at >= CURRENT_TIMESTAMP(3) - INTERVAL ? SECOND ORDER BY created_at"
        ))
        .bind(max_age_secs)
        .fetch_all(&self.pool)
        .await
    }

    pub async fn claim_video_job(&self, id: &str) -> Result<bool, sqlx::Error> {
        let done = sqlx::query("UPDATE video_jobs SET settled_at = CURRENT_TIMESTAMP(3) WHERE id = ? AND settled_at IS NULL")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(done.rows_affected() == 1)
    }

    pub async fn release_video_job(&self, id: &str) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE video_jobs SET settled_at = NULL WHERE id = ?").bind(id).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn record_video_job_cost(
        &self,
        job: &VideoJobRecord,
        cost_msat: i64,
        cost_usd: f64,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE request_log SET cost_msat = ? WHERE request_id = ?")
            .bind(cost_msat)
            .bind(&job.request_id)
            .execute(&self.pool)
            .await?;
        match job.api_key_id {
            Some(api_key_id) => self.add_api_key_cost(api_key_id, &job.model, cost_msat, cost_usd).await,
            None => Ok(()),
        }
    }
}
