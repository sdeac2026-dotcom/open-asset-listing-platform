//! Utility helpers: UTC time formatting, id generation, secure tokens,
//! and Stellar strkey (G...) encode/decode used by the issuer challenge.

use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(1);

/// Monotonic process-unique id (persisted snapshots would carry their own
/// high-water marks; see ADR-004 on recovery).
pub fn next_id() -> u64 {
    COUNTER.fetch_add(1, Ordering::SeqCst)
}

pub fn epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Convert a day count since 1970-01-01 into (year, month, day) using the
/// civil-from-days algorithm (Howard Hinnant). No external time crate.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// RFC 3339 UTC timestamp with millisecond precision, from epoch ms.
pub fn iso8601(epoch_ms: u64) -> String {
    let secs = (epoch_ms / 1000) as i64;
    let millis = epoch_ms % 1000;
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    let hh = sod / 3600;
    let mm = (sod % 3600) / 60;
    let ss = sod % 60;
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}.{millis:03}Z")
}

/// Lowercase snake_case for Debug-formatted enum values
/// ("AwaitingApproval" -> "awaiting_approval").
pub fn lc_snake<T: std::fmt::Debug>(value: T) -> String {
    let dbg = format!("{:?}", value);
    let mut out = String::with_capacity(dbg.len() + 4);
    for (i, c) in dbg.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Cryptographically random hex token (2 chars per byte).
pub fn random_token(bytes: usize) -> String {
    use rand::RngCore;
    let mut buf = vec![0u8; bytes];
    rand::rngs::OsRng.fill_bytes(&mut buf);
    hex::encode(buf)
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    hex::encode(h.finalize())
}

// ---------------------------------------------------------------------
// Stellar strkey: ed25519 public keys ("G..." accounts)
// ---------------------------------------------------------------------

/// CRC16-XMODEM as used by Stellar strkeys.
fn crc16_xmodem(data: &[u8]) -> u16 {
    let mut crc: u16 = 0;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            if crc & 0x8000 != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

const BASE32_ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

fn base32_decode(s: &str) -> Option<Vec<u8>> {
    let mut bits: u32 = 0;
    let mut acc: u32 = 0;
    let mut out = Vec::new();
    for c in s.bytes() {
        if c == b'=' || c == b'\n' {
            continue;
        }
        let v = BASE32_ALPHABET.iter().position(|&a| a == c)? as u32;
        acc = (acc << 5) | v;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((acc >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

fn base32_encode(data: &[u8]) -> String {
    let mut out = String::new();
    let mut bits: u32 = 0;
    let mut acc: u32 = 0;
    for &b in data {
        acc = (acc << 8) | b as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(BASE32_ALPHABET[((acc >> bits) & 0x1F) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(BASE32_ALPHABET[((acc << (5 - bits)) & 0x1F) as usize] as char);
    }
    while out.len() % 8 != 0 {
        out.push('=');
    }
    out
}

/// Strkey version byte for ed25519 public keys (the "G" prefix).
const STRKEY_ED25519_VERSION: u8 = 6 << 3;

/// Decode a "G..." strkey into the 32-byte ed25519 public key.
pub fn strkey_decode_g(s: &str) -> Result<[u8; 32], String> {
    let raw = base32_decode(s).ok_or("invalid base32 in strkey")?;
    if raw.len() != 35 {
        return Err(format!("strkey length {} != 35", raw.len()));
    }
    if raw[0] != STRKEY_ED25519_VERSION {
        return Err("not an ed25519 (G) strkey".to_string());
    }
    let (payload, crc) = (&raw[1..33], &raw[33..35]);
    let expect = crc16_xmodem(&raw[..33]);
    let got = u16::from_be_bytes([crc[0], crc[1]]);
    if expect != got {
        return Err("strkey checksum mismatch".to_string());
    }
    let mut pk = [0u8; 32];
    pk.copy_from_slice(payload);
    Ok(pk)
}

/// Encode a 32-byte ed25519 public key as a "G..." strkey.
pub fn strkey_encode_g(pk: &[u8; 32]) -> String {
    let mut raw = Vec::with_capacity(35);
    raw.push(STRKEY_ED25519_VERSION);
    raw.extend_from_slice(pk);
    let crc = crc16_xmodem(&raw);
    raw.extend_from_slice(&crc.to_be_bytes());
    base32_encode(&raw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso8601_known_values() {
        assert_eq!(iso8601(0), "1970-01-01T00:00:00.000Z");
        // 2026-12-03T00:00:00Z = 1797254400
        assert_eq!(iso8601(1_796_256_000_000), "2026-12-03T00:00:00.000Z");
        assert_eq!(iso8601(951_827_696_789), "2000-02-29T12:34:56.789Z");
    }

    #[test]
    fn strkey_roundtrip() {
        let seed_hex = "5d39670ac8d9d6c1c9f9d4a1b1a4a3c2e8e6f0a1b2c3d4e5f6a7b8c9d0e1f2ff";
        let pk: [u8; 32] = hex::decode(seed_hex).unwrap().try_into().unwrap();
        let enc = strkey_encode_g(&pk);
        assert!(enc.starts_with('G'));
        assert_eq!(enc.len(), 56);
        let dec = strkey_decode_g(&enc).unwrap();
        assert_eq!(dec, pk);
        // Corruption is detected.
        let mut bad = enc.clone();
        bad.replace_range(1..2, if &enc[1..2] == "A" { "B" } else { "A" });
        assert!(strkey_decode_g(&bad).is_err());
    }

    #[test]
    fn tokens_are_unique_and_hex() {
        let a = random_token(16);
        let b = random_token(16);
        assert_eq!(a.len(), 32);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
