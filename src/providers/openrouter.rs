use super::*;
use async_openai::config::OpenAIConfig;
use async_openai::types::responses::{CreateResponse, Response as ApiResponse};
use futures::stream::BoxStream;
use reqwest::Client as HttpClient;
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::Arc;
use crate::router::{Modality, ModelRuntimeInfo};

/// Output modalities requested from OpenRouter's models listing.
const MODEL_OUTPUT_MODALITIES: &str = "text,speech,transcription,image,video";

/// Response from OpenRouter's /v1/credits API endpoint
#[derive(Debug, Clone, Deserialize)]
struct CreditsResponse {
    data: CreditsData,
}

/// Credits data structure from OpenRouter API
#[derive(Debug, Clone, Deserialize)]
struct CreditsData {
    /// Total credits purchased
    total_credits: f64,
    /// Total credits used
    total_usage: f64,
}

/// OpenRouterProvider wraps an OpenAI-compatible client and adds OpenRouter-specific
/// features like balance tracking via the /v1/credits endpoint.
///
/// OpenRouter (https://openrouter.ai/) provides access to multiple LLM providers
/// through a unified API. This provider type adds support for fetching credit
/// balance information from OpenRouter's management API.
#[derive(Clone)]
pub struct OpenRouterProvider {
    inner: OpenAiProvider,
    http_client: HttpClient,
    base_url: String,
    /// API key stored separately for balance API access
    api_key: Option<String>,
    models_cache: ModelsCache,
    /// Voice names per model, harvested from the same listing. Voices are
    /// model-specific and a client cannot guess them.
    voices: Arc<tokio::sync::RwLock<HashMap<String, Vec<String>>>>,
    modalities: Arc<tokio::sync::RwLock<HashMap<String, ListedModalities>>>,
    limits: Arc<tokio::sync::RwLock<HashMap<String, ListedLimits>>>,
}

impl OpenRouterProvider {
    pub fn with_clients(mut self, clients: &crate::providers::egress::Clients) -> Self {
        self.inner = self.inner.with_clients(clients);
        self.http_client = clients.http.clone();
        self
    }

    /// Create a new OpenRouter provider instance
    /// 
    /// # Arguments
    /// * `name` - Human-readable name for the provider
    /// * `slug` - Unique slug identifier (defaults to lowercase name with hyphens)
    /// * `base_url` - OpenRouter API base URL (typically "https://openrouter.ai/api/v1")
    /// * `api_key` - OpenRouter API key (management key required for balance API)
    pub fn new(name: &str, slug: Option<&str>, base_url: &str, api_key: Option<&str>) -> Self {
        let slug_str = slug.unwrap_or(name).to_lowercase().replace(" ", "-").replace("_", "-");
        
        // Strip trailing slash to avoid double slashes in API URLs
        let base_url = base_url.trim_end_matches('/');
        
        let config = OpenAIConfig::default()
            .with_api_base(base_url)
            .with_api_key(api_key.unwrap_or(""));
        
        Self {
            inner: OpenAiProvider::new(name, Some(&slug_str), base_url, api_key),
            http_client: HttpClient::new(),
            base_url: base_url.to_string(),
            api_key: api_key.map(String::from),
            models_cache: ModelsCache::new(),
            voices: Arc::new(tokio::sync::RwLock::new(HashMap::new())),
            modalities: Arc::new(tokio::sync::RwLock::new(HashMap::new())),
            limits: Arc::new(tokio::sync::RwLock::new(HashMap::new())),
        }
    }

