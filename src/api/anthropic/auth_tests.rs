use super::test_support::{serve, KEY};

#[tokio::test]
async fn a_valid_key_in_x_api_key_authenticates() {
    let f = serve(None, false).await;
    let response = reqwest::Client::new()
        .get(format!("{}/v1/usage", f.base))
        .header("x-api-key", KEY)
        .header("anthropic-version", "2023-06-01")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
}

#[tokio::test]
async fn an_invalid_x_api_key_is_a_401_in_anthropic_shape() {
    let f = serve(None, false).await;
    let response = reqwest::Client::new()
        .get(format!("{}/v1/usage", f.base))
        .header("x-api-key", "sk-wrong")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 401);
    let request_id = response.headers()["request-id"].to_str().unwrap().to_string();
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body["type"], "error");
    assert_eq!(body["error"]["type"], "authentication_error");
    assert_eq!(body["request_id"], request_id);
}

#[tokio::test]
async fn bearer_auth_still_works_and_no_credentials_is_401() {
    let f = serve(None, false).await;
    let client = reqwest::Client::new();
    let ok = client.get(format!("{}/v1/usage", f.base)).bearer_auth(KEY).send().await.unwrap();
    assert_eq!(ok.status(), 200);
    let none = client.get(format!("{}/v1/usage", f.base)).send().await.unwrap();
    assert_eq!(none.status(), 401);
}
