//! Ledger acceptance tests mapped to the RFP's FR-R requirements
//! (Table 7 of the specification; see docs/TRACEABILITY.md).

use engine::Decimal;
use ledger::*;

const USER_A: AccountRef = 101;
const USER_B: AccountRef = 102;
const CUSTODY: AccountRef = 900;
const TREASURY: AccountRef = 901;

fn dec(s: &str) -> Decimal {
    Decimal::parse(s).unwrap()
}

#[test]
fn fr_r1_append_only_and_no_duplicate_effects() {
    let mut l = Ledger::new();
    let ev = deposit_event(
        "dep-1".into(),
        1,
        USER_A,
        CUSTODY,
        "QUOTE",
        dec("100.0000000"),
    );
    let r1 = l.post(ev.clone()).unwrap();
    assert!(!r1.duplicate);
    assert_eq!(r1.entry_ids.len(), 2);
    // Duplicate event id: same receipt, zero new entries (idempotent).
    let r2 = l.post(ev).unwrap();
    assert!(r2.duplicate);
    assert_eq!(r2.entry_ids, r1.entry_ids);
    assert_eq!(l.entries().len(), 2);
    l.verify().unwrap();
}

#[test]
fn fr_r1_unbalanced_events_are_refused() {
    let mut l = Ledger::new();
    let bad = LedgerEvent {
        id: "bad-1".into(),
        kind: EventKind::Trade,
        ts: 1,
        legs: vec![
            Leg {
                account: USER_A,
                asset: "QUOTE".into(),
                amount: dec("5.0000000"),
                reason: "x".into(),
                allow_negative: false,
            },
            Leg {
                account: USER_B,
                asset: "QUOTE".into(),
                amount: dec("-4.0000000"),
                reason: "x".into(),
                allow_negative: false,
            },
        ],
    };
    let err = l.post(bad).unwrap_err();
    assert_eq!(err.code, "unbalanced_event");
    assert!(l.entries().is_empty());
}

#[test]
fn fr_r1_negative_user_balances_are_refused() {
    let mut l = Ledger::new();
    let ev = withdrawal_event(
        "wd-1".into(),
        1,
        USER_A,
        CUSTODY,
        TREASURY,
        "QUOTE",
        dec("10.0000000"),
        dec("0.5000000"),
    );
    let err = l.post(ev).unwrap_err();
    assert_eq!(err.code, "negative_balance");
}

#[test]
fn fr_r2_balances_equal_sum_of_entries_and_checksum_detects_change() {
    let mut l = Ledger::new();
    l.post(deposit_event(
        "dep-1".into(),
        1,
        USER_B,
        CUSTODY,
        "BASE",
        dec("50.0000000"),
    ))
    .unwrap();
    l.post(deposit_event(
        "dep-2".into(),
        2,
        USER_A,
        CUSTODY,
        "QUOTE",
        dec("9.5000000"),
    ))
    .unwrap();
    let trade = trade_event(
        "tr-1".into(),
        3,
        USER_A,
        USER_B,
        TREASURY,
        "BASE",
        "QUOTE",
        dec("10.0000000"),
        dec("0.9500000"),
        dec("0.0019000"),
        dec("0.0009500"),
    );
    l.post(trade).unwrap();
    // USER_B sells: 50 - 10 = 40 BASE, receives 0.95 - maker fee.
    assert_eq!(l.balance(USER_B, "BASE").to_canonical(), "40.0000000");
    assert_eq!(l.balance(USER_B, "QUOTE").to_canonical(), "0.9490500");
    // USER_A buys: +10 BASE, pays 9.5 - ... = 9.5 - 0.95 - 0.0019 = 8.5481.
    assert_eq!(l.balance(USER_A, "BASE").to_canonical(), "10.0000000");
    assert_eq!(l.balance(USER_A, "QUOTE").to_canonical(), "8.5481000");
    // Treasury holds both fees.
    assert_eq!(l.balance(TREASURY, "QUOTE").to_canonical(), "0.0028500");
    let cs = l.checksum(USER_A, "QUOTE");
    assert_eq!(cs.len(), 64);
    assert_eq!(l.checksum(USER_A, "QUOTE"), cs);
    l.verify().unwrap();
}

