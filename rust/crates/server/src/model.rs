//! Domain model: registry records, accounts, listings, withdrawals, audit.

use engine::{Decimal, MarketConfig, MarketStatus};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------
// Registry: assets (FR-L3), markets, fee schedules (FR-T6)
// ---------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssetFlags {
    pub auth_revocable: bool,
    pub auth_clawback: bool,
    /// Issuing account locked (master weight 0): cannot sign anything.
    pub issuer_locked: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetLifecycle {
    /// Application submitted; awaiting officer verification.
    Applied,
    /// Metadata and on-chain facts verified; awaiting dual-control approval.
    Verified,
    /// Approved; trading in restricted pilot (post-only) mode.
    Pilot,
    /// Fully public trading.
    Public,
    /// Trading halted, withdrawals allowed (FR-L7).
    Suspended,
    /// Final, immutable (FR-L7).
    Delisted,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssetRecord {
    /// Platform symbol, e.g. "ASSET4".
    pub symbol: String,
    /// On-chain asset code as issued (Stellar: 4 or 12 chars).
    pub code: String,
    /// Issuer account (strkey) — data, never logic (ADR-001).
    pub issuer: String,
    pub chain: String,
    pub precision: u8,
    pub lifecycle: AssetLifecycle,
    /// Registry facts refreshed from Horizon (FR-L3).
    pub supply: Decimal,
    pub holder_count: u64,
    pub flags: AssetFlags,
    pub home_domain: String,
    pub toml_verified: bool,
    pub last_refresh_at: u64,
    /// Evidence hash bundle from verification.
    pub evidence_hash: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MarketRecord {
    /// "BASE/QUOTE".
    pub id: String,
    pub base: String,
    pub quote: String,
    #[serde(flatten)]
    pub config: MarketConfig,
}

impl MarketRecord {
    /// Pilot markets trade post-only (FR-L4).
    pub fn new_pilot(id: String, base: String, quote: String, config: MarketConfig) -> Self {
        let mut config = config;
        config.status = MarketStatus::PostOnly;
        MarketRecord {
            id,
            base,
            quote,
            config,
        }
    }

    pub fn lifecycle(&self) -> AssetLifecycle {
        match self.config.status {
            MarketStatus::PostOnly => AssetLifecycle::Pilot,
            MarketStatus::Open => AssetLifecycle::Public,
            MarketStatus::Halted => AssetLifecycle::Suspended,
        }
    }
}

// ---------------------------------------------------------------------
// Accounts and tiers (FR-A1)
// ---------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountTier {
    /// View-only: can browse markets and public data.
    Unverified,
    /// KYC individual: trading within limits.
    Individual,
    /// KYB institutional: higher limits, API access.
    Institutional,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Account {
    pub id: u64,
    pub username: String,
    pub password_hash: String,
    pub tier: AccountTier,
    /// Hex TOTP secret; empty means 2FA not yet enrolled.
    pub totp_secret: String,
    pub jurisdiction: String,
    pub status: AccountStatus,
    /// Admin role for console RBAC (FR-M1); None for trading accounts.
    pub role: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountStatus {
    Active,
    /// Screening hit: quarantined pending compliance review (FR-A3).
    Quarantined,
    Frozen,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApiKey {
    pub key_id: String,
    pub secret_hex: String,
    pub account_id: u64,
    pub scopes: Vec<crate::auth::Scope>,
    pub created_at: u64,
    /// Last rotation timestamp; secrets rotate by reissuing (FR-A5).
    pub rotated_at: u64,
}

// ---------------------------------------------------------------------
// Listing applications (FR-L8: identical pipeline for every issuer)
// ---------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ListingApplication {
    pub listing_id: u64,
    pub code: String,
    pub issuer: String,
    pub home_domain: String,
    pub state: AssetLifecycle,
    pub applied_at: u64,
    /// Officer that verified (dual control: approver must differ, FR-L5).
    pub verified_by: Option<String>,
    pub approved_by: Option<String>,
    /// Verification evidence: toml snapshot + Horizon facts + hashes.
    pub evidence: Option<VerificationEvidence>,
    /// Onchain registry reference when the chain mirror is enabled.
    pub onchain_ref: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerificationEvidence {
    pub toml_hash: String,
    pub horizon_snapshot: serde_json::Value,
    pub supply: Decimal,
    pub holder_count: u64,
    pub flags: AssetFlags,
    pub verified_at: u64,
}

// ---------------------------------------------------------------------
// Withdrawals (FR-W3, FR-W8, FR-W9)
// ---------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WithdrawalState {
    Created,
    PolicyHold,
    AwaitingApproval,
    Approved,
    Broadcast,
    Failed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Withdrawal {
    pub withdrawal_id: u64,
    pub account_id: u64,
    pub asset: String,
    pub amount: Decimal,
    pub fee: Decimal,
    pub destination: String,
    pub memo: Option<String>,
    pub state: WithdrawalState,
    pub created_at: u64,
    /// Distinct admin approvers (dual control above threshold, FR-W3).
    pub approvals: Vec<String>,
    /// On-chain transaction hash once broadcast.
    pub tx_hash: Option<String>,
    /// Idempotency key from the client (FR-W8).
    pub idem: String,
}

// ---------------------------------------------------------------------
// Audit (FR-M3, FR-L6)
// ---------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditEvent {
    pub audit_id: u64,
    pub ts: u64,
    pub actor: String,
    pub action: String,
    pub subject: String,
    pub before: Option<serde_json::Value>,
    pub after: Option<serde_json::Value>,
    pub reason: Option<String>,
}

// ---------------------------------------------------------------------
// Kill switches (FR-M2)
// ---------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KillSwitchState {
    pub trade_global: bool,
    pub withdrawals: bool,
    pub onboarding: bool,
    /// Per-market halts, keyed by market id.
    pub markets: std::collections::HashMap<String, bool>,
}

impl Default for KillSwitchState {
    fn default() -> Self {
        KillSwitchState {
            trade_global: false,
            withdrawals: false,
            onboarding: false,
            markets: std::collections::HashMap::new(),
        }
    }
}

// ---------------------------------------------------------------------
// Jurisdiction gating (FR-A7): configuration, not code
// ---------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JurisdictionRule {
    pub country: String,
    /// block_onboarding | block_trading | report_only
    pub level: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct JurisdictionTable {
    pub rules: Vec<JurisdictionRule>,
}

impl JurisdictionTable {
    pub fn level_for(&self, country: &str) -> Option<&str> {
        self.rules
            .iter()
            .find(|r| r.country.eq_ignore_ascii_case(country))
            .map(|r| r.level.as_str())
    }
}
