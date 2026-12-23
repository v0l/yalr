use std::hash::{DefaultHasher, Hash, Hasher};

use async_openai::types::chat::{
    ChatCompletionRequestUserMessageContent as Content, ChatCompletionRequestUserMessageContentPart as Part,
};
use serde_json::{json, Value};

use super::{ChatCompletionRequestMessage, ProviderError};

const MARKER: &str = "\0yalr-video:";
const PART_TYPES: &[&str] = &["video_url", "input_video", "video"];

#[derive(Debug, Clone, Default)]
pub struct VideoParts(Vec<(String, Value)>);

fn parts_mut(body: &mut Value) -> impl Iterator<Item = &mut Value> {
    body.get_mut("messages")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter(|m| m["role"] == "user")
        .filter_map(|m| m.get_mut("content").and_then(Value::as_array_mut))
        .flatten()
}

impl VideoParts {
    pub fn take(body: &mut Value) -> Self {
        let mut taken = Vec::new();
        for part in parts_mut(body) {
            if !part["type"].as_str().is_some_and(|t| PART_TYPES.contains(&t)) {
                continue;
            }
            let mut hasher = DefaultHasher::new();
            part.to_string().hash(&mut hasher);
            let marker = format!("{MARKER}{:016x}", hasher.finish());
            let raw = std::mem::replace(part, json!({ "type": "text", "text": marker }));
            taken.push((marker, raw));
        }
        Self(taken)
    }

    pub fn restore(&self, wire: &mut Value) {
        if self.0.is_empty() {
            return;
        }
        for part in parts_mut(wire) {
            if let Some((_, raw)) = self.0.iter().find(|(marker, _)| part["text"] == marker.as_str()) {
                *part = raw.clone();
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn bytes(&self) -> usize {
        self.0.iter().map(|(_, raw)| raw.to_string().len()).sum()
    }
}

pub fn reject(provider: &str, messages: &[ChatCompletionRequestMessage]) -> Result<(), ProviderError> {
    let has_video = messages.iter().any(|message| {
        let ChatCompletionRequestMessage::User(user) = message else {
            return false;
        };
        let Content::Array(parts) = &user.content else {
            return false;
        };
        parts.iter().any(|p| matches!(p, Part::Text(t) if t.text.starts_with(MARKER)))
    });
    if has_video {
        return Err(ProviderError::Unsupported(format!("{provider} does not accept video input")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::providers::ChatRequest;
    use crate::router::Modality;

    fn video() -> Value {
        json!({"type": "video_url", "video_url": {"url": "data:video/mp4;base64,AA"}})
    }

    fn request() -> ChatRequest {
        ChatRequest::from_value(json!({"model": "m", "messages": [{"role": "user", "content": [
            {"type": "text", "text": "what happens"},
            video()
        ]}]}))
        .unwrap()
    }

    #[test]
    fn a_request_with_a_video_part_parses_and_needs_video_input() {
        assert_eq!(request().input_modalities(), vec![Modality::Video]);
    }

    #[test]
    fn a_video_part_comes_back_unchanged_on_the_wire() {
        let request = request();
        let mut wire = serde_json::to_value(request.inner()).unwrap();
        request.video_parts().restore(&mut wire);
        assert_eq!(wire["messages"][0]["content"][1], video());
        assert_eq!(wire["messages"][0]["content"][0]["text"], "what happens");
    }

    #[test]
    fn backends_that_translate_messages_refuse_video() {
        let request = request();
        for refused in [
            reject("x", &request.messages),
            crate::providers::anthropic_media::check_media(&request.messages),
        ] {
            assert!(matches!(refused, Err(ProviderError::Unsupported(_))), "{refused:?}");
        }
    }
}
