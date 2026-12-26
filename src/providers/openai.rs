use super::*;
use async_openai::config::OpenAIConfig;
use async_openai::traits::RequestOptionsBuilder;
use crate::router::sticky::SESSION_HEADER;
use async_openai::Client;
use async_openai::types::responses::{CreateResponse, Response as ApiResponse};
use futures::stream::BoxStream;
use serde::Deserialize;
use std::collections::HashMap;
use crate::router::{Modality, ModelRuntimeInfo};

/// Error response from API - supports both direct and nested formats via untagged enum
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum ErrorResponse {
    /// Direct error format: { "error": { "message": "...", "code": "..." } }
    Direct { error: ErrorDetail },
    /// Nested error format: { "detail": { "error": { "message": "...", "code": "..." } } }
    Nested { detail: NestedDetail },
}

/// Error detail structure - code can be string or int (OpenRouter returns int)
#[derive(Debug, Clone, Deserialize)]
struct ErrorDetail {
    #[serde(default, deserialize_with = "deserialize_message")]
    message: String,
    #[serde(default, deserialize_with = "deserialize_optional_string_or_number")]
    code: Option<String>,
    #[serde(default, deserialize_with = "deserialize_lenient_metadata")]
    metadata: Option<ErrorMetadata>,
}

fn deserialize_lenient_metadata<'de, D>(deserializer: D) -> Result<Option<ErrorMetadata>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = serde_json::Value::deserialize(deserializer)?;
    Ok(serde_json::from_value(value).ok())
}

/// Provider-specific error metadata (e.g. OpenRouter rate-limit hints)
#[derive(Debug, Clone, Deserialize)]
struct ErrorMetadata {
    /// Suggested retry delay in seconds (OpenRouter on 429 upstream rate limits)
    #[serde(default)]
    retry_after_seconds: Option<u64>,
}

/// Deserialize a field that can be either string or integer, returning Option<String>
/// Reusable helper for error codes and similar fields that vary between providers
fn deserialize_optional_string_or_number<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error;
    use serde_json::Value;

    let value = Value::deserialize(deserializer)?;
    match value {
        Value::String(s) => Ok(Some(s)),
        Value::Number(n) => Ok(Some(n.to_string())),
        Value::Null => Ok(None),
        _ => Err(D::Error::custom("expected string or number")),
    }
}

fn deserialize_message<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

/// Nested detail wrapper for { "detail": { "error": ... } }
#[derive(Debug, Clone, Deserialize)]
struct NestedDetail {
    error: ErrorDetail,
}

impl ErrorResponse {
    /// Extract error message and code from any format
    fn extract(&self) -> ErrorDetail {
        match self {
            ErrorResponse::Direct { error } => error.clone(),
            ErrorResponse::Nested { detail } => detail.error.clone(),
        }
    }
}

/// Convert an `ErrorDetail` into a richly-typed `ProviderError`.
///
/// Classifies rate limits (429 / `insufficient_quota`), payment errors, and
/// generic server errors so the routing engine can retry / back off correctly.
fn error_detail_to_provider_error(detail: ErrorDetail) -> ProviderError {
    let code_str = detail.code.as_deref();
    let numeric_code = code_str.and_then(|c| c.parse::<u16>().ok());
    let retry_after_ms = detail
        .metadata
        .as_ref()
        .and_then(|m| m.retry_after_seconds)
        .map(|s| s.saturating_mul(1000));

    // Rate limit: numeric 429, or known string codes
    let is_rate_limit = numeric_code == Some(429)
        || matches!(code_str, Some("rate_limit_exceeded") | Some("429"));
    if is_rate_limit {
        return ProviderError::RateLimit {
            // Default to 30s if upstream didn't provide a hint
            retry_after_ms: retry_after_ms.unwrap_or(30_000),
            message: detail.message,
        };
    }

    // Payment / quota errors
    if matches!(code_str, Some("insufficient_quota") | Some("insufficient_balance"))
        || numeric_code == Some(402)
    {
        return ProviderError::ServerError {
            message: detail.message,
            status_code: Some(402),
        };
    }

    ProviderError::ServerError {
        message: detail.message,
        status_code: numeric_code,
    }
}

/// Map an `async_openai` error into a richer `ProviderError`.
///
/// async-openai's `ApiError.code` is typed as `Option<String>`, so when an
/// upstream (e.g. OpenRouter) returns an integer `code` (such as `429`), the
/// library fails to deserialize the error body and surfaces a generic
/// `JSONDeserialize` error — losing the rate-limit classification and any
/// `retry_after_seconds` hint. This helper re-parses the raw body (which the
/// `JSONDeserialize` variant carries) using our own lenient `ErrorResponse`.
fn map_openai_error(err: async_openai::error::OpenAIError) -> ProviderError {
    use async_openai::error::OpenAIError;

    if let OpenAIError::JSONDeserialize(_, ref content) = err {
        if let Ok(parsed) = serde_json::from_str::<ErrorResponse>(content) {
            return error_detail_to_provider_error(parsed.extract());
        }
    }
    ProviderError::OpenAIError(err)
}

