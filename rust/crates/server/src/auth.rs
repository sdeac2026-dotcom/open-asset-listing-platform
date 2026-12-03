//! Authentication: password hashing (PBKDF2-HMAC-SHA256), scoped API keys
//! with HMAC request signing (FR-A5), session management with revocation
//! (FR-A6), and TOTP second factors (FR-A4).

use hmac::{Hmac, Mac};
use sha1::Sha1;
use sha2::Sha256;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

type HmacSha256 = Hmac<Sha256>;

// ---------------------------------------------------------------------
// Password hashing
// ---------------------------------------------------------------------

const PBKDF2_ITERATIONS: u32 = 60_000;

fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], iterations: u32) -> [u8; 32] {
    // RFC 2898 with a single 32-byte block (all we need).
    let mut mac = <HmacSha256 as Mac>::new_from_slice(password).expect("hmac key");
    mac.update(salt);
    mac.update(&1u32.to_be_bytes());
    let mut u = mac.finalize().into_bytes();
    let mut out = [0u8; 32];
    out.copy_from_slice(&u);
    for _ in 1..iterations {
        let mut mac = <HmacSha256 as Mac>::new_from_slice(password).expect("hmac key");
        mac.update(&u);
        u = mac.finalize().into_bytes();
        for (o, b) in out.iter_mut().zip(u.iter()) {
            *o ^= b;
        }
    }
    out
}

/// Salted PBKDF2 hash in the format `pbkdf2$<iter>$<salt_hex>$<hash_hex>`.
pub fn hash_password(password: &str, salt_hex: &str) -> String {
    let salt = hex::decode(salt_hex).expect("salt hex");
    let dk = pbkdf2_hmac_sha256(password.as_bytes(), &salt, PBKDF2_ITERATIONS);
    format!(
        "pbkdf2${}${}${}",
        PBKDF2_ITERATIONS,
        salt_hex,
        hex::encode(dk)
    )
}

/// Constant-time comparison.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

pub fn verify_password(password: &str, stored: &str) -> bool {
    let parts: Vec<&str> = stored.split('$').collect();
    if parts.len() != 4 || parts[0] != "pbkdf2" {
        return false;
    }
    let iterations: u32 = parts[1].parse().unwrap_or(0);
    if iterations == 0 {
        return false;
    }
    let Ok(salt) = hex::decode(parts[2]) else {
        return false;
    };
    let dk = pbkdf2_hmac_sha256(password.as_bytes(), &salt, iterations);
    let stored_dk = hex::decode(parts[3]).unwrap_or_default();
    ct_eq(&dk, &stored_dk)
}

// ---------------------------------------------------------------------
// TOTP (RFC 6238, SHA-1, 6 digits, 30-second step)
// ---------------------------------------------------------------------

const TOTP_STEP: u64 = 30;
const TOTP_DIGITS: usize = 6;