    /// Fetch balance from OpenRouter's /v1/credits endpoint
    /// 
    /// Returns the remaining balance in USD microcents (µ$).
    /// Requires a valid management API key for authentication.
    /// 
    /// # Returns
    /// * `Some(CurrencyAmount::UsdMicro(balance))` - Remaining balance in microcents
    /// * `None` - If API key is missing, request fails, or response is invalid
    /// Fetch the model listing and harvest each model's voice list.
    ///
    /// Always hits the network: the models cache holds the converted
    /// `Model` values, which have nowhere to carry voices, so serving a
    /// cached listing would leave the voice map empty forever.
    async fn fetch_models(&self) -> Result<Vec<Model>, ProviderError> {
        // The default listing is text-output only, which hides every media
        // model, so ask for those output modalities explicitly.
        let models_url = format!(
            "{}/models?output_modalities={}",
            self.base_url.trim_end_matches('/'),
            MODEL_OUTPUT_MODALITIES
        );

        let mut req = self.http_client.get(&models_url);
        if let Some(ref key) = self.api_key {
            req = req.bearer_auth(key);
        }

        let response = req.send().await.map_err(|e| ProviderError::Other(e.into()))?;

        if !response.status().is_success() {
            return Err(ProviderError::ServerError {
                message: format!("Failed to list models: {}", response.status()),
                status_code: Some(response.status().as_u16()),
            });
        }

        let body: ModelListResponse = response.json().await.map_err(|e| ProviderError::Other(e.into()))?;

        let mut voices = HashMap::new();
        let mut modalities = HashMap::new();
        let mut limits = HashMap::new();
        let models: Vec<Model> = body
            .data
            .into_iter()
            .map(|item| {
                if let Some(listed) = item
                    .extra
                    .get("architecture")
                    .and_then(|a| serde_json::from_value::<ListedModalities>(a.clone()).ok())
                {
                    modalities.insert(item.id.clone(), listed);
                }
                let listed = ListedLimits {
                    context_length: item.context_length,
                    max_output_tokens: item
                        .extra
                        .get("top_provider")
                        .and_then(|t| t.get("max_completion_tokens"))
                        .and_then(|v| v.as_u64())
                        .map(|v| v as u32),
                };
                if !listed.is_empty() {
                    limits.insert(item.id.clone(), listed);
                }
                if let Some(list) = item.extra.get("supported_voices").and_then(|v| v.as_array()) {
                    let names: Vec<String> = list
                        .iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect();
                    if !names.is_empty() {
                        voices.insert(item.id.clone(), names);
                    }
                }
                Model {
                    id: item.id,
                    object: item.object.unwrap_or_else(|| "model".to_string()),
                    created: item.created.unwrap_or(0),
                    owned_by: item.owned_by.unwrap_or_else(|| "openrouter".to_string()),
                }
            })
            .collect();

        *self.voices.write().await = voices;
        *self.modalities.write().await = modalities;
        *self.limits.write().await = limits;
        self.models_cache.store(models.clone()).await;
        Ok(models)
    }

    pub(super) async fn fetch_balance_from_api(&self) -> Option<CurrencyAmount> {
        let api_key = self.api_key.as_ref()?;
        if api_key.is_empty() {
            tracing::debug!("No API key configured for OpenRouter balance fetch");
            return None;
        }

        let credits_url = format!("{}/credits", self.base_url);
        
        match self.http_client.get(&credits_url).bearer_auth(api_key).send().await {
            Ok(response) => {
                if !response.status().is_success() {
                    tracing::warn!(
                        provider = %self.name(),
                        status = %response.status(),
                        "OpenRouter credits API request failed"
                    );
                    return None;
                }

                match response.json::<CreditsResponse>().await {
                    Ok(credits_response) => {
                        let remaining = credits_response.data.total_credits - credits_response.data.total_usage;
                        // Convert USD to microcents (multiply by 1,000,000)
                        let usd_micro = (remaining * 1_000_000.0) as i64;
                        tracing::debug!(
                            provider = %self.name(),
                            total_credits = credits_response.data.total_credits,
                            total_usage = credits_response.data.total_usage,
                            remaining_usd_micro = usd_micro,
                            "Fetched balance from OpenRouter credits API"
                        );
                        Some(CurrencyAmount::UsdMicro(usd_micro))
                    }
                    Err(e) => {
                        tracing::warn!(
                            provider = %self.name(),
                            error = %e,
                            "Failed to parse OpenRouter credits response"
                        );
                        None
                    }
                }
            }
            Err(e) => {
                tracing::warn!(
                    provider = %self.name(),
                    error = %e,
                    "Failed to fetch balance from OpenRouter credits API"
                );
                None
            }
        }
    }
}

#[async_trait::async_trait]
impl Provider for OpenRouterProvider {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn slug(&self) -> &str {
        self.inner.slug()
    }

    async fn list_models(&self) -> Result<Vec<Model>, ProviderError> {
        if let Some(cached) = self.models_cache.get().await {
            return Ok(cached);
        }
        self.fetch_models().await
    }

    async fn chat_completions(
        &self,
        request: &ChatRequest,
    ) -> Result<crate::providers::ChatResponse, ProviderError> {
        self.inner.chat_completions(request).await
    }

    fn chat_completions_stream(
        &self,
        request: &ChatRequest,
    ) -> Result<
        BoxStream<'static, Result<crate::providers::StreamingChunk, ProviderError>>,
        ProviderError,
    > {
        self.inner.chat_completions_stream(request)
    }

    async fn health_check(&self) -> Result<bool, ProviderError> {
        self.inner.health_check().await
    }

    async fn responses(&self, request: &CreateResponse) -> Result<ApiResponse, ProviderError> {
        self.inner.responses(request).await
    }

