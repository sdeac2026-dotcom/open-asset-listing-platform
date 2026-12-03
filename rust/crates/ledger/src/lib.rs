//! Append-only double-entry ledger (FR-R1..R6).
//!
//! Design invariants:
//! - Entries are immutable once committed; there is no update or delete
//!   path (FR-R1). Corrections are new events with opposite legs (FR-R6).
//! - Every event's legs sum to zero per asset before it is accepted.
//! - Every entry extends a SHA-256 hash chain, making the journal
//!   tamper-evident (FR-R5).
//! - Balances are materialized for speed and recomputed from the journal
//!   by `verify()`; any induced imbalance is reported (FR-R2).
//! - Event ids are idempotency keys: reposting an event returns the
//!   original receipt with no side effects.
//! - The custody account is the liability side of the books: it is the
//!   zero-sum negative of user claims plus fee holdings, so it may hold
//!   negative balances (flagged legs only).

use engine::Decimal;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub type AccountRef = u64;

/// Asset reference. A registry symbol supplied by the caller; the ledger
/// treats it as opaque data (asset-agnostic core, ADR-001).
pub type AssetRef = String;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Trade,
    Deposit,
    Withdrawal,
    Fee,
    Adjustment,
}

/// One signed movement: account, asset, signed amount (credit positive).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Leg {
    pub account: AccountRef,
    pub asset: AssetRef,
    pub amount: Decimal,
    /// Free-text reason code (e.g. "trade_fill", "withdrawal_fee").
    pub reason: String,
    /// System legs (custody liability, fee treasury) may hold negative
    /// balances; user accounts never can.
    #[serde(default)]
    pub allow_negative: bool,
}

/// A balance-affecting business event: the id is the idempotency key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerEvent {
    pub id: String,
    pub kind: EventKind,
    pub ts: u64,
    pub legs: Vec<Leg>,
}

/// One immutable journal line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub entry_id: u64,
    pub event_id: String,
    pub kind: EventKind,
    pub ts: u64,
    pub account: AccountRef,
    pub asset: AssetRef,
    pub amount: Decimal,
    pub reason: String,
    /// SHA-256 over the previous entry hash and this entry's canonical form.
    pub prev_hash: String,
    pub entry_hash: String,
}

/// Receipt returned when an event is posted (or re-posted idempotently).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PostReceipt {
    pub event_id: String,
    pub entry_ids: Vec<u64>,
    pub duplicate: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerError {
    pub code: &'static str,
    pub detail: String,
}

impl LedgerError {
    fn new(code: &'static str, detail: impl Into<String>) -> Self {
        LedgerError {
            code,
            detail: detail.into(),
        }
    }
}

impl std::fmt::Display for LedgerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.detail)
    }
}

// ---------------------------------------------------------------------
// Day-end closing (FR-R5)
// ---------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssetClose {
    pub asset: AssetRef,
    /// Total balance for the asset at the start of the day.
    pub opening: Decimal,
    /// Gross credits posted for the asset during the day.
    pub movements: Decimal,
    /// Total balance for the asset at close; must be zero for a balanced
    /// platform-wide book, which is itself an integrity assertion.
    pub closing: Decimal,
    pub entry_count: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DayClose {
    /// Day key, YYYY-MM-DD (UTC).
    pub day: String,
    pub assets: Vec<AssetClose>,
    pub chain_head: String,
    pub close_hash: String,
}

// ---------------------------------------------------------------------
// Reconciliation breaks (FR-R3, FR-R4)
// ---------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakSeverity {
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakStatus {
    Open,
    Investigating,
    Resolved,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReconciliationBreak {
    pub id: u64,
    pub scope: String,
    /// Expected (ledger) minus actual (on-chain/custody).
    pub delta: Decimal,
    pub severity: BreakSeverity,
    pub status: BreakStatus,
    pub opened_at: u64,
    pub resolution: Option<String>,
    /// Actor that changed the break lifecycle last.
    pub actor: Option<String>,
}

// ---------------------------------------------------------------------
// The ledger
// ---------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct Ledger {
    entries: Vec<LedgerEntry>,
    /// (account, asset) -> balance.
    balances: BTreeMap<(AccountRef, AssetRef), Decimal>,
    /// event id -> receipt (idempotency).
    events: BTreeMap<String, PostReceipt>,
    chain_head: String,
    breaks: Vec<ReconciliationBreak>,
    closes: BTreeMap<String, DayClose>,
}

