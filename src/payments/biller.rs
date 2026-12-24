//! Billing engine: admission check and charge finalization.
//!
//! A request is admitted when the balance covers the per-request fee. The real cost is
//! charged from the provider's usage afterwards and may take the balance below zero.

use std::sync::Arc;
use crate::db::{milli_per_unit, Settlement, SATS};
use crate::payments::balance::{BalanceService, BalanceError};
use crate::payments::pricing::PricingResolver;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TokenUsage {
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
    pub cached_tokens: u32,
    pub cache_write_tokens: u32,
}

pub const SATS_PER_BTC: f64 = 100_000_000.0;

pub fn usd_to_units(cost_usd: f64, currency: &str, btc_usd: Option<f64>, btc_local: Option<f64>) -> Option<i64> {
    let units = match currency {
        "usd" => cost_usd,
        SATS => cost_usd / btc_usd? * SATS_PER_BTC,
        _ => cost_usd / btc_usd? * btc_local?,
    };
    Some((units * milli_per_unit(currency) as f64 - 1e-6).ceil().max(0.0) as i64)
}

fn ceil_div(value: i64, divisor: i64) -> i64 {
    (value + divisor - 1) / divisor
}

impl TokenUsage {
    pub fn plain(prompt_tokens: u32, completion_tokens: u32) -> Self {
        Self { prompt_tokens, completion_tokens, ..Default::default() }
    }

    pub fn with_expected_cached(self, expected_cached: u32) -> Self {
        let cached = self.cached_tokens.max(expected_cached).min(self.prompt_tokens);
        let cache_write_tokens = self.cache_write_tokens.min(self.prompt_tokens - cached);
        Self { cached_tokens: cached, cache_write_tokens, ..self }
    }

    pub fn cost_msat(&self, pricing: &crate::payments::pricing::ResolvedPricing) -> i64 {
        let cached = (self.cached_tokens as i64).min(self.prompt_tokens as i64);
        let written = (self.cache_write_tokens as i64).min(self.prompt_tokens as i64 - cached);
        let fresh = self.prompt_tokens as i64 - cached - written;

        let micro = fresh * pricing.price_per_1m_input_sats
            + cached * pricing.price_per_1m_cache_read_sats
            + written * pricing.price_per_1m_cache_write_sats
            + self.completion_tokens as i64 * pricing.price_per_1m_output_sats;
        (ceil_div(micro, pricing.token_divisor()) + pricing.request_units()).max(0)
    }
}

pub struct BillingEngine {
    balance_service: Arc<BalanceService>,
    pricing_resolver: Arc<PricingResolver>,
    fee_ppm: i64,
}

#[derive(Debug, Clone)]
pub struct Admission {
    pub request_id: String,
    pub user_id: i64,
    pub model: String,
    pub is_free: bool,
}

impl BillingEngine {
    pub fn new(
        balance_service: Arc<BalanceService>,
        pricing_resolver: Arc<PricingResolver>,
    ) -> Self {
        Self { balance_service, pricing_resolver, fee_ppm: 0 }
    }

    pub fn with_fee_ppm(mut self, fee_ppm: i64) -> Self {
        self.fee_ppm = fee_ppm;
        self
    }

    pub async fn admit(
        &self,
        user_id: i64,
        model_name: &str,
    ) -> Result<Admission, BillingError> {
        let options = self.pricing_resolver.options(model_name).await;
        let request_id = format!("req-{}", uuid::Uuid::new_v4().simple());
        let all_free = options.iter().all(|p| p.is_free);
        let admission = Admission {
            request_id,
            user_id,
            model: model_name.to_string(),
            is_free: all_free,
        };
        let mut shortfall: Option<BillingError> = None;
        for pricing in &options {
            if pricing.is_free || pricing.owner_user_id == Some(user_id) {
                return Ok(admission);
            }
            let required = pricing.request_units().max(1);
            let available = self
                .balance_service
                .get_currency_balance(user_id, &pricing.currency)
                .await
                .map_err(BillingError::Balance)?;
            if available >= required {
                return Ok(admission);
            }
            shortfall.get_or_insert(BillingError::InsufficientFunds {
                required,
                available,
                currency: pricing.currency.clone(),
            });
        }
        match shortfall {
            Some(error) => Err(error),
            None => Ok(admission),
        }
    }

