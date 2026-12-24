use super::image::MediaResponse;
use super::openai_audio::http_error;
use super::video::VideoCall;
use super::{OpenAiProvider, ProviderError};

impl OpenAiProvider {
    pub(crate) async fn videos(&self, call: &VideoCall) -> Result<MediaResponse, ProviderError> {
        let base = format!("{}/videos", self.base_url);
        let job_url = |segments: &[&str]| {
            let mut url = url::Url::parse(&base).map_err(|e| ProviderError::Other(Box::new(e)))?;
            if let Ok(mut path) = url.path_segments_mut() {
                path.extend(segments);
            }
            Ok::<_, ProviderError>(url)
        };
        let request = match call {
            VideoCall::Create(request) => self.http_client.post(&base).json(request),
            VideoCall::Status { job } => self.http_client.get(job_url(&[job])?),
            VideoCall::Content { job, index } => self
                .http_client
                .get(job_url(&[job, "content"])?)
                .query(&[("index", index)]),
        };
        match call {
            VideoCall::Status { .. } => self.send_classified(request, job_error).await,
            _ => self.send_media_request(request).await,
        }
    }
}

fn job_error(status: reqwest::StatusCode, retry_after: Option<u64>, body: String) -> ProviderError {
    match status.as_u16() {
        404 | 410 => ProviderError::NotFound(body),
        _ => http_error(status, retry_after, body),
    }
}
