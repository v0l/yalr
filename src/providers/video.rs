use serde_json::{Map, Value};

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct VideoRequest {
    pub model: String,
    pub prompt: String,
    #[serde(flatten, default)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone)]
pub enum VideoCall {
    Create(VideoRequest),
    Status { job: String },
    Content { job: String, index: u32 },
}

#[derive(Debug, Clone, serde::Deserialize, serde::Serialize)]
pub struct VideoJob {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub polling_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsigned_urls: Option<Vec<String>>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum JobOutcome {
    Running,
    Completed { reported_cost_usd: Option<f64> },
    Failed,
}

#[derive(serde::Deserialize)]
struct JobState {
    #[serde(default)]
    status: String,
    #[serde(default)]
    usage: Option<JobUsage>,
}

#[derive(serde::Deserialize)]
struct JobUsage {
    #[serde(default)]
    cost: Option<f64>,
}

impl VideoJob {
    pub fn outcome(&self) -> JobOutcome {
        let Ok(state) = <JobState as serde::Deserialize>::deserialize(Value::Object(self.extra.clone())) else {
            return JobOutcome::Running;
        };
        match state.status.as_str() {
            "completed" => JobOutcome::Completed {
                reported_cost_usd: state.usage.and_then(|u| u.cost).filter(|c| c.is_finite() && *c >= 0.0),
            },
            "failed" | "cancelled" | "expired" => JobOutcome::Failed,
            _ => JobOutcome::Running,
        }
    }
}
