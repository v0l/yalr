use async_openai::error::OpenAIError;
use async_openai::types::responses::{CreateResponse, Response as ApiResponse};
use async_openai::types::models::Model;
use async_trait::async_trait;
use futures::stream::BoxStream;
use serde::{Serialize, Deserialize};

use crate::metrics::ErrorType;
use crate::providers::attribution::{self, FailureAttribution};
use crate::router::ModelRuntimeInfo;
use crate::providers::StreamingChunk;
use crate::providers::ChatRequest;
use crate::providers::audio::{SpeechRequest, SpeechResponse, TranscriptionRequest, TranscriptionResponse};
use crate::providers::decision::{DecisionRequest, DecisionResponse};
use crate::providers::video::VideoCall;
use crate::providers::image::{ImageGenerationRequest, MediaResponse, ImageUploadRequest};

/// A monetary amount with an explicit currency unit.
/// All amounts use the smallest indivisible unit of the currency:
/// - `Msats` and `Sats` for Bitcoin Lightning
/// - `UsdMicro` for USD (millionths of a dollar — $1.00 = 1_000_000 µ$)
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "currency", content = "amount")]
pub enum CurrencyAmount {
    #[serde(rename = "msats")]
    Msats(i64),
    #[serde(rename = "sats")]
    Sats(i64),
    #[serde(rename = "usd_micro")]
    UsdMicro(i64),
}

impl CurrencyAmount {
    /// Total millisatoshis if the currency is Lightning-based, otherwise None.
    pub fn as_msats(&self) -> Option<i64> {
        match self {
            CurrencyAmount::Msats(v) => Some(*v),
            CurrencyAmount::Sats(v) => Some(*v * 1000),
            CurrencyAmount::UsdMicro(_) => None,
        }
    }

    /// Total satoshis if the currency is Lightning-based, otherwise None.
    pub fn as_sats(&self) -> Option<i64> {
        self.as_msats().map(|m| m / 1000)
    }

    /// Human-readable label for the currency.
    pub fn currency_label(&self) -> &'static str {
        match self {
            CurrencyAmount::Msats(_) => "msats",
            CurrencyAmount::Sats(_) => "sats",
            CurrencyAmount::UsdMicro(_) => "µ$",
        }
    }
}

/// A usage-quota snapshot for subscription-style providers (e.g. Claude Max,
/// ChatGPT). Mirrors balance tracking but expresses consumption against a
/// rolling rate-limit window rather than a spendable credit.
///
/// All fields are optional because different upstreams expose different subsets
/// of rate-limit information (usually via response headers).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct QuotaSnapshot {
    /// Remaining units (requests or tokens) in the current window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining: Option<i64>,
    /// Total units allowed in the current window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<i64>,
    /// Percentage of the window consumed (0.0–100.0), if known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_pct: Option<f32>,
    /// When the window resets, as epoch milliseconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resets_at: Option<i64>,
    /// Human label for the window, e.g. "requests", "tokens", "5h".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    /// Upstream status hint, e.g. "allowed", "allowed_warning", "rejected".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub credit: Option<QuotaCredit>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct QuotaCredit {
    pub currency: String,
    pub decimals: u32,
    pub used_minor: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit_minor: Option<i64>,    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance_minor: Option<i64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ListedLimits {
    pub context_length: Option<u32>,
    pub max_output_tokens: Option<u32>,
}

