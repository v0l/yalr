use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::metrics::MetricsUser;
use crate::request_log::Trace;
use crate::providers::Provider;
use crate::router::engine::{Candidate, InFlightGuard, Router, RouterError};
use crate::router::errors::{keep_useful, FailureLog};
use crate::router::transient::RetryRounds;
use crate::ProviderError;

/// Outcome of one provider attempt, before metrics are recorded.
type Attempt<T> = Result<T, ProviderError>;

/// What one pass over a candidate list produced. `attempts` counts real
/// attempts, so zero means every candidate lacked support entirely.
struct AttemptContext<'a> {
    user: &'a Option<MetricsUser>,
    rounds: &'a mut RetryRounds,
}

struct AttemptRun<T> {
    result: Option<Result<T, RouterError>>,
    attempts: u32,
    last_error: Option<RouterError>,
}

impl Router {
    /// Try each candidate backend for `model` in routing order, recording
    /// metrics per attempt and failing over on transient errors.
    ///
    /// `ProviderError::Unsupported` means the backend has no endpoint for this
    /// kind of request at all. A mixed pool is the normal configuration, so that is
    /// neither a failure event nor a used-up retry: the candidate is skipped
    /// silently and its health is left alone.
    pub(crate) async fn capability_failover<T, F, Fut>(
        &self,
        model: &str,
        op: &str,
        user: Option<MetricsUser>,
        trace: Option<&Trace>,
        call: F,
    ) -> Result<T, RouterError>
    where
        F: Fn(Arc<dyn Provider>, String, crate::db::ExtraBody) -> Fut,
        Fut: std::future::Future<Output = Attempt<T>>,
    {
        let candidates = self.collect_routed(model, None, user.as_ref().and_then(|u| u.id)).await?;
        if candidates.is_empty() {
            return Err(RouterError::NoAvailableProvider);
        }

        let tried: Vec<String> = candidates.iter().map(|c| c.provider.name().to_string()).collect();
        let mut rounds = RetryRounds::new(self.transient_retry, self.metrics_store.emitter().clone());
        let mut pool = candidates;
        let mut ctx = AttemptContext { user: &user, rounds: &mut rounds };
        let outcome = loop {
            let outcome = self.try_candidates(pool, model, op, &mut ctx, trace, &call).await;
            if outcome.result.is_some() {
                break outcome;
            }
            match ctx.rounds.next_round(model, op).await {
                Some(next) => pool = next,
                None => break outcome,
            }
        };
        if let Some(result) = outcome.result {
            return result;
        }

        // Health filtering can leave only chat-only backends in the candidate
        // list, hiding a capable provider that is merely degraded. Capability
        // beats health here: if nothing in the healthy set could serve the
        // request at all, try the configured backends that were filtered out.
        if outcome.attempts == 0 {
            let fallback: Vec<_> = self
                .candidate_backends(model)
                .await
                .into_iter()
                .filter(|(p, _)| !tried.iter().any(|name| name == p.name()))
                .map(|(p, m)| self.untracked_candidate(p, m))
                .collect();
            if !fallback.is_empty() {
                tracing::warn!(
                    model,
                    op,
                    count = fallback.len(),
                    "No healthy provider supports this request, falling back to filtered providers"
                );
                if let Some(result) = self
                    .try_candidates(fallback, model, op, &mut ctx, trace, &call)
                    .await
                    .result
                {
                    return result;
                }
            }
        }

        Err(outcome.last_error.unwrap_or(RouterError::NoAvailableProvider))
    }

    async fn try_candidates<T, F, Fut>(
        &self,
        candidates: Vec<Candidate>,
        model: &str,
        op: &str,
        ctx: &mut AttemptContext<'_>,
        trace: Option<&Trace>,
        call: &F,
    ) -> AttemptRun<T>
    where
        F: Fn(Arc<dyn Provider>, String, crate::db::ExtraBody) -> Fut,
        Fut: std::future::Future<Output = Attempt<T>>,
    {
        let start = Instant::now();
        let mut last_error: Option<RouterError> = None;
        let mut failures = FailureLog::default();
        let mut attempt: u32 = 0;

        for candidate in candidates {
            let retained = candidate.clone();
            let Candidate { provider, model: resolved_model, route, extra_body, selection } = candidate;
            if attempt >= self.max_retries {
                break;
            }

            let provider_name = provider.name().to_string();
            let user = ctx.user;
            let in_flight = self.metrics_store.increment_in_flight(&provider_name).await;
            let mut guard = InFlightGuard::new(self.metrics_store.clone(), provider_name.clone());
            self.metrics_store
                .emitter()
                .emit_provider_load(&provider_name, in_flight, None, user.clone());

            if let Some(trace) = trace {
                trace.begin_attempt(&provider_name);
                trace.set_route(&route);
                trace.set_selection(selection.as_ref());
                trace.set_upstream_model(&resolved_model);
            }
            let result = call(provider.clone(), resolved_model, extra_body).await;
            guard.decrement();
            if let Some(trace) = trace {
                match &result {
                    Ok(_) => trace.end_attempt(None),
                    Err(ProviderError::Unsupported(_)) => {}
                    Err(e) => trace.end_failed_attempt(&e),
                }
            }

            match result {
                Ok(response) => {
                    ctx.rounds.served(&provider_name);
                    let latency_ms = start.elapsed().as_millis() as u32;
                    self.metrics_store.emitter().emit_total_latency(
                        &provider_name,
                        model,
                        latency_ms,
                        user.clone(),
                    );
                    self.metrics_store
                        .emitter()
                        .emit_success(&provider_name, model, user.clone());
                    tracing::info!(
                        provider = provider_name,
                        model,
                        op,
                        latency_ms,
                        "Request completed successfully"
                    );
                    return AttemptRun {
                        result: Some(Ok(response)),
                        attempts: attempt,
                        last_error: None,
                    };
                }
                Err(ProviderError::Unsupported(message)) => {
                    tracing::debug!(
                        provider = %provider_name,
                        op,
                        %message,
                        "Provider cannot serve this request type, skipping"
                    );
                    if last_error.is_none() {
                        last_error = Some(RouterError::ProviderError(ProviderError::Unsupported(
                            message,
                        )));
                    }
                }
                Err(e) => {
                    attempt += 1;
                    ctx.rounds.fail(retained, model, &e, user);

                    failures.push(&provider_name, &e);
                    last_error = Some(keep_useful(last_error.take(), RouterError::ProviderError(e.clone())));

                    if !e.is_transient() {
                        tracing::warn!(provider = %provider_name, op, error = %e, "Request failed, aborting");
                        return AttemptRun {
                            result: Some(Err(last_error.unwrap())),
                            attempts: attempt,
                            last_error: None,
                        };
                    }
                    tracing::warn!(provider = %provider_name, op, attempt, error = %e, "Request failed, trying next provider");

                    let backoff = e
                        .retry_after_ms()
                        .map(Duration::from_millis)
                        .unwrap_or_else(|| Duration::from_millis(200 * attempt as u64))
                        .min(Duration::from_millis(2000));
                    tokio::time::sleep(backoff).await;
                }
            }
        }

        failures.warn(model, op);
        AttemptRun {
            result: None,
            attempts: attempt,
            last_error,
        }
    }
}