    async fn responses_with_body(
        &self,
        request: &CreateResponse,
        body_defaults: &serde_json::Map<String, serde_json::Value>,
        session: Option<&str>,
    ) -> Result<ApiResponse, ProviderError> {
        self.inner.responses_with_body(request, body_defaults, session).await
    }

    async fn list_voices(&self, model: &str) -> Result<Option<Vec<String>>, ProviderError> {
        if self.voices.read().await.is_empty() {
            self.fetch_models().await?;
        }
        Ok(self.voices.read().await.get(model).cloned())
    }

    async fn listed_modalities(&self, model: &str) -> Option<ListedModalities> {
        self.modalities.read().await.get(model).cloned()
    }

    async fn listed_limits(&self, model: &str) -> Option<ListedLimits> {
        if self.limits.read().await.is_empty() {
            let _ = self.list_models().await;
        }
        self.limits.read().await.get(model).copied()
    }

    async fn transcriptions(
        &self,
        request: &crate::providers::audio::TranscriptionRequest,
    ) -> Result<crate::providers::audio::TranscriptionResponse, ProviderError> {
        self.inner.transcriptions(request).await
    }

    async fn speech(
        &self,
        request: &crate::providers::audio::SpeechRequest,
    ) -> Result<crate::providers::audio::SpeechResponse, ProviderError> {
        self.inner.speech(request).await
    }

    async fn responses_stream(
        &self,
        request: &CreateResponse,
        body_defaults: &serde_json::Map<String, serde_json::Value>,
        session: Option<&str>,
    ) -> Result<crate::providers::provider_trait::ResponsesStream, ProviderError> {
        self.inner.responses_stream(request, body_defaults, session).await
    }

    async fn image_generations(
        &self,
        request: &crate::providers::image::ImageGenerationRequest,
    ) -> Result<crate::providers::image::MediaResponse, ProviderError> {
        self.inner.image_generations(request).await
    }

    async fn videos(
        &self,
        call: &crate::providers::video::VideoCall,
    ) -> Result<crate::providers::image::MediaResponse, ProviderError> {
        self.inner.videos(call).await
    }

    async fn image_uploads(
        &self,
        request: &crate::providers::image::ImageUploadRequest,
    ) -> Result<crate::providers::image::MediaResponse, ProviderError> {
        self.inner.image_uploads(request).await
    }

    async fn decide(
        &self,
        request: &crate::providers::decision::DecisionRequest,
    ) -> Result<crate::providers::decision::DecisionResponse, ProviderError> {
        self.inner.decide(request).await
    }

    async fn get_runtime_info(&self, model_id: &str) -> Result<Option<ModelRuntimeInfo>, ProviderError> {
        self.inner.get_runtime_info(model_id).await
    }