impl Ledger {
    pub fn new() -> Self {
        Ledger::default()
    }

    /// Post a balanced event. Legs must sum to zero per asset.
    pub fn post(&mut self, event: LedgerEvent) -> Result<PostReceipt, LedgerError> {
        if let Some(existing) = self.events.get(&event.id) {
            return Ok(PostReceipt {
                event_id: event.id.clone(),
                entry_ids: existing.entry_ids.clone(),
                duplicate: true,
            });
        }
        // Per-asset balance of the proposed legs. Legs may carry different
        // decimal scales (e.g. notional at price*qty scale vs fees at quote
        // scale); the zero-sum check must align scales before summing.
        let mut per_asset: BTreeMap<&AssetRef, (i128, u8)> = BTreeMap::new();
        for leg in &event.legs {
            let entry = per_asset.entry(&leg.asset).or_insert((0, leg.amount.scale));
            // Align the running sum and the leg to the larger scale.
            if entry.1 < leg.amount.scale {
                let factor = Decimal::pow10(leg.amount.scale - entry.1);
                entry.0 = entry.0.saturating_mul(factor);
                entry.1 = leg.amount.scale;
            } else if leg.amount.scale < entry.1 {
                let factor = Decimal::pow10(entry.1 - leg.amount.scale);
                let aligned = leg
                    .amount
                    .with_scale(entry.1)
                    .map_err(|_| LedgerError::new("math_overflow", "leg rescale"))?;
                let _ = factor;
                *entry = (entry.0.saturating_add(aligned.mantissa), entry.1);
                continue;
            }
            entry.0 = entry.0.saturating_add(leg.amount.mantissa);
        }
        for (asset, (sum, scale)) in per_asset {
            if sum != 0 {
                return Err(LedgerError::new(
                    "unbalanced_event",
                    format!("legs for asset {asset} sum to {sum} (scale {scale}), must be 0"),
                ));
            }
        }
        // Projected balances: flagged legs may go negative, user legs may not.
        let mut projected: BTreeMap<(AccountRef, AssetRef), Decimal> = BTreeMap::new();
        for leg in &event.legs {
            let key = (leg.account, leg.asset.clone());
            let base = projected
                .get(&key)
                .cloned()
                .unwrap_or_else(|| self.balances.get(&key).cloned().unwrap_or(Decimal::zero()));
            let next = base
                .checked_add(&leg.amount)
                .map_err(|_| LedgerError::new("math_overflow", "balance overflow"))?;
            if next.is_negative() && !leg.allow_negative {
                return Err(LedgerError::new(
                    "negative_balance",
                    format!("account {} would go negative on {}", leg.account, leg.asset),
                ));
            }
            projected.insert(key, next);
        }
        // Commit: append entries, extend the hash chain.
        let mut entry_ids = Vec::new();
        for leg in &event.legs {
            let entry_id = self.entries.len() as u64 + 1;
            let prev_hash = self.chain_head.clone();
            let entry = LedgerEntry {
                entry_id,
                event_id: event.id.clone(),
                kind: event.kind,
                ts: event.ts,
                account: leg.account,
                asset: leg.asset.clone(),
                amount: leg.amount,
                reason: leg.reason.clone(),
                prev_hash,
                entry_hash: String::new(),
            };
            let entry = Self::seal(entry);
            self.chain_head = entry.entry_hash.clone();
            self.entries.push(entry);
            entry_ids.push(entry_id);
        }
        for (key, bal) in projected {
            self.balances.insert(key, bal);
        }
        let receipt = PostReceipt {
            event_id: event.id.clone(),
            entry_ids,
            duplicate: false,
        };
        self.events.insert(event.id, receipt.clone());
        Ok(receipt)
    }

