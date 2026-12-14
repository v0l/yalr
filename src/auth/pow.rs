use hmac::{Hmac, Mac};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::db::Database;

pub const DIFFICULTY_BITS: u32 = 20;
pub const HEADER: &str = "x-signup-pow";
const TTL_MS: i64 = 10 * 60 * 1000;

#[derive(Serialize)]
pub struct Challenge {
    pub challenge: String,
    pub difficulty: u32,
}

#[derive(Debug, PartialEq)]
pub enum PowError {
    Missing,
    Malformed,
    Forged,
    Expired,
    TooEasy,
    Unsolved,
    Spent,
}

impl PowError {
    pub fn message(&self) -> &'static str {
        match self {
            PowError::Missing => "Sign up needs a solved proof of work challenge from /api/auth/challenge",
            PowError::Spent => "That proof of work was already used, fetch a new challenge",
            PowError::Expired => "That proof of work challenge expired, fetch a new one",
            _ => "Invalid proof of work",
        }
    }
}

fn mac(secret: &str, body: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("any key length");
    mac.update(body.as_bytes());
    hex::encode(&mac.finalize().into_bytes()[..16])
}

pub fn issue(secret: &str, now_ms: i64, difficulty: u32) -> Challenge {
    let nonce: [u8; 12] = rand::random();
    let body = format!("v1.{}.{difficulty}.{}", now_ms + TTL_MS, hex::encode(nonce));
    Challenge { challenge: format!("{body}.{}", mac(secret, &body)), difficulty }
}

pub fn leading_zero_bits(digest: &[u8]) -> u32 {
    let mut bits = 0;
    for byte in digest {
        if *byte == 0 {
            bits += 8;
            continue;
        }
        return bits + byte.leading_zeros();
    }
    bits
}

pub struct Checked {
    pub id: String,
    pub expires_ms: i64,
}

pub fn check(secret: &str, solution: &str, now_ms: i64, min_difficulty: u32) -> Result<Checked, PowError> {
    let (challenge, _) = solution.rsplit_once(':').ok_or(PowError::Malformed)?;
    let parts: Vec<&str> = challenge.split('.').collect();
    let [version, expires, difficulty, nonce, tag] = parts[..] else {
        return Err(PowError::Malformed);
    };
    if version != "v1" {
        return Err(PowError::Malformed);
    }
    let body = format!("{version}.{expires}.{difficulty}.{nonce}");
    if mac(secret, &body) != tag {
        return Err(PowError::Forged);
    }
    let expires_ms: i64 = expires.parse().map_err(|_| PowError::Malformed)?;
    let difficulty: u32 = difficulty.parse().map_err(|_| PowError::Malformed)?;
    if expires_ms < now_ms {
        return Err(PowError::Expired);
    }
    if difficulty < min_difficulty {
        return Err(PowError::TooEasy);
    }
    if leading_zero_bits(&Sha256::digest(solution.as_bytes())) < difficulty {
        return Err(PowError::Unsolved);
    }
    Ok(Checked { id: tag.to_string(), expires_ms })
}

pub async fn redeem(db: &Database, solution: Option<&str>, min_difficulty: u32) -> Result<(), PowError> {
    let solution = solution.ok_or(PowError::Missing)?;
    let secret = db.server_secret().await.map_err(|_| PowError::Forged)?;
    let now_ms = chrono::Utc::now().timestamp_millis();
    let checked = check(&secret, solution, now_ms, min_difficulty)?;
    let expires_at = chrono::DateTime::from_timestamp_millis(checked.expires_ms).unwrap_or_else(chrono::Utc::now);
    match db.spend_pow(&checked.id, expires_at).await {
        Ok(true) => Ok(()),
        Ok(false) => Err(PowError::Spent),
        Err(_) => Err(PowError::Forged),
    }
}

pub fn solve(challenge: &str, difficulty: u32) -> String {
    (0u64..)
        .map(|n| format!("{challenge}:{n}"))
        .find(|s| leading_zero_bits(&Sha256::digest(s.as_bytes())) >= difficulty)
        .expect("a solution exists")
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "s3cret";

    #[test]
    fn a_solved_challenge_checks_and_a_tampered_one_does_not() {
        let c = issue(SECRET, 1_000, 8);
        let solution = solve(&c.challenge, 8);
        assert!(check(SECRET, &solution, 1_000, 8).is_ok());
        assert_eq!(check("other", &solution, 1_000, 8).err(), Some(PowError::Forged));
        assert_eq!(check(SECRET, &solution, 1_000 + TTL_MS + 1, 8).err(), Some(PowError::Expired));
        assert_eq!(check(SECRET, &solution, 1_000, 9).err(), Some(PowError::TooEasy));
        let easier = solution.replacen(".8.", ".2.", 1);
        assert_eq!(check(SECRET, &easier, 1_000, 2).err(), Some(PowError::Forged));
        assert_eq!(check(SECRET, "nonsense", 1_000, 8).err(), Some(PowError::Malformed));
    }

    #[test]
    fn an_unsolved_answer_is_refused() {
        let c = issue(SECRET, 1_000, 16);
        let wrong = (0u64..)
            .map(|n| format!("{}:{n}", c.challenge))
            .find(|s| leading_zero_bits(&Sha256::digest(s.as_bytes())) < 16)
            .unwrap();
        assert_eq!(check(SECRET, &wrong, 1_000, 16).err(), Some(PowError::Unsolved));
    }

    #[test]
    fn leading_zero_bits_counts_across_bytes() {
        assert_eq!(leading_zero_bits(&[0, 0, 0x10, 0xff]), 19);
        assert_eq!(leading_zero_bits(&[0x80]), 0);
        assert_eq!(leading_zero_bits(&[0, 0]), 16);
    }

    #[tokio::test]
    async fn a_solution_is_redeemed_once() {
        let db = Database::test().await;
        let secret = db.server_secret().await.unwrap();
        let c = issue(&secret, chrono::Utc::now().timestamp_millis(), 8);
        let solution = solve(&c.challenge, 8);
        assert_eq!(redeem(&db, Some(&solution), 8).await, Ok(()));
        assert_eq!(redeem(&db, Some(&solution), 8).await, Err(PowError::Spent));
        assert_eq!(redeem(&db, None, 8).await, Err(PowError::Missing));
    }
}
