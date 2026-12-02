use axum::{
    http::{HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Serialize)]
pub struct ErrorEnvelope {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub error: ErrorDetail,
    pub request_id: String,
}

#[derive(Debug, Serialize)]
pub struct ErrorDetail {
    #[serde(rename = "type")]
    pub kind: String,
    pub message: String,
}

pub fn error_type(status: StatusCode) -> &'static str {
    match status.as_u16() {
        400 | 422 => "invalid_request_error",
        401 => "authentication_error",
        402 => "billing_error",
        403 => "permission_error",
        404 => "not_found_error",
        413 => "request_too_large",
        429 => "rate_limit_error",
        503 | 529 => "overloaded_error",
        _ => "api_error",
    }
}

pub fn new_request_id() -> String {
    format!("req_{}", uuid::Uuid::new_v4().simple())
}

pub fn envelope(status: StatusCode, message: impl Into<String>) -> ErrorEnvelope {
    ErrorEnvelope {
        kind: "error",
        error: ErrorDetail { kind: error_type(status).to_string(), message: message.into() },
        request_id: new_request_id(),
    }
}

pub fn response(status: StatusCode, message: impl Into<String>) -> Response {
    let body = envelope(status, message);
    let id = HeaderValue::from_str(&body.request_id).ok();
    let mut http = (status, Json(body)).into_response();
    if let Some(id) = id {
        http.headers_mut().insert("request-id", id);
    }
    http
}

pub fn invalid_api_key() -> Response {
    response(StatusCode::UNAUTHORIZED, "invalid x-api-key")
}

#[derive(Deserialize)]
struct OpenAiEnvelope {
    error: OpenAiDetail,
}

#[derive(Deserialize)]
struct OpenAiDetail {
    message: String,
    retry_after_seconds: Option<u64>,
}

pub fn from_handler_error(status: StatusCode, body: &str) -> Response {
    let parsed = serde_json::from_str::<OpenAiEnvelope>(body).ok();
    let message = parsed.as_ref().map(|p| p.error.message.clone()).unwrap_or_else(|| body.to_string());
    let mut http = response(status, message);
    let retry = parsed.and_then(|p| p.error.retry_after_seconds);
    if let Some(value) = retry.and_then(|s| HeaderValue::from_str(&s.to_string()).ok()) {
        http.headers_mut().insert(axum::http::header::RETRY_AFTER, value);
    }
    http
}