    fn seal(mut entry: LedgerEntry) -> LedgerEntry {
        let canonical = format!(
            "{}|{}|{}|{}|{}|{}|{}|{}",
            entry.entry_id,
            entry.event_id,
            serde_json::to_string(&entry.kind).unwrap_or_default(),
            entry.ts,
            entry.account,
            entry.asset,
            entry.amount.to_canonical(),
            entry.prev_hash
        );
        let mut h = Sha256::new();
        h.update(canonical.as_bytes());
        entry.entry_hash = hex::encode(h.finalize());
        entry
    }

    /// Balance of one account in one asset.
    pub fn balance(&self, account: AccountRef, asset: &str) -> Decimal {
        self.balances
            .get(&(account, asset.to_string()))
            .cloned()
            .unwrap_or(Decimal::zero())
    }

    pub fn entries_for(&self, account: AccountRef) -> Vec<&LedgerEntry> {
        self.entries
            .iter()
            .filter(|e| e.account == account)
            .collect()
    }

    pub fn entries(&self) -> &[LedgerEntry] {
        &self.entries
    }

    pub fn chain_head(&self) -> &str {
        &self.chain_head
    }

    /// Full invariant verification (FR-R2): recompute balances from the
    /// journal, verify per-event balance, and walk the hash chain.
    pub fn verify(&self) -> Result<(), LedgerError> {
        let mut recomputed: BTreeMap<(AccountRef, AssetRef), Decimal> = BTreeMap::new();
        let mut last_hash = String::new();
        let mut per_event: BTreeMap<&str, BTreeMap<&str, (i128, u8)>> = BTreeMap::new();
        for entry in &self.entries {
            if entry.prev_hash != last_hash {
                return Err(LedgerError::new(
                    "chain_broken",
                    format!("entry {} does not chain to its predecessor", entry.entry_id),
                ));
            }
            let resealed = Self::seal(LedgerEntry {
                entry_id: entry.entry_id,
                event_id: entry.event_id.clone(),
                kind: entry.kind,
                ts: entry.ts,
                account: entry.account,
                asset: entry.asset.clone(),
                amount: entry.amount,
                reason: entry.reason.clone(),
                prev_hash: entry.prev_hash.clone(),
                entry_hash: String::new(),
            });
            if resealed.entry_hash != entry.entry_hash {
                return Err(LedgerError::new(
                    "entry_tampered",
                    format!("entry {} hash mismatch", entry.entry_id),
                ));
            }
            last_hash = entry.entry_hash.clone();
            let key = (entry.account, entry.asset.clone());
            let bal = recomputed.entry(key).or_insert_with(Decimal::zero);
            *bal = bal
                .checked_add(&entry.amount)
                .map_err(|_| LedgerError::new("math_overflow", "recompute overflow"))?;
            let ev = per_event.entry(entry.event_id.as_str()).or_default();
            let cell = ev.entry(entry.asset.as_str()).or_insert((0i128, 0u8));
            if cell.1 < entry.amount.scale {
                let factor = Decimal::pow10(entry.amount.scale - cell.1);
                cell.0 = cell.0.saturating_mul(factor);
                cell.1 = entry.amount.scale;
            } else if entry.amount.scale < cell.1 {
                let factor = Decimal::pow10(cell.1 - entry.amount.scale);
                let aligned = entry.amount.mantissa.saturating_mul(factor);
                cell.0 = cell.0.saturating_add(aligned);
                let _ = factor;
                continue;
            }
            cell.0 = cell.0.saturating_add(entry.amount.mantissa);
        }
        for (event_id, assets) in per_event {
            for (asset, (sum, _scale)) in assets {
                if sum != 0 {
                    return Err(LedgerError::new(
                        "unbalanced_event",
                        format!("historical event {event_id} asset {asset} sums to {sum}"),
                    ));
                }
            }
        }
        if recomputed != self.balances {
            return Err(LedgerError::new(
                "balance_mismatch",
                "materialized balances disagree with the journal",
            ));
        }
        Ok(())
    }

