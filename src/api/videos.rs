use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    extract::{ConnectInfo, Extension, Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use bytes::Bytes;

use crate::api::metered::{Metered, RequestInfo};
use crate::api::modalities::require_modalities;
use crate::api::shared::{check_model_access, error_body, metrics_user, router_error, HandlerError};
use crate::auth::admin::AuthenticatedUser;
use crate::db::VideoJobRecord;
use crate::providers::video::{VideoJob, VideoRequest};
use crate::router::engine::RouterError;
use crate::router::Modality;
use crate::ProviderError;
use crate::state::AppState;

pub mod billing;

const IMAGE_INPUT_FIELDS: &[&str] = &["frame_images", "input_references"];

fn client_origin(headers: &HeaderMap) -> String {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
    match text("x-forwarded-host").or_else(|| text("host")) {
        Some(host) => {
            let scheme = text("x-forwarded-proto").unwrap_or_else(|| "http".to_string());
            format!("{scheme}://{host}")
        }
        None => String::new(),
    }
}

fn point_at_router(mut job: VideoJob, id: &str, headers: &HeaderMap) -> VideoJob {
    let base = format!("{}/v1/videos/{id}", client_origin(headers));
    job.id = id.to_string();
    job.polling_url = job.polling_url.map(|_| base.clone());
    job.unsigned_urls = job
        .unsigned_urls
        .map(|urls| (0..urls.len()).map(|index| format!("{base}/content?index={index}")).collect());
    job
}

fn internal(error: sqlx::Error) -> HandlerError {
    tracing::error!(%error, "Video job store failed");
    (StatusCode::INTERNAL_SERVER_ERROR, error_body("Failed to access video jobs", "router_error"))
}

async fn owned_job(state: &AppState, user_id: i64, id: &str) -> Result<VideoJobRecord, HandlerError> {
    state.db.video_job(id, user_id).await.map_err(internal)?.ok_or_else(|| {
        (StatusCode::NOT_FOUND, error_body(&format!("Video job '{id}' not found"), "invalid_request_error"))
    })
}

pub async fn create(
    State(state): State<Arc<AppState>>,
    Extension(authenticated): Extension<AuthenticatedUser>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, HandlerError> {
    let request: VideoRequest = serde_json::from_slice(&body).map_err(|e| {
        (StatusCode::UNPROCESSABLE_ENTITY, error_body(&format!("Invalid request body: {e}"), "invalid_request_error"))
    })?;
    if request.prompt.trim().is_empty() {
        return Err((StatusCode::BAD_REQUEST, error_body("`prompt` must not be empty", "invalid_request_error")));
    }

    let info = RequestInfo { endpoint: "/v1/videos", model: &request.model, stream: false, headers: &headers, peer: peer.map(|p| p.0) };
    let mut metered = Metered::begin(&state, &authenticated, info, || body.to_vec());

    if let Err(e) = check_model_access(&state, authenticated.user.id, &request.model).await {
        return Err(metered.reject(e));
    }
    let needs_image = IMAGE_INPUT_FIELDS.iter().any(|field| request.extra.contains_key(*field));
    let input: &[Modality] = if needs_image { &[Modality::Image] } else { &[] };
    if let Err(e) = require_modalities(&state, &request.model, input, &[Modality::Video]).await {
        return Err(metered.reject(e));
    }
    if let Err(e) = metered.admit().await {
        return Err(metered.reject(e));
    }
    match billing::unconvertible_currency(&state, authenticated.user.id, &request.model).await {
        Ok(None) => {}
        Ok(Some(currency)) => return Err(metered.reject(no_rate(&request.model, &currency))),
        Err(e) => return Err(metered.reject(internal(e))),
    }

    let submitted = match state
        .config
        .router
        .submit_video(&request, Some(metrics_user(&authenticated)), Some(metered.trace()))
        .await
    {
        Ok(submitted) => submitted,
        Err(e) => {
            metered.fail(&e.to_string());
            return Err(router_error(e, "video generation"));
        }
    };

    let record = VideoJobRecord {
        id: format!("video-{}", uuid::Uuid::new_v4().simple()),
        user_id: authenticated.user.id,
        provider_slug: submitted.provider_slug,
        upstream_id: submitted.job.id.clone(),
        model: request.model.clone(),
        api_key_id: authenticated.api_key.as_ref().map(|k| k.id),
        request_id: metered.request_id().to_string(),
        settled: false,
    };
    if let Err(e) = state.db.insert_video_job(&record).await {
        metered.fail(&e.to_string());
        return Err(internal(e));
    }
    tracing::info!(model = %record.model, job = %record.id, provider = %record.provider_slug, "Video job submitted");

    let job = point_at_router(submitted.job, &record.id, &headers);
    metered.accept(serde_json::to_vec(&job).unwrap_or_default()).await;
    Ok((StatusCode::ACCEPTED, Json(job)).into_response())
}

pub async fn status(
    State(state): State<Arc<AppState>>,
    Extension(authenticated): Extension<AuthenticatedUser>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<VideoJob>, HandlerError> {
    let record = owned_job(&state, authenticated.user.id, &id).await?;
    let job = billing::poll(&state, &record).await.map_err(|e| job_error(e, "video generation"))?;
    if settle_job(&state, &record, &job).await.is_err() {
        tracing::warn!(job = %record.id, "Video job stays unbilled until a later poll");
    }
    Ok(Json(point_at_router(job, &record.id, &headers)))
}

fn job_error(error: RouterError, capability: &str) -> HandlerError {
    match error {
        RouterError::ProviderError(ProviderError::NotFound(_)) => (
            StatusCode::NOT_FOUND,
            error_body("The video job no longer exists upstream", "invalid_request_error"),
        ),
        error => router_error(error, capability),
    }
}

fn no_rate(model: &str, currency: &str) -> HandlerError {
    tracing::warn!(model, currency, "Refused a video job, no BTC exchange rate to bill it");
    let message = format!(
        "Video model '{model}' is priced in {currency}, but this server has no BTC exchange rate to bill its USD cost. It has to be priced in usd."
    );
    (StatusCode::BAD_REQUEST, error_body(&message, "billing_error"))
}

fn unbilled() -> HandlerError {
    (StatusCode::SERVICE_UNAVAILABLE, error_body("The video job cannot be billed yet, try again later", "billing_error"))
}

async fn settle_job(state: &Arc<AppState>, record: &VideoJobRecord, job: &VideoJob) -> Result<(), HandlerError> {
    let (state, record, job) = (state.clone(), record.clone(), job.clone());
    let settling = tokio::spawn(async move {
        billing::settle(&state, &record, &job).await.map_err(|error| {
            tracing::error!(%error, job = %record.id, "Failed to bill video job");
            unbilled()
        })
    });
    settling.await.unwrap_or_else(|error| {
        tracing::error!(%error, "Video billing task died");
        Err(unbilled())
    })
}

#[derive(serde::Deserialize)]
pub struct ContentQuery {
    #[serde(default)]
    index: u32,
}

pub async fn content(
    State(state): State<Arc<AppState>>,
    Extension(authenticated): Extension<AuthenticatedUser>,
    Path(id): Path<String>,
    Query(query): Query<ContentQuery>,
) -> Result<Response, HandlerError> {
    let record = owned_job(&state, authenticated.user.id, &id).await?;
    if !record.settled {
        let job = billing::poll(&state, &record).await.map_err(|e| job_error(e, "video download"))?;
        settle_job(&state, &record, &job).await?;
    }
    let video = state
        .config
        .router
        .video_content(&record.provider_slug, &record.upstream_id, query.index)
        .await
        .map_err(|e| router_error(e, "video download"))?;
    let body = axum::body::Body::from_stream(video.stream);
    Ok(([(header::CONTENT_TYPE, video.content_type)], body).into_response())
}

#[cfg(test)]
mod tests;