    async fn fetch_balance(&self) -> Option<CurrencyAmount> {
        self.fetch_balance_from_api().await
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_provider_name_and_slug() {
        let provider = OpenRouterProvider::new(
            "OpenRouter",
            Some("openrouter"),
            "https://openrouter.ai/api/v1",
            Some("test-key"),
        );

        assert_eq!(provider.name(), "OpenRouter");
        assert_eq!(provider.slug(), "openrouter");
    }

    #[tokio::test]
    async fn test_provider_slug_generation() {
        let provider1 = OpenRouterProvider::new(
            "My Provider",
            None,
            "https://openrouter.ai/api/v1",
            Some("key"),
        );
        assert_eq!(provider1.slug(), "my-provider");

        let provider2 = OpenRouterProvider::new(
            "Test_Provider",
            Some("custom_slug"),
            "https://openrouter.ai/api/v1",
            Some("key"),
        );
        assert_eq!(provider2.slug(), "custom-slug");
    }

    #[tokio::test]
    async fn test_provider_with_api_key() {
        let provider = OpenRouterProvider::new(
            "OpenRouter",
            None,
            "https://openrouter.ai/api/v1",
            Some("my-api-key"),
        );
        assert_eq!(provider.name(), "OpenRouter");
    }

    #[tokio::test]
    async fn test_provider_without_api_key() {
        let provider = OpenRouterProvider::new(
            "OpenRouter",
            None,
            "https://openrouter.ai/api/v1",
            None,
        );
        assert_eq!(provider.name(), "OpenRouter");
    }

    #[tokio::test]
    async fn test_fetch_balance_returns_none_without_api_key() {
        let provider = OpenRouterProvider::new(
            "OpenRouter",
            None,
            "https://openrouter.ai/api/v1",
            None,
        );
        let balance = provider.fetch_balance().await;
        assert!(balance.is_none());
    }

    #[tokio::test]
    async fn listing_reports_context_and_output_limits() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/models"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                r#"{"data":[
                    {"id":"anthropic/claude-sonnet-4.5","context_length":1000000,"top_provider":{"max_completion_tokens":64000}},
                    {"id":"deepseek/deepseek-chat","context_length":163840},
                    {"id":"no/limits"}
                ]}"#,
                "application/json",
            ))
            .mount(&server)
            .await;

        let provider = OpenRouterProvider::new("OpenRouter", None, &server.uri(), Some("key"));
        let sonnet = provider.listed_limits("anthropic/claude-sonnet-4.5").await.unwrap();
        assert_eq!((sonnet.context_length, sonnet.max_output_tokens), (Some(1_000_000), Some(64_000)));
        let deepseek = provider.listed_limits("deepseek/deepseek-chat").await.unwrap();
        assert_eq!((deepseek.context_length, deepseek.max_output_tokens), (Some(163_840), None));
        assert!(provider.listed_limits("no/limits").await.is_none());
    }

    #[tokio::test]
    async fn list_models_includes_every_output_kind_the_router_serves() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, Request, ResponseTemplate};

        const SERVED: [(&str, &str); 5] = [
            ("openai/gpt-4o", "text"),
            ("openai/whisper-large-v3-turbo", "transcription"),
            ("hexgrad/kokoro-82m", "speech"),
            ("google/gemini-image", "image"),
            ("google/veo", "video"),
        ];
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/models"))
            .respond_with(|request: &Request| {
                let asked = request.url.query_pairs().find(|(k, _)| k == "output_modalities");
                let asked = asked.map_or_else(|| "text".to_string(), |(_, v)| v.into_owned());
                let data: Vec<String> = SERVED
                    .iter()
                    .filter(|(_, output)| asked.split(',').any(|a| a == *output))
                    .map(|(id, _)| format!(r#"{{"id":"{id}"}}"#))
                    .collect();
                ResponseTemplate::new(200).set_body_raw(format!(r#"{{"data":[{}]}}"#, data.join(",")), "application/json")
            })
            .mount(&server)
            .await;

        let provider = OpenRouterProvider::new("OpenRouter", None, &server.uri(), Some("key"));
        let models = provider.list_models().await.unwrap();
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, SERVED.map(|(id, _)| id));
    }

    #[tokio::test]
    async fn voices_survive_a_warm_model_cache() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/models"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                r#"{"data":[{"id":"tts","supported_voices":["Zephyr"]}]}"#,
                "application/json",
            ))
            .mount(&server)
            .await;

        let provider = OpenRouterProvider::new("OpenRouter", None, &server.uri(), Some("key"));
        // Warm the listing cache first: a cached listing must not starve the
        // voice map, since the cached type cannot carry voices.
        provider.list_models().await.unwrap();
        assert_eq!(
            provider.list_voices("tts").await.unwrap(),
            Some(vec!["Zephyr".to_string()])
        );
    }

    #[tokio::test]
    async fn supported_voices_are_exposed_per_model() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/models"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                r#"{"data":[
                    {"id":"google/gemini-tts","supported_voices":["Zephyr","Puck"]},
                    {"id":"openai/gpt-4o"}
                ]}"#,
                "application/json",
            ))
            .mount(&server)
            .await;

        let provider = OpenRouterProvider::new("OpenRouter", None, &server.uri(), Some("key"));
        assert_eq!(
            provider.list_voices("google/gemini-tts").await.unwrap(),
            Some(vec!["Zephyr".to_string(), "Puck".to_string()])
        );
        // A model with no published voices must not masquerade as having none.
        assert_eq!(provider.list_voices("openai/gpt-4o").await.unwrap(), None);
    }

    #[tokio::test]
    async fn test_credits_response_deserialization() {
        let json_str = r#"{
            "data": {
                "total_credits": 100.0,
                "total_usage": 25.5
            }
        }"#;
        
        let response: CreditsResponse = serde_json::from_str(json_str).unwrap();
        assert_eq!(response.data.total_credits, 100.0);
        assert_eq!(response.data.total_usage, 25.5);
    }

    #[tokio::test]
    async fn test_credits_balance_calculation() {
        let json_str = r#"{
            "data": {
                "total_credits": 100.0,
                "total_usage": 25.5
            }
        }"#;
        
        let response: CreditsResponse = serde_json::from_str(json_str).unwrap();
        let remaining = response.data.total_credits - response.data.total_usage;
        let usd_micro = (remaining * 1_000_000.0) as i64;
        
        assert_eq!(remaining, 74.5);
        assert_eq!(usd_micro, 74_500_000);
    }
}