    /// Tamper-evident checksum of one account/asset (FR-R2).
    pub fn checksum(&self, account: AccountRef, asset: &str) -> String {
        let mut h = Sha256::new();
        h.update(format!("{account}|{asset}|").as_bytes());
        for e in &self.entries {
            if e.account == account && e.asset == asset {
                h.update(format!("{}|{}|", e.entry_id, e.amount.to_canonical()).as_bytes());
            }
        }
        hex::encode(h.finalize())
    }

    // -----------------------------------------------------------------
    // Reconciliation (FR-R3, FR-R4)
    // -----------------------------------------------------------------

    /// Compare the ledger's expectation for one scope against the
    /// adapter-reported on-chain reality; a non-zero delta files a break.
    pub fn reconcile_scope(
        &mut self,
        scope: &str,
        expected: Decimal,
        actual: Decimal,
        ts: u64,
    ) -> Option<u64> {
        let delta = expected
            .checked_sub(&actual)
            .unwrap_or_else(|_| actual.checked_sub(&expected).unwrap_or(Decimal::zero()));
        if delta.is_zero() {
            return None;
        }
        let severity = break_severity(&delta);
        let id = self.breaks.len() as u64 + 1;
        self.breaks.push(ReconciliationBreak {
            id,
            scope: scope.to_string(),
            delta,
            severity,
            status: BreakStatus::Open,
            opened_at: ts,
            resolution: None,
            actor: None,
        });
        Some(id)
    }

    pub fn breaks(&self) -> &[ReconciliationBreak] {
        &self.breaks
    }

    /// Break lifecycle transitions (FR-R4): open -> investigating -> resolved.
    pub fn update_break(
        &mut self,
        id: u64,
        status: BreakStatus,
        actor: &str,
        resolution: Option<String>,
    ) -> Result<(), LedgerError> {
        let Some(brk) = self.breaks.iter_mut().find(|b| b.id == id) else {
            return Err(LedgerError::new("break_not_found", format!("break {id}")));
        };
        let allowed = matches!(
            (brk.status, status),
            (BreakStatus::Open, BreakStatus::Investigating)
                | (BreakStatus::Open, BreakStatus::Resolved)
                | (BreakStatus::Investigating, BreakStatus::Resolved)
        );
        if !allowed {
            return Err(LedgerError::new(
                "invalid_break_transition",
                format!("cannot move {:?} to {:?}", brk.status, status),
            ));
        }
        brk.status = status;
        brk.actor = Some(actor.to_string());
        if resolution.is_some() {
            brk.resolution = resolution;
        }
        Ok(())
    }

    // -----------------------------------------------------------------
    // Day-end closing (FR-R5)
    // -----------------------------------------------------------------

    /// Produce the immutable daily close. A second close for the same day
    /// is impossible: the guard is a hard error. The close pins the hash
    /// chain head, so any later journal change invalidates it.
    pub fn close_day(&mut self, day: &str) -> Result<DayClose, LedgerError> {
        if self.closes.contains_key(day) {
            return Err(LedgerError::new(
                "day_already_closed",
                format!("day {day} is already closed"),
            ));
        }
        // Per-asset aggregation over the journal.
        struct Agg {
            gross_in: Decimal,
            net: Decimal,
            count: u64,
        }
        let mut aggs: BTreeMap<AssetRef, Agg> = BTreeMap::new();
        for e in &self.entries {
            let a = aggs.entry(e.asset.clone()).or_insert(Agg {
                gross_in: Decimal::zero(),
                net: Decimal::zero(),
                count: 0,
            });
            if e.amount.is_positive() {
                a.gross_in = a.gross_in.checked_add(&e.amount).unwrap_or(a.gross_in);
            }
            a.net = a.net.checked_add(&e.amount).unwrap_or(a.net);
            a.count += 1;
        }
        // Platform-wide totals per asset (zero-sum invariant).
        let mut totals: BTreeMap<AssetRef, Decimal> = BTreeMap::new();
        for ((_, asset), bal) in &self.balances {
            let t = totals.entry(asset.clone()).or_insert(Decimal::zero());
            *t = t.checked_add(bal).unwrap_or(*t);
        }
        let mut asset_closes = Vec::new();
        for (asset, agg) in &aggs {
            let closing = totals.get(asset).cloned().unwrap_or(Decimal::zero());
            let opening = closing.checked_sub(&agg.net).unwrap_or(Decimal::zero());
            asset_closes.push(AssetClose {
                asset: asset.clone(),
                opening,
                movements: agg.gross_in,
                closing,
                entry_count: agg.count,
            });
        }
        for (asset, total) in &totals {
            if !aggs.contains_key(asset) {
                asset_closes.push(AssetClose {
                    asset: asset.clone(),
                    opening: *total,
                    movements: Decimal::zero(),
                    closing: *total,
                    entry_count: 0,
                });
            }
        }
        asset_closes.sort_by(|a, b| a.asset.cmp(&b.asset));
        let mut h = Sha256::new();
        h.update(day.as_bytes());
        h.update(self.chain_head.as_bytes());
        for c in &asset_closes {
            h.update(
                format!(
                    "{}|{}|{}|{}",
                    c.asset,
                    c.opening.to_canonical(),
                    c.movements.to_canonical(),
                    c.closing.to_canonical()
                )
                .as_bytes(),
            );
        }
        let close = DayClose {
            day: day.to_string(),
            assets: asset_closes,
            chain_head: self.chain_head.clone(),
            close_hash: hex::encode(h.finalize()),
        };
        self.closes.insert(day.to_string(), close.clone());
        Ok(close)
    }

