use std::collections::HashMap;
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

use crate::payments::biller::TokenUsage;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, sqlx::FromRow)]
pub struct UnitWeights {
    pub input: f64,
    pub cache_write: f64,
    pub cache_read: f64,
    pub output: f64,
    pub request: f64,
    pub per_second: f64,
}

impl Default for UnitWeights {
    fn default() -> Self {
        Self { input: 1.0, cache_write: 1.25, cache_read: 0.1, output: 5.0, request: 0.0, per_second: 0.0 }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TokenMix {
    pub fresh: f64,
    pub cache_write: f64,
    pub cache_read: f64,
    pub output: f64,
    pub requests: f64,
    pub seconds: f64,
}

impl TokenMix {
    pub fn from_usage(usage: &TokenUsage, total_ms: i64) -> Self {
        let cached = usage.cached_tokens.min(usage.prompt_tokens);
        let written = usage.cache_write_tokens.min(usage.prompt_tokens - cached);
        Self {
            fresh: (usage.prompt_tokens - cached - written) as f64,
            cache_write: written as f64,
            cache_read: cached as f64,
            output: usage.completion_tokens as f64,
            requests: 1.0,
            seconds: total_ms.max(0) as f64 / 1000.0,
        }
    }

    pub fn as_row(&self) -> [f64; 6] {
        [self.fresh, self.cache_write, self.cache_read, self.output, self.requests, self.seconds]
    }
}

impl UnitWeights {
    pub fn as_row(&self) -> [f64; 6] {
        [self.input, self.cache_write, self.cache_read, self.output, self.request, self.per_second]
    }

    pub fn units(&self, mix: &TokenMix) -> f64 {
        self.as_row().iter().zip(mix.as_row()).map(|(w, t)| w * t).sum()
    }

    pub fn is_valid(&self) -> bool {
        self.as_row().iter().all(|w| w.is_finite() && *w >= 0.0)
    }
}

static BY_PROVIDER: RwLock<Option<HashMap<String, UnitWeights>>> = RwLock::new(None);

pub fn set_provider_weights(weights: HashMap<String, UnitWeights>) {
    if let Ok(mut guard) = BY_PROVIDER.write() {
        *guard = Some(weights);
    }
}

pub fn weights_for(provider: &str) -> UnitWeights {
    BY_PROVIDER
        .read()
        .ok()
        .and_then(|g| g.as_ref().and_then(|m| m.get(provider).copied()))
        .unwrap_or_default()
}

pub fn reading(provider: &dyn crate::providers::Provider) -> (Option<String>, Option<f64>) {
    let worst = provider.cached_quota().and_then(|q| crate::providers::quota::worst_quota(&q));
    match worst {
        Some(q) => (q.window.clone(), crate::providers::quota::quota_used_pct(&q).map(f64::from)),
        None => (None, None),
    }
}

pub fn mark_start(trace: &crate::request_log::trace::Trace, provider: &dyn crate::providers::Provider) {
    let (window, pct) = reading(provider);
    trace.mark_quota_start(window, pct);
}

pub fn mark_end(trace: &crate::request_log::trace::Trace, provider: &dyn crate::providers::Provider) {
    trace.mark_quota_end(reading(provider).1);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_the_anthropic_list_ratios() {
        let w = UnitWeights::default();
        assert_eq!(w.as_row(), [1.0, 1.25, 0.1, 5.0, 0.0, 0.0]);
    }

    #[test]
    fn units_weigh_each_token_class() {
        let usage = TokenUsage { prompt_tokens: 1000, completion_tokens: 10, cached_tokens: 800, cache_write_tokens: 100 };
        let mix = TokenMix::from_usage(&usage, 2000);
        assert_eq!((mix.fresh, mix.cache_write, mix.cache_read), (100.0, 100.0, 800.0));
        let units = UnitWeights::default().units(&mix);
        assert!((units - (100.0 + 125.0 + 80.0 + 50.0)).abs() < 1e-9, "{units}");
    }

    #[test]
    fn request_and_time_weights_count() {
        let w = UnitWeights { request: 3.0, per_second: 2.0, ..Default::default() };
        let mix = TokenMix::from_usage(&TokenUsage::default(), 1500);
        assert!((w.units(&mix) - 6.0).abs() < 1e-9);
    }

    #[test]
    fn cache_counts_larger_than_the_prompt_do_not_underflow() {
        let usage = TokenUsage { prompt_tokens: 10, completion_tokens: 0, cached_tokens: 50, cache_write_tokens: 50 };
        let mix = TokenMix::from_usage(&usage, 0);
        assert_eq!((mix.fresh, mix.cache_read, mix.cache_write), (0.0, 10.0, 0.0));
    }

    #[test]
    fn unknown_providers_get_the_default() {
        assert_eq!(weights_for("nobody-here"), UnitWeights::default());
    }
}
