//! Stellar integration at the platform boundary (FR-L1, FR-L2, FR-L3):
//! - SEP-1 stellar.toml discovery over the issuer's home domain.
//! - Horizon account and asset fact retrieval (supply, holders, flags).
//! - Issuer-control challenge verification: the applicant signs a nonce
//!   with the issuing account key; verification is ed25519 over the exact
//!   challenge bytes.
//!
//! All endpoints are configuration (testnet default, pubnet in
//! production, local fixture servers in tests).

use crate::util::{sha256_hex, strkey_decode_g};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};



/// One CURRENCIES entry from a stellar.toml. SEP-1 anchors frequently
/// emit extra keys (is_asset_anchored, display_decimals, ...); unknown
/// keys are ignored by design.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TomlAsset {
    pub code: String,
    pub issuer: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub home_domain: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct StellarToml {
    /// stellar.toml keys are uppercase per SEP-1 (TOML keys are
    /// case-sensitive; the convention is documented upper-case).
    #[serde(default = "default_version", rename = "VERSION")]
    pub version: String,
    #[serde(default, rename = "ACCOUNTS")]
    pub accounts: Vec<String>,
    #[serde(default, rename = "CURRENCIES")]
    pub currencies: Vec<TomlAsset>,
    #[serde(default, rename = "DOCUMENTATION")]
    pub documentation: Option<serde_json::Value>,
}

fn default_version() -> String { "1".into() }

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct HorizonAccountFlags {
    #[serde(default, rename = "auth_revocable")]
    pub auth_revocable: bool,
    #[serde(default, rename = "auth_clawback_enabled")]
    pub auth_clawback: bool,
    #[serde(default, rename = "auth_immutable")]
    pub auth_immutable: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct HorizonAccount {
    pub id: String,
    #[serde(default)]
    pub sequence: String,
    #[serde(default)]
    pub flags: HorizonAccountFlags,
    #[serde(default, rename = "master_weight")]
    pub master_weight: u32,
    #[serde(default)]
    pub balances: Vec<serde_json::Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct HorizonAsset {
    #[serde(default, rename = "asset_type")]
    pub asset_type: String,
    #[serde(default, rename = "asset_code")]
    pub asset_code: String,
    #[serde(default, rename = "asset_issuer")]
    pub asset_issuer: String,
    #[serde(default)]
    pub amount: String,
    #[serde(default, rename = "num_accounts")]
    pub num_accounts: u64,
    #[serde(default, rename = "flags")]
    pub flags: HorizonAccountFlags,
    #[serde(default, rename = "toml_verified")]
    pub toml_verified: bool,
}

pub struct HorizonClient {
    base_url: String,
    http: reqwest::Client,
}

#[derive(Debug)]
pub enum ListingError {
    Network(String),
    TomlMissing,
    TomlMalformed(String),
    AssetMismatch(String),
    HorizonMalformed(String),
    BadChallenge(&'static str),
}

impl std::fmt::Display for ListingError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ListingError::Network(e) => write!(f, "network: {e}"),
            ListingError::TomlMissing => write!(f, "stellar.toml not found on home domain"),
            ListingError::TomlMalformed(e) => write!(f, "stellar.toml invalid: {e}"),
            ListingError::AssetMismatch(e) => write!(f, "asset mismatch: {e}"),
            ListingError::HorizonMalformed(e) => write!(f, "horizon response invalid: {e}"),
            ListingError::BadChallenge(e) => write!(f, "issuer challenge: {e}"),
        }
    }
}

impl HorizonClient {
    pub fn new(base_url: &str) -> Self {
        HorizonClient {
            base_url: base_url.trim_end_matches('/').to_string(),
            http: reqwest::Client::builder()
                .build()
                .expect("reqwest client"),
        }
    }

