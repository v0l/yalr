use axum::http::StatusCode;

use crate::api::tenant::{internal, TenantError};
use crate::state::AppState;

pub const PROVIDERS_PER_ACCOUNT: usize = 5;
pub const CONFIGS_PER_ACCOUNT: usize = 5;
pub const KEYS_PER_ACCOUNT: usize = 10;

fn full(what: &str, cap: usize) -> TenantError {
    (StatusCode::TOO_MANY_REQUESTS, format!("An account can hold {cap} {what}, delete one first"))
}

pub async fn check_providers(state: &AppState, owner: i64) -> Result<(), TenantError> {
    let held = state.db.list_providers_owned_by(owner).await.map_err(internal)?.len();
    if held >= PROVIDERS_PER_ACCOUNT {
        return Err(full("providers", PROVIDERS_PER_ACCOUNT));
    }
    Ok(())
}

pub async fn check_configs(state: &AppState, owner: i64) -> Result<(), TenantError> {
    let held = state.db.list_routing_configs_owned_by(owner).await.map_err(internal)?.len();
    if held >= CONFIGS_PER_ACCOUNT {
        return Err(full("routing configs", CONFIGS_PER_ACCOUNT));
    }
    Ok(())
}

pub async fn check_keys(state: &AppState, user_id: i64) -> Result<(), TenantError> {
    let held = state.db.list_api_keys_for_user(user_id).await.map_err(internal)?.len();
    if held >= KEYS_PER_ACCOUNT {
        return Err(full("API keys", KEYS_PER_ACCOUNT));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::tenant_tests::tenancy;
    use crate::db::{NewApiKey, NewProvider, NewRoutingConfig};

    #[test]
    fn caps_leave_headroom_over_the_largest_real_account_on_14_dec() {
        let (most_providers, most_configs, most_keys) = (1, 0, 3);
        assert!(PROVIDERS_PER_ACCOUNT >= most_providers * 5, "largest real account owned 1 provider");
        assert!(CONFIGS_PER_ACCOUNT >= 5 && most_configs == 0, "no real account owned a routing config");
        assert!(KEYS_PER_ACCOUNT >= most_keys * 3, "non admin accounts held at most 3 keys");
    }

    #[tokio::test]
    async fn an_account_at_its_cap_cannot_add_providers_configs_or_keys() {
        let t = tenancy().await;
        let alice = t.state.db.get_user_by_username("alice").await.unwrap().unwrap();
        for i in 0..PROVIDERS_PER_ACCOUNT {
            let slug = format!("u{}-p{i}", alice.id);
            let new = NewProvider { name: &slug, slug: &slug, base_url: "http://8.8.8.8/v1", api_key: None, provider_type: None };
            let created = t.state.db.create_owned_provider(alice.id, new).await.unwrap();
            t.state.db.set_provider_status(created.id, crate::db::APPROVED, None, false).await.unwrap();
        }
        for i in 0..CONFIGS_PER_ACCOUNT {
            let config = NewRoutingConfig {
                name: format!("alice/c{i}"),
                strategy: "round_robin".into(),
                health_check_enabled: false,
                health_check_interval_seconds: 30,
                health_check_timeout_seconds: 10,
            };
            t.state.db.create_owned_routing_config(Some(alice.id), config).await.unwrap();
        }
        for i in 0..KEYS_PER_ACCOUNT {
            let hash = format!("hash{i}");
            let key = NewApiKey { key_hash: &hash, name: "k", user_id: alice.id, last_four: "abcd", expires_at: None };
            t.state.db.create_api_key(key).await.unwrap();
        }

        let provider = r#"{"name":"more","slug":"more","base_url":"http://8.8.8.8/v1","provider_type":"openai"}"#;
        assert_eq!(t.call(&t.alice, "POST", "/api/providers", provider).await.0, 429);
        let config = r#"{"name":"more","strategy":"round_robin","health_check_enabled":false,"health_check_interval_seconds":30,"health_check_timeout_seconds":10}"#;
        assert_eq!(t.call(&t.alice, "POST", "/api/routing-configs", config).await.0, 429);
        assert_eq!(t.call(&t.alice, "POST", "/api/api-keys", r#"{"name":"more"}"#).await.0, 429);

        assert_eq!(t.call(&t.bob, "POST", "/api/api-keys", r#"{"name":"first"}"#).await.0, 200);
        assert_eq!(t.call(&t.admin, "POST", "/api/api-keys", r#"{"name":"first"}"#).await.0, 200);
    }
}
