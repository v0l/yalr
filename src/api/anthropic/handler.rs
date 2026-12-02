use std::net::SocketAddr;
use std::sync::Arc;

use axum::{
    body::Body,
    extract::{ConnectInfo, Extension, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use bytes::Bytes;
use futures::StreamExt;

use super::convert::{to_chat_request, to_message};
use super::errors;
use super::oai::OaiResponse;
use super::stream::StreamConverter;
use super::wire::{MessagesRequest, StreamEvent};
use crate::auth::admin::AuthenticatedUser;
use crate::state::AppState;

const ENDPOINT: &str = "/v1/messages";

fn parse(body: &[u8]) -> Result<MessagesRequest, Response> {
    serde_json::from_slice(body).map_err(|e| {
        errors::response(StatusCode::BAD_REQUEST, format!("Invalid request body: {e}"))
    })
}

fn sse_frame(event: &StreamEvent) -> Bytes {
    let data = serde_json::to_string(event).unwrap_or_default();
    Bytes::from(format!("event: {}\ndata: {data}\n\n", event.name()))
}

fn with_request_id(mut http: Response) -> Response {
    let id = errors::new_request_id();
    if let Ok(value) = HeaderValue::from_str(&id) {
        http.headers_mut().insert("request-id", value);
    }
    http
}

#[axum::debug_handler]
pub async fn messages(
    State(state): State<Arc<AppState>>,
    Extension(authenticated): Extension<AuthenticatedUser>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request = match parse(&body) {
        Ok(request) => request,
        Err(response) => return response,
    };
    let chat = match to_chat_request(&request) {
        Ok(chat) => chat,
        Err(e) => return errors::response(StatusCode::BAD_REQUEST, format!("Invalid request body: {e}")),
    };
    let (input, output) = crate::api::modalities::chat_modalities(&chat);
    if let Err((status, body)) = crate::api::modalities::require_modalities(&state, &chat.model, &input, &output).await {
        return errors::from_handler_error(status, &body);
    }
    let chat = chat.with_session_header(crate::api::chat::session_header(&headers));
    let chat = crate::api::max_output::with_configured_max_output(&state.db, chat).await;
    let log = crate::api::chat::begin_log(&state, ENDPOINT, &headers, peer.map(|p| p.0), &authenticated, &chat, &body);
    let model = request.model.clone();

    if request.stream.unwrap_or(false) {
        stream(state, authenticated, chat, log, model).await
    } else {
        complete(state, authenticated, chat, log, model).await
    }
}

async fn complete(
    state: Arc<AppState>,
    authenticated: AuthenticatedUser,
    chat: crate::providers::ChatRequest,
    log: Option<crate::request_log::recorder::Pending>,
    model: String,
) -> Response {
    let result =
        crate::api::chat::chat_completions_handler(State(state), Extension(authenticated), chat, log).await;
    let inner = match result {
        Ok(inner) => inner,
        Err((status, body)) => return errors::from_handler_error(status, &body),
    };
    let (parts, body) = inner.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, usize::MAX).await else {
        return errors::response(StatusCode::INTERNAL_SERVER_ERROR, "failed to read upstream response");
    };
    let Ok(oai) = serde_json::from_slice::<OaiResponse>(&bytes) else {
        return errors::response(StatusCode::BAD_GATEWAY, "unreadable upstream response");
    };
    let mut http = Json(to_message(oai, &model)).into_response();
    for (name, value) in parts.headers.iter() {
        if name != header::CONTENT_TYPE && name != header::CONTENT_LENGTH {
            http.headers_mut().insert(name.clone(), value.clone());
        }
    }
    with_request_id(http)
}

async fn stream(
    state: Arc<AppState>,
    authenticated: AuthenticatedUser,
    chat: crate::providers::ChatRequest,
    log: Option<crate::request_log::recorder::Pending>,
    model: String,
) -> Response {
    let result = crate::api::chat::chat_completions_stream(State(state), Extension(authenticated), chat, log).await;
    let inner = match result {
        Ok(sse) => sse.into_response(),
        Err((status, body)) => return errors::from_handler_error(status, &body),
    };
    let upstream = inner.into_body().into_data_stream();
    let frames = async_stream::stream! {
        let mut upstream = upstream;
        let mut converter = StreamConverter::new(&model);
        let mut buffer = String::new();
        while let Some(piece) = upstream.next().await {
            let Ok(piece) = piece else { break };
            buffer.push_str(&String::from_utf8_lossy(&piece));
            while let Some(end) = buffer.find("\n\n") {
                let frame: String = buffer.drain(..end + 2).collect();
                for line in frame.lines() {
                    let Some(data) = line.strip_prefix("data:") else { continue };
                    for event in converter.feed(data) {
                        yield Ok::<_, std::convert::Infallible>(sse_frame(&event));
                    }
                }
            }
        }
        for event in converter.finish() {
            yield Ok(sse_frame(&event));
        }
    };
    let mut http = Response::new(Body::from_stream(frames));
    http.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static("text/event-stream"));
    http.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    with_request_id(http)
}

pub async fn too_large_json(
    State(limit_bytes): State<usize>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let response = next.run(req).await;
    let plain = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/plain"));
    if response.status() == StatusCode::PAYLOAD_TOO_LARGE && plain {
        return errors::response(
            StatusCode::PAYLOAD_TOO_LARGE,
            format!("request body is over the {} MiB limit", limit_bytes / (1024 * 1024)),
        );
    }
    response
}
