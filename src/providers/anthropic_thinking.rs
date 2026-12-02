use serde::Serialize;
use serde_json::Value;

use crate::providers::ChatRequest;

const MIN_BUDGET_TOKENS: u32 = 1024;

pub fn supports_adaptive_thinking(model: &str) -> bool {
    let Some(rest) = model.strip_prefix("claude-") else {
        return false;
    };
    let mut parts = rest.split('-');
    if !parts.next().is_some_and(|family| family.chars().all(|c| c.is_ascii_alphabetic())) {
        return false;
    }
    let major = parts.next().and_then(|p| p.parse::<u32>().ok());
    let minor = parts
        .next()
        .filter(|p| p.len() <= 2)
        .and_then(|p| p.parse::<u32>().ok())
        .unwrap_or(0);
    match major {
        Some(major) => major >= 5 || (major == 4 && minor >= 6),
        None => false,
    }
}

pub fn anthropic_effort(reasoning_effort: &str) -> Option<&'static str> {
    match reasoning_effort {
        "none" | "minimal" | "low" => Some("low"),
        "medium" => Some("medium"),
        "high" => Some("high"),
        "xhigh" => Some("xhigh"),
        "max" => Some("max"),
        _ => None,
    }
}

fn budget_for_effort(effort: &str) -> u32 {
    match effort {
        "low" => MIN_BUDGET_TOKENS,
        "medium" => 4096,
        "high" => 8192,
        "xhigh" => 16384,
        _ => 32000,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThinkingMode {
    Adaptive,
    Budget(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ThinkingPlan {
    pub mode: Option<ThinkingMode>,
    pub effort: Option<&'static str>,
}

#[derive(Serialize)]
struct ThinkingBody {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    budget_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    display: Option<&'static str>,
}

#[derive(Serialize)]
struct EffortBody {
    effort: &'static str,
}

impl ThinkingPlan {
    pub fn for_request(request: &ChatRequest) -> Self {
        let model = request.model.as_str();
        if let Some(client) = request.extra_fields().get("thinking") {
            return Self::from_client(client);
        }
        let Some(effort) = request.requested_effort() else {
            return Self::default();
        };
        if effort == "none" {
            return Self::default();
        }
        let Some(effort) = anthropic_effort(&effort) else {
            return Self::default();
        };
        if supports_adaptive_thinking(model) {
            Self { mode: Some(ThinkingMode::Adaptive), effort: Some(effort) }
        } else if model.starts_with("claude-") {
            Self { mode: Some(ThinkingMode::Budget(budget_for_effort(effort))), effort: None }
        } else {
            Self::default()
        }
    }

    fn from_client(client: &Value) -> Self {
        let mode = match client.get("type").and_then(Value::as_str) {
            Some("enabled") => {
                let budget = client
                    .get("budget_tokens")
                    .and_then(Value::as_u64)
                    .map(|b| b.min(u32::MAX as u64) as u32)
                    .unwrap_or(MIN_BUDGET_TOKENS)
                    .max(MIN_BUDGET_TOKENS);
                Some(ThinkingMode::Budget(budget))
            }
            Some("adaptive") => Some(ThinkingMode::Adaptive),
            _ => None,
        };
        Self { mode, effort: None }
    }

    pub fn budget(&self) -> Option<u32> {
        match self.mode {
            Some(ThinkingMode::Budget(budget)) => Some(budget),
            _ => None,
        }
    }

    pub fn max_tokens(&self, requested: u32) -> u32 {
        match self.budget() {
            Some(budget) if requested <= budget => budget.saturating_add(requested.max(MIN_BUDGET_TOKENS)),
            _ => requested,
        }
    }

    pub fn thinking_value(&self) -> Option<Value> {
        let body = match self.mode? {
            ThinkingMode::Adaptive => ThinkingBody { kind: "adaptive", budget_tokens: None, display: Some("summarized") },
            ThinkingMode::Budget(budget) => ThinkingBody { kind: "enabled", budget_tokens: Some(budget), display: None },
        };
        serde_json::to_value(body).ok()
    }

    pub fn output_config_value(&self) -> Option<Value> {
        serde_json::to_value(EffortBody { effort: self.effort? }).ok()
    }
}
