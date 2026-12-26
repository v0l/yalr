use async_openai::types::responses::CreateResponse;
use futures::StreamExt;

use super::openai_audio::{http_error, map_reqwest_error, retry_after_secs};
use super::provider_trait::ResponsesStream;
use super::{OpenAiProvider, ProviderError};
use crate::router::sticky::SESSION_HEADER;

impl OpenAiProvider {
    pub(crate) async fn responses_event_stream(
        &self,
        request: &CreateResponse,
        body_defaults: &serde_json::Map<String, serde_json::Value>,
        session: Option<&str>,
    ) -> Result<ResponsesStream, ProviderError> {
        let mut wire = serde_json::to_value(request).map_err(|e| ProviderError::Other(e.into()))?;
        if let Some(object) = wire.as_object_mut() {
            for (key, field) in body_defaults {
                object.entry(key.clone()).or_insert_with(|| field.clone());
            }
            object.insert("stream".to_string(), serde_json::Value::Bool(true));
        }
        let url = format!("{}/responses", self.base_url.trim_end_matches('/'));
        let mut req = self.http_client.post(&url).json(&wire);
        if let Some(id) = self.cache_hint.responses_session_header(request, session) {
            req = req.header(SESSION_HEADER, id);
        }
        if !self.api_key.is_empty() {
            req = req.bearer_auth(&self.api_key);
        }
        let response = req.send().await.map_err(map_reqwest_error)?;
        let status = response.status();
        let retry_after = retry_after_secs(response.headers());
        let content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("text/event-stream")
            .to_string();
        if !status.is_success() {
            let body = response.bytes().await.unwrap_or_default();
            return Err(http_error(status, retry_after, String::from_utf8_lossy(&body).to_string()));
        }
        let stream = response.bytes_stream().map(|chunk| chunk.map_err(map_reqwest_error));
        Ok(ResponsesStream { content_type, stream: Box::pin(stream) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::Provider;
    use wiremock::matchers::{body_string_contains, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn request() -> CreateResponse {
        serde_json::from_str(r#"{"model":"m","input":"hi","stream":true}"#).unwrap()
    }

    #[tokio::test]
    async fn events_pass_through_with_auth_and_stream_flag() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/responses"))
            .and(header("authorization", "Bearer k"))
            .and(body_string_contains("\"stream\":true"))
            .respond_with(ResponseTemplate::new(200).set_body_raw("data: {}\n\n", "text/event-stream"))
            .mount(&server)
            .await;
        let provider = OpenAiProvider::new("p", None, &format!("{}/v1", server.uri()), Some("k"));
        let mut out = Provider::responses_stream(&provider, &request(), &Default::default(), None).await.unwrap();
        assert_eq!(out.content_type, "text/event-stream");
        let chunk = out.stream.next().await.unwrap().unwrap();
        assert_eq!(&chunk[..], b"data: {}\n\n");
    }

    #[tokio::test]
    async fn a_missing_route_is_unsupported() {
        let server = MockServer::start().await;
        Mock::given(method("POST")).respond_with(ResponseTemplate::new(404)).mount(&server).await;
        let provider = OpenAiProvider::new("p", None, &format!("{}/v1", server.uri()), Some("k"));
        let err = Provider::responses_stream(&provider, &request(), &Default::default(), None).await.err().unwrap();
        assert!(matches!(err, ProviderError::Unsupported(_)), "got {err:?}");
    }
}