fn hotp(secret: &[u8], counter: u64) -> String {
    let mut mac = <Hmac<Sha1> as Mac>::new_from_slice(secret).expect("hmac key");
    mac.update(&counter.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = (digest[digest.len() - 1] & 0x0F) as usize;
    let bin = ((u32::from(digest[offset]) & 0x7F) << 24)
        | (u32::from(digest[offset + 1]) << 16)
        | (u32::from(digest[offset + 2]) << 8)
        | u32::from(digest[offset + 3]);
    let code = bin % 10u32.pow(TOTP_DIGITS as u32);
    format!("{code:0width$}", width = TOTP_DIGITS)
}

pub fn totp_now(secret_hex: &str, at_epoch: u64) -> String {
    let secret = hex::decode(secret_hex).unwrap_or_default();
    hotp(&secret, at_epoch / TOTP_STEP)
}

/// Verify with a ±1 step window (drift tolerance).
pub fn totp_verify(secret_hex: &str, code: &str, at_epoch: u64) -> bool {
    if code.len() != TOTP_DIGITS || !code.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    let secret = hex::decode(secret_hex).unwrap_or_default();
    if secret.is_empty() {
        return false;
    }
    let step = at_epoch / TOTP_STEP;
    for delta in [0i64, -1, 1] {
        let counter = step as i64 + delta;
        if counter < 0 {
            continue;
        }
        if ct_eq(hotp(&secret, counter as u64).as_bytes(), code.as_bytes()) {
            return true;
        }
    }
    false
}

const BASE32_MAP: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// Base32 (RFC 4648, no padding) — used for TOTP secret URIs.
pub fn base32_encode(data: &[u8]) -> String {
    let mut out = String::new();
    let mut acc: u32 = 0;
    let mut bits: u32 = 0;
    for &b in data {
        acc = (acc << 8) | b as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(BASE32_MAP[((acc >> bits) & 0x1F) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(BASE32_MAP[((acc << (5 - bits)) & 0x1F) as usize] as char);
    }
    out
}

// ---------------------------------------------------------------------
// API keys: key id + secret, scopes, HMAC request signing (FR-A5)
// ---------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Read,
    Trade,
    Withdraw,
}

/// Signature input: `timestamp \n method \n path \n sha256(body)`.
pub fn api_sign(secret_hex: &str, timestamp: &str, method: &str, path: &str, body: &str) -> String {
    let body_hash = {
        use sha2::Digest;
        let mut h = Sha256::new();
        h.update(body.as_bytes());
        hex::encode(h.finalize())
    };
    let message = format!("{timestamp}\n{method}\n{path}\n{body_hash}");
    let secret = hex::decode(secret_hex).unwrap_or_default();
    let mut mac = <HmacSha256 as Mac>::new_from_slice(&secret).expect("hmac key");
    mac.update(message.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// Extract (key_id, signature, timestamp) from an `Authorization: HMAC
/// key_id:sig` header.
pub fn parse_hmac_header(header: &str) -> Option<(String, String)> {
    let rest = header.strip_prefix("HMAC ")?;
    let (id, sig) = rest.split_once(':')?;
    Some((id.to_string(), sig.to_string()))
}

// ---------------------------------------------------------------------
// Sessions (FR-A6: device management, immediate revocation)
// ---------------------------------------------------------------------

#[derive(Clone, Debug, serde::Serialize)]
pub struct Session {
    pub id: u64,
    pub token: String,
    pub username: String,
    pub created_at: u64,
    pub last_seen_at: u64,
    pub user_agent: String,
}

#[derive(Default)]
pub struct SessionStore {
    next_id: AtomicU64,
    sessions: Mutex<HashMap<String, Session>>, // token -> session
}

impl SessionStore {
    pub fn create(&self, username: &str, user_agent: &str, token: String, now: u64) -> Session {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let session = Session {
            id,
            token: token.clone(),
            username: username.to_string(),
            created_at: now,
            last_seen_at: now,
            user_agent: user_agent.to_string(),
        };
        self.sessions.lock().unwrap().insert(token, session.clone());
        session
    }

    pub fn get(&self, token: &str) -> Option<Session> {
        self.sessions.lock().unwrap().get(token).cloned()
    }

    /// Revocation invalidates the token immediately.
    pub fn revoke(&self, token: &str) -> bool {
        self.sessions.lock().unwrap().remove(token).is_some()
    }

    pub fn revoke_id(&self, id: u64) -> bool {
        let mut map = self.sessions.lock().unwrap();
        let token = map.iter().find(|(_, s)| s.id == id).map(|(t, _)| t.clone());
        match token {
            Some(t) => map.remove(&t).is_some(),
            None => false,
        }
    }

    pub fn list(&self) -> Vec<Session> {
        let mut v: Vec<Session> = self.sessions.lock().unwrap().values().cloned().collect();
        v.sort_by_key(|s| s.id);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_hash_roundtrip() {
        let stored = hash_password("correct horse", "aabbccdd");
        assert!(verify_password("correct horse", &stored));
        assert!(!verify_password("wrong", &stored));
        assert!(!verify_password("correct horse", "pbkdf2$1$aa$bb"));
    }

    #[test]
    fn totp_verify_window() {
        let secret = "3132333435363738393031323334353637383930"; // RFC test vector style
        let t = 1_793_702_400u64; // 2026-12-03
        let code = totp_now(secret, t);
        assert_eq!(code.len(), 6);
        assert!(totp_verify(secret, &code, t));
        assert!(totp_verify(secret, &code, t + 30));
        assert!(totp_verify(secret, &code, t - 30));
        assert!(!totp_verify(secret, &code, t + 90));
        assert!(!totp_verify(secret, "12345", t));
        assert!(!totp_verify(secret, "abcdef", t));
    }

    #[test]
    fn hmac_signing_is_deterministic_and_sensitive() {
        let a = api_sign("deadbeef", "1793702400", "POST", "/v1/orders", "{}");
        let b = api_sign("deadbeef", "1793702400", "POST", "/v1/orders", "{}");
        let c = api_sign("deadbeef", "1793702400", "POST", "/v1/orders", "{\"x\":1}");
        let d = api_sign("deadbeef01", "1793702400", "POST", "/v1/orders", "{}");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
        assert_eq!(
            parse_hmac_header("HMAC kid123:abcdef").unwrap(),
            ("kid123".into(), "abcdef".into())
        );
        assert!(parse_hmac_header("Bearer xyz").is_none());
    }
}
