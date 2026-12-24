use std::sync::Arc;
use std::time::Duration;

use crate::db::VideoJobRecord;
use crate::payments::biller::{usd_to_units, Admission, BillingEngine, BillingError};
use crate::payments::pricing::ResolvedPricing;
use crate::payments::provider::ProviderKind;
use crate::payments::PaymentsState;
use crate::providers::video::{JobOutcome, VideoJob};
use crate::router::engine::RouterError;
use crate::ProviderError;
use crate::state::AppState;

const SWEEP_EVERY: Duration = Duration::from_secs(30);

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
            state.db.close_video_job(&record.id).await?;
            return Ok(());
        }
        JobOutcome::Completed { reported_cost_usd } => reported_cost_usd,
    };
    if record.settled {
        return Ok(());
    }
    let Some(billed_msat) = charge(state, record, reported).await? else {
        return Ok(());
    };
    tracing::info!(job = %record.id, model = %record.model, billed = billed_msat, reported_cost_usd = reported, "Video job billed");
    if let Err(error) = state.db.record_video_job_cost(record, billed_msat, reported.unwrap_or(0.0)).await {
        tracing::error!(%error, job = %record.id, "Failed to record video job cost");
    }
    Ok(())
}

async fn charge(state: &AppState, record: &VideoJobRecord, reported: Option<f64>) -> Result<Option<i64>, SettleError> {
    let free = || async { Ok(state.db.close_video_job(&record.id).await?.then_some(0)) };
    let Some(payments) = &state.payments_state else {
        return free().await;
    };
    if state.db.is_billing_exempt(record.user_id).await? {
        return free().await;
    }
    let pricing = served_pricing(state, payments, &record.model, &record.provider_slug).await?;
    if pricing.is_free {
        return free().await;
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
    let settlement = engine.settlement(&admission, &pricing, cost.saturating_add(pricing.request_units()));
    Ok(state.db.settle_video_job(&record.id, Some(settlement)).await?.map(|settled| settled.debited))
}

async fn served_pricing(
    state: &AppState,
    payments: &PaymentsState,
    model: &str,
    provider_slug: &str,
) -> Result<ResolvedPricing, sqlx::Error> {
    let provider = state.db.get_provider_by_slug(provider_slug).await?;
    Ok(payments.pricing_resolver.resolve_served(model, provider.as_ref().map(|p| p.name.as_str())).await)
}

pub async fn unconvertible_currency(state: &AppState, user_id: i64, model: &str) -> Result<Option<String>, sqlx::Error> {
    let Some(payments) = &state.payments_state else {
        return Ok(None);
    };
    if payments.provider().is_some_and(|s| s.kind() == ProviderKind::Gateway) || state.db.is_billing_exempt(user_id).await? {
        return Ok(None);
    }
    for (provider, _) in state.config.router.candidate_backends(model).await {
        let pricing = served_pricing(state, payments, model, provider.slug()).await?;
        let converts = usd_to_units(0.0, &pricing.currency, None, None).is_some();
        if !pricing.is_free && pricing.owner_user_id.is_none() && !converts {
            return Ok(Some(pricing.currency));
        }
    }
    Ok(None)
}

pub async fn poll(state: &AppState, record: &VideoJobRecord) -> Result<VideoJob, RouterError> {
    let polled = state.config.router.video_status(&record.provider_slug, &record.upstream_id).await;
    if let Err(error @ RouterError::ProviderError(ProviderError::NotFound(_))) = &polled {
        match state.db.close_video_job(&record.id).await {
            Ok(true) => tracing::warn!(%error, job = %record.id, provider = %record.provider_slug, "Video job no longer exists upstream, closed unbilled"),
            Ok(false) => {}
            Err(error) => tracing::error!(%error, job = %record.id, "Failed to close a vanished video job"),
        }
    }
    polled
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
    let jobs = match state.db.unsettled_video_jobs().await {
        Ok(jobs) => jobs,
        Err(error) => {
            tracing::error!(%error, "Failed to list unbilled video jobs");
            return;
        }
    };
    for record in jobs {
        match poll(state, &record).await {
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
