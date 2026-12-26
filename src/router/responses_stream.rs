use async_openai::types::responses::CreateResponse;

use crate::metrics::MetricsUser;
use crate::providers::ResponsesStream;
use crate::request_log::Trace;
use crate::router::engine::{Router, RouterError};

impl Router {
    pub async fn responses_stream(
        &self,
        request: &CreateResponse,
        session: Option<&str>,
        user: Option<MetricsUser>,
        trace: Option<&Trace>,
    ) -> Result<ResponsesStream, RouterError> {
        let model = request.model.clone().unwrap_or_default();
        self.capability_failover(&model, "responses.stream", user, trace, |provider, resolved, body| {
            let mut upstream = Self::transform_request(request, provider.name());
            upstream.model = Some(resolved);
            async move { provider.responses_stream(&upstream, &body, session).await }
        })
        .await
    }
}
