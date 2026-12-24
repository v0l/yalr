use std::sync::Arc;
use std::time::Duration;

use crate::db::VideoJobRecord;
use crate::payments::biller::{usd_to_units, Admission, BillingEngine, BillingError};
use crate::payments::provider::ProviderKind;
use crate::payments::PaymentsState;
use crate::providers::video::{JobOutcome, VideoJob};
use crate::state::AppState;

const SWEEP_EVERY: Duration = Duration::from_secs(30);
const SWEEP_MAX_AGE_SECS: i64 = 2 * 24 * 60 * 60;

#[derive(Debug, thiserror::Error)]
pub enum SettleError {
    #[error(transparent)]
    Store(#[from] sqlx::Error),
    #[error(transparent)]
    Billing(#[from] BillingError),
    #[error("No BTC exchange rate to price the job in {0}")]
    NoRate(String),
}

pub async fn settle(state: &AppState, record: &VideoJobRecord, job: &VideoJob) -> Result<(), SettleError> {
    let reported = match job.outcome() {
        JobOutcome::Running => return Ok(()),
        JobOutcome::Failed => {
            state.db.claim_video_job(&record.id).await?;
            return Ok(());
        }
        JobOutcome::Completed { reported_cost_usd } => reported_cost_usd,
    };
    if record.settled || !state.db.claim_video_job(&record.id).await? {
        return Ok(());
    }
    match charge(state, record, reported).await {
        Ok(billed_msat) => {
            tracing::info!(job = %record.id, model = %record.model, billed = billed_msat, reported_cost_usd = reported, "Video job billed");
            if let Err(error) = state.db.record_video_job_cost(record, billed_msat, reported.unwrap_or(0.0)).await {
                tracing::error!(%error, job = %record.id, "Failed to record video job cost");
            }
            Ok(())
        }
        Err(error) => {
            state.db.release_video_job(&record.id).await?;
            Err(error)
        }
    }
}

async fn charge(state: &AppState, record: &VideoJobRecord, reported: Option<f64>) -> Result<i64, SettleError> {
    let Some(payments) = &state.payments_state else {
        return Ok(0);
    };
    if state.db.is_billing_exempt(record.user_id).await? {
        return Ok(0);
    }
    let provider = state.db.get_provider_by_slug(&record.provider_slug).await?;
    let pricing = payments
        .pricing_resolver
        .resolve_served(&record.model, provider.as_ref().map(|p| p.name.as_str()))
        .await;
    if pricing.is_free {
        return Ok(0);
    }
    let cost = match reported.filter(|_| pricing.owner_user_id.is_none()) {
        Some(cost_usd) => converted(payments, cost_usd, &pricing.currency).await?,
        None => 0,
    };
    let engine = BillingEngine::new(payments.balance_service.clone(), payments.pricing_resolver.clone())
        .with_fee_ppm(payments.config.provider_fee_ppm);
    let admission = Admission {
        request_id: record.request_id.clone(),
        user_id: record.user_id,
        model: record.model.clone(),
        is_free: false,
    };
    Ok(engine.finalize_amount(&admission, &pricing, cost.saturating_add(pricing.request_units())).await?)
}

async fn converted(payments: &PaymentsState, cost_usd: f64, currency: &str) -> Result<i64, SettleError> {
    if let Some(units) = usd_to_units(cost_usd, currency, None, None) {
        return Ok(units);
    }
    let source = payments.provider();
    let (btc_usd, btc_local) = match &source {
        Some(source) => (source.btc_rate("USD").await, source.btc_rate(&currency.to_ascii_uppercase()).await),
        None => (None, None),
    };
    match usd_to_units(cost_usd, currency, btc_usd, btc_local) {
        Some(units) => Ok(units),
        None if source.is_some_and(|s| s.kind() == ProviderKind::Gateway) => {
            Err(SettleError::NoRate(currency.to_string()))
        }
        None => {
            tracing::error!(currency, cost_usd, "No BTC rate source, video job billed at the request price only");
            Ok(0)
        }
    }
}

pub async fn sweep(state: &AppState) {
    let jobs = match state.db.unsettled_video_jobs(SWEEP_MAX_AGE_SECS).await {
        Ok(jobs) => jobs,
        Err(error) => {
            tracing::error!(%error, "Failed to list unbilled video jobs");
            return;
        }
    };
    for record in jobs {
        match state.config.router.video_status(&record.provider_slug, &record.upstream_id).await {
            Ok(job) => {
                if let Err(error) = settle(state, &record, &job).await {
                    tracing::error!(%error, job = %record.id, "Failed to bill video job");
                }
            }
            Err(error) => tracing::warn!(%error, job = %record.id, "Failed to poll unbilled video job"),
        }
    }
}

pub fn spawn_sweeper(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(SWEEP_EVERY);
        loop {
            tick.tick().await;
            sweep(&state).await;
        }
    });
}
