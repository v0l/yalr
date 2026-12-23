use futures::TryStreamExt;

use crate::metrics::MetricsUser;
use crate::providers::video::{VideoCall, VideoJob, VideoRequest};
use crate::providers::Provider;
use crate::request_log::Trace;
use crate::router::engine::{Router, RouterError};
use crate::ProviderError;

pub struct SubmittedVideo {
    pub provider_slug: String,
    pub job: VideoJob,
}

async fn read_job(provider: &dyn Provider, call: &VideoCall) -> Result<VideoJob, ProviderError> {
    let response = provider.videos(call).await?;
    let body = response
        .stream
        .try_fold(Vec::new(), |mut all, chunk| async move {
            all.extend_from_slice(&chunk);
            Ok(all)
        })
        .await?;
    serde_json::from_slice(&body).map_err(|e| ProviderError::Other(Box::new(e)))
}

impl Router {
    pub async fn submit_video(
        &self,
        request: &VideoRequest,
        user: Option<MetricsUser>,
        trace: Option<&Trace>,
    ) -> Result<SubmittedVideo, RouterError> {
        self.capability_failover(&request.model, "videos.create", user, trace, |provider, model, body| {
            let mut request = request.clone();
            request.model = model;
            for (key, value) in body {
                request.extra.entry(key).or_insert(value);
            }
            async move {
                let job = read_job(provider.as_ref(), &VideoCall::Create(request)).await?;
                Ok(SubmittedVideo { provider_slug: provider.slug().to_string(), job })
            }
        })
        .await
    }

    pub async fn video_status(&self, provider_slug: &str, job: &str) -> Result<VideoJob, RouterError> {
        let provider = self.video_provider(provider_slug).await?;
        read_job(provider.as_ref(), &VideoCall::Status { job: job.to_string() })
            .await
            .map_err(RouterError::ProviderError)
    }

    pub async fn video_content(
        &self,
        provider_slug: &str,
        job: &str,
        index: u32,
    ) -> Result<crate::providers::image::MediaResponse, RouterError> {
        let provider = self.video_provider(provider_slug).await?;
        provider
            .videos(&VideoCall::Content { job: job.to_string(), index })
            .await
            .map_err(RouterError::ProviderError)
    }

    async fn video_provider(&self, slug: &str) -> Result<std::sync::Arc<dyn Provider>, RouterError> {
        self.provider_by_slug(slug).await.ok_or(RouterError::NoAvailableProvider)
    }
}