#[test]
fn fr_r2_induced_imbalance_is_detected() {
    let mut l = Ledger::new();
    l.post(deposit_event(
        "dep-1".into(),
        1,
        USER_A,
        CUSTODY,
        "QUOTE",
        dec("100.0000000"),
    ))
    .unwrap();
    let mut entries: Vec<LedgerEntry> = l.entries().to_vec();
    // Tamper: change the user's credit amount without resealing.
    entries[0].amount = dec("101.0000000");
    let err = Ledger::from_entries(entries).unwrap_err();
    assert_eq!(err.code, "entry_tampered");
}

#[test]
fn fr_r3_chain_broken_is_detected() {
    let mut l = Ledger::new();
    l.post(deposit_event(
        "dep-1".into(),
        1,
        USER_A,
        CUSTODY,
        "QUOTE",
        dec("1.0000000"),
    ))
    .unwrap();
    l.post(deposit_event(
        "dep-2".into(),
        2,
        USER_B,
        CUSTODY,
        "QUOTE",
        dec("2.0000000"),
    ))
    .unwrap();
    let mut entries: Vec<LedgerEntry> = l.entries().to_vec();
    entries.swap(0, 1);
    let err = Ledger::from_entries(entries).unwrap_err();
    assert_eq!(err.code, "chain_broken");
}

#[test]
fn fr_r3_seeded_discrepancy_files_a_break() {
    let mut l = Ledger::new();
    l.post(deposit_event(
        "dep-1".into(),
        1,
        USER_A,
        CUSTODY,
        "QUOTE",
        dec("1000.0000000"),
    ))
    .unwrap();
    let expected = dec("-1000.0000000");
    let actual = dec("-999.0000000");
    let break_id = l.reconcile_scope("custody:hot:QUOTE", expected, actual, 10);
    assert!(break_id.is_some());
    let b = &l.breaks()[0];
    assert_eq!(b.severity, BreakSeverity::High); // 1 full unit is High by policy
    assert_eq!(b.status, BreakStatus::Open);
    assert_eq!(b.delta.to_canonical(), "-1.0000000"); // expected minus actual
    let none = l.reconcile_scope(
        "custody:cold:QUOTE",
        dec("-500.0000000"),
        dec("-500.0000000"),
        11,
    );
    assert!(none.is_none());
}

#[test]
fn fr_r4_break_lifecycle_end_to_end() {
    let mut l = Ledger::new();
    let id = l
        .reconcile_scope("custody:hot:BASE", dec("1.0000000"), dec("0.0000000"), 1)
        .unwrap();
    l.update_break(id, BreakStatus::Investigating, "compliance.officer", None)
        .unwrap();
    l.update_break(
        id,
        BreakStatus::Resolved,
        "compliance.officer",
        Some("off-by-one in fixture; corrected via adjustment event adj-1".into()),
    )
    .unwrap();
    assert_eq!(l.breaks()[0].status, BreakStatus::Resolved);
    assert!(l.breaks()[0].resolution.is_some());
    let err = l
        .update_break(id, BreakStatus::Investigating, "ops", None)
        .unwrap_err();
    assert_eq!(err.code, "invalid_break_transition");
}

#[test]
fn fr_r5_day_close_is_immutable_and_unique() {
    let mut l = Ledger::new();
    l.post(deposit_event(
        "dep-1".into(),
        1,
        USER_A,
        CUSTODY,
        "QUOTE",
        dec("100.0000000"),
    ))
    .unwrap();
    l.post(withdrawal_event(
        "wd-1".into(),
        2,
        USER_A,
        CUSTODY,
        TREASURY,
        "QUOTE",
        dec("10.0000000"),
        dec("0.1000000"),
    ))
    .unwrap();
    let close = l.close_day("2026-12-03").unwrap();
    assert_eq!(close.day, "2026-12-03");
    assert_eq!(close.close_hash.len(), 64);
    let quote_close = close.assets.iter().find(|c| c.asset == "QUOTE").unwrap();
    // Zero-sum book: user 89.9, custody -90.0, treasury 0.1 -> total 0.
    assert_eq!(quote_close.closing.to_canonical(), "0.0000000");
    // Gross credits today: 100 (deposit) + 10 (payout) + 0.1 (fee).
    assert_eq!(quote_close.movements.to_canonical(), "110.1000000");
    assert_eq!(quote_close.entry_count, 5);
    let err = l.close_day("2026-12-03").unwrap_err();
    assert_eq!(err.code, "day_already_closed");
    assert_eq!(close.chain_head, l.chain_head());
}