    /// SEP-1: fetch https://{home_domain}/.well-known/stellar.toml and
    /// locate the currency entry for (code, issuer) (FR-L1).
    pub async fn fetch_toml(
        &self,
        home_domain: &str,
        code: &str,
        issuer: &str,
    ) -> Result<(StellarToml, TomlAsset), ListingError> {
        let url = format!("https://{home_domain}/.well-known/stellar.toml");
        // Local test fixture servers run over plain HTTP.
        let url = if home_domain.starts_with("127.0.0.1") || home_domain.starts_with("localhost") {
            format!("http://{home_domain}/.well-known/stellar.toml")
        } else {
            url
        };
        let text = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| ListingError::Network(e.to_string()))?
            .error_for_status()
            .map_err(|_| ListingError::TomlMissing)?
            .text()
            .await
            .map_err(|e| ListingError::Network(e.to_string()))?;
        let toml: StellarToml =
            toml::from_str(&text).map_err(|e| ListingError::TomlMalformed(e.to_string()))?;
        let entry = toml
            .currencies
            .iter()
            .find(|c| c.code == code && c.issuer == issuer)
            .cloned()
            .ok_or_else(|| {
                ListingError::AssetMismatch(format!(
                    "no CURRENCIES entry matches {code}/{issuer}"
                ))
            })?;
        Ok((toml, entry))
    }

    /// Horizon account facts (FR-L3: issuer flags, lock state).
    pub async fn fetch_account(&self, account: &str) -> Result<HorizonAccount, ListingError> {
        let url = format!("{}/accounts/{account}", self.base_url);
        let value: serde_json::Value = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| ListingError::Network(e.to_string()))?
            .error_for_status()
            .map_err(|e| ListingError::Network(e.to_string()))?
            .json()
            .await
            .map_err(|e| ListingError::Network(e.to_string()))?;
        serde_json::from_value(value)
            .map_err(|e| ListingError::HorizonMalformed(e.to_string()))
    }

    /// Horizon asset facts (supply, holder count) (FR-L3).
    pub async fn fetch_asset(
        &self,
        code: &str,
        issuer: &str,
    ) -> Result<HorizonAsset, ListingError> {
        let url = format!(
            "{}/assets?asset_code={code}&asset_issuer={issuer}&limit=1",
            self.base_url
        );
        #[derive(Deserialize)]
        struct Envelope {
            _embedded: Embedded,
        }
        #[derive(Deserialize)]
        struct Embedded {
            records: Vec<HorizonAsset>,
        }
        let env: Envelope = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| ListingError::Network(e.to_string()))?
            .error_for_status()
            .map_err(|e| ListingError::Network(e.to_string()))?
            .json()
            .await
            .map_err(|e| ListingError::Network(e.to_string()))?;
        env._embedded
            .records
            .into_iter()
            .next()
            .ok_or_else(|| ListingError::HorizonMalformed("asset not found".into()))
    }

    /// Issuer control challenge (FR-L2): verify an ed25519 signature by
    /// the issuing account over the nonce message. A frozen/locked issuer
    /// cannot sign; the platform supports locked-issuer listings by having
    /// the CURRENT holder of issuer authority (per the listing's custody
    /// design) sign, which is recorded in the evidence bundle.
    pub fn verify_challenge(
        issuer: &str,
        nonce: &str,
        signature_hex: &str,
    ) -> Result<(), ListingError> {
        let pk = strkey_decode_g(issuer)
            .map_err(|_| ListingError::BadChallenge("invalid issuer account id"))?;
        let verifying_key =
            VerifyingKey::from_bytes(&pk).map_err(|_| ListingError::BadChallenge("bad key"))?;
        let sig_bytes = hex::decode(signature_hex)
            .map_err(|_| ListingError::BadChallenge("signature is not hex"))?;
        let sig: [u8; 64] = sig_bytes
            .try_into()
            .map_err(|_| ListingError::BadChallenge("signature length != 64"))?;
        let signature = Signature::from_bytes(&sig);
        verifying_key
            .verify_strict(nonce.as_bytes(), &signature)
            .map_err(|_| ListingError::BadChallenge("signature verification failed"))
    }

    /// Evidence bundle hash for the audit trail (FR-L6).
    pub fn evidence_hash(toml: &str, horizon_snapshot: &serde_json::Value) -> String {
        let mut material = String::new();
        material.push_str(&sha256_hex(toml.as_bytes()));
        material.push('|');
        material.push_str(&serde_json::to_string(horizon_snapshot).unwrap_or_default());
        sha256_hex(material.as_bytes())
    }
}

/// Generate a challenge nonce for an issuer to sign.
pub fn new_challenge_nonce() -> String {
    crate::util::random_token(24)
}

/// Sign a challenge with a given seed (used by tests and the reference
/// client; production issuers sign with their own wallets).
pub fn sign_challenge(seed: &[u8; 32], nonce: &str) -> String {
    let sk = SigningKey::from_bytes(seed);
    let sig: Signature = sk.sign(nonce.as_bytes());
    hex::encode(sig.to_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn challenge_verification_roundtrip() {
        let issuer_seed: [u8; 32] = [42u8; 32];
        let sk = SigningKey::from_bytes(&issuer_seed);
        let issuer = crate::util::strkey_encode_g(&sk.verifying_key().to_bytes());
        let nonce = "nonce-12345";
        let sig = sign_challenge(&issuer_seed, nonce);
        assert!(HorizonClient::verify_challenge(&issuer, nonce, &sig).is_ok());
        // Wrong nonce fails.
        assert!(HorizonClient::verify_challenge(&issuer, "nonce-999", &sig).is_err());
        // Wrong key fails.
        let other = sign_challenge(&[7u8; 32], nonce);
        assert!(HorizonClient::verify_challenge(&issuer, nonce, &other).is_err());
        // Bad hex / bad length fail.
        assert!(HorizonClient::verify_challenge(&issuer, nonce, "zz").is_err());
        assert!(HorizonClient::verify_challenge(&issuer, nonce, "aabb").is_err());
    }

    #[test]
    fn toml_parses_currency_entries() {
        let text = r#"
            VERSION = "2.0"
            NETWORK_PASSPHRASE = "Test SDF Network ; September 2015"

            [[CURRENCIES]]
            code = "TEST"
            issuer = "GTESTISSUER000000000000000000000000000000000000000000"
            name = "Test asset"
            is_asset_anchored = false

            [[CURRENCIES]]
            code = "OTHER"
            issuer = "GOTHER000000000000000000000000000000000000000000000"
        "#;
        let toml: StellarToml = toml::from_str(text).unwrap();
        assert_eq!(toml.currencies.len(), 2);
        assert_eq!(toml.currencies[0].code, "TEST");
    }
}
