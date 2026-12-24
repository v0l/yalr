use crate::api::modalities::{provider_architecture, routing_architecture, ModelArchitecture};
use crate::providers::Provider;
use crate::router::{DbModelInfo, ModelInfoDetector};
use crate::state::AppState;
use axum::{
    extract::{Path, State},
    Extension,
    Json,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// A model entry conforming to RIP-01 / RIP-05: includes pricing in sats.
#[derive(Serialize)]
pub struct ModelEntry {
    pub id: String,
    pub object: String,
    pub created: i64,
    pub owned_by: String,
    /// Pricing structure per RIP-05. None if payments are disabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pricing: Option<ModelPricing>,
    /// Context window in tokens. Only set when configured in `model_pricing`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_length: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<i32>,
    /// What the upstream accepts as input, in the OpenAI/LM Studio
    /// `architecture.input_modalities` shape. Omitted when no backend can
    /// report it, so clients fall back to their own default instead of being
    /// told a confident "text only" we cannot actually verify.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub architecture: Option<ModelArchitecture>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub price_range: Option<Vec<crate::api::pool_models::PriceRange>>,
}

/// Pricing breakdown per RIP-05, in sats.
#[derive(Serialize)]
pub struct ModelPricing {
    /// Sats per 1M input/prompt tokens.
    pub prompt: i64,
    /// Sats per 1M output/completion tokens.
    pub completion: i64,
    /// Sats per 1M prompt tokens served from the cache.
    pub cache_read: i64,
    /// Sats per 1M prompt tokens written to the cache.
    pub cache_write: i64,
    /// Sats per request.
    pub request: i64,
    /// Unit for token pricing (always "1M tokens").
    pub unit: String,
}

#[derive(Serialize)]
pub struct ModelsListResponse {
    pub object: String,
    pub data: Vec<ModelEntry>,
}

#[derive(Serialize)]
pub struct SyncModelsResponse {
    pub provider: String,
    pub models: Vec<serde_json::Value>,
    pub total_count: usize,
}

#[derive(Serialize)]
pub struct ModelSyncReportResponse {
    pub model_name: String,
    pub provider_name: String,
    pub discrepancies: Vec<ModelDiscrepancyResponse>,
    pub is_synced: bool,
}

#[derive(Serialize)]
pub struct ModelDiscrepancyResponse {
    pub field: String,
    pub database_value: Option<String>,
    pub api_value: Option<String>,
    pub severity: String,
}

#[derive(Deserialize)]
pub struct ModelSyncRequest {
    pub models: HashMap<String, DbModelInfo>,
}

#[derive(Serialize)]
pub struct ProviderModelItem {
    pub id: String,
    pub created: u32,
    pub owned_by: String,
}

#[derive(Serialize)]
pub struct ProviderModelsResponse {
    pub provider: String,
    pub models: Vec<ProviderModelItem>,
    pub total_count: usize,
}

pub async fn list_models(
    State(state): State<std::sync::Arc<AppState>>,
    Extension(authenticated_user): Extension<crate::auth::admin::AuthenticatedUser>,
) -> Json<ModelsListResponse> {
    Json(models_for(&state, &authenticated_user.user).await)
}

pub async fn models_entry(
    State(state): State<std::sync::Arc<AppState>>,
    authenticated: Option<Extension<crate::auth::admin::AuthenticatedUser>>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    match authenticated {
        Some(Extension(u)) => Json(models_for(&state, &u.user).await).into_response(),
        None => public_models(State(state)).await.into_response(),
    }
}

#[derive(Serialize, Clone)]
pub struct PublicModel {
    pub id: String,
    pub name: String,
    pub created: i64,
    pub description: String,
    pub context_length: i32,
    pub architecture: PublicArchitecture,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pricing: Option<PublicPricing>,
    pub sats_pricing: PublicPricing,
    pub top_provider: PublicTopProvider,
}

#[derive(Serialize, Clone)]
pub struct PublicTopProvider {
    pub context_length: i32,
    pub max_completion_tokens: Option<i32>,
}

fn describe(provider_count: Option<usize>) -> String {
    match provider_count {
        Some(1) => "Served by 1 provider on YALR".to_string(),
        Some(n) => format!("Served by {n} providers on YALR"),
        None => "Served on YALR".to_string(),
    }
}

#[derive(Serialize, Clone)]
pub struct PublicArchitecture {
    pub input_modalities: Vec<String>,
    pub output_modalities: Vec<String>,
}

#[derive(Serialize, Clone)]
pub struct PublicPricing {
    pub prompt: f64,
    pub completion: f64,
    pub request: f64,
    pub input_cache_read: f64,
    pub input_cache_write: f64,
}

#[derive(Serialize)]
pub struct PublicModelsResponse {
    pub data: Vec<PublicModel>,
}

pub async fn public_models(State(state): State<std::sync::Arc<AppState>>) -> Json<PublicModelsResponse> {
    Json(PublicModelsResponse { data: public_model_list(&state).await })
}

impl PublicPricing {
    pub fn in_usd(&self, usd_per_btc: f64) -> PublicPricing {
        let usd = |sats: f64| sats * usd_per_btc / crate::payments::biller::SATS_PER_BTC;
        PublicPricing {
            prompt: usd(self.prompt),
            completion: usd(self.completion),
            request: usd(self.request),
            input_cache_read: usd(self.input_cache_read),
            input_cache_write: usd(self.input_cache_write),
        }
    }
}

async fn usd_per_btc(state: &AppState) -> Option<f64> {
    state.payments_state.as_ref()?.provider()?.btc_rate("USD").await
}

pub async fn public_model_list(state: &std::sync::Arc<AppState>) -> Vec<PublicModel> {
    let usd_per_btc = usd_per_btc(state).await;
    let pricings = state.db.list_model_pricings().await.unwrap_or_default();
    let for_sale: std::collections::HashSet<String> = pricings
        .iter()
        .filter(|p| p.is_advertised)
        .map(|p| p.model_name.clone())
        .collect();
    let user = anonymous_viewer();
    let listing = models_for(state, &user).await;

    listing
        .data
        .into_iter()
        .filter(|m| for_sale.contains(&m.id))
        .map(|m| {
            let p = m.pricing.as_ref();
            let per_token = |sats_per_million: i64| sats_per_million as f64 / 1_000_000.0;
            let sats = PublicPricing {
                prompt: p.map_or(0.0, |p| per_token(p.prompt)),
                completion: p.map_or(0.0, |p| per_token(p.completion)),
                request: p.map_or(0.0, |p| p.request as f64),
                input_cache_read: p.map_or(0.0, |p| per_token(p.cache_read)),
                input_cache_write: p.map_or(0.0, |p| per_token(p.cache_write)),
            };
            let arch = m.architecture.as_ref();
            PublicModel {
                name: m.id.clone(),
                created: m.created,
                description: describe(m.provider_count),
                context_length: m.context_length.unwrap_or(0),
                top_provider: PublicTopProvider {
                    context_length: m.context_length.unwrap_or(0),
                    max_completion_tokens: m.max_output_tokens,
                },
                architecture: PublicArchitecture {
                    input_modalities: arch.map_or_else(|| vec!["text".to_string()], |a| a.input_modalities.clone()),
                    output_modalities: arch.map_or_else(|| vec!["text".to_string()], |a| a.output_modalities.clone()),
                },
                pricing: usd_per_btc.map(|rate| sats.in_usd(rate)),
                sats_pricing: sats,
                id: m.id,
            }
        })
        .collect()
}

fn anonymous_viewer() -> crate::db::User {
    crate::db::User {
        id: -1,
        username: None,
        password_hash: None,
        external_id: None,
        user_type: crate::db::UserType::Internal,
        is_admin: false,
        created_at: Default::default(),
        updated_at: Default::default(),
        display_name: None,
        picture: None,
        nip05: None,
        profile_fetched_at: None,
    }
}

async fn models_for(state: &std::sync::Arc<AppState>, user: &crate::db::User) -> ModelsListResponse {

    let providers = state.config.router.get_providers().await;
    let routing_configs = state.config.db.list_routing_configs().await.unwrap_or_default();
    let mut all_models = Vec::new();

    // Context/output limits come from explicit `model_pricing` rows only; an
    // unset value is omitted rather than defaulted, so clients can't be told a
    // placeholder 8k window for a model that actually has more.
    let limits: HashMap<String, (Option<i32>, Option<i32>)> = state
        .db
        .list_model_pricings()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|mp| (mp.model_name, (mp.context_window, mp.max_output_tokens)))
        .collect();

    let payments_enabled = state.payments_state.is_some();

    // Load user's model permissions for filtering
    let permissions = state.db.list_user_model_permissions(user.id).await.unwrap_or_default();

    // Check if user has a wildcard deny (*) — if so, deny everything
    let wildcard_deny = permissions.iter().any(|p| p.model == "*" && !p.allow);
    if wildcard_deny {
        return ModelsListResponse {
            object: "list".to_string(),
            data: vec![],
        };
    }

    // Check if user has a wildcard allow (*) — if so, show everything
    let wildcard_allow = permissions.iter().any(|p| p.model == "*" && p.allow);

    // Helper to check if a model_id is allowed for this user
    let sale_only = payments_enabled && !state.db.is_billing_exempt(user.id).await.unwrap_or(false);
    let for_sale: std::collections::HashSet<String> = if sale_only {
        state
            .db
            .list_model_pricings()
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p.is_advertised)
            .map(|p| p.model_name)
            .collect()
    } else {
        Default::default()
    };

    let model_allowed = |model_id: &str| -> bool {
        if wildcard_allow {
            // Wildcard allow overrides everything, skip checks unless there's a specific deny
            if permissions.iter().any(|p| p.model == model_id && !p.allow) {
                return false;
            }
            return true;
        }

        if permissions.is_empty() {
            return !sale_only || for_sale.contains(model_id);
        }

        // Check for explicit deny first
        if permissions.iter().any(|p| p.model == model_id && !p.allow) {
            return false;
        }

        // Check for explicit allow
        if permissions.iter().any(|p| p.model == model_id && p.allow) {
            return true;
        }

        // If there are permissions defined but no rule matches this model,
        // default to denying (only explicitly allowed models are visible)
        false
    };

    // Add routing configs (routing engines) as models
    for rc in &routing_configs {
        if !model_allowed(&rc.name) {
            continue;
        }
        let (configured_context, configured_output) =
            limits.get(&rc.name).copied().unwrap_or((None, None));
        let upstream = if configured_context.is_some() && configured_output.is_some() {
            Default::default()
        } else {
            crate::api::limits::routing_limits(&state, &rc.name).await
        };
        let pool = if state.db.get_model_pricing(&rc.name).await.ok().flatten().is_none() {
            crate::api::pool_models::pool_entry(&state, &rc.name).await
        } else {
            None
        };
        let context_length = configured_context
            .or(upstream.context_length.map(|v| v as i32))
            .or(pool.as_ref().and_then(|p| p.context_length));
        let max_output_tokens = configured_output
            .or(upstream.max_output_tokens.map(|v| v as i32))
            .or(pool.as_ref().and_then(|p| p.max_output_tokens));
        let pool_price = pool.and_then(|p| p.pricing);
        let pricing = match (pool_price, state.payments_state.as_ref()) {
            (Some(price), Some(_)) => Some(price),
            (None, Some(ps)) => {
                let p = ps.pricing_resolver.resolve(&rc.name).await;
                Some(ModelPricing {
                    prompt: p.price_per_1m_input_sats,
                    completion: p.price_per_1m_output_sats,
                    cache_read: p.price_per_1m_cache_read_sats,
                    cache_write: p.price_per_1m_cache_write_sats,
                    request: p.price_per_request_sats,
                    unit: "1M tokens".to_string(),
                })
            }
            (_, None) => None,
        };
        all_models.push(ModelEntry {
            id: rc.name.clone(),
            object: "model".to_string(),
            created: 0,
            owned_by: rc.name.clone(),
            pricing,
            context_length,
            max_output_tokens,
            architecture: routing_architecture(&state, rc).await,
            provider_count: None,
            price_range: None,
        });
    }

    // Fan out to every provider at once with a hard deadline: this endpoint used
    // to await providers one at a time with no request timeout, so a single
    // upstream that accepted the connection and then stalled hung the whole list.
    // Providers the health checker has already marked down are not dialled at
    // all; their last good listing is served instead.
    let state_ref = &state;
    let owned = crate::api::pool_models::owned_slugs(&state).await;
    let platform: Vec<_> = providers.iter().filter(|p| !owned.contains(p.slug())).collect();
    let listings = futures::future::join_all(platform.into_iter().map(|provider| async move {
        let provider_slug = provider.slug();

        if !state_ref
            .metrics_store
            .is_provider_available(provider.name())
            .await
        {
            let cached = state_ref.model_cache.get(&provider_slug).await;
            tracing::debug!(
                provider = provider.name(),
                cached = cached.as_ref().map_or(0, |m| m.len()),
                "Provider unavailable, serving cached model list"
            );
            return (provider, cached.unwrap_or_default());
        }

        let result = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            provider.list_models(),
        )
        .await;

        let models = match result {
            Ok(Ok(models)) => {
                state_ref.model_cache.put(&provider_slug, models.clone()).await;
                models
            }
            Ok(Err(e)) => {
                let error_msg = e.to_string();
                // Truncate error message to avoid logging huge JSON responses
                let short_error = if error_msg.len() > 200 {
                    format!("{}... (truncated)", &error_msg[..200])
                } else {
                    error_msg
                };
                tracing::warn!(
                    provider = provider.name(),
                    error = %short_error,
                    "Failed to list models from provider"
                );
                state_ref.model_cache.get(&provider_slug).await.unwrap_or_default()
            }
            Err(_) => {
                tracing::warn!(
                    provider = provider.name(),
                    "Timed out listing models from provider"
                );
                state_ref.model_cache.get(&provider_slug).await.unwrap_or_default()
            }
        };

        (provider, models)
    }))
    .await;

    let configured: std::collections::HashSet<String> = routing_configs.iter().map(|rc| rc.name.to_lowercase()).collect();
    for entry in crate::api::pool_models::pool_entries(&state, |id| model_allowed(id) && !configured.contains(&id.to_lowercase())).await {
        all_models.push(entry);
    }

    // Add actual models from providers with provider slug prefix
    for (provider, models) in listings {
        let provider_slug = provider.slug();
        if owned.contains(provider_slug) {
            continue;
        }

        for model in models {
            let full_id = format!("{}/{}", provider_slug, model.id);

            if !model_allowed(&full_id) {
                continue;
            }

            // Resolve pricing for this model (even when payments disabled, show defaults)
            let pricing = if payments_enabled {
                if let Some(ref ps) = state.payments_state {
                    let p = ps.pricing_resolver.resolve(&model.id).await;
                    if !p.is_advertised {
                        continue; // skip unadvertised models
                    }
                    Some(ModelPricing {
                        prompt: p.price_per_1m_input_sats,
                        completion: p.price_per_1m_output_sats,
                        cache_read: p.price_per_1m_cache_read_sats,
                        cache_write: p.price_per_1m_cache_write_sats,
                        request: p.price_per_request_sats,
                        unit: "1M tokens".to_string(),
                    })
                } else {
                    None
                }
            } else {
                None
            };

            let (configured_context, configured_output) = limits
                .get(&model.id)
                .or_else(|| limits.get(&full_id))
                .copied()
                .unwrap_or((None, None));
            let upstream = if configured_context.is_some() && configured_output.is_some() {
                Default::default()
            } else {
                crate::api::limits::provider_limits(&state, provider, &model.id).await
            };
            let context_length = configured_context.or(upstream.context_length.map(|v| v as i32));
            let max_output_tokens = configured_output.or(upstream.max_output_tokens.map(|v| v as i32));

            all_models.push(ModelEntry {
                id: full_id,
                object: model.object,
                created: model.created as i64,
                owned_by: model.owned_by,
                pricing,
                context_length,
                max_output_tokens,
                architecture: provider_architecture(&state, provider, &model.id).await,
                provider_count: None,
                price_range: None,
            });
        }
    }

    ModelsListResponse {
        object: "list".to_string(),
        data: all_models,
    }
}

