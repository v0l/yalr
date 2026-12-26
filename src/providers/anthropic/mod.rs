//! Anthropic provider implementation using the async-anthropic crate.
//!
//! This provider translates between OpenAI-compatible chat completion types
//! (used by the router) and Anthropic's native Messages API format.
//!
//! Conversion logic is split across submodules:
//! - [`convert`]: OpenAI request -> Anthropic request (messages, tools).
//! - [`response`]: Anthropic response/errors -> OpenAI response.
//! - [`stream`]: Anthropic SSE events -> OpenAI streaming chunks.

mod convert;
mod response;
mod stream;

use async_trait::async_trait;
use futures::stream::BoxStream;

use super::*;

use convert::{build_anthropic_request, build_client, convert_messages};
pub use convert::{prompt_cache_enabled, set_prompt_cache_enabled};
#[cfg(test)]
pub use convert::CACHE_TOGGLE_TEST_LOCK;
use response::{anthropic_chat_response, map_anthropic_error};

pub(crate) fn session_header(base_url: &str, request: &ChatRequest) -> Option<String> {
    let host = if base_url.trim().is_empty() {
        Some("api.anthropic.com".to_string())
    } else {
        url::Url::parse(base_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
    };
    if host.as_deref() == Some("api.anthropic.com") {
        return None;
    }
    let id = [request.session_header(), request.prompt_cache_key.as_deref()]
        .into_iter()
        .flatten()
        .find(|id| !id.trim().is_empty() && reqwest::header::HeaderValue::from_str(id).is_ok());
    id.map(str::to_string)
        .or_else(|| crate::providers::cache_key::conversation_key(&request.messages, None))
}

/// Anthropic-specific provider using the async-anthropic crate.
///
/// Anthropic uses the Messages API (not OpenAI-compatible chat completions),
/// so this provider translates between the two formats internally.
#[derive(Clone)]
pub struct AnthropicProvider {
    name: String,
    slug: String,
    client: async_anthropic::Client,
    /// Raw reqwest client for lightweight health checks
    http_client: reqwest::Client,
    /// Base URL for constructing health check URLs
    base_url: String,
    /// API key for health check auth header
    api_key: String,
    /// Cached model list
    models_cache: ModelsCache,
}

impl AnthropicProvider {
    /// Create a new Anthropic provider.
    pub fn new(name: &str, slug: Option<&str>, base_url: &str, api_key: Option<&str>) -> Self {
        let slug = slug
            .unwrap_or(name)
            .to_lowercase()
            .replace(' ', "-")
            .replace('_', "-");

        let client = build_client(base_url, api_key, None);

        Self {
            name: name.to_string(),
            slug,
            client,
            http_client: reqwest::Client::new(),
            base_url: base_url.trim_end_matches('/').to_string(),
            api_key: api_key.unwrap_or("").to_string(),
            models_cache: ModelsCache::new(),
        }
    }

    pub fn with_clients(mut self, clients: &crate::providers::egress::Clients) -> Self {
        let key = Some(self.api_key.as_str()).filter(|k| !k.is_empty());
        self.client = build_client(&self.base_url, key, Some(clients.api.clone())).with_backoff(crate::providers::egress::no_retry());
        self.http_client = clients.http.clone();
        self
    }

    fn client_for(&self, request: &ChatRequest) -> async_anthropic::Client {
        let mut client = self.client.clone();
        if let Some(id) = session_header(&self.base_url, request) {
            client.set_header(crate::router::sticky::SESSION_HEADER, id);
        }
        client
    }

}

#[async_trait]
impl Provider for AnthropicProvider {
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
        let response = self
            .client
            .models()
            .list()
            .await
            .map_err(map_anthropic_error)?;

        let models: Vec<Model> = response
            .data
            .into_iter()
            .map(|m| Model {
                id: m.id,
                object: "model".to_string(),
                created: 0,
                owned_by: m.display_name,
            })
            .collect();

        self.models_cache.store(models.clone()).await;
        Ok(models)
    }

    async fn chat_completions(
        &self,
        request: &ChatRequest,
    ) -> Result<crate::providers::ChatResponse, ProviderError> {
        crate::providers::anthropic_media::check_media(&request.messages)?;
        let (system, messages) = convert_messages(&request.messages);
        let anthropic_request = build_anthropic_request(system, messages, request, request.required_max_tokens(None));

        let response = self
            .client_for(request)
            .messages()
            .create(anthropic_request)
            .await
            .map_err(map_anthropic_error)?;

        Ok(anthropic_chat_response(&response, &request.model))
    }

    fn chat_completions_stream(
        &self,
        request: &ChatRequest,
    ) -> Result<
        BoxStream<'static, Result<StreamingChunk, ProviderError>>,
        ProviderError,
    > {
        stream::chat_completions_stream(
            self.client_for(request),
            request,
            request.required_max_tokens(None),
        )
    }

    async fn listed_modalities(&self, model: &str) -> Option<ListedModalities> {
        crate::providers::anthropic_media::claude_modalities(model)
    }

    async fn health_check(&self) -> Result<bool, ProviderError> {
        // Lightweight GET to /v1/models — just check if the server responds.
        // Append /v1/models if base URL doesn't already end with /v1
        let base = self.base_url.trim_end_matches('/');
        let url = if base.ends_with("/v1") {
            format!("{}/models", base)
        } else {
            format!("{}/v1/models", base)
        };
        let mut req = self.http_client.get(&url).header("anthropic-version", "2023-06-01");
        if !self.api_key.is_empty() {
            req = req.header("x-api-key", &self.api_key);
        } else {
            tracing::warn!(provider = %self.name(), "No API key configured for Anthropic provider");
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_provider_name_and_slug() {
        let provider = AnthropicProvider::new(
            "Anthropic",
            Some("anthropic"),
            "https://api.anthropic.com",
            Some("test-key"),
        );
        assert_eq!(provider.name(), "Anthropic");
        assert_eq!(provider.slug(), "anthropic");
    }

    #[tokio::test]
    async fn test_provider_slug_generation() {
        let provider = AnthropicProvider::new(
            "My Provider",
            None,
            "https://api.anthropic.com",
            Some("key"),
        );
        assert_eq!(provider.slug(), "my-provider");
    }

    #[tokio::test]
    async fn test_provider_without_api_key() {
        let provider = AnthropicProvider::new("Anthropic", None, "https://api.anthropic.com", None);
        assert_eq!(provider.name(), "Anthropic");
    }

    #[tokio::test]
    async fn test_chat_completions_invalid_url() {
        let provider = AnthropicProvider::new(
            "Anthropic",
            None,
            "https://invalid.anthropic.example.com",
            Some("test-key"),
        );

        let request = ChatRequest::from(CreateChatCompletionRequest {
            model: "claude-3-haiku-20240307".to_string(),
            messages: vec![ChatCompletionRequestMessage::User(
                async_openai::types::chat::ChatCompletionRequestUserMessage {
                    content: ChatCompletionRequestUserMessageContent::Text("Hello".to_string()),
                    name: None,
                },
            )],
            ..Default::default()
        });

        let result = provider.chat_completions(&request).await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn image_and_pdf_parts_reach_anthropic_as_blocks() {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .and(body_partial_json(serde_json::json!({
                "messages": [{"role": "user", "content": [
                    {"type": "text", "text": "what is this"},
                    {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "iVBO"}},
                    {"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": "JVBE"}}
                ]}]
            })))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                r#"{"id":"msg_1","type":"message","role":"assistant","model":"claude","content":[{"type":"text","text":"a cat"}],"stop_reason":"end_turn","usage":{"input_tokens":5,"output_tokens":2}}"#,
                "application/json",
            ))
            .mount(&server)
            .await;

        let provider = AnthropicProvider::new("Anthropic", None, &server.uri(), Some("k"));
        let request: ChatRequest = serde_json::from_str(
            r#"{"model":"claude","messages":[{"role":"user","content":[
                {"type":"text","text":"what is this"},
                {"type":"image_url","image_url":{"url":"data:image/png;base64,iVBO"}},
                {"type":"file","file":{"filename":"a.pdf","file_data":"data:application/pdf;base64,JVBE"}}
            ]}]}"#,
        )
        .unwrap();

        let response = provider.chat_completions(&request).await.unwrap();
        assert_eq!(response.choices[0].message.content.as_deref(), Some("a cat"));
    }

    #[tokio::test]
    async fn thinking_blocks_become_reasoning_content() {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .and(body_partial_json(serde_json::json!({
                "thinking": {"type": "adaptive"},
                "output_config": {"effort": "high"}
            })))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                r#"{"id":"msg_1","type":"message","role":"assistant","model":"claude-opus-5-5","content":[{"type":"thinking","thinking":"hmm","signature":"s"},{"type":"text","text":"done"}],"stop_reason":"end_turn","usage":{"input_tokens":5,"output_tokens":2}}"#,
                "application/json",
            ))
            .mount(&server)
            .await;

        let provider = AnthropicProvider::new("Anthropic", None, &server.uri(), Some("k"));
        let request: ChatRequest = serde_json::from_str(
            r#"{"model":"claude-opus-5-5","reasoning_effort":"high","messages":[{"role":"user","content":"hi"}]}"#,
        )
        .unwrap();

        let response = provider.chat_completions(&request).await.unwrap();
        assert_eq!(response.choices[0].message.content.as_deref(), Some("done"));
        assert_eq!(response.message_field(0, "reasoning_content").and_then(|v| v.as_str()), Some("hmm"));
        let wire = serde_json::to_value(&response).unwrap();
        assert_eq!(wire["choices"][0]["message"]["reasoning_content"], "hmm");
    }

    #[tokio::test]
    async fn thinking_deltas_stream_as_reasoning_content() {
        use futures::StreamExt;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let sse = concat!(
            "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-opus-5-5\",\"content\":[],\"usage\":{\"input_tokens\":5,\"output_tokens\":1}}}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"hmm\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
            "event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
            "event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"done\"}}\n\n",
            "event: content_block_stop\ndata: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
            "event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":3}}\n\n",
            "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n",
        );
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(sse, "text/event-stream"))
            .mount(&server)
            .await;

        let provider = AnthropicProvider::new("Anthropic", None, &server.uri(), Some("k"));
        let request: ChatRequest = serde_json::from_str(
            r#"{"model":"claude-opus-5-5","stream":true,"messages":[{"role":"user","content":"hi"}]}"#,
        )
        .unwrap();

        let chunks: Vec<_> = provider.chat_completions_stream(&request).unwrap().collect().await;
        let chunks: Vec<_> = chunks.into_iter().map(Result::unwrap).collect();
        let reasoning: String = chunks
            .iter()
            .filter_map(|c| c.choices[0].delta.reasoning_content.clone())
            .collect();
        let text: String = chunks.iter().filter_map(|c| c.choices[0].delta.content.clone()).collect();
        assert_eq!(reasoning, "hmm");
        assert_eq!(text, "done");
    }

    #[tokio::test]
    async fn audio_input_is_unsupported_without_a_request() {
        let server = wiremock::MockServer::start().await;
        let provider = AnthropicProvider::new("Anthropic", None, &server.uri(), Some("k"));
        let request: ChatRequest = serde_json::from_str(
            r#"{"model":"claude","messages":[{"role":"user","content":[{"type":"input_audio","input_audio":{"data":"AA","format":"wav"}}]}]}"#,
        )
        .unwrap();

        assert!(matches!(
            provider.chat_completions(&request).await,
            Err(ProviderError::Unsupported(_))
        ));
        assert!(matches!(
            provider.chat_completions_stream(&request),
            Err(ProviderError::Unsupported(_))
        ));
        assert!(server.received_requests().await.unwrap().is_empty());
    }
}
