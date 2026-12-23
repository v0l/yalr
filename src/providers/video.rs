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
