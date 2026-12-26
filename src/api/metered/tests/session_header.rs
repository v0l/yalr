use super::*;

#[tokio::test]
async fn every_conversation_route_passes_the_client_session_upstream() {
    let routes = [
        ("/v1/chat/completions", r#"{"model":"chat","messages":[{"role":"user","content":"hi"}]}"#),
        ("/v1/chat/completions", r#"{"model":"chat","stream":true,"messages":[{"role":"user","content":"hi"}]}"#),
        ("/v1/messages", r#"{"model":"chat","max_tokens":16,"messages":[{"role":"user","content":"hi"}]}"#),
        ("/v1/messages", r#"{"model":"chat","max_tokens":16,"stream":true,"messages":[{"role":"user","content":"hi"}]}"#),
        ("/v1/responses", r#"{"model":"chat","input":"hi"}"#),
        ("/v1/responses", r#"{"model":"chat","stream":true,"input":"hi"}"#),
    ];
    for (uri, body) in routes {
        let h = harness("chat").await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(400).set_body_string("{}"))
            .mount(&h.upstream)
            .await;
        h.send_with(uri, "application/json", &[("x-session-id", "conv-7")], body.as_bytes().to_vec()).await;
        let sent = h.upstream.received_requests().await.unwrap();
        let post = sent
            .iter()
            .find(|r| r.method == wiremock::http::Method::Post)
            .unwrap_or_else(|| panic!("{uri} {body}: nothing sent upstream"));
        let session = post
            .headers
            .iter()
            .find(|(name, _)| name.as_str().eq_ignore_ascii_case("x-session-id"))
            .map(|(_, values)| values.last().as_str().to_string());
        assert_eq!(session.as_deref(), Some("conv-7"), "{uri} {body}");
    }
}