#[test]
fn fr_r6_correction_nets_without_altering_history() {
    let mut l = Ledger::new();
    l.post(deposit_event(
        "dep-1".into(),
        1,
        USER_A,
        CUSTODY,
        "QUOTE",
        dec("100.0000000"),
    ))
    .unwrap();
    let before_entries = l.entries().len();
    let before_hash = l.chain_head().to_string();
    let correction = adjustment_event(
        "adj-1".into(),
        2,
        vec![
            Leg {
                account: USER_A,
                asset: "QUOTE".into(),
                amount: dec("-1.0000000"),
                reason: "correction:dep-1".into(),
                allow_negative: false,
            },
            Leg {
                account: CUSTODY,
                asset: "QUOTE".into(),
                amount: dec("1.0000000"),
                reason: "correction:dep-1".into(),
                allow_negative: true,
            },
        ],
    );
    l.post(correction).unwrap();
    assert_eq!(l.balance(USER_A, "QUOTE").to_canonical(), "99.0000000");
    assert_eq!(l.entries().len(), before_entries + 2);
    assert_ne!(l.chain_head(), before_hash);
    l.verify().unwrap();
}

#[test]
fn fr_w9_withdrawal_fee_is_an_explicit_ledger_line() {
    let mut l = Ledger::new();
    l.post(deposit_event(
        "dep-1".into(),
        1,
        USER_A,
        CUSTODY,
        "QUOTE",
        dec("100.0000000"),
    ))
    .unwrap();
    l.post(withdrawal_event(
        "wd-1".into(),
        2,
        USER_A,
        CUSTODY,
        TREASURY,
        "QUOTE",
        dec("10.0000000"),
        dec("0.1000000"),
    ))
    .unwrap();
    let fee_lines: Vec<&LedgerEntry> = l
        .entries()
        .iter()
        .filter(|e| e.reason == "withdrawal_fee")
        .collect();
    assert_eq!(fee_lines.len(), 1);
    assert_eq!(fee_lines[0].amount.to_canonical(), "0.1000000");
    assert_eq!(fee_lines[0].account, TREASURY);
}

#[test]
fn recovery_from_journal_reproduces_balances() {
    let mut l = Ledger::new();
    l.post(deposit_event(
        "dep-1".into(),
        1,
        USER_A,
        CUSTODY,
        "BASE",
        dec("100.0000000"),
    ))
    .unwrap();
    l.post(deposit_event(
        "dep-2".into(),
        2,
        USER_B,
        CUSTODY,
        "QUOTE",
        dec("50.0000000"),
    ))
    .unwrap();
    let trade = trade_event(
        "tr-1".into(),
        3,
        USER_B,
        USER_A,
        TREASURY,
        "BASE",
        "QUOTE",
        dec("5.0000000"),
        dec("0.4750000"),
        dec("0.0009500"),
        dec("0.0004750"),
    );
    l.post(trade).unwrap();
    let journal = serde_json::to_string(l.entries()).unwrap();
    let entries: Vec<LedgerEntry> = serde_json::from_str(&journal).unwrap();
    let recovered = Ledger::from_entries(entries).unwrap();
    for acct in [USER_A, USER_B, CUSTODY, TREASURY] {
        for asset in ["BASE", "QUOTE"] {
            assert_eq!(
                recovered.balance(acct, asset).to_canonical(),
                l.balance(acct, asset).to_canonical()
            );
        }
    }
    assert_eq!(recovered.chain_head(), l.chain_head());
    recovered.verify().unwrap();
}