#[axum::debug_handler]
pub async fn detect_model_discrepancies(
    State(state): State<std::sync::Arc<AppState>>,
    Json(request): Json<ModelSyncRequest>,
) -> Json<Vec<ModelSyncReportResponse>> {
    let providers = state.config.router.get_providers().await;
    let detector = ModelInfoDetector::new(providers);

    let reports = detector.detect_discrepancies(&request.models).await;

    let response: Vec<ModelSyncReportResponse> = reports
        .into_iter()
        .map(|report| {
            let discrepancies = report.discrepancies
                .into_iter()
                .map(|d| ModelDiscrepancyResponse {
                    field: d.field,
                    database_value: d.database_value,
                    api_value: d.api_value,
                    severity: match d.severity {
                        crate::router::DiscrepancySeverity::Info => "info".to_string(),
                        crate::router::DiscrepancySeverity::Warning => "warning".to_string(),
                        crate::router::DiscrepancySeverity::Error => "error".to_string(),
                    },
                })
                .collect();

            ModelSyncReportResponse {
                model_name: report.model_name,
                provider_name: report.provider_name,
                discrepancies,
                is_synced: report.is_synced,
            }
        })
        .collect();

    Json(response)
}

#[axum::debug_handler]
pub async fn sync_provider_models(
    Path(provider_slug): Path<String>,
    State(state): State<std::sync::Arc<AppState>>,
) -> Result<Json<SyncModelsResponse>, (axum::http::StatusCode, String)> {
    let providers = state.config.router.get_providers().await;
    let provider = providers
        .iter()
        .find(|p| p.slug() == provider_slug)
        .ok_or_else(|| (axum::http::StatusCode::NOT_FOUND, format!("Provider '{}' not found", provider_slug)))?;

    match provider.list_models().await {
        Ok(models) => {
            let mut model_details = Vec::new();

            for model in &models {
                match provider.get_runtime_info(&model.id).await {
                    Ok(Some(info)) => {
                        model_details.push(serde_json::json!({
                            "model_id": model.id,
                            "object": model.object,
                            "created": model.created,
                            "owned_by": model.owned_by,
                            "context_length": info.context_length(),
                            "quantization": info.quantization(),
                            "parameter_size": info.parameter_size(),
                            "max_output_tokens": info.max_output_tokens,
                            "additional_fields": info.additional_fields,
                        }));
                    }
                    Ok(None) => {
                        model_details.push(serde_json::json!({
                            "model_id": model.id,
                            "object": model.object,
                            "created": model.created,
                            "owned_by": model.owned_by,
                            "runtime_info": null,
                        }));
                    }
                    Err(e) => {
                        model_details.push(serde_json::json!({
                            "model_id": model.id,
                            "error": e.to_string(),
                        }));
                    }
                }
            }

            Ok(Json(SyncModelsResponse {
                provider: provider_slug,
                models: model_details,
                total_count: models.len(),
            }))
        }
        Err(e) => Err((axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

#[axum::debug_handler]
pub async fn list_provider_models(
    Path(provider_slug): Path<String>,
    State(state): State<std::sync::Arc<AppState>>,
    user: crate::auth::admin::UserExtractor,
) -> Result<Json<ProviderModelsResponse>, (axum::http::StatusCode, String)> {
    let scope = crate::api::tenant::Scope::from(user);
    let record = scope.provider(&state, &provider_slug).await?;
    let providers = state.config.router.get_providers().await;
    let provider = providers
        .iter()
        .find(|p| p.slug() == provider_slug)
        .ok_or_else(|| (axum::http::StatusCode::NOT_FOUND, format!("Provider '{}' not found", provider_slug)))?;

    match crate::api::abuse::owner_contact(&state, &scope, &record, provider.list_models()).await? {
        Ok(models) => {
            state.model_cache.put(&provider_slug, models.clone()).await;
            let model_items: Vec<ProviderModelItem> = models
                .into_iter()
                .map(|m| ProviderModelItem {
                    id: m.id,
                    created: m.created,
                    owned_by: m.owned_by,
                })
                .collect();

            let total = model_items.len();
            Ok(Json(ProviderModelsResponse {
                provider: provider_slug,
                models: model_items,
                total_count: total,
            }))
        }
        Err(e) => Err((axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_entry_omits_architecture_when_unknown() {
        let entry = ModelEntry {
            id: "code-high".to_string(),
            object: "model".to_string(),
            created: 0,
            owned_by: "code-high".to_string(),
            pricing: None,
            context_length: Some(1048576),
            max_output_tokens: Some(65536),
            architecture: None,
            provider_count: None,
            price_range: None,
        };
        let json = serde_json::to_value(&entry).unwrap();
        assert!(
            json.get("architecture").is_none(),
            "unknown capabilities must be omitted, not reported as text-only"
        );
    }

    #[test]
    fn model_entry_serializes_input_modalities_lowercase() {
        let entry = ModelEntry {
            id: "llamacpp/glm-5.3-flash".to_string(),
            object: "model".to_string(),
            created: 0,
            owned_by: "llamacpp".to_string(),
            pricing: None,
            context_length: None,
            max_output_tokens: None,
            architecture: Some(ModelArchitecture {
                input_modalities: vec!["text".to_string(), "image".to_string()],
                output_modalities: vec![],
            }),
            provider_count: None,
            price_range: None,
        };
        let json = serde_json::to_value(&entry).unwrap();
        assert_eq!(
            json["architecture"]["input_modalities"],
            serde_json::json!(["text", "image"])
        );
    }
}
