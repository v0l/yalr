use super::Database;

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct VideoJobRecord {
    pub id: String,
    pub user_id: i64,
    pub provider_slug: String,
    pub upstream_id: String,
    pub model: String,
}

impl Database {
    pub async fn insert_video_job(&self, job: &VideoJobRecord) -> Result<(), sqlx::Error> {
        sqlx::query("INSERT INTO video_jobs (id, user_id, provider_slug, upstream_id, model) VALUES (?, ?, ?, ?, ?)")
            .bind(&job.id)
            .bind(job.user_id)
            .bind(&job.provider_slug)
            .bind(&job.upstream_id)
            .bind(&job.model)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn video_job(&self, id: &str, user_id: i64) -> Result<Option<VideoJobRecord>, sqlx::Error> {
        sqlx::query_as::<_, VideoJobRecord>(
            "SELECT id, user_id, provider_slug, upstream_id, model FROM video_jobs WHERE id = ? AND user_id = ?",
        )
        .bind(id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
    }
}