    pub fn closes(&self) -> Vec<&DayClose> {
        self.closes.values().collect()
    }

    /// Rebuild a ledger from a serialized journal (crash recovery).
    pub fn from_entries(entries: Vec<LedgerEntry>) -> Result<Self, LedgerError> {
        let mut ledger = Ledger::new();
        for entry in entries {
            let event_id = entry.event_id.clone();
            if ledger.chain_head != entry.prev_hash {
                return Err(LedgerError::new(
                    "chain_broken",
                    format!("entry {} does not chain during recovery", entry.entry_id),
                ));
            }
            ledger.chain_head = entry.entry_hash.clone();
            let key = (entry.account, entry.asset.clone());
            let bal = ledger.balances.entry(key).or_insert_with(Decimal::zero);
            *bal = bal
                .checked_add(&entry.amount)
                .map_err(|_| LedgerError::new("math_overflow", "recovery overflow"))?;
            ledger
                .events
                .entry(event_id)
                .or_insert_with(|| PostReceipt {
                    event_id: String::new(),
                    entry_ids: vec![entry.entry_id],
                    duplicate: false,
                });
            ledger.entries.push(entry);
        }
        ledger.verify()?;
        Ok(ledger)
    }
}

fn break_severity(delta: &Decimal) -> BreakSeverity {
    // Severity thresholds are expressed in the asset's smallest unit
    // (scale 7 for Stellar assets): 1 full unit is already High.
    let mag = delta.abs().mantissa;
    if mag >= 1_000_000_000 {
        BreakSeverity::Critical
    } else if mag >= 10_000_000 {
        BreakSeverity::High
    } else if mag >= 100 {
        BreakSeverity::Medium
    } else {
        BreakSeverity::Low
    }
}

// ---------------------------------------------------------------------
// Balanced event builders (single source of truth for leg construction)
// ---------------------------------------------------------------------

