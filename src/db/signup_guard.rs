use chrono::{DateTime, Utc};

use super::Database;

impl Database {
    pub async fn record_signup_ip(&self, user_id: i64, key: &str) -> Result<(), sqlx::Error> {
        sqlx::query("UPDATE users SET signup_ip = ? WHERE id = ?").bind(key).bind(user_id).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn signups_from_since(&self, key: &str, since: DateTime<Utc>) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar("SELECT CAST(COUNT(*) AS SIGNED) FROM users WHERE signup_ip = ? AND created_at >= ?")
            .bind(key)
            .bind(since)
            .fetch_one(&self.pool)
            .await
    }

    pub async fn signups_since(&self, since: DateTime<Utc>, anonymous: bool) -> Result<i64, sqlx::Error> {
        let sql = if anonymous {
            "SELECT CAST(COUNT(*) AS SIGNED) FROM users WHERE created_at >= ? AND is_admin = FALSE AND username LIKE 'anon\\_%'"
        } else {
            "SELECT CAST(COUNT(*) AS SIGNED) FROM users WHERE created_at >= ? AND is_admin = FALSE \
             AND (username IS NULL OR username NOT LIKE 'anon\\_%')"
        };
        sqlx::query_scalar(sql).bind(since).fetch_one(&self.pool).await
    }

    pub async fn spend_pow(&self, id: &str, expires_at: DateTime<Utc>) -> Result<bool, sqlx::Error> {
        sqlx::query("DELETE FROM pow_spent WHERE expires_at < UTC_TIMESTAMP(3)").execute(&self.pool).await?;
        let inserted = sqlx::query("INSERT IGNORE INTO pow_spent (id, expires_at) VALUES (?, ?)")
            .bind(id)
            .bind(expires_at)
            .execute(&self.pool)
            .await?;
        Ok(inserted.rows_affected() == 1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn signups_are_counted_per_address_and_by_kind() {
        let db = Database::test().await;
        let hour_ago = Utc::now() - chrono::Duration::hours(1);
        let a = db.add_test_user("a1", false).await;
        let b = db.add_test_user("anon_123", false).await;
        db.add_test_user("root", true).await;
        db.record_signup_ip(a.id, "1.2.3.4").await.unwrap();
        db.record_signup_ip(b.id, "1.2.3.4").await.unwrap();
        assert_eq!(db.signups_from_since("1.2.3.4", hour_ago).await.unwrap(), 2);
        assert_eq!(db.signups_from_since("5.6.7.8", hour_ago).await.unwrap(), 0);
        assert_eq!(db.signups_since(hour_ago, false).await.unwrap(), 1);
        assert_eq!(db.signups_since(hour_ago, true).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn a_proof_of_work_id_is_spent_once() {
        let db = Database::test().await;
        let later = Utc::now() + chrono::Duration::minutes(5);
        assert!(db.spend_pow("abc", later).await.unwrap());
        assert!(!db.spend_pow("abc", later).await.unwrap());
    }
}