/// Serialize a request for the upstream wire, restoring what the typed parse
/// dropped.
///
/// DeepSeek V4 (thinking mode) rejects a multi-turn request where any assistant
/// message lacks `reasoning_content`: "The `reasoning_content` in the thinking
/// mode must be passed back to the API". Two things make that field go
/// missing. A client that replays the reasoning it was streamed still loses it
/// here, because the typed assistant message has no such field, so we merge
/// each raw assistant object back in. And OpenRouter intermittently streams a
/// turn with no reasoning at all, leaving the client nothing to replay, so an
/// empty string is back-filled (what Vercel's AI SDK does for `deepseek-v4`).
///
/// Gated to V4 on purpose. `deepseek-reasoner`/R1 has the opposite rule (prior
/// reasoning must not be echoed), and unknown message keys are not worth
/// round-tripping to backends whose tolerance for them is untested.
fn to_wire_value(request: &ChatRequest) -> Result<serde_json::Value, crate::providers::ProviderError> {
    let mut value = serde_json::to_value(request.inner())
        .map_err(|e| crate::providers::ProviderError::Other(e.into()))?;
    if let Some(object) = value.as_object_mut() {
        for (key, field) in request.extra_fields() {
            object.insert(key.clone(), field.clone());
        }
        for (key, field) in request.body_defaults() {
            object.entry(key.clone()).or_insert_with(|| field.clone());
        }
    }

    request.video_parts().restore(&mut value);

    let is_v4 = request
        .model
        .to_ascii_lowercase()
        .contains("deepseek-v4");
    if !is_v4 {
        return Ok(value);
    }

    let Some(messages) = value.get_mut("messages").and_then(|m| m.as_array_mut()) else {
        return Ok(value);
    };

    // Extras are keyed by assistant ordinal, not message position, so the
    // developer-to-system rewrite can't misalign them.
    let mut ordinal = 0;
    for message in messages.iter_mut() {
        if message.get("role").and_then(|r| r.as_str()) != Some("assistant") {
            continue;
        }
        let raw = request.assistant_extras_at(ordinal);
        ordinal += 1;

        let Some(object) = message.as_object_mut() else {
            continue;
        };
        if let Some(raw) = raw {
            for (key, raw_value) in raw {
                if !raw_value.is_null() && !object.contains_key(key) {
                    object.insert(key.clone(), raw_value.clone());
                }
            }
        }

        // `reasoning` is vLLM's (and others') spelling of the same field.
        let reasoning = ["reasoning_content", "reasoning"]
            .iter()
            .find_map(|key| object.get(*key).and_then(|v| v.as_str()))
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_default();
        object.insert(
            "reasoning_content".to_string(),
            serde_json::Value::String(reasoning),
        );
    }

    Ok(value)
}

#[derive(Clone)]
pub struct OpenAiProvider {
    name: String,
    slug: String,
    pub(crate) client: Client<OpenAIConfig>,
    /// Raw reqwest client for lightweight health checks and audio endpoints
    pub(crate) http_client: reqwest::Client,
    /// Base URL (no trailing slash) for constructing health check URLs
    pub(crate) base_url: String,
    /// API key for health check auth (empty string = no auth)
    pub(crate) api_key: String,
    /// Cached model list
    models_cache: ModelsCache,
    pub(crate) cache_hint: crate::providers::cache_key::CacheHint,
}

impl OpenAiProvider {
    fn wire_with_cache_hint(&self, request: &ChatRequest) -> Result<serde_json::Value, ProviderError> {
        let mut wire = to_wire_value(request)?;
        crate::providers::cache_key::apply_cache_hint(
            &mut wire,
            self.cache_hint,
            &request.messages,
            request.prompt_cache_key.as_deref(),
        );
        Ok(wire)
    }

    fn trace_upstream(&self, request: &ChatRequest, wire: &serde_json::Value) {
        let Some(trace) = request.trace() else { return };
        let mut headers = vec![
            ("authorization".to_string(), crate::request_log::redact::mask(&self.api_key)),
            ("content-type".to_string(), "application/json".to_string()),
            ("x-yalr-note".to_string(), "headers reconstructed, sent by async-openai".to_string()),
        ];
        if let Some(id) = self.cache_hint.chat_session_header(request) {
            headers.push((SESSION_HEADER.to_string(), id));
        }
        trace.upstream_request(
            &format!("{}/chat/completions", self.base_url),
            headers,
            serde_json::to_vec(wire).unwrap_or_default(),
        );
    }

    pub fn new(name: &str, slug: Option<&str>, base_url: &str, api_key: Option<&str>) -> Self {
        let slug = slug.unwrap_or(name).to_lowercase().replace(" ", "-").replace("_", "-");
        
        // Strip trailing slash to avoid double slashes in API URLs
        let base_url = base_url.trim_end_matches('/');
        
        let config = OpenAIConfig::default()
            .with_api_base(base_url)
            .with_api_key(api_key.unwrap_or(""));
        
        Self {
            name: name.to_string(),
            slug,
            client: Client::with_config(config),
            http_client: reqwest::Client::new(),
            base_url: base_url.to_string(),
            api_key: api_key.unwrap_or("").to_string(),
            models_cache: ModelsCache::new(),
            cache_hint: crate::providers::cache_key::CacheHint::for_base_url(base_url),
        }
    }

    pub fn with_clients(mut self, clients: &crate::providers::egress::Clients) -> Self {
        self.client = self.client.with_http_client(clients.api.clone()).with_backoff(crate::providers::egress::no_retry());
        self.http_client = clients.http.clone();
        self
    }
}

