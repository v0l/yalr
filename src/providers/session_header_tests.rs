use async_openai::types::responses::CreateResponse;
use futures::StreamExt;
use serde_json::{json, Map, Value};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::{create_provider, ChatRequest, Provider};
use crate::db::ProviderType;

const HEADER: &str = "x-session-id";

fn next_type(current: ProviderType) -> Option<ProviderType> {
    use ProviderType::*;
    match current {
        OpenAi => Some(LlamaCpp),
        LlamaCpp => Some(Vllm),
        Vllm => Some(Ollama),
        Ollama => Some(Routstr),
        Routstr => Some(OpenRouter),
        OpenRouter => Some(Anthropic),
        Anthropic => Some(Ppq),
        Ppq => Some(AnthropicOauth),
        AnthropicOauth => Some(OpenAiOauth),
        OpenAiOauth => None,
    }
}

fn api_key_types() -> impl Iterator<Item = ProviderType> {
    std::iter::successors(Some(ProviderType::OpenAi), |t| next_type(*t)).filter(|t| !t.is_oauth())
}

#[derive(Debug, Clone, Copy)]
enum Call {
    Chat,
    ChatStream,
    Responses,
    ResponsesStream,
}

const CALLS: [Call; 4] = [Call::Chat, Call::ChatStream, Call::Responses, Call::ResponsesStream];

async fn upstream() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(wiremock::matchers::any())
        .respond_with(ResponseTemplate::new(400).set_body_string("{}"))
        .mount(&server)
        .await;
    server
}

fn chat(extra: Value) -> ChatRequest {
    let mut body = json!({"model": "m", "messages": [
        {"role": "system", "content": "You are a coding agent."},
        {"role": "user", "content": "fix the bug"}
    ]});
    body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

fn responses(extra: Value) -> CreateResponse {
    let mut body = json!({"model": "m", "instructions": "You are a coding agent.", "input": "fix the bug"});
    body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    serde_json::from_value(body).unwrap()
}

async fn send(provider: &dyn Provider, call: Call, session: Option<&str>, extra: Value) {
    let session_owned = session.map(str::to_string);
    let defaults = Map::new();
    match call {
        Call::Chat => {
            let _ = provider.chat_completions(&chat(extra).with_session_header(session_owned)).await;
        }
        Call::ChatStream => {
            let request = chat(extra).with_session_header(session_owned);
            if let Ok(stream) = provider.chat_completions_stream(&request) {
                let _: Vec<_> = stream.collect().await;
            }
        }
        Call::Responses => {
            let _ = provider.responses_with_body(&responses(extra), &defaults, session).await;
        }
        Call::ResponsesStream => {
            let _ = provider.responses_stream(&responses(extra), &defaults, session).await;
        }
    }
}

async fn recorded(kind: ProviderType, call: Call, session: Option<&str>, extra: Value) -> Vec<Option<String>> {
    let server = upstream().await;
    let provider = create_provider("p", None, &format!("{}/v1", server.uri()), Some("k"), kind).unwrap();
    send(provider.as_ref(), call, session, extra).await;
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method == wiremock::http::Method::Post)
        .map(|r| {
            r.headers
                .iter()
                .find(|(name, _)| name.as_str().eq_ignore_ascii_case(HEADER))
                .map(|(_, values)| values.last().as_str().to_string())
        })
        .collect()
}

#[tokio::test]
async fn every_provider_call_passes_the_client_session_on() {
    let mut missing = Vec::new();
    for kind in api_key_types() {
        for call in CALLS {
            if kind == ProviderType::Anthropic && matches!(call, Call::Responses | Call::ResponsesStream) {
                continue;
            }
            let sent = recorded(kind, call, Some("conv-1"), json!({})).await;
            if sent != [Some("conv-1".to_string())] {
                missing.push(format!("{kind:?} {call:?}: {sent:?}"));
            }
        }
    }
    assert!(missing.is_empty(), "{missing:#?}");
}

#[tokio::test]
async fn api_anthropic_com_is_sent_no_session_header() {
    let request = chat(json!({})).with_session_header(Some("conv-1".to_string()));
    let host_urls = [
        "https://api.anthropic.com",
        "https://API.ANTHROPIC.COM/v1",
        "",
    ];
    for url in host_urls {
        assert!(crate::providers::anthropic::session_header(url, &request).is_none(), "{url}");
    }
    for url in ["http://10.0.0.2:8080/v1", "https://anthropic-proxy.example.com"] {
        assert_eq!(
            crate::providers::anthropic::session_header(url, &request).as_deref(),
            Some("conv-1"),
            "{url}"
        );
    }
    let derived = crate::providers::anthropic::session_header("http://10.0.0.2:8080/v1", &chat(json!({})));
    assert!(derived.as_deref().is_some_and(|k| k.starts_with("yalr-")), "{derived:?}");
}

#[tokio::test]
async fn a_client_without_a_session_gets_a_stable_derived_one() {
    for call in CALLS {
        let first = recorded(ProviderType::Vllm, call, None, json!({})).await;
        let again = recorded(ProviderType::Vllm, call, Some("  "), json!({})).await;
        let key = first[0].clone().unwrap_or_else(|| panic!("{call:?} sent no session"));
        assert!(key.starts_with("yalr-") && key.len() == 29, "{call:?}: {key}");
        assert_eq!(first, again, "{call:?}");
    }
}

#[tokio::test]
async fn prompt_cache_key_stands_in_for_the_header() {
    for call in CALLS {
        let sent = recorded(ProviderType::Vllm, call, None, json!({"prompt_cache_key": "from-client"})).await;
        assert_eq!(sent, [Some("from-client".to_string())], "{call:?}");
        let unusable = recorded(ProviderType::Vllm, call, None, json!({"prompt_cache_key": "a\nb"})).await;
        assert!(unusable[0].as_deref().is_some_and(|k| k.starts_with("yalr-")), "{call:?}: {unusable:?}");
    }
}

#[tokio::test]
async fn a_later_turn_keeps_the_derived_session_and_a_bare_follow_up_sends_none() {
    let first = recorded(ProviderType::Vllm, Call::Responses, None, json!({})).await;
    let later = recorded(
        ProviderType::Vllm,
        Call::Responses,
        None,
        json!({"input": [
            {"role": "user", "content": "fix the bug"},
            {"role": "assistant", "content": "looking"},
            {"role": "user", "content": "and now?"}
        ]}),
    )
    .await;
    assert_eq!(first, later);

    let follow_up = recorded(
        ProviderType::Vllm,
        Call::Responses,
        None,
        json!({"input": "and now?", "previous_response_id": "resp_1"}),
    )
    .await;
    assert_eq!(follow_up, [None]);
}
