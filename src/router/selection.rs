use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreferenceUsed {
    pub value: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Skipped {
    pub provider: String,
    pub reason: String,
}

impl Skipped {
    pub fn new(provider: &str, reason: &str) -> Self {
        Self { provider: provider.to_string(), reason: reason.to_string() }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Selection {
    pub strategy: String,
    #[serde(default)]
    pub preference: Option<PreferenceUsed>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub skipped: Vec<Skipped>,
    #[serde(default)]
    pub position: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_row_without_optional_fields_still_decodes() {
        let parsed: Selection = serde_json::from_str(r#"{"strategy":"priority"}"#).unwrap();
        assert_eq!(parsed.strategy, "priority");
        assert!(!parsed.pinned);
        assert!(parsed.skipped.is_empty());
    }
}
