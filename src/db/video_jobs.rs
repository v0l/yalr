use super::currency::{self, Settled, Settlement};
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

    pub async fn unsettled_video_jobs(&self) -> Result<Vec<VideoJobRecord>, sqlx::Error> {
        sqlx::query_as::<_, VideoJobRecord>(&format!(
            "SELECT {COLUMNS} FROM video_jobs WHERE settled_at IS NULL ORDER BY created_at"
        ))
        .fetch_all(&self.pool)
        .await
    }

    pub async fn close_video_job(&self, id: &str) -> Result<bool, sqlx::Error> {
        self.settle_video_job(id, None).await.map(|settled| settled.is_some())
    }

    pub async fn settle_video_job(
        &self,
        id: &str,
        charge: Option<Settlement<'_>>,
    ) -> Result<Option<Settled>, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let claimed = sqlx::query("UPDATE video_jobs SET settled_at = CURRENT_TIMESTAMP(3) WHERE id = ? AND settled_at IS NULL")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        if claimed.rows_affected() != 1 {
            return Ok(None);
        }
        let settled = match &charge {
            Some(charge) => currency::apply_usage(&mut tx, charge).await?,
            None => Settled::default(),
        };
        tx.commit().await?;
        Ok(Some(settled))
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
