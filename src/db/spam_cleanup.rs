use chrono::{DateTime, Utc};

use super::Database;

const UNUSED_ACCOUNTS: &str = "FROM users u WHERE u.created_at >= ? AND u.created_at < ? AND u.is_admin = FALSE \
    AND NOT EXISTS (SELECT 1 FROM balance_transactions x WHERE x.user_id = u.id) \
    AND NOT EXISTS (SELECT 1 FROM legacy_lightning_invoices x WHERE x.user_id = u.id) \
    AND NOT EXISTS (SELECT 1 FROM legacy_fiat_orders x WHERE x.user_id = u.id) \
    AND NOT EXISTS (SELECT 1 FROM gateway_payments x WHERE x.user_id = u.id) \
    AND NOT EXISTS (SELECT 1 FROM payouts x WHERE x.user_id = u.id) \
    AND NOT EXISTS (SELECT 1 FROM user_balances x WHERE x.user_id = u.id AND (x.balance_msat <> 0 OR x.lifetime_deposited_msat <> 0)) \
    AND NOT EXISTS (SELECT 1 FROM user_currency_balances x WHERE x.user_id = u.id AND (x.balance_milli <> 0 OR x.lifetime_deposited_milli <> 0)) \
    AND NOT EXISTS (SELECT 1 FROM providers p WHERE p.owner_user_id = u.id AND p.status = 'approved')";

impl Database {
    pub async fn count_unused_accounts(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<i64, sqlx::Error> {
        let (count,): (i64,) = sqlx::query_as(&format!("SELECT CAST(COUNT(*) AS SIGNED) {UNUSED_ACCOUNTS}"))
            .bind(from)
            .bind(to)
            .fetch_one(&self.pool)
            .await?;
        Ok(count)
    }

    pub async fn delete_unused_accounts(&self, from: DateTime<Utc>, to: DateTime<Utc>) -> Result<u64, sqlx::Error> {
        let ids: Vec<(i64,)> = sqlx::query_as(&format!("SELECT u.id {UNUSED_ACCOUNTS}"))
            .bind(from)
            .bind(to)
            .fetch_all(&self.pool)
            .await?;
        let mut deleted = 0;
        for (id,) in ids {
            if self.delete_user(id).await? {
                deleted += 1;
            }
        }
        Ok(deleted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{NewProvider, NewRoutingConfig};

    fn window() -> (DateTime<Utc>, DateTime<Utc>) {
        (Utc::now() - chrono::Duration::hours(1), Utc::now() + chrono::Duration::hours(1))
    }

    #[tokio::test]
    async fn only_accounts_with_no_money_and_no_approved_provider_in_range_are_removed() {
        let db = Database::test().await;
        let spam = db.add_test_user("spam", false).await;
        let admin = db.add_test_user("boss", true).await;
        let funded = db.add_test_user("funded", false).await;
        let approved = db.add_test_user("approved", false).await;
        let invoiced = db.add_test_user("invoiced", false).await;
        let old = db.add_test_user("old", false).await;
        let pending = db.add_test_user("pending", false).await;
        db.execute_raw(&format!(
            "INSERT INTO user_balances (user_id, balance_msat, lifetime_deposited_msat) VALUES ({}, 5, 5)",
            funded.id
        ))
        .await
        .unwrap();
        db.execute_raw(&format!(
            "INSERT INTO gateway_payments (public_id, user_id, currency, amount_milli) VALUES ('p1', {}, 'sat', 1000)",
            invoiced.id
        ))
        .await
        .unwrap();
        db.execute_raw(&format!("UPDATE users SET created_at = '2020-01-01 00:00:00' WHERE id = {}", old.id)).await.unwrap();
        let slug = format!("u{}-ok", approved.id);
        let provider = db
            .create_owned_provider(approved.id, NewProvider { name: &slug, slug: &slug, base_url: "http://8.8.8.8/v1", api_key: None, provider_type: None })
            .await
            .unwrap();
        db.set_provider_status(provider.id, crate::db::APPROVED, None, false).await.unwrap();
        let slug = format!("u{}-wait", pending.id);
        db.create_owned_provider(pending.id, NewProvider { name: &slug, slug: &slug, base_url: "http://8.8.8.8/v1", api_key: None, provider_type: None })
            .await
            .unwrap();
        db.create_owned_routing_config(
            Some(spam.id),
            NewRoutingConfig {
                name: "spam/c".into(),
                strategy: "round_robin".into(),
                health_check_enabled: false,
                health_check_interval_seconds: 30,
                health_check_timeout_seconds: 10,
            },
        )
        .await
        .unwrap();

        let (from, to) = window();
        assert_eq!(db.count_unused_accounts(from, to).await.unwrap(), 2);
        assert_eq!(db.delete_unused_accounts(from, to).await.unwrap(), 2);
        for kept in [admin.id, funded.id, approved.id, invoiced.id, old.id] {
            assert!(db.get_user_by_id(kept).await.unwrap().is_some(), "{kept}");
        }
        for gone in [spam.id, pending.id] {
            assert!(db.get_user_by_id(gone).await.unwrap().is_none(), "{gone}");
        }
        assert!(db.list_routing_configs_owned_by(spam.id).await.unwrap().is_empty());
        assert!(db.list_providers_owned_by(pending.id).await.unwrap().is_empty());
    }
}