#[async_trait::async_trait]
impl Provider for OpenAiProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn slug(&self) -> &str {
        &self.slug
    }

    async fn list_models(&self) -> Result<Vec<Model>, ProviderError> {
        if let Some(cached) = self.models_cache.get().await {
            return Ok(cached);
        }
        let response = self.client.models().list().await?;
        let models = response.data;
        self.models_cache.store(models.clone()).await;
        Ok(models)
    }

    async fn transcriptions(
        &self,
        request: &crate::providers::audio::TranscriptionRequest,
    ) -> Result<crate::providers::audio::TranscriptionResponse, ProviderError> {
        self.audio_transcriptions(request).await
    }

    async fn speech(
        &self,
        request: &crate::providers::audio::SpeechRequest,
    ) -> Result<crate::providers::audio::SpeechResponse, ProviderError> {
        self.audio_speech(request).await
    }

    async fn responses_stream(
        &self,
        request: &CreateResponse,
        body_defaults: &serde_json::Map<String, serde_json::Value>,
        session: Option<&str>,
    ) -> Result<crate::providers::provider_trait::ResponsesStream, ProviderError> {
        self.responses_event_stream(request, body_defaults, session).await
    }

    async fn image_generations(
        &self,
        request: &crate::providers::image::ImageGenerationRequest,
    ) -> Result<crate::providers::image::MediaResponse, ProviderError> {
        self.image_generations(request).await
    }

    async fn videos(
        &self,
        call: &crate::providers::video::VideoCall,
    ) -> Result<crate::providers::image::MediaResponse, ProviderError> {
        self.videos(call).await
    }

    async fn image_uploads(
        &self,
        request: &crate::providers::image::ImageUploadRequest,
    ) -> Result<crate::providers::image::MediaResponse, ProviderError> {
        self.image_uploads(request).await
    }

    async fn decide(
        &self,
        request: &crate::providers::decision::DecisionRequest,
    ) -> Result<crate::providers::decision::DecisionResponse, ProviderError> {
        self.systemone(request).await
    }

    async fn chat_completions(
        &self,
        request: &ChatRequest,
    ) -> Result<crate::providers::ChatResponse, ProviderError> {
        let request_value = self.wire_with_cache_hint(request)?;
        self.trace_upstream(request, &request_value);
        let mut chat = self.client.chat();
        if let Some(id) = self.cache_hint.chat_session_header(request) {
            chat = chat.header(SESSION_HEADER, id).map_err(map_openai_error)?;
        }
        let response = chat.create_byot(request_value).await.map_err(map_openai_error)?;
        Ok(response)
    }

    fn chat_completions_stream(
        &self,
        request: &ChatRequest,
    ) -> Result<
        BoxStream<'static, Result<crate::providers::StreamingChunk, ProviderError>>,
        ProviderError,
    > {
        use crate::providers::StreamingChunk;
        use futures::StreamExt;

        let client = self.client.clone();
        let request = request.clone();
        let provider_name = self.name().to_string();
        let request_model = request.model.clone();

        // Serialize request once at the start
        let request_value = self.wire_with_cache_hint(&request)?;
        self.trace_upstream(&request, &request_value);
        let session = self.cache_hint.chat_session_header(&request);

        let stream = async move {
            let chat = match session {
                Some(id) => client.chat().header(SESSION_HEADER, id),
                None => Ok(client.chat()),
            };
            let chat = match chat {
                Ok(chat) => chat,
                Err(e) => {
                    return Box::pin(futures::stream::once(async move { Err(map_openai_error(e)) }))
                        as BoxStream<'static, Result<StreamingChunk, ProviderError>>;
                }
            };
            match chat.create_stream_byot(request_value.clone()).await {
                Ok(stream) => {
                    Box::pin(stream.map(move |result: Result<serde_json::Value, async_openai::error::OpenAIError>| {
                        match result {
                            Ok(json_value) => {
                                // Try to deserialize as error response first (handles both formats via untagged enum)
                                if let Ok(error_response) = serde_json::from_value::<ErrorResponse>(json_value.clone()) {
                                    let error_detail = error_response.extract();
                                    tracing::warn!(
                                        provider = %provider_name,
                                        error_message = %error_detail.message,
                                        error_code = ?error_detail.code,
                                        "Stream returned error response"
                                    );
                                    return Err(error_detail_to_provider_error(error_detail));
                                }

                                let reported_cost = json_value.pointer("/usage/cost").and_then(|c| c.as_f64());
                                match serde_json::from_value::<StreamingChunk>(json_value.clone()) {
                                    Ok(mut chunk) => {
                                        if let Some(cost) = reported_cost {
                                            chunk.extra_fields.insert(crate::serving::REPORTED_COST_FIELD.to_string(), cost.into());
                                        }
                                        Ok(chunk)
                                    }
                                    Err(de_error) => {
                                        // Log the raw JSON that failed to deserialize for debugging
                                        tracing::error!(
                                            provider = %provider_name,
                                            error = %de_error,
                                            raw_json = %json_value,
                                            "Failed to deserialize streaming chunk"
                                        );
                                        Err(ProviderError::Other(
                                            format!("Stream decode error: {} (raw JSON: {})", de_error, json_value).into()
                                        ))
                                    }
                                }
                            }
                            Err(e) => {
                                // Log the OpenAI error with more context
                                tracing::error!(
                                    provider = %provider_name,
                                    error = %e,
                                    "Stream failed"
                                );
                                Err(map_openai_error(e))
                            }
                        }
                    })) as BoxStream<'static, Result<StreamingChunk, ProviderError>>
                }
                Err(e) => {
                    // Log stream setup errors with full context
                    tracing::error!(
                        provider = %provider_name,
                        request_model = %request_model,
                        error = %e,
                        "Stream setup failed"
                    );
                    Box::pin(futures::stream::once(async move {
                        Err(map_openai_error(e))
                    })) as BoxStream<'static, Result<StreamingChunk, ProviderError>>
                }
            }
        };

        Ok(async_stream::stream! {
            let s = stream.await;
            futures::pin_mut!(s);
            while let Some(item) = s.next().await {
                yield item;
            }
        }.boxed())
    }

    async fn health_check(&self) -> Result<bool, ProviderError> {
        // Lightweight GET request to /models — just check if server responds.
        // Avoids deserializing the full model list every health check interval.
        let url = format!("{}/models", self.base_url.trim_end_matches('/'));
        let mut req = self.http_client.get(&url);
        if !self.api_key.is_empty() {
            req = req.bearer_auth(&self.api_key);
        } else {
            tracing::warn!(provider = %self.name(), "No API key configured for OpenAI-compatible provider");
        }
        match req.send().await {
            Ok(resp) => {
                let status = resp.status();
                if !status.is_success() {
                    tracing::warn!(
                        provider = %self.name(),
                        url = %url,
                        status = %status,
                        "Health check returned non-success status"
                    );
                }
                Ok(status.is_success())
            },
            Err(e) => {
                tracing::warn!(
                    provider = %self.name(),
                    url = %url,
                    error = %e,
                    "Health check request failed"
                );
                Ok(false)
            }
        }
    }

    async fn responses_with_body(
        &self,
        request: &CreateResponse,
        body_defaults: &serde_json::Map<String, serde_json::Value>,
        session: Option<&str>,
    ) -> Result<ApiResponse, ProviderError> {
        let mut wire = serde_json::to_value(request).map_err(|e| ProviderError::Other(e.into()))?;
        if let Some(object) = wire.as_object_mut() {
            for (key, field) in body_defaults {
                object.entry(key.clone()).or_insert_with(|| field.clone());
            }
        }
        let mut responses = self.client.responses();
        if let Some(id) = self.cache_hint.responses_session_header(request, session) {
            responses = responses.header(SESSION_HEADER, id).map_err(map_openai_error)?;
        }
        responses.create_byot(wire).await.map_err(map_openai_error)
    }

    async fn responses(&self, request: &CreateResponse) -> Result<ApiResponse, ProviderError> {
        self.responses_with_body(request, &Default::default(), None).await
    }

    async fn get_runtime_info(&self, model_id: &str) -> Result<Option<ModelRuntimeInfo>, ProviderError> {
        match self.client.models().retrieve(model_id).await {
            Ok(model) => {
                let mut additional_fields = HashMap::new();
                additional_fields.insert("object".to_string(), serde_json::json!(model.object));
                additional_fields.insert("created".to_string(), serde_json::json!(model.created));
                additional_fields.insert("owned_by".to_string(), serde_json::json!(model.owned_by));
                
                let runtime_info = ModelRuntimeInfo {
                    model_id: model_id.to_string(),
                    context_length: None,
                    quantization: None,
                    variant: None,
                    parameter_size: None,
                    max_output_tokens: None,
                    max_concurrency: None,
                    modalities: vec![Modality::Text],
                    additional_fields,
                };
                
                Ok(Some(runtime_info))
            }
            Err(_e) => {
                // Some providers (e.g., vLLM) don't support the retrieve endpoint
                // or may not recognize certain model names. Return None gracefully.
                tracing::debug!("Model retrieve not supported or model not found: {}", model_id);
                Ok(None)
            }
        }
    }
}

