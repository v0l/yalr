use sqlx::mysql::{MySqlConnectOptions, MySqlPool, MySqlPoolOptions};
use std::str::FromStr;
use std::time::Duration;

mod anonymous;
mod approval;
mod auth_cache;
mod billing_exempt;
mod currency;
pub mod auto_reload;
mod extra_body;
pub mod gateway_payments;
mod import;
mod lnd_payments;
mod metrics_history;
mod modalities;
mod nesting;
mod nostr_identity;
mod ownership;
mod signup_guard;
mod spam_cleanup;
mod payments;
pub mod payouts;
mod pricing;
mod provider_stats;
mod public_stats;
mod providers;
mod quota_cost;
mod quota_history;
mod quota_requests;
mod request_log;
mod routing;
mod routing_preferences;
mod unit_weights;
pub mod testing;
mod types;
mod usage;
mod users;
mod verifications;
mod video_jobs;
pub use video_jobs::VideoJobRecord;

pub use approval::{APPROVED, PENDING, SUSPENDED};
pub use anonymous::{random_hex, AccountInvoice, PublicInvoice};
pub use extra_body::{merge_extra_body, validate_extra_body, ExtraBody};
pub use import::ImportReport;
pub use modalities::DeclaredModalities;
pub use nesting::{NestedLinkError, MAX_NESTING_DEPTH};
pub use quota_cost::QuotaCostRow;
pub use quota_history::{QuotaReading, RESET_STATUS};
pub use request_log::{Bodies, Detail, Filter, Record, Retention, Summary};
pub use payments::{Debit, LedgerEntry};
pub use provider_stats::{ProviderEarning, ProviderModelTraffic, ProviderTraffic};
pub use public_stats::{HealthUptime, RequestCount, RequestSample, SpeedRollup};
pub use currency::{fee_for, FailoverCharge, FailoverPenaltyRow, FailoverPenaltyTotal, milli_per_unit, normalize_currency, Settled, Settlement, SATS};
pub use types::*;
pub use routing_preferences::RoutingPreferences;
pub use users::UserChanges;
pub use verifications::{NewVerification, VerificationRow};
pub use usage::{ApiKeyUsage, HourUsage, ModelUsage, UsageReport, UsageScope};

const DB_MAX_CONNECTIONS: u32 = 32;

pub type Timestamp = chrono::DateTime<chrono::Utc>;

#[derive(Clone)]
pub struct Database {
    pool: MySqlPool,
    pub log_writer: crate::request_log::recorder::Writer,
    auth_cache: auth_cache::AuthCache,
    _test_guard: Option<std::sync::Arc<testing::DropOnLastUse>>,
}

impl Database {
    pub async fn new(database_url: &str) -> Result<Self, sqlx::Error> {
        let pool = connect(database_url).await?;
        sqlx::migrate!("./migrations").run(&pool).await?;
        let db = Self::from_pool(pool);
        let _ = db.backfill_quota_history_from_snapshots().await;
        Ok(db)
    }

    fn from_pool(pool: MySqlPool) -> Self {
        let mut db = Self {
            pool,
            log_writer: crate::request_log::recorder::Writer::disconnected(),
            auth_cache: Default::default(),
            _test_guard: None,
        };
        db.log_writer = crate::request_log::recorder::Writer::spawn(db.clone());
        db
    }

    pub async fn close(&self) -> Result<(), sqlx::Error> {
        self.pool.close().await;
        Ok(())
    }
}

async fn connect(database_url: &str) -> Result<MySqlPool, sqlx::Error> {
    let options = MySqlConnectOptions::from_str(database_url)?
        .charset("utf8mb4")
        .timezone(Some("+00:00".to_string()));
    MySqlPoolOptions::new()
        .max_connections(DB_MAX_CONNECTIONS)
        .acquire_timeout(Duration::from_secs(30))
        .connect_with(options)
        .await
}

#[cfg(test)]
mod tests;