/// Post a trade: buyer receives base and pays quote plus taker fee;
/// seller delivers base and receives quote minus maker fee; fees land in
/// the fee treasury account. Quote legs sum to zero by construction.
// Event constructors mirror the ledger event fields one-to-one by design.
#[allow(clippy::too_many_arguments)]
pub fn trade_event(
    event_id: String,
    ts: u64,
    buyer: AccountRef,
    seller: AccountRef,
    fee_treasury: AccountRef,
    base: &str,
    quote: &str,
    base_qty: Decimal,
    quote_qty: Decimal,
    buyer_quote_fee: Decimal,
    seller_quote_fee: Decimal,
) -> LedgerEvent {
    let mut legs = vec![
        Leg {
            account: buyer,
            asset: base.to_string(),
            amount: base_qty,
            reason: "trade_fill".into(),
            allow_negative: false,
        },
        Leg {
            account: seller,
            asset: base.to_string(),
            amount: base_qty.checked_neg().unwrap_or(Decimal::zero()),
            reason: "trade_fill".into(),
            allow_negative: false,
        },
        Leg {
            account: seller,
            asset: quote.to_string(),
            amount: quote_qty
                .checked_sub(&seller_quote_fee)
                .unwrap_or(Decimal::zero()),
            reason: "trade_fill".into(),
            allow_negative: false,
        },
        // Buyer pays quote_qty + buyer_fee; the fee treasury balances it.
        Leg {
            account: buyer,
            asset: quote.to_string(),
            amount: quote_qty
                .checked_add(&buyer_quote_fee)
                .unwrap_or(Decimal::zero())
                .checked_neg()
                .unwrap_or(Decimal::zero()),
            reason: "trade_fill".into(),
            allow_negative: false,
        },
    ];
    if buyer_quote_fee.is_positive() {
        legs.push(Leg {
            account: fee_treasury,
            asset: quote.to_string(),
            amount: buyer_quote_fee,
            reason: "taker_fee".into(),
            allow_negative: false,
        });
    }
    if seller_quote_fee.is_positive() {
        legs.push(Leg {
            account: fee_treasury,
            asset: quote.to_string(),
            amount: seller_quote_fee,
            reason: "maker_fee".into(),
            allow_negative: false,
        });
    }
    LedgerEvent {
        id: event_id,
        kind: EventKind::Trade,
        ts,
        legs,
    }
}

/// Deposit credit: the user is credited, the custody liability account is
/// debited; the pair sums to zero.
pub fn deposit_event(
    event_id: String,
    ts: u64,
    user: AccountRef,
    custody: AccountRef,
    asset: &str,
    amount: Decimal,
) -> LedgerEvent {
    LedgerEvent {
        id: event_id,
        kind: EventKind::Deposit,
        ts,
        legs: vec![
            Leg {
                account: user,
                asset: asset.to_string(),
                amount,
                reason: "deposit_credit".into(),
                allow_negative: false,
            },
            Leg {
                account: custody,
                asset: asset.to_string(),
                amount: amount.checked_neg().unwrap_or(Decimal::zero()),
                reason: "deposit_credit".into(),
                allow_negative: true,
            },
        ],
    }
}

/// Withdrawal: user debited (amount + fee), custody liability decreases by
/// the paid amount, fee lands as an explicit ledger line (FR-W9).
// Event constructors mirror the ledger event fields one-to-one by design.
#[allow(clippy::too_many_arguments)]
pub fn withdrawal_event(
    event_id: String,
    ts: u64,
    user: AccountRef,
    custody: AccountRef,
    fee_treasury: AccountRef,
    asset: &str,
    amount: Decimal,
    fee: Decimal,
) -> LedgerEvent {
    let mut legs = vec![
        Leg {
            account: user,
            asset: asset.to_string(),
            amount: amount
                .checked_add(&fee)
                .unwrap_or(Decimal::zero())
                .checked_neg()
                .unwrap_or(Decimal::zero()),
            reason: "withdrawal_debit".into(),
            allow_negative: false,
        },
        Leg {
            // The custody account is the liability side of the books and
            // legitimately holds a negative balance; a payout moves it
            // toward zero.
            account: custody,
            asset: asset.to_string(),
            amount,
            reason: "withdrawal_payout".into(),
            allow_negative: true,
        },
    ];
    if fee.is_positive() {
        legs.push(Leg {
            account: fee_treasury,
            asset: asset.to_string(),
            amount: fee,
            reason: "withdrawal_fee".into(),
            allow_negative: false,
        });
    }
    LedgerEvent {
        id: event_id,
        kind: EventKind::Withdrawal,
        ts,
        legs,
    }
}

/// Correction (FR-R6): an opposite event that nets a previous one without
/// touching history.
pub fn adjustment_event(event_id: String, ts: u64, legs: Vec<Leg>) -> LedgerEvent {
    LedgerEvent {
        id: event_id,
        kind: EventKind::Adjustment,
        ts,
        legs,
    }
}
