use crate::payments::biller::TokenUsage;
use crate::payments::guard::BillingGuard;
use crate::providers::ChatRequest;
use crate::request_log::recorder::Pending;
use crate::state::AppState;
use std::sync::Arc;

pub const CLIENT_DISCONNECTED: &str = "client disconnected";

struct Inner {
    state: Arc<AppState>,
    request: ChatRequest,
    api_key_id: Option<i64>,
    guard: Option<Arc<BillingGuard>>,
    log: Option<Pending>,
    served: bool,
    billed_msat: Option<i64>,
    prompt_tokens: u32,
    completion_tokens: u32,
    cached_tokens: Option<u32>,
}

pub struct ChatSettle(Option<Inner>);

impl ChatSettle {
    pub fn new(
        state: Arc<AppState>,
        request: ChatRequest,
        api_key_id: Option<i64>,
        guard: Option<Arc<BillingGuard>>,
        log: Option<Pending>,
        served: bool,
    ) -> Self {
        Self(Some(Inner {
            state,
            request,
            api_key_id,
            guard,
            log,
            served,
            billed_msat: None,
            prompt_tokens: 0,
            completion_tokens: 0,
            cached_tokens: None,
        }))
    }

    pub fn observe(&mut self, chunk: &crate::providers::StreamingChunk) {
        if let Some(inner) = self.0.as_mut() {
            if let Some(pending) = inner.log.as_mut() {
                pending.observe(chunk);
            }
            if let Some(usage) = &chunk.usage {
                inner.prompt_tokens = usage.prompt_tokens;
                inner.completion_tokens = usage.completion_tokens;
            }
            inner.served = true;
        }
    }

    pub fn set_usage(&mut self, prompt_tokens: u32, completion_tokens: u32, cached_tokens: Option<u32>) {
        if let Some(inner) = self.0.as_mut() {
            inner.prompt_tokens = prompt_tokens;
            inner.completion_tokens = completion_tokens;
            inner.cached_tokens = cached_tokens;
        }
    }

    pub fn tokens(&self) -> (u32, u32) {
        self.0.as_ref().map_or((0, 0), |i| (i.prompt_tokens, i.completion_tokens))
    }

    pub fn log_mut(&mut self) -> Option<&mut Pending> {
        self.0.as_mut().and_then(|i| i.log.as_mut())
    }

    pub async fn bill(&mut self) -> i64 {
        match self.0.as_mut() {
            Some(inner) => inner.bill().await,
            None => 0,
        }
    }

    pub fn take_log(&mut self) -> Option<Pending> {
        self.0.as_mut().and_then(|i| i.log.take())
    }

    pub fn release(mut self) -> Option<Pending> {
        self.0.take().and_then(|mut inner| inner.log.take())
    }

    pub async fn finish(mut self, error: Option<String>) {
        if let Some(mut inner) = self.0.take() {
            let billed_msat = inner.bill().await;
            if let Some(mut pending) = inner.log.take() {
                pending.set_cost(billed_msat);
                match error {
                    Some(error) => pending.complete("error", Some(error)),
                    None => pending.complete("ok", None),
                }
            }
        }
    }
}

impl Drop for ChatSettle {
    fn drop(&mut self) {
        let Some(mut inner) = self.0.take() else { return };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        runtime.spawn(async move {
            let billed_msat = inner.bill().await;
            if let Some(mut pending) = inner.log.take() {
                pending.set_cost(billed_msat);
                pending.complete("error", Some(CLIENT_DISCONNECTED.to_string()));
            }
        });
    }
}

impl Inner {
    async fn bill(&mut self) -> i64 {
        if let Some(billed) = self.billed_msat {
            return billed;
        }
        let trace = self.request.trace();
        let provider = trace.and_then(|t| t.provider());
        let failover = trace.and_then(|t| t.failover());
        let cost_usd = trace.and_then(|t| t.serving()).and_then(|s| s.cost_usd).unwrap_or(0.0);
        let billed: TokenUsage =
            super::chat::billed_usage(&self.request, self.prompt_tokens, self.completion_tokens, self.cached_tokens);
        let billed_msat = match self.guard.as_ref() {
            Some(guard) if guard.is_active() && self.served => {
                guard.finalize_failover(billed, provider.as_deref(), failover.as_ref()).await
            }
            _ => 0,
        };
        if self.prompt_tokens + self.completion_tokens > 0 {
            crate::usage::record(&self.state, self.api_key_id, &self.request.model, billed, billed_msat, cost_usd).await;
        }
        self.billed_msat = Some(billed_msat);
        billed_msat
    }
}