pub fn convert_message_role(role: &str) -> ChatCompletionRequestMessage {
    match role {
        "system" => ChatCompletionRequestMessage::System(ChatCompletionRequestSystemMessage {
            content: ChatCompletionRequestSystemMessageContent::Text(String::new()),
            name: None,
        }),
        "user" => ChatCompletionRequestMessage::User(ChatCompletionRequestUserMessage {
            content: ChatCompletionRequestUserMessageContent::Text(String::new()),
            name: None,
        }),
        "assistant" => ChatCompletionRequestMessage::Assistant(
            async_openai::types::chat::ChatCompletionRequestAssistantMessage {
                content: None,
                refusal: None,
                name: None,
                tool_calls: None,
                audio: None,
                ..Default::default()
            },
        ),
        _ => ChatCompletionRequestMessage::User(ChatCompletionRequestUserMessage {
            content: ChatCompletionRequestUserMessageContent::Text(String::new()),
            name: None,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::ErrorType;

    #[test]
    fn test_error_response_nested_format() {
        let json_str = r#"{
            "detail": {
                "error": {
                    "message": "Insufficient balance: 232747 mSats required for this model. 202576 available.",
                    "type": "insufficient_quota",
                    "code": "insufficient_balance"
                }
            },
            "request_id": "de069d4f-38a3-4b08-a80b-cdfdda4eae8d"
        }"#;
        
        let error_response: ErrorResponse = serde_json::from_str(json_str).unwrap();
        let detail = error_response.extract();
        
        assert_eq!(detail.message, "Insufficient balance: 232747 mSats required for this model. 202576 available.");
        assert_eq!(detail.code, Some("insufficient_balance".to_string()));
    }

    #[test]
    fn test_error_response_direct_format() {
        let json_str = r#"{
            "error": {
                "message": "Some error message",
                "code": "some_code"
            }
        }"#;
        
        let error_response: ErrorResponse = serde_json::from_str(json_str).unwrap();
        let detail = error_response.extract();
        
        assert_eq!(detail.message, "Some error message");
        assert_eq!(detail.code, Some("some_code".to_string()));
    }

    #[test]
    fn test_error_response_missing_code() {
        let json_str = r#"{
            "error": {
                "message": "Error without code"
            }
        }"#;
        
        let error_response: ErrorResponse = serde_json::from_str(json_str).unwrap();
        let detail = error_response.extract();
        
        assert_eq!(detail.message, "Error without code");
        assert_eq!(detail.code, None);
    }

    #[test]
    fn test_openrouter_integer_code_rate_limit() {
        // OpenRouter returns code as an integer (429), which async-openai cannot
        // parse. Our lenient ErrorResponse must handle it and classify it as a
        // rate limit with the retry_after hint.
        let body = r#"{"error":{"message":"Provider returned error","code":429,"metadata":{"raw":"rate-limited upstream","provider_name":"Darkbloom","is_byok":false,"retry_after_seconds":30,"retry_after_seconds_raw":30}},"user_id":"user_abc"}"#;

        let parsed: ErrorResponse = serde_json::from_str(body).unwrap();
        let detail = parsed.extract();
        assert_eq!(detail.code, Some("429".to_string()));

        let err = error_detail_to_provider_error(detail);
        match err {
            ProviderError::RateLimit { retry_after_ms, message } => {
                assert_eq!(retry_after_ms, 30_000);
                assert_eq!(message, "Provider returned error");
            }
            other => panic!("expected RateLimit, got {other:?}"),
        }
    }

    #[test]
    fn test_map_openai_error_reparses_jsondeserialize() {
        let body = r#"{"error":{"message":"Provider returned error","code":429,"metadata":{"retry_after_seconds":15}}}"#;
        // Simulate async-openai's failure: it tried to parse code as a string.
        let serde_err = serde_json::from_str::<String>("429").unwrap_err();
        let oai_err = async_openai::error::OpenAIError::JSONDeserialize(serde_err, body.to_string());

        match map_openai_error(oai_err) {
            ProviderError::RateLimit { retry_after_ms, .. } => {
                assert_eq!(retry_after_ms, 15_000);
            }
            other => panic!("expected RateLimit, got {other:?}"),
        }
    }

    #[test]
    fn test_error_detail_insufficient_balance_maps_402() {
        let detail = ErrorDetail {
            message: "Insufficient balance".to_string(),
            code: Some("insufficient_balance".to_string()),
            metadata: None,
        };
        match error_detail_to_provider_error(detail) {
            ProviderError::ServerError { status_code, .. } => assert_eq!(status_code, Some(402)),
            other => panic!("expected ServerError(402), got {other:?}"),
        }
    }

    #[tokio::test]
    async fn test_provider_name_and_slug() {
        let provider = OpenAiProvider::new("Test Provider", Some("test"), "http://localhost:8080", Some("test-key"));

        assert_eq!(provider.name(), "Test Provider");
        assert_eq!(provider.slug(), "test");
    }

    #[tokio::test]
    async fn test_provider_slug_generation() {
        let provider1 = OpenAiProvider::new("My Provider", None, "http://localhost:8080", Some("key"));
        assert_eq!(provider1.slug(), "my-provider");

        let provider2 = OpenAiProvider::new("Test_Provider", Some("custom_slug"), "http://localhost:8080", Some("key"));
        assert_eq!(provider2.slug(), "custom-slug");
    }

    #[tokio::test]
    async fn test_provider_with_api_key() {
        let provider = OpenAiProvider::new("Test", None, "http://localhost:8080", Some("my-api-key"));
        assert_eq!(provider.name(), "Test");
    }

    #[tokio::test]
    async fn test_provider_without_api_key() {
        let provider = OpenAiProvider::new("Test", None, "http://localhost:8080", None);
        assert_eq!(provider.name(), "Test");
    }

    #[tokio::test]
    async fn test_health_check_returns_bool() {
        let provider = OpenAiProvider::new("Test", None, "http://localhost:8080", Some("key"));
        let result = provider.health_check().await;
        assert!(result.is_ok());
        let _is_healthy = result.unwrap();
    }

    #[tokio::test]
    async fn test_list_models_error_handling() {
        let provider = OpenAiProvider::new("Test", None, "http://invalid-url", Some("key"));
        let result = provider.list_models().await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_provider_error_error_type() {
        let rate_limit_error = ProviderError::RateLimit {
            retry_after_ms: 1000,
            message: "Rate limited".to_string(),
        };
        assert_eq!(rate_limit_error.error_type(), ErrorType::RateLimit);
        assert_eq!(rate_limit_error.retry_after_ms(), Some(1000));
        assert!(rate_limit_error.is_recoverable());

        let timeout_error = ProviderError::Timeout;
        assert_eq!(timeout_error.error_type(), ErrorType::Timeout);
        assert_eq!(timeout_error.retry_after_ms(), None);
        assert!(timeout_error.is_recoverable());

        let server_error = ProviderError::ServerError {
            message: "Internal error".to_string(),
            status_code: Some(500),
        };
        assert_eq!(server_error.error_type(), ErrorType::ServerError);
        assert_eq!(server_error.status_code(), Some(500));
        assert!(server_error.is_recoverable());

        let auth_error = ProviderError::Authentication("Invalid key".to_string());
        assert_eq!(auth_error.error_type(), ErrorType::Authentication);
        assert!(!auth_error.is_recoverable());

        let not_found_error = ProviderError::NotFound("Model not found".to_string());
        assert_eq!(not_found_error.error_type(), ErrorType::NotFound);
        assert!(!not_found_error.is_recoverable());
    }

    #[tokio::test]
    async fn test_provider_error_clone() {
        let error = ProviderError::RateLimit {
            retry_after_ms: 2000,
            message: "Too many requests".to_string(),
        };
        let cloned = error.clone();
        assert_eq!(error.retry_after_ms(), cloned.retry_after_ms());
    }

#[tokio::test]
    async fn test_chat_completions_stream_error_handling() {
        let provider = OpenAiProvider::new("Test", None, "http://invalid-url", Some("key"));
        let request = ChatRequest::from(CreateChatCompletionRequest {
            model: "test-model".to_string(),
            messages: vec![],
            ..Default::default()
        });
        let result = provider.chat_completions_stream(&request);
        assert!(result.is_ok());
    }

    fn reasoning_content(message: &serde_json::Value) -> Option<&serde_json::Value> {
        message.get("reasoning_content")
    }

    fn wire(raw: serde_json::Value) -> serde_json::Value {
        let request = ChatRequest::from_value(raw).expect("request should parse");
        to_wire_value(&request).expect("request should serialize")
    }

    #[test]
    fn passthrough_sends_no_max_tokens_when_the_client_sent_none() {
        let request = ChatRequest::from_value(serde_json::json!({
            "model": "any-model",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap()
        .with_model_max_output(Some(128_000));
        let value = to_wire_value(&request).unwrap();
        assert!(value.get("max_tokens").is_none());
        assert!(value.get("max_completion_tokens").is_none());

        let value = wire(serde_json::json!({
            "model": "any-model",
            "max_tokens": 20,
            "messages": [{"role": "user", "content": "hi"}]
        }));
        assert_eq!(value["max_tokens"], 20);
        assert!(value.get("max_completion_tokens").is_none());
    }

    #[test]
    fn v4_preserves_client_sent_reasoning_through_the_typed_round_trip() {
        let value = wire(serde_json::json!({
            "model": "deepseek/deepseek-v4-pro",
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": null, "reasoning_content": "I thought about it", "tool_calls": []},
                {"role": "tool", "tool_call_id": "1", "content": "ok"},
                {"role": "user", "content": "and now?"},
            ]
        }));

        let messages = value["messages"].as_array().unwrap();
        assert_eq!(reasoning_content(&messages[0]), None);
        assert_eq!(
            reasoning_content(&messages[1]),
            Some(&serde_json::json!("I thought about it")),
            "assistant reasoning must survive the typed parse, not be replaced"
        );
    }

    #[test]
    fn v4_backfills_empty_reasoning_when_the_client_sent_none() {
        let value = wire(serde_json::json!({
            "model": "deepseek/deepseek-v4-flash",
            "messages": [
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "hello", "tool_calls": []},
            ]
        }));

        let messages = value["messages"].as_array().unwrap();
        assert_eq!(reasoning_content(&messages[0]), None);
        assert_eq!(reasoning_content(&messages[1]), Some(&serde_json::json!("")));
    }

    #[test]
    fn v4_treats_a_null_reasoning_field_as_absent() {
        let value = wire(serde_json::json!({
            "model": "deepseek-v4-pro",
            "messages": [{"role": "assistant", "content": "hi", "reasoning_content": null}]
        }));

        assert_eq!(
            reasoning_content(&value["messages"][0]),
            Some(&serde_json::json!(""))
        );
    }

    #[test]
    fn v4_falls_back_to_the_reasoning_spelling_used_by_vllm() {
        let value = wire(serde_json::json!({
            "model": "deepseek-v4-pro",
            "messages": [{"role": "assistant", "content": "hi", "reasoning": "thinking"}]
        }));

        assert_eq!(
            reasoning_content(&value["messages"][0]),
            Some(&serde_json::json!("thinking"))
        );
    }

    #[test]
    fn wire_reapplies_fields_the_typed_parse_dropped() {
        let value = wire(serde_json::json!({
            "model": "kieran/qwen3.8-27b",
            "messages": [{"role": "user", "content": "hi"}],
            "temperature": 0.5,
            "reasoning_effort": "xhigh",
            "chat_template_kwargs": {"enable_thinking": true}
        }));

        assert_eq!(value["temperature"], 0.5);
        assert_eq!(value["reasoning_effort"], "xhigh");
        assert_eq!(value["chat_template_kwargs"]["enable_thinking"], true);
    }

    #[test]
    fn other_models_are_left_alone() {
        for model in ["deepseek/deepseek-r1", "deepseek-chat", "gpt-4o"] {
            let value = wire(serde_json::json!({
                "model": model,
                "messages": [
                    {"role": "assistant", "content": "hello", "reasoning_content": "prior"},
                    {"role": "assistant", "content": "hello again"},
                ]
            }));

            for message in value["messages"].as_array().unwrap() {
                assert_eq!(
                    reasoning_content(message),
                    None,
                    "model {model} must be sent the unmodified wire shape"
                );
            }
        }
    }

    #[tokio::test]
    async fn cache_hint_reaches_the_wire_only_for_known_hosts() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let body = r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}"#;
        let request: ChatRequest = serde_json::from_str(
            r#"{"model":"m","messages":[{"role":"system","content":"s"},{"role":"user","content":"hello"}]}"#,
        )
        .unwrap();

        for (hint, field, absent) in [
            (crate::providers::cache_key::CacheHint::PromptCacheKey, "prompt_cache_key", "session_id"),
            (crate::providers::cache_key::CacheHint::SessionId, "session_id", "prompt_cache_key"),
            (crate::providers::cache_key::CacheHint::None, "", "prompt_cache_key"),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .respond_with(ResponseTemplate::new(200).set_body_string(body))
                .mount(&server)
                .await;
            let mut provider = OpenAiProvider::new("t", None, &format!("{}/v1", server.uri()), Some("k"));
            provider.cache_hint = hint;
            provider.chat_completions(&request).await.unwrap();
            let sent: serde_json::Value =
                serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
            if !field.is_empty() {
                assert!(sent[field].as_str().unwrap().starts_with("yalr-"), "{hint:?}");
            }
            assert!(sent.get(absent).is_none(), "{hint:?} must not set {absent}");
        }
    }

    fn defaults(value: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn configured_provider_object_reaches_the_wire() {
        let request = ChatRequest::from_value(serde_json::json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap()
        .with_body_defaults(defaults(serde_json::json!({"provider": {"order": ["x"], "allow_fallbacks": false}})));
        let value = to_wire_value(&request).unwrap();
        assert_eq!(value["provider"], serde_json::json!({"order": ["x"], "allow_fallbacks": false}));
    }

    #[test]
    fn client_provider_object_replaces_the_configured_one_whole() {
        let request = ChatRequest::from_value(serde_json::json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}],
            "provider": {"only": ["y"]}
        }))
        .unwrap()
        .with_body_defaults(defaults(serde_json::json!({
            "provider": {"order": ["x"], "allow_fallbacks": false},
            "top_k": 5
        })));
        let value = to_wire_value(&request).unwrap();
        assert_eq!(value["provider"], serde_json::json!({"only": ["y"]}));
        assert_eq!(value["top_k"], 5);
    }

    #[tokio::test]
    async fn responses_send_configured_fields_and_let_the_client_win() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/responses"))
            .respond_with(ResponseTemplate::new(400).set_body_string("{}"))
            .mount(&server)
            .await;
        let provider = OpenAiProvider::new("t", None, &format!("{}/v1", server.uri()), Some("k"));
        let request: CreateResponse = serde_json::from_value(serde_json::json!({
            "model": "m",
            "input": "hi",
            "temperature": 0.5
        }))
        .unwrap();
        let configured = defaults(serde_json::json!({"provider": {"order": ["x"]}, "temperature": 0.9}));
        let _ = provider.responses_with_body(&request, &configured, None).await;
        let sent: serde_json::Value =
            serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
        assert_eq!(sent["provider"], serde_json::json!({"order": ["x"]}));
        assert_eq!(sent["temperature"], 0.5);
    }

    #[tokio::test]
    async fn chat_sends_configured_provider_object_upstream() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let body = r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}"#;
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;
        let provider = OpenAiProvider::new("t", None, &format!("{}/v1", server.uri()), Some("k"));
        let request = ChatRequest::from_value(serde_json::json!({
            "model": "m",
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .unwrap()
        .with_body_defaults(defaults(serde_json::json!({"provider": {"order": ["x"], "allow_fallbacks": false}})));
        provider.chat_completions(&request).await.unwrap();
        let sent: serde_json::Value =
            serde_json::from_slice(&server.received_requests().await.unwrap()[0].body).unwrap();
        assert_eq!(sent["provider"], serde_json::json!({"order": ["x"], "allow_fallbacks": false}));
    }

    #[tokio::test]
    async fn vllm_bad_request_with_integer_code_is_a_client_error() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let body = r#"{"error":{"message":"Failed to apply Qwen3VLProcessor on data=...","type":"BadRequestError","param":null,"code":400}}"#;
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(400).set_body_raw(body, "application/json"))
            .mount(&server)
            .await;
        let provider = OpenAiProvider::new("Kieran", None, &format!("{}/v1", server.uri()), Some("k"));
        let request: ChatRequest =
            serde_json::from_str(r#"{"model":"m","messages":[{"role":"user","content":"hi"}]}"#).unwrap();
        let error = provider.chat_completions(&request).await.unwrap_err();
        assert!(error.is_client_error(), "{error:?}");
        assert!(!error.is_transient(), "{error:?}");
        assert!(error.to_string().contains("Qwen3VLProcessor"), "{error}");
    }

    #[test]
    fn wire_body_has_no_effort_key_after_the_wildcard_drop() {
        let map: crate::providers::effort::EffortMap =
            [("*".to_string(), String::new())].into_iter().collect();
        let mut request = ChatRequest::from_value(serde_json::json!({
            "model": "m", "messages": [], "reasoning_effort": "high"
        }))
        .unwrap();
        request.map_reasoning_effort(&map);
        let wire = to_wire_value(&request).unwrap();
        assert!(wire.get("reasoning_effort").is_none(), "{wire}");
    }

    #[test]
    fn wire_body_keeps_effort_without_a_map() {
        let request = ChatRequest::from_value(serde_json::json!({
            "model": "m", "messages": [], "reasoning_effort": "high"
        }))
        .unwrap();
        assert_eq!(to_wire_value(&request).unwrap()["reasoning_effort"], "high");
    }

    #[tokio::test]
    async fn numeric_code_error_body_surfaces_its_message() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let body = r#"{"error":{"message":"reasoning.effort is not supported by any endpoint for this model","code":400,"metadata":"upstream"}}"#;
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(400).set_body_raw(body, "application/json"))
            .mount(&server)
            .await;
        let provider = OpenAiProvider::new("numes", None, &format!("{}/v1", server.uri()), Some("k"));
        let request: ChatRequest = serde_json::from_str(
            r#"{"model":"code","reasoning_effort":"high","messages":[{"role":"user","content":"hi"}]}"#,
        )
        .unwrap();
        let error = provider.chat_completions(&request).await.unwrap_err();
        assert!(error.is_client_error(), "{error:?}");
        assert!(error.to_string().contains("reasoning.effort is not supported by any endpoint for this model"), "{error}");
        assert!(!error.to_string().contains("invalid type"), "{error}");
    }

    #[test]
    fn error_detail_tolerates_odd_metadata_and_numeric_code() {
        for body in [
            r#"{"error":{"message":"m","code":400,"metadata":"x"}}"#,
            r#"{"error":{"message":"m","code":"400","metadata":[1]}}"#,
            r#"{"error":{"message":"m","code":400,"metadata":{"retry_after_seconds":"soon"}}}"#,
        ] {
            let detail = serde_json::from_str::<ErrorResponse>(body).unwrap().extract();
            assert_eq!(detail.message, "m");
            assert_eq!(detail.code.as_deref().map(|c| c.parse::<u16>().ok()), Some(Some(400)), "{body}");
        }
    }

    #[tokio::test]
    async fn vllm_bad_request_on_a_stream_is_a_client_error() {
        use futures::StreamExt;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let body = r#"{"error":{"message":"Failed to apply Qwen3VLProcessor on data=...","type":"BadRequestError","param":null,"code":400}}"#;
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(400).set_body_raw(body, "application/json"))
            .mount(&server)
            .await;
        let provider = OpenAiProvider::new("Kieran", None, &format!("{}/v1", server.uri()), Some("k"));
        let request: ChatRequest = serde_json::from_str(
            r#"{"model":"m","stream":true,"messages":[{"role":"user","content":"hi"}]}"#,
        )
        .unwrap();
        let mut stream = provider.chat_completions_stream(&request).unwrap();
        let error = stream.next().await.unwrap().unwrap_err();
        assert!(error.is_client_error(), "{error:?}");
        assert!(!error.is_transient(), "{error:?}");
        assert!(error.to_string().contains("Qwen3VLProcessor"), "{error}");
    }

    #[test]
    fn error_detail_tolerates_null_and_missing_fields() {
        for body in [
            r#"{"error":{"message":"m","code":null}}"#,
            r#"{"error":{"message":"m"}}"#,
            r#"{"error":{"message":null,"code":400}}"#,
            r#"{"error":{"code":400}}"#,
            r#"{"error":{"message":"m","code":"bad","metadata":null}}"#,
        ] {
            assert!(serde_json::from_str::<ErrorResponse>(body).is_ok(), "{body}");
        }
    }

    #[tokio::test]
    async fn gzip_encoded_responses_from_the_upstream_are_decoded() {
        use std::io::Write;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let body = r#"{"id":"c","object":"chat.completion","created":1,"model":"m","choices":[{"index":0,"message":{"role":"assistant","content":"unpacked"},"finish_reason":"stop"}]}"#;
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(body.as_bytes()).unwrap();
        let packed = encoder.finish().unwrap();

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-encoding", "gzip")
                    .set_body_raw(packed, "application/json"),
            )
            .mount(&server)
            .await;
        let provider = OpenAiProvider::new("t", None, &format!("{}/v1", server.uri()), Some("k"));
        let request: ChatRequest =
            serde_json::from_str(r#"{"model":"m","messages":[{"role":"user","content":"hi"}]}"#).unwrap();
        let response = provider.chat_completions(&request).await.unwrap();
        assert_eq!(response.choices[0].message.content.as_deref(), Some("unpacked"));

        let sent = &server.received_requests().await.unwrap()[0];
        let accepts_gzip = sent
            .headers
            .iter()
            .any(|(name, value)| name.as_str().eq_ignore_ascii_case("accept-encoding") && value.to_string().contains("gzip"));
        assert!(accepts_gzip);
    }
}
