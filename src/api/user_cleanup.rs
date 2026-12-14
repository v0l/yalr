use std::sync::Arc;

use axum::{extract::State, Json};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::api::tenant::{bad_request, internal, TenantError};
use crate::state::AppState;

type ApiResult<T> = Result<Json<T>, TenantError>;

#[derive(Deserialize)]
pub struct CleanupRequest {
    pub from: DateTime<Utc>,
    pub to: DateTime<Utc>,
    #[serde(default = "yes")]
    pub dry_run: bool,
}

fn yes() -> bool {
    true
}

#[derive(Serialize)]
pub struct CleanupResponse {
    pub dry_run: bool,
    pub matched: i64,
    pub deleted: u64,
}

pub async fn delete_unused_accounts(
    State(state): State<Arc<AppState>>,
    Json(request): Json<CleanupRequest>,
) -> ApiResult<CleanupResponse> {
    if request.from >= request.to {
        return Err(bad_request("from must be before to"));
    }
    let matched = state.db.count_unused_accounts(request.from, request.to).await.map_err(internal)?;
    if request.dry_run {
        return Ok(Json(CleanupResponse { dry_run: true, matched, deleted: 0 }));
    }
    let deleted = state.db.delete_unused_accounts(request.from, request.to).await.map_err(internal)?;
    let _ = state.config.router.reload_config().await;
    Ok(Json(CleanupResponse { dry_run: false, matched, deleted }))
}

#[cfg(test)]
mod tests {
    use crate::api::tenant_tests::tenancy;

    #[tokio::test]
    async fn an_admin_previews_then_deletes_unused_accounts_and_users_cannot() {
        let t = tenancy().await;
        let body = |dry: bool| {
            let from = chrono::Utc::now() - chrono::Duration::hours(1);
            let to = chrono::Utc::now() + chrono::Duration::hours(1);
            format!(r#"{{"from":"{}","to":"{}","dry_run":{dry}}}"#, from.to_rfc3339(), to.to_rfc3339())
        };
        assert_eq!(t.call(&t.alice, "POST", "/api/users/cleanup", &body(true)).await.0, 403);

        let (status, preview) = t.call(&t.admin, "POST", "/api/users/cleanup", &body(true)).await;
        assert_eq!(status, 200, "{preview}");
        assert_eq!(preview["matched"], 2);
        assert_eq!(preview["deleted"], 0);
        assert!(t.state.db.get_user_by_username("alice").await.unwrap().is_some());

        let (status, done) = t.call(&t.admin, "POST", "/api/users/cleanup", &body(false)).await;
        assert_eq!(status, 200, "{done}");
        assert_eq!(done["deleted"], 2);
        assert!(t.state.db.get_user_by_username("alice").await.unwrap().is_none());
        assert!(t.state.db.get_user_by_username("root").await.unwrap().is_some());
    }
}