impl ListedLimits {
    pub fn is_empty(&self) -> bool {
        self.context_length.is_none() && self.max_output_tokens.is_none()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct ListedModalities {
    #[serde(default)]
    pub input_modalities: Vec<String>,
    #[serde(default)]
    pub output_modalities: Vec<String>,
}

pub struct ResponsesStream {
    pub content_type: String,
    pub stream: BoxStream<'static, Result<bytes::Bytes, ProviderError>>,
}

#[async_trait]
pub trait Provider: Send + Sync {
    fn name(&self) -> &str;

    fn slug(&self) -> &str;

    async fn list_models(&self) -> Result<Vec<Model>, ProviderError>;

    async fn chat_completions(
        &self,
        request: &ChatRequest,
    ) -> Result<crate::providers::ChatResponse, ProviderError>;

    fn chat_completions_stream(
        &self,
        request: &ChatRequest,
    ) -> Result<
        BoxStream<'static, Result<StreamingChunk, ProviderError>>,
        ProviderError,
    >;

    async fn health_check(&self) -> Result<bool, ProviderError>;

    /// Get the Responses API for this provider.
    /// Returns None if the provider does not support the Responses API.
    async fn responses(&self, request: &CreateResponse) -> Result<ApiResponse, ProviderError> {
        let _ = request;
        Err(ProviderError::Other(
            "This provider does not support the Responses API".to_string().into()
        ))
    }

    async fn responses_with_body(
        &self,
        request: &CreateResponse,
        body_defaults: &serde_json::Map<String, serde_json::Value>,
        session: Option<&str>,
    ) -> Result<ApiResponse, ProviderError> {
        let _ = (body_defaults, session);
        self.responses(request).await
    }

    async fn responses_stream(
        &self,
        request: &CreateResponse,
        body_defaults: &serde_json::Map<String, serde_json::Value>,
        session: Option<&str>,
    ) -> Result<ResponsesStream, ProviderError> {
        let _ = (request, body_defaults, session);
        Err(ProviderError::Unsupported(
            "This provider does not support streaming the Responses API".to_string(),
        ))
    }

    /// Speech-to-text. Returns an error for providers with no audio support.
    async fn transcriptions(
        &self,
        request: &TranscriptionRequest,
    ) -> Result<TranscriptionResponse, ProviderError> {
        let _ = request;
        Err(ProviderError::Unsupported(
            "This provider does not support audio transcriptions".to_string(),
        ))
    }

    /// Voice names a TTS model accepts, when the upstream publishes them.
    ///
    /// Voices are model-specific and most backends reject a request without a
    /// valid one, so a client has no way to guess. `None` means the provider
    /// does not advertise a list, not that the model takes no voice.
    async fn list_voices(&self, model: &str) -> Result<Option<Vec<String>>, ProviderError> {
        let _ = model;
        Ok(None)
    }

    /// Text-to-speech. Returns an error for providers with no audio support.
    async fn speech(&self, request: &SpeechRequest) -> Result<SpeechResponse, ProviderError> {
        let _ = request;
        Err(ProviderError::Unsupported(
            "This provider does not support audio speech".to_string(),
        ))
    }

    async fn image_generations(
        &self,
        request: &ImageGenerationRequest,
    ) -> Result<MediaResponse, ProviderError> {
        let _ = request;
        Err(ProviderError::Unsupported(
            "This provider does not support image generation".to_string(),
        ))
    }

    async fn videos(&self, call: &VideoCall) -> Result<MediaResponse, ProviderError> {
        let _ = call;
        Err(ProviderError::Unsupported(
            "This provider does not support video generation".to_string(),
        ))
    }

    async fn image_uploads(
        &self,
        request: &ImageUploadRequest,
    ) -> Result<MediaResponse, ProviderError> {
        let _ = request;
        Err(ProviderError::Unsupported(
            "This provider does not support image edits".to_string(),
        ))
    }

    async fn decide(&self, request: &DecisionRequest) -> Result<DecisionResponse, ProviderError> {
        let _ = request;
        Err(ProviderError::Unsupported(
            "This provider does not serve decision models".to_string(),
        ))
    }

    async fn get_runtime_info(&self, model_id: &str) -> Result<Option<ModelRuntimeInfo>, ProviderError> {
        let _ = model_id;
        Ok(None)
    }

    /// Whether [`get_runtime_info`](Self::get_runtime_info) can report input
    /// modalities (vision/audio/video) for this provider's models.
    ///
    /// Most providers hardcode `Text`, so the models list would pay a network
    /// round-trip per model to learn nothing. Only providers that derive
    /// modalities from an upstream capabilities endpoint return true.
    fn reports_modalities(&self) -> bool {
        false
    }

    async fn listed_modalities(&self, model: &str) -> Option<ListedModalities> {
        let _ = model;
        None
    }

    async fn listed_limits(&self, model: &str) -> Option<ListedLimits> {
        match self.get_runtime_info(model).await {
            Ok(Some(info)) => {
                let limits = ListedLimits {
                    context_length: info.context_length(),
                    max_output_tokens: info.max_output_tokens,
                };
                (!limits.is_empty()).then_some(limits)
            }
            _ => None,
        }
    }

    /// Fetch the current balance from the upstream provider.
    /// Result is emitted as a `MetricsEvent::Balance` by the health check loop.
    /// Returns `None` for providers that don't support balance tracking.
    async fn fetch_balance(&self) -> Option<CurrencyAmount> {
        None
    }

    /// Create a top-up instruction for the provider.
    /// Returns payment instructions (Bolt11, redirect URL, manual instructions, etc.) or None if not supported.
    /// The returned PaymentInstruction enum tells the UI how to handle the payment.
    async fn create_topup(&self, amount: CurrencyAmount) -> Option<crate::payments::instructions::PaymentInstruction> {
        let _ = amount;
        None
    }

    /// Fetch the current usage quota for the provider.
    ///
    /// Providers may enforce several independent windows at once (e.g. Anthropic
    /// subscription `5h` + `7d`, or token + request limits), so this returns all
    /// active windows. Result is emitted as a `MetricsEvent::Quota` by the health
    /// check loop. Returns `None` for providers that don't track quota.
    async fn fetch_quota(&self) -> Option<Vec<QuotaSnapshot>> {
        None
    }

    fn cached_quota(&self) -> Option<Vec<QuotaSnapshot>> {
        None
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("OpenAI error: {0}")]
    OpenAIError(#[from] OpenAIError),

    #[error("Rate limit exceeded. Retry after: {retry_after_ms}ms")]
    RateLimit {
        retry_after_ms: u64,
        message: String,
    },

    #[error("Server error: {message} (status: {status_code:?})")]
    ServerError {
        message: String,
        status_code: Option<u16>,
    },

    #[error("Request timeout")]
    Timeout,

    #[error("Authentication error: {0}")]
    Authentication(String),

    #[error("Not found: {0}")]
    NotFound(String),

    /// The provider cannot serve this kind of request at all (no such
    /// endpoint/capability). Not a failure of the provider: routing should move
    /// on to the next candidate without recording an error against its health.
    #[error("Unsupported by provider: {0}")]
    Unsupported(String),

    #[error(transparent)]
    Other(#[from] Box<dyn std::error::Error + Send + Sync>),
}

fn with_causes(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        let cause_text = cause.to_string();
        if !text.contains(&cause_text) {
            text.push_str(": ");
            text.push_str(&cause_text);
        }
        source = cause.source();
    }
    text
}

impl Clone for ProviderError {
    fn clone(&self) -> Self {
        match self {
            ProviderError::OpenAIError(e) => ProviderError::Other(format!("OpenAI error: {}", with_causes(e)).into()),
            ProviderError::RateLimit { retry_after_ms, message } => {
                ProviderError::RateLimit {
                    retry_after_ms: *retry_after_ms,
                    message: message.clone(),
                }
            }
            ProviderError::ServerError { message, status_code } => ProviderError::ServerError {
                message: message.clone(),
                status_code: *status_code,
            },
            ProviderError::Timeout => ProviderError::Timeout,
            ProviderError::Authentication(msg) => ProviderError::Authentication(msg.clone()),
            ProviderError::NotFound(msg) => ProviderError::NotFound(msg.clone()),
            ProviderError::Unsupported(msg) => ProviderError::Unsupported(msg.clone()),
            ProviderError::Other(e) => ProviderError::Other(with_causes(e.as_ref()).into()),
        }
    }
}

impl ProviderError {
    pub fn error_type(&self) -> ErrorType {
        match self {
            ProviderError::RateLimit { .. } => ErrorType::RateLimit,
            ProviderError::Timeout => ErrorType::Timeout,
            ProviderError::Authentication(_) => ErrorType::Authentication,
            ProviderError::NotFound(_) | ProviderError::Unsupported(_) => ErrorType::NotFound,
            ProviderError::ServerError { .. } => ErrorType::ServerError,
            _ => ErrorType::Other,
        }
    }

    pub fn retry_after_ms(&self) -> Option<u64> {
        match self {
            ProviderError::RateLimit { retry_after_ms, .. } => Some(*retry_after_ms),
            _ => None,
        }
    }

    pub fn status_code(&self) -> Option<u16> {
        match self {
            ProviderError::ServerError { status_code, .. } => *status_code,
            _ => None,
        }
    }

    pub fn is_client_error(&self) -> bool {
        matches!(
            self,
            ProviderError::ServerError {
                status_code: Some(400..=499),
                ..
            }
        ) && !matches!(self.status_code(), Some(401 | 402 | 403 | 408 | 429))
    }

    fn failure_text(&self) -> String {
        match self {
            ProviderError::ServerError { message, .. } => message.clone(),
            ProviderError::OpenAIError(e) => with_causes(e),
            ProviderError::Other(e) => with_causes(e.as_ref()),
            other => other.to_string(),
        }
    }

    pub fn is_connection_failure(&self) -> bool {
        match self {
            ProviderError::OpenAIError(async_openai::error::OpenAIError::Reqwest(e)) if e.is_connect() => true,
            ProviderError::OpenAIError(_) | ProviderError::Other(_) => {
                attribution::is_connection_failure_text(&self.failure_text())
            }
            _ => false,
        }
    }

    pub fn attribution(&self) -> FailureAttribution {
        let from_text = |text: &str| {
            if attribution::is_connection_failure_text(text) {
                FailureAttribution::Provider
            } else if attribution::request_error_class(text).is_some() {
                FailureAttribution::Request
            } else {
                FailureAttribution::Unknown
            }
        };
        match self {
            ProviderError::RateLimit { .. } | ProviderError::Authentication(_) => FailureAttribution::Provider,
            ProviderError::Unsupported(_) => FailureAttribution::Request,
            ProviderError::NotFound(_) | ProviderError::Timeout => FailureAttribution::Unknown,
            ProviderError::ServerError { message, status_code } => match status_code {
                Some(401 | 402 | 403 | 429) => FailureAttribution::Provider,
                Some(408) => FailureAttribution::Unknown,
                Some(400..=499) => FailureAttribution::Request,
                Some(code) => {
                    if attribution::request_error_class(message).is_some() {
                        FailureAttribution::Request
                    } else if matches!(code, 502..=504) {
                        FailureAttribution::Provider
                    } else {
                        FailureAttribution::Unknown
                    }
                }
                None => from_text(message),
            },
            ProviderError::OpenAIError(_) | ProviderError::Other(_) => from_text(&self.failure_text()),
        }
    }

    pub fn failure_class(&self) -> String {
        attribution::request_error_class(&self.failure_text())
            .map(str::to_string)
            .unwrap_or_else(|| format!("{:?}:{:?}", self.error_type(), self.status_code()))
    }

    pub fn is_retryable_transient(&self) -> bool {
        match self {
            ProviderError::Timeout | ProviderError::OpenAIError(_) => true,
            ProviderError::ServerError { message, status_code } => {
                let lowered = message.to_lowercase();
                if lowered.contains("credential validation failed") {
                    return true;
                }
                if lowered.contains("overloaded") {
                    return false;
                }
                match status_code {
                    None => true,
                    Some(code) => (500..=599).contains(code) && !matches!(code, 501 | 529),
                }
            }
            ProviderError::Other(e) => !e.to_string().contains("empty completion"),
            ProviderError::RateLimit { .. }
            | ProviderError::Authentication(_)
            | ProviderError::NotFound(_)
            | ProviderError::Unsupported(_) => false,
        }
    }

    pub fn is_outage(&self) -> bool {
        !matches!(self, ProviderError::RateLimit { .. }) && self.is_transient()
    }

    pub fn is_recoverable(&self) -> bool {
        matches!(
            self,
            ProviderError::RateLimit { .. }
                | ProviderError::Timeout
                | ProviderError::ServerError { .. }
        )
    }

    /// Returns true if this error is transient and may succeed on retry.
    /// Transient errors include timeouts, rate limits, server errors (5xx),
    /// and OpenAI errors which often represent network issues or 502/503s.
    pub fn is_transient(&self) -> bool {
        match self {
            ProviderError::RateLimit { .. } => true,
            ProviderError::Timeout => true,
            ProviderError::ServerError { status_code, .. } => {
                // 5xx errors are transient
                status_code.is_none_or(|code| code >= 500)
            }
            ProviderError::OpenAIError(_) => {
                // OpenAI errors from async_openai often represent
                // network issues, 502 Bad Gateway, 503 Service Unavailable, etc.
                true
            }
            ProviderError::Authentication(_) => false,
            ProviderError::NotFound(_) => false,
            ProviderError::Unsupported(_) => false,
            ProviderError::Other(_) => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn clone_keeps_the_connection_cause() {
        let provider = crate::providers::OpenAiProvider::new("down", None, "http://127.0.0.1:9/v1", Some("k"));
        let request: crate::providers::ChatRequest =
            serde_json::from_str(r#"{"model":"m","messages":[{"role":"user","content":"hi"}]}"#).unwrap();
        let original = provider.chat_completions(&request).await.unwrap_err();
        assert!(matches!(original, ProviderError::OpenAIError(_)), "{original:?}");
        let cloned = original.clone().to_string();
        assert!(cloned.starts_with("OpenAI error: http error: error sending request"), "{cloned}");
        assert!(cloned.to_lowercase().contains("connect"), "{cloned}");
    }

    #[test]
    fn only_non_throttling_4xx_are_client_errors() {
        let status = |code| ProviderError::ServerError { message: String::new(), status_code: Some(code) };
        for code in [400, 404, 413, 422] {
            assert!(status(code).is_client_error(), "{code}");
        }
        for code in [401, 402, 403, 408, 429, 500, 503] {
            assert!(!status(code).is_client_error(), "{code}");
        }
    }

    #[test]
    fn clone_keeps_other_message() {
        let original = ProviderError::Other("upstream closed the stream".to_string().into());
        assert_eq!(original.clone().to_string(), "upstream closed the stream");
    }
}
