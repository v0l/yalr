use std::net::SocketAddr;

use axum::http::{HeaderMap, StatusCode};
use chrono::{Duration, Utc};

use crate::db::Database;

pub const SIGNUPS_PER_ADDRESS_PER_HOUR: i64 = 10;
pub const SIGNUPS_PER_HOUR: i64 = 20;
pub const ANONYMOUS_SIGNUPS_PER_HOUR: i64 = 60;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Named,
    Anonymous,
}

pub struct Admitted {
    key: String,
}

type Refusal = (StatusCode, String);

fn too_many(message: &str) -> Refusal {
    (StatusCode::TOO_MANY_REQUESTS, message.to_string())
}

pub async fn admit(db: &Database, headers: &HeaderMap, peer: Option<SocketAddr>, kind: Kind) -> Result<Admitted, Refusal> {
    let key = crate::api::client_ip::client_key(headers, peer);
    let hour_ago = Utc::now() - Duration::hours(1);
    let internal = |e: sqlx::Error| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    if db.signups_from_since(&key, hour_ago).await.map_err(internal)? >= SIGNUPS_PER_ADDRESS_PER_HOUR {
        return Err(too_many("Too many sign ups from this address, try later"));
    }
    let (cap, anonymous) = match kind {
        Kind::Named => (SIGNUPS_PER_HOUR, false),
        Kind::Anonymous => (ANONYMOUS_SIGNUPS_PER_HOUR, true),
    };
    if db.signups_since(hour_ago, anonymous).await.map_err(internal)? >= cap {
        tracing::warn!(cap, anonymous, "Sign up refused: hourly cap for all addresses reached");
        return Err(too_many("Too many sign ups right now, try again in an hour"));
    }
    Ok(Admitted { key })
}

impl Admitted {
    pub async fn record(self, db: &Database, user_id: i64) {
        if let Err(e) = db.record_signup_ip(user_id, &self.key).await {
            tracing::warn!(error = %e, user_id, "Failed to record sign up address");
        }
    }
}

pub async fn prove(db: &Database, headers: &HeaderMap, bits: u32) -> Result<(), Refusal> {
    if bits == 0 {
        return Ok(());
    }
    let solution = headers.get(crate::auth::pow::HEADER).and_then(|v| v.to_str().ok());
    crate::auth::pow::redeem(db, solution, bits).await.map_err(|e| {
        let status = match e {
            crate::auth::pow::PowError::Missing => StatusCode::PRECONDITION_REQUIRED,
            _ => StatusCode::BAD_REQUEST,
        };
        (status, e.message().to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from(ip: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("x-real-ip", ip.parse().unwrap());
        h
    }

    #[tokio::test]
    async fn the_address_limit_is_read_from_the_database_so_a_restart_does_not_reset_it() {
        let db = Database::test().await;
        for i in 0..SIGNUPS_PER_ADDRESS_PER_HOUR {
            let admitted = admit(&db, &from("2001:db8:1:2::1"), None, Kind::Named).await.unwrap();
            let user = db.add_test_user(&format!("u{i}"), false).await;
            admitted.record(&db, user.id).await;
        }
        assert_eq!(admit(&db, &from("2001:db8:1:2:ffff::9"), None, Kind::Named).await.err().map(|e| e.0), Some(StatusCode::TOO_MANY_REQUESTS));
        assert!(admit(&db, &from("2001:db8:1:3::1"), None, Kind::Named).await.is_ok());
    }

    #[tokio::test]
    async fn distinct_addresses_still_hit_the_hourly_cap() {
        let db = Database::test().await;
        for i in 0..SIGNUPS_PER_HOUR {
            let admitted = admit(&db, &from(&format!("10.1.{i}.1")), None, Kind::Named).await.unwrap();
            let user = db.add_test_user(&format!("cs{i}"), false).await;
            admitted.record(&db, user.id).await;
        }
        assert_eq!(admit(&db, &from("10.9.9.9"), None, Kind::Named).await.err().map(|e| e.0), Some(StatusCode::TOO_MANY_REQUESTS));
        assert!(admit(&db, &from("10.9.9.9"), None, Kind::Anonymous).await.is_ok());
    }
}