    pub async fn finalize_charge(
        &self,
        admission: &Admission,
        usage: TokenUsage,
    ) -> Result<i64, BillingError> {
        self.finalize_served(admission, usage, None).await
    }

    pub async fn finalize_served(
        &self,
        admission: &Admission,
        usage: TokenUsage,
        provider_name: Option<&str>,
    ) -> Result<i64, BillingError> {
        self.finalize_failover(admission, usage, provider_name, None).await
    }

    pub async fn finalize_failover(
        &self,
        admission: &Admission,
        usage: TokenUsage,
        provider_name: Option<&str>,
        failover: Option<&crate::request_log::FailoverNote>,
    ) -> Result<i64, BillingError> {
        let pricing = self.pricing_resolver.resolve_served(&admission.model, provider_name).await;
        if pricing.is_free {
            return Ok(0);
        }
        let amount = usage.cost_msat(&pricing);
        if amount <= 0 {
            return Ok(0);
        }

        let (credit, capped) = match failover {
            Some(note) => self.prefill_credit(&admission.model, &pricing, usage, note).await,
            None => (0, 0),
        };
        let failed_owner = match failover {
            Some(note) => self.pricing_resolver.resolve_served(&admission.model, Some(&note.provider)).await.owner_user_id,
            None => None,
        };
        let charge = failover.map(|note| crate::db::FailoverCharge {
            failed_provider: &note.provider,
            failed_owner_id: failed_owner,
            served_provider: provider_name.unwrap_or_default(),
            penalty: capped,
            expected_cached_tokens: note.expected_cached,
            reason: &note.reason,
        });
        let settled = self.settle(admission, &pricing, amount, credit, charge.filter(|_| credit > 0)).await?;

        tracing::info!(
            user_id = admission.user_id,
            model = %admission.model,
            currency = %pricing.currency,
            amount,
            owner_credit = settled.owner_credit,
            fee = settled.fee,
            prefill_credit = credit,
            prompt_tokens = usage.prompt_tokens,
            completion_tokens = usage.completion_tokens,
            cached_tokens = usage.cached_tokens,
            cache_write_tokens = usage.cache_write_tokens,
            "Charge finalized"
        );

        Ok(settled.debited)
    }
}

impl BillingEngine {
    pub async fn finalize_amount(
        &self,
        admission: &Admission,
        pricing: &crate::payments::pricing::ResolvedPricing,
        amount: i64,
    ) -> Result<i64, BillingError> {
        if pricing.is_free || amount <= 0 {
            return Ok(0);
        }
        let settled = self.settle(admission, pricing, amount, 0, None).await?;
        tracing::info!(
            user_id = admission.user_id,
            model = %admission.model,
            currency = %pricing.currency,
            amount,
            owner_credit = settled.owner_credit,
            fee = settled.fee,
            "Charge finalized"
        );
        Ok(settled.debited)
    }

    async fn settle(
        &self,
        admission: &Admission,
        pricing: &crate::payments::pricing::ResolvedPricing,
        amount: i64,
        prefill_credit: i64,
        failover: Option<crate::db::FailoverCharge<'_>>,
    ) -> Result<crate::db::Settled, BillingError> {
        self.balance_service
            .settle(Settlement {
                consumer_id: admission.user_id,
                owner_id: pricing.owner_user_id,
                currency: &pricing.currency,
                amount,
                fee_ppm: self.fee_ppm,
                reference_id: &admission.request_id,
                model: Some(&admission.model),
                prefill_credit,
                failover,
            })
            .await
            .map_err(BillingError::Balance)
    }

