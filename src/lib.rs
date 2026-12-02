pub mod api;
pub mod auth;
pub mod config;
pub mod crypto;
pub mod db;
pub mod discovery;
pub mod list_price;
pub mod quota_fit;
pub mod quota_outlook;
pub mod quota_units;
pub mod quota_report;
pub mod metrics;
pub mod metrics_agg;
#[cfg(test)]
mod metrics_health_tests;
pub mod oauth;
pub mod payments;
pub mod payouts;
pub mod providers;
pub mod request_log;
pub mod router;
pub mod serving;
pub mod ssrf;
pub mod state;
pub mod usage;
pub mod verify;

pub use metrics::{HealthConfig, HealthState};

// Re-export types from providers module for centralized type management
pub use providers::{
    ChatRequest,
    CreateChatCompletionRequest as ChatCompletionRequest,
    ChatResponse,
    ChatResponse as ChatCompletionResponse,
    StreamingChunk, StreamingChoice, StreamingDelta,
    ChatCompletionRequestMessage, ChatCompletionRequestMessage as Message,
    ChatCompletionRequestAssistantMessage,
    ChatCompletionRequestAssistantMessageContent,
    ChatCompletionRequestUserMessage,
    ChatCompletionRequestUserMessageContent,
    Model,
};
pub use router::engine::{Router, RouterError};
pub use providers::provider_trait::{Provider, ProviderError};
pub use router::strategies::RoutingStrategy;
