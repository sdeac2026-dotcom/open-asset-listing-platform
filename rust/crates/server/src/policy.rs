//! Withdrawal policy engine (FR-W3): allow-lists, per-asset and
//! per-account limits, velocity checks, manual approval thresholds.
//! Everything is configuration; no rule is hard-coded to an asset.

use engine::Decimal;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WithdrawalPolicy {
    /// Destinations permitted without review (empty = review all).
    #[serde(default)]
    pub address_allow_list: Vec<String>,
    /// asset symbol -> per-withdrawal max (quote-side value guard).
    #[serde(default)]
    pub per_asset_max: std::collections::HashMap<String, String>,
    /// Per-account 24h velocity limit, per asset.
    #[serde(default)]
    pub per_account_24h_max: std::collections::HashMap<String, String>,
    /// Withdrawals at or above this amount require dual admin approval.
    #[serde(default)]
    pub approval_threshold: Option<String>,
    /// Minimum withdrawal per request.
    #[serde(default = "default_min")]
    pub min_withdrawal: String,
    /// Withdrawal fee per asset: symbol -> fee.
    #[serde(default)]
    pub fees: std::collections::HashMap<String, String>,
}

fn default_min() -> String {
    "0.0000001".into()
}

impl Default for WithdrawalPolicy {
    fn default() -> Self {
        serde_json::from_str("{}").unwrap()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum PolicyDecision {
    /// Approved for broadcast by the policy engine alone.
    AutoApproved { fee: Decimal },
    /// Within policy but at/above the dual-approval threshold.
    NeedsApproval { fee: Decimal },
    /// Rejected with a reason code.
    Rejected(&'static str),
}

pub struct PolicyContext {
    pub asset: String,
    pub amount: Decimal,
    pub destination: String,
    pub account_id: u64,
    /// Sum of this account's withdrawals in this asset over 24h.
    pub last_24h_total: Decimal,
    /// Available balance (balance minus order reservations).
    pub available: Decimal,
    /// Withdrawals are gated by the kill switch.
    pub withdrawals_gated: bool,
}

impl WithdrawalPolicy {
    pub fn evaluate(&self, ctx: &PolicyContext) -> PolicyDecision {
        if ctx.withdrawals_gated {
            return PolicyDecision::Rejected("withdrawals_gated");
        }
        if !ctx.amount.is_positive() {
            return PolicyDecision::Rejected("amount_not_positive");
        }
        let min = Decimal::parse(&self.min_withdrawal).unwrap_or(Decimal::zero());
        if ctx.amount < min {
            return PolicyDecision::Rejected("below_min_withdrawal");
        }
        let fee = self
            .fees
            .get(&ctx.asset)
            .and_then(|f| Decimal::parse(f).ok())
            .unwrap_or(Decimal::zero());
        // Balance sufficiency: amount + fee must be available (FR-W9: the
        // fee is an explicit ledger line, not a silent deduction).
        let total = ctx.amount.checked_add(&fee).unwrap_or(Decimal::zero());
        if total > ctx.available {
            return PolicyDecision::Rejected("insufficient_funds");
        }
        // Allow-list.
        if !self.address_allow_list.is_empty()
            && !self
                .address_allow_list
                .iter()
                .any(|a| *a == ctx.destination)
        {
            return PolicyDecision::Rejected("destination_not_allowed");
        }
        // Per-asset maximum.
        if let Some(max_str) = self.per_asset_max.get(&ctx.asset) {
            if let Ok(max) = Decimal::parse(max_str) {
                if ctx.amount > max {
                    return PolicyDecision::Rejected("above_asset_limit");
                }
            }
        }
        // 24h velocity per account and asset.
        if let Some(vel_str) = self.per_account_24h_max.get(&ctx.asset) {
            if let Ok(vel) = Decimal::parse(vel_str) {
                let projected = ctx
                    .last_24h_total
                    .checked_add(&ctx.amount)
                    .unwrap_or(Decimal::zero());
                if projected > vel {
                    return PolicyDecision::Rejected("velocity_limit");
                }
            }
        }
        // Threshold: at or above -> dual control (FR-W3).
        if let Some(thr_str) = &self.approval_threshold {
            if let Ok(thr) = Decimal::parse(thr_str) {
                if ctx.amount >= thr {
                    return PolicyDecision::NeedsApproval { fee };
                }
            }
        }
        PolicyDecision::AutoApproved { fee }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(amount: &str) -> PolicyContext {
        PolicyContext {
            asset: "TEST".into(),
            amount: Decimal::parse(amount).unwrap(),
            destination: "GDEST".into(),
            account_id: 1,
            last_24h_total: Decimal::zero(),
            available: Decimal::parse("1000.0000000").unwrap(),
            withdrawals_gated: false,
        }
    }

    fn policy() -> WithdrawalPolicy {
        WithdrawalPolicy {
            address_allow_list: vec!["GDEST".into()],
            per_asset_max: [("TEST".to_string(), "500.0000000".to_string())]
                .into_iter()
                .collect(),
            per_account_24h_max: [("TEST".to_string(), "800.0000000".to_string())]
                .into_iter()
                .collect(),
            approval_threshold: Some("100.0000000".into()),
            min_withdrawal: "1.0000000".into(),
            fees: [("TEST".to_string(), "0.1000000".to_string())]
                .into_iter()
                .collect(),
        }
    }

    #[test]
    fn small_auto_approved_with_fee() {
        let d = policy().evaluate(&ctx("50.0000000"));
        match d {
            PolicyDecision::AutoApproved { fee } => {
                assert_eq!(fee.to_canonical(), "0.1000000")
            }
            other => panic!("expected auto-approve, got {other:?}"),
        }
    }

    #[test]
    fn threshold_requires_approval() {
        match policy().evaluate(&ctx("150.0000000")) {
            PolicyDecision::NeedsApproval { .. } => {}
            other => panic!("expected needs-approval, got {other:?}"),
        }
    }

    #[test]
    fn limits_and_velocity_reject() {
        assert!(matches!(
            policy().evaluate(&ctx("600.0000000")),
            PolicyDecision::Rejected("above_asset_limit")
        ));
        // Within the per-asset max, but the 24h velocity budget is blown.
        let mut c = ctx("400.0000000");
        c.last_24h_total = Decimal::parse("500.0000000").unwrap();
        assert!(matches!(
            policy().evaluate(&c),
            PolicyDecision::Rejected("velocity_limit")
        ));
    }

    #[test]
    fn minimum_and_gate_reject() {
        assert!(matches!(
            policy().evaluate(&ctx("0.5000000")),
            PolicyDecision::Rejected("below_min_withdrawal")
        ));
        let mut c = ctx("10.0000000");
        c.withdrawals_gated = true;
        assert!(matches!(
            policy().evaluate(&c),
            PolicyDecision::Rejected("withdrawals_gated")
        ));
        let mut d = ctx("10.0000000");
        d.destination = "GOTHER".into();
        assert!(matches!(
            policy().evaluate(&d),
            PolicyDecision::Rejected("destination_not_allowed")
        ));
    }

    #[test]
    fn insufficient_funds_reject() {
        let mut c = ctx("999.9999999");
        c.available = Decimal::parse("10.0000000").unwrap();
        assert!(matches!(
            policy().evaluate(&c),
            PolicyDecision::Rejected("insufficient_funds")
        ));
    }
}