    async fn prefill_credit(
        &self,
        model: &str,
        pricing: &crate::payments::pricing::ResolvedPricing,
        usage: TokenUsage,
        note: &crate::request_log::FailoverNote,
    ) -> (i64, i64) {
        let adjusted = usage.with_expected_cached(note.expected_cached);
        let gap = (usage.cost_msat(pricing) - adjusted.cost_msat(pricing)).max(0);
        let failed = self.pricing_resolver.resolve_served(model, Some(&note.provider)).await;
        if failed.is_free {
            return (gap, 0);
        }
        if failed.currency != pricing.currency {
            return (gap, gap);
        }
        let at_failed_price = (usage.cost_msat(&failed) - adjusted.cost_msat(&failed)).max(0);
        (gap, gap.min(at_failed_price))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BillingError {
    #[error("Insufficient funds: required {required}, available {available} ({currency})")]
    InsufficientFunds { required: i64, available: i64, currency: String },

    #[error("Balance error: {0}")]
    Balance(#[from] BalanceError),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DefaultPricingConfig;
    use crate::db::Database;

    async fn setup() -> BillingEngine {
        let db = Arc::new(Database::test().await);
        // Create a test user
        db.execute_raw("INSERT INTO users (username, user_type, is_admin) VALUES ('test', 0, 0)").await.unwrap();

        let defaults = DefaultPricingConfig {
            price_per_1m_input_sats: 5,    // 5 sats per 1M input tokens
            price_per_1m_output_sats: 15,  // 15 sats per 1M output tokens
            price_per_request_sats: 1,     // 1 sat per request
            context_window: 8192,
            max_output_tokens: 4096,
        };

        let balance_service = Arc::new(BalanceService::new(db.clone()));
        let pricing_resolver = Arc::new(PricingResolver::new(db, defaults));

        BillingEngine::new(balance_service, pricing_resolver)
    }

    #[tokio::test]
    async fn admit_rejects_an_empty_balance() {
        let engine = setup().await;
        let result = engine.admit(1, "gpt-4").await;
        assert!(matches!(result, Err(BillingError::InsufficientFunds { required: 1000, available: 0, .. })));
    }

    #[tokio::test]
    async fn admit_rejects_a_negative_balance() {
        let engine = setup().await;
        engine.balance_service.charge(1, 500, "usage", "req-x", None).await.unwrap();
        assert!(matches!(engine.admit(1, "gpt-4").await, Err(BillingError::InsufficientFunds { .. })));
    }

    #[tokio::test]
    async fn admit_does_not_move_the_balance() {
        let engine = setup().await;
        engine.balance_service.credit(1, 5000, "deposit", "t").await.unwrap();
        engine.admit(1, "gpt-4").await.unwrap();
        assert_eq!(engine.balance_service.get_balance(1).await.unwrap(), 5000);
    }

    #[tokio::test]
    async fn finalize_charges_real_usage_only() {
        let engine = setup().await;
        engine.balance_service.credit(1, 5000, "deposit", "t").await.unwrap();
        let admission = engine.admit(1, "gpt-4").await.unwrap();
        let billed = engine.finalize_charge(&admission, TokenUsage::plain(50, 100)).await.unwrap();
        assert_eq!(billed, 1002);
        assert_eq!(engine.balance_service.get_balance(1).await.unwrap(), 5000 - 1002);
    }

    #[tokio::test]
    async fn usage_beyond_the_balance_goes_negative() {
        let engine = setup().await;
        engine.balance_service.credit(1, 2000, "deposit", "t").await.unwrap();
        let admission = engine.admit(1, "gpt-4").await.unwrap();
        let billed = engine.finalize_charge(&admission, TokenUsage::plain(2_000_000_000, 0)).await.unwrap();
        assert_eq!(billed, 10_000_000 + 1000);
        assert_eq!(engine.balance_service.get_balance(1).await.unwrap(), 2000 - 10_001_000);
    }

    #[tokio::test]
    async fn a_deposit_pays_off_a_negative_balance() {
        let engine = setup().await;
        engine.balance_service.charge(1, 3000, "usage", "req-x", None).await.unwrap();
        engine.balance_service.credit(1, 5000, "deposit", "t").await.unwrap();
        assert_eq!(engine.balance_service.get_balance(1).await.unwrap(), 2000);
    }

    fn priced(input: i64, output: i64, read: i64, write: i64, request: i64) -> crate::payments::pricing::ResolvedPricing {
        crate::payments::pricing::ResolvedPricing {
            model_name: "m".into(),
            currency: "sats".into(),
            owner_user_id: None,
            is_free: false,
            is_advertised: true,
            price_per_1m_input_sats: input,
            price_per_1m_output_sats: output,
            price_per_1m_cache_read_sats: read,
            price_per_1m_cache_write_sats: write,
            price_per_request_sats: request,
            context_window: 8192,
            max_output_tokens: 4096,
        }
    }

    #[test]
    fn cache_reads_and_writes_bill_at_their_own_rates() {
        let p = priced(1_000_000, 4_000_000, 100_000, 1_250_000, 0);
        let usage = TokenUsage { prompt_tokens: 1000, completion_tokens: 100, cached_tokens: 600, cache_write_tokens: 200 };
        let msat = (200 * 1_000_000 + 600 * 100_000 + 200 * 1_250_000 + 100 * 4_000_000) / 1000;
        assert_eq!(usage.cost_msat(&p), msat);
    }

    #[test]
    fn unset_cache_prices_bill_like_plain_input() {
        let p = priced(1000, 4000, 1000, 1000, 1);
        let with_cache = TokenUsage { prompt_tokens: 2_000_000, completion_tokens: 0, cached_tokens: 1_500_000, cache_write_tokens: 250_000 };
        let without = TokenUsage::plain(2_000_000, 0);
        assert_eq!(with_cache.cost_msat(&p), without.cost_msat(&p));
    }

    #[test]
    fn cache_counts_above_the_prompt_are_clamped() {
        let p = priced(1000, 0, 100, 2000, 0);
        let usage = TokenUsage { prompt_tokens: 1_000_000, completion_tokens: 0, cached_tokens: 900_000, cache_write_tokens: 900_000 };
        let cost = usage.cost_msat(&p);
        assert!(cost >= 0);
        assert_eq!(cost, (90 + 200) * 1000);
    }

    #[test]
    fn small_requests_bill_fractions_of_a_sat() {
        let p = priced(2000, 10_000, 110, 3000, 0);
        assert_eq!(TokenUsage::plain(100, 0).cost_msat(&p), 200);
        assert_eq!(TokenUsage::plain(1, 0).cost_msat(&p), 2);
        assert_eq!(TokenUsage::plain(0, 1).cost_msat(&p), 10);
        assert_eq!(TokenUsage::plain(1, 0).cost_msat(&priced(1, 0, 1, 1, 0)), 1);
    }

    #[tokio::test]
    async fn test_free_model_skips_charges() {
        let db = Arc::new(Database::test().await);
        db.execute_raw("INSERT INTO users (username, user_type, is_admin) VALUES ('test', 0, 0)").await.unwrap();

        // Create a free model pricing
        db.execute_raw("INSERT INTO model_pricing (model_name, is_free, is_advertised) VALUES ('free-model', 1, 1)").await.unwrap();

        let defaults = DefaultPricingConfig::default();
        let balance_service = Arc::new(BalanceService::new(db.clone()));
        let pricing_resolver = Arc::new(PricingResolver::new(db, defaults));
        let engine = BillingEngine::new(balance_service, pricing_resolver);

        let admission = engine.admit(1, "free-model").await.unwrap();
        assert!(admission.is_free);

        let actual = engine.finalize_charge(&admission, TokenUsage::plain(1000, 1000)).await.unwrap();
        assert_eq!(actual, 0);
    }
}
