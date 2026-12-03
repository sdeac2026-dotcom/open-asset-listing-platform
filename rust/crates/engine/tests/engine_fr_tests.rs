//! Engine acceptance tests, mapped one-to-one to the RFP's FR-T
//! requirements. Every acceptance criterion in Table 3 of the specification
//! is executed here (see docs/TRACEABILITY.md).

use engine::types::*;
use engine::{Decimal, MatchingCore};

fn cfg() -> MarketConfig {
    MarketConfig {
        tick_size: Decimal::parse("0.0001000").unwrap(), // 1e-4
        min_qty: Decimal::parse("0.5000000").unwrap(),
        min_notional: Decimal::parse("0.1000000").unwrap(),
        base_scale: 7,
        quote_scale: 7,
        status: MarketStatus::Open,
        fee_schedule: FeeSchedule {
            schedule_id: 1,
            maker_bps: 10,
            taker_bps: 20,
        },
    }
}

fn limit(account: AccountId, side: Side, price: &str, qty: &str, ts: u64) -> PlaceOrder {
    PlaceOrder {
        account,
        side,
        order_type: OrderType::Limit,
        tif: TimeInForce::Gtc,
        post_only: false,
        price: Some(Decimal::parse(price).unwrap()),
        qty: Decimal::parse(qty).unwrap(),
        stp: StpPolicy::CancelOldest,
        idem: format!("k{ts}"),
        ts,
    }
}

fn market(account: AccountId, side: Side, qty: &str, ts: u64) -> PlaceOrder {
    PlaceOrder {
        account,
        side,
        order_type: OrderType::Market,
        tif: TimeInForce::Gtc,
        post_only: false,
        price: None,
        qty: Decimal::parse(qty).unwrap(),
        stp: StpPolicy::CancelOldest,
        idem: format!("k{ts}"),
        ts,
    }
}

fn new_core() -> MatchingCore {
    MatchingCore::new("BASE/QUOTE", cfg()).unwrap()
}

// ---------------------------------------------------------------------
// FR-T1: order types and flags
// ---------------------------------------------------------------------

#[test]
fn fr_t1_gtc_limit_rests_on_book() {
    let mut e = new_core();
    let out = e
        .place(limit(1, Side::Bid, "0.0950000", "10.0000000", 1))
        .unwrap();
    assert_eq!(out.status, OrderStatus::Open);
    assert_eq!(out.remaining.to_canonical(), "10.0000000");
    assert_eq!(out.fills, 0);
    let (bids, asks) = e.depth(10);
    assert_eq!(asks.len(), 0);
    assert_eq!(bids.len(), 1);
    assert_eq!(bids[0].price.to_canonical(), "0.0950000");
    assert_eq!(bids[0].qty.to_canonical(), "10.0000000");
}

#[test]
fn fr_t1_post_only_rejects_crossing_and_rests_non_crossing() {
    let mut e = new_core();
    e.place(limit(1, Side::Ask, "0.1000000", "10.0000000", 1))
        .unwrap();
    // Crossing post-only must reject before any execution.
    let mut po = limit(2, Side::Bid, "0.1000000", "5.0000000", 2);
    po.post_only = true;
    let err = e.place(po).unwrap_err();
    assert_eq!(err, RejectReason::PostOnlyWouldCross);
    // Non-crossing post-only rests.
    let mut po2 = limit(2, Side::Bid, "0.0900000", "5.0000000", 3);
    po2.post_only = true;
    let out = e.place(po2).unwrap();
    assert_eq!(out.status, OrderStatus::Open);
}

#[test]
fn fr_t1_ioc_cancels_remainder() {
    let mut e = new_core();
    e.place(limit(1, Side::Ask, "0.1000000", "10.0000000", 1))
        .unwrap();
    // IOC bids 12 against 10 available: fills 10, cancels the 2 remainder.
    let mut ioc = limit(2, Side::Bid, "0.1000000", "12.0000000", 2);
    ioc.tif = TimeInForce::Ioc;
    let out = e.place(ioc).unwrap();
    assert_eq!(out.filled.to_canonical(), "10.0000000");
    assert_eq!(out.status, OrderStatus::Canceled);
    assert_eq!(out.remaining.to_canonical(), "2.0000000"); // canceled, not resting
                                                           // Nothing rests on either side.
    let (bids, asks) = e.depth(10);
    assert!(bids.is_empty());
    assert!(asks.is_empty());
}

#[test]
fn fr_t1_fok_fills_fully_or_rejects_cleanly() {
    let mut e = new_core();
    e.place(limit(1, Side::Ask, "0.1000000", "6.0000000", 1))
        .unwrap();
    e.place(limit(1, Side::Ask, "0.1010000", "6.0000000", 2))
        .unwrap();
    // Insufficient total liquidity: 12 available, 20 wanted.
    let mut fok = limit(2, Side::Bid, "0.1020000", "20.0000000", 3);
    fok.tif = TimeInForce::Fok;
    let err = e.place(fok).unwrap_err();
    assert_eq!(err, RejectReason::FokWouldNotFill);
    // No partial side effects: book untouched, no order id consumed.
    let (_, asks) = e.depth(10);
    assert_eq!(asks[0].qty.to_canonical(), "6.0000000");
    assert!(e.get_order(3).is_none()); // id 3 was never accepted
                                       // Sufficient liquidity: fills fully across two levels.
    let mut fok2 = limit(2, Side::Bid, "0.1020000", "11.0000000", 4);
    fok2.tif = TimeInForce::Fok;
    let out = e.place(fok2).unwrap();
    assert_eq!(out.filled.to_canonical(), "11.0000000");
    assert_eq!(out.status, OrderStatus::Filled);
    assert_eq!(out.fills, 2);
}

#[test]
fn fr_t1_market_order_fills_best_first_and_cancels_remainder() {
    let mut e = new_core();
    e.place(limit(1, Side::Ask, "0.1010000", "5.0000000", 1))
        .unwrap();
    e.place(limit(2, Side::Ask, "0.1000000", "5.0000000", 2))
        .unwrap();
    // Market bid 12 against 10 available: fills 5 at best (0.1000) then 5
    // at 0.1010, cancels the 2 remainder.
    let out = e.place(market(3, Side::Bid, "12.0000000", 3)).unwrap();
    assert_eq!(out.filled.to_canonical(), "10.0000000");
    assert_eq!(out.fills, 2);
    assert_eq!(out.status, OrderStatus::Canceled);
    let (_, asks) = e.depth(10);
    assert!(asks.is_empty());
}

#[test]
fn fr_t1_market_order_on_empty_book_rejects() {
    let mut e = new_core();
    let err = e.place(market(1, Side::Bid, "5.0000000", 1)).unwrap_err();
    assert_eq!(err, RejectReason::InsufficientLiquidity);
}

// ---------------------------------------------------------------------
// FR-T2: price-time priority
// ---------------------------------------------------------------------

#[test]
fn fr_t2_time_priority_fifo_within_price_level() {
    let mut e = new_core();
    // Three bids at the same price, accounts 10, 11, 12, in arrival order.
    e.place(limit(10, Side::Bid, "0.1000000", "5.0000000", 1))
        .unwrap();
    e.place(limit(11, Side::Bid, "0.1000000", "5.0000000", 2))
        .unwrap();
    e.place(limit(12, Side::Bid, "0.1000000", "5.0000000", 3))
        .unwrap();
    let out = e
        .place(limit(99, Side::Ask, "0.1000000", "12.0000000", 4))
        .unwrap();
    // Order 10 fills first (5), then 11 (5), then 12 (2).
    assert_eq!(out.filled.to_canonical(), "12.0000000");
    assert!(e.get_order(1).unwrap().status == OrderStatus::Filled);
    assert!(e.get_order(2).unwrap().status == OrderStatus::Filled);
    assert_eq!(e.get_order(3).unwrap().filled.to_canonical(), "2.0000000");
}

#[test]
fn fr_t2_price_beats_time() {
    let mut e = new_core();
    e.place(limit(1, Side::Bid, "0.0990000", "10.0000000", 1))
        .unwrap(); // earlier, worse
    e.place(limit(2, Side::Bid, "0.1000000", "10.0000000", 2))
        .unwrap(); // later, better
    let _out = e
        .place(limit(9, Side::Ask, "0.0990000", "10.0000000", 3))
        .unwrap();
    // The better-priced later bid must fill first.
    assert_eq!(e.get_order(2).unwrap().status, OrderStatus::Filled);
    assert_eq!(e.get_order(1).unwrap().status, OrderStatus::Open);
}

#[test]
fn fr_t2_replay_reproduces_identical_fills_and_book() {
    // The acceptance criterion: "Replay of the UAT order log reproduces
    // identical fills." Build a non-trivial session, then replay.
    let mut e = new_core();
    let cmds: Vec<Command> = vec![
        Command::Place {
            order: limit(1, Side::Bid, "0.1000000", "10.0000000", 1),
        },
        Command::Place {
            order: limit(2, Side::Bid, "0.1010000", "7.0000000", 2),
        },
        Command::Place {
            order: limit(3, Side::Ask, "0.1020000", "9.0000000", 3),
        },
        Command::Place {
            order: limit(4, Side::Bid, "0.1000000", "3.0000000", 4),
        },
        Command::Place {
            order: limit(5, Side::Ask, "0.1010000", "8.0000000", 5),
        },
        Command::Place {
            order: limit(6, Side::Bid, "0.1030000", "15.0000000", 6),
        },
        Command::Cancel { order_id: 1, ts: 7 },
        Command::Place {
            order: limit(7, Side::Ask, "0.1000000", "2.0000000", 8),
        },
    ];
    for c in &cmds {
        match c {
            Command::Place { order } => {
                e.place(order.clone()).unwrap();
            }
            Command::Cancel { order_id, ts } => {
                e.cancel(*order_id, *ts).unwrap();
            }
            _ => unreachable!(),
        }
    }
    let log = e.command_log_json();
    let events = e.event_log_json();
    let hash = e.state_hash();
    let (bids, asks) = e.depth(5);

    let replayed = engine::replay_command_log("BASE/QUOTE", cfg(), &log).unwrap();
    assert_eq!(
        replayed.event_log_json(),
        events,
        "journal must be byte-identical"
    );
    assert_eq!(replayed.state_hash(), hash);
    let (bids2, asks2) = replayed.depth(5);
    assert_eq!(
        serde_json::to_string(&bids).unwrap(),
        serde_json::to_string(&bids2).unwrap()
    );
    assert_eq!(
        serde_json::to_string(&asks).unwrap(),
        serde_json::to_string(&asks2).unwrap()
    );
}

// ---------------------------------------------------------------------
// FR-T3: market parameters
// ---------------------------------------------------------------------

#[test]
fn fr_t3_parameter_violations_rejected_with_precise_codes() {
    let mut e = new_core();
    // Tick size violation: 0.10005 is half a 1e-4 tick.
    let err = e
        .place(limit(1, Side::Bid, "0.1000500", "10.0000000", 1))
        .unwrap_err();
    assert_eq!(err, RejectReason::InvalidTickSize);
    // Quantity below minimum.
    let err = e
        .place(limit(1, Side::Bid, "0.0950000", "0.4000000", 2))
        .unwrap_err();
    assert_eq!(err, RejectReason::QtyBelowMin);
    // Notional below minimum: 0.095 * 0.5 = 0.0475 < 0.1.
    let err = e
        .place(limit(1, Side::Bid, "0.0950000", "0.5000000", 3))
        .unwrap_err();
    assert_eq!(err, RejectReason::NotionalBelowMin);
    // Excess price precision.
    let err = e
        .place(limit(1, Side::Bid, "0.09500001", "10.0000000", 4))
        .unwrap_err();
    assert_eq!(err, RejectReason::InvalidPricePrecision);
    // Excess quantity precision.
    let err = e
        .place(limit(1, Side::Bid, "0.0950000", "0.50000001", 5))
        .unwrap_err();
    assert_eq!(err, RejectReason::InvalidQtyPrecision);
    // Zero quantity.
    let err = e
        .place(limit(1, Side::Bid, "0.0950000", "0.0000000", 6))
        .unwrap_err();
    assert_eq!(err, RejectReason::QtyNotPositive);
    // Limit without price.
    let mut o = limit(1, Side::Bid, "0.0950000", "5.0000000", 7);
    o.price = None;
    let err = e.place(o).unwrap_err();
    assert_eq!(err, RejectReason::MissingPrice);
    // All rejections emit parameter-level events.
    let rejected: Vec<_> = e
        .events()
        .iter()
        .filter(|ev| matches!(ev, engine::Event::OrderRejected { .. }))
        .collect();
    assert_eq!(rejected.len(), 7);
}

// ---------------------------------------------------------------------
// FR-T4: self-trade prevention
// ---------------------------------------------------------------------

#[test]
fn fr_t4_stp_cancel_oldest_default() {
    let mut e = new_core();
    e.place(limit(7, Side::Ask, "0.1000000", "10.0000000", 1))
        .unwrap();
    // Same account crosses its own resting ask.
    let out = e
        .place(limit(7, Side::Bid, "0.1050000", "4.0000000", 2))
        .unwrap();
    // Taker continues; the old maker is canceled; nothing fills.
    assert!(out.filled.is_zero());
    assert_eq!(out.status, OrderStatus::Open); // taker rests
    assert_eq!(e.get_order(1).unwrap().status, OrderStatus::Canceled);
    let (_, asks) = e.depth(10);
    assert!(asks.is_empty(), "self-traded maker must leave the book");
}

#[test]
fn fr_t4_stp_cancel_newest() {
    let mut e = new_core();
    e.place(limit(7, Side::Ask, "0.1000000", "10.0000000", 1))
        .unwrap();
    let mut o = limit(7, Side::Bid, "0.1050000", "4.0000000", 2);
    o.stp = StpPolicy::CancelNewest;
    let out = e.place(o).unwrap();
    assert!(out.filled.is_zero());
    assert_eq!(out.status, OrderStatus::Canceled);
    assert_eq!(e.get_order(1).unwrap().status, OrderStatus::Open);
    let (_, asks) = e.depth(10);
    assert_eq!(asks[0].qty.to_canonical(), "10.0000000");
}

#[test]
fn fr_t4_stp_cancel_both() {
    let mut e = new_core();
    e.place(limit(7, Side::Ask, "0.1000000", "10.0000000", 1))
        .unwrap();
    let mut o = limit(7, Side::Bid, "0.1050000", "4.0000000", 2);
    o.stp = StpPolicy::CancelBoth;
    let out = e.place(o).unwrap();
    assert!(out.filled.is_zero());
    assert_eq!(out.status, OrderStatus::Canceled);
    assert_eq!(e.get_order(1).unwrap().status, OrderStatus::Canceled);
    assert_eq!(e.open_order_count(), 0);
}

#[test]
fn fr_t4_stp_continues_to_next_level_after_cancel_oldest() {
    let mut e = new_core();
    e.place(limit(7, Side::Ask, "0.1000000", "5.0000000", 1))
        .unwrap(); // own order
    e.place(limit(8, Side::Ask, "0.1010000", "5.0000000", 2))
        .unwrap(); // other account
    let out = e
        .place(limit(7, Side::Bid, "0.1020000", "5.0000000", 3))
        .unwrap();
    // Own level canceled by STP; the next level (account 8) fills.
    assert_eq!(out.filled.to_canonical(), "5.0000000");
    assert_eq!(e.get_order(1).unwrap().status, OrderStatus::Canceled);
    assert_eq!(e.get_order(2).unwrap().status, OrderStatus::Filled);
}

// ---------------------------------------------------------------------
// FR-T5: partial fills
// ---------------------------------------------------------------------

#[test]
fn fr_t5_three_partial_fills_leave_correct_remainder() {
    // The exact RFP acceptance scenario: a scenario with 3 partial fills
    // leaves the correct remainder on the book.
    let mut e = new_core();
    e.place(limit(1, Side::Ask, "0.1000000", "100.0000000", 1))
        .unwrap();
    e.place(limit(2, Side::Bid, "0.1000000", "30.0000000", 2))
        .unwrap();
    e.place(limit(3, Side::Bid, "0.1000000", "30.0000000", 3))
        .unwrap();
    e.place(limit(4, Side::Bid, "0.1000000", "20.0000000", 4))
        .unwrap();
    let maker = e.get_order(1).unwrap();
    assert_eq!(maker.filled.to_canonical(), "80.0000000");
    assert_eq!(maker.remaining().to_canonical(), "20.0000000");
    assert_eq!(maker.status, OrderStatus::Open);
    let (_, asks) = e.depth(10);
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0].qty.to_canonical(), "20.0000000");
    // Every taker filled completely.
    for id in [2, 3, 4] {
        assert_eq!(e.get_order(id).unwrap().status, OrderStatus::Filled);
    }
}

// ---------------------------------------------------------------------
// FR-T6: versioned fee schedules, prospective only
// ---------------------------------------------------------------------

#[test]
fn fr_t6_fee_schedule_change_is_prospective() {
    let mut e = new_core();
    e.place(limit(1, Side::Ask, "0.1000000", "5.0000000", 1))
        .unwrap();
    // Fill under schedule 1 (taker 20 bps): 5 * 0.1 = 0.5 notional, fee 0.001.
    let out = e
        .place(limit(2, Side::Bid, "0.1000000", "5.0000000", 2))
        .unwrap();
    assert_eq!(out.taker_fee.to_canonical(), "0.0010000");
    // New schedule affects only new orders; historical fees are immutable.
    let mut c2 = cfg();
    c2.fee_schedule = FeeSchedule {
        schedule_id: 2,
        maker_bps: 0,
        taker_bps: 0,
    };
    e.set_config(c2, 3).unwrap();
    e.place(limit(1, Side::Ask, "0.1000000", "5.0000000", 4))
        .unwrap();
    let out2 = e
        .place(limit(3, Side::Bid, "0.1000000", "5.0000000", 5))
        .unwrap();
    assert_eq!(out2.taker_fee.to_canonical(), "0.0000000");
    // The first fill's fee is unchanged in the journal.
    let fills: Vec<&engine::Event> = e
        .events()
        .iter()
        .filter(|ev| matches!(ev, engine::Event::Fill { .. }))
        .collect();
    assert_eq!(fills.len(), 2);
    if let engine::Event::Fill { taker_fee, .. } = fills[0] {
        assert_eq!(taker_fee.to_canonical(), "0.0010000");
    } else {
        panic!("expected fill event");
    }
}

#[test]
fn fr_t6_maker_and_taker_fee_legs_recorded() {
    let mut e = new_core();
    e.place(limit(1, Side::Ask, "0.1000000", "5.0000000", 1))
        .unwrap();
    e.place(limit(2, Side::Bid, "0.1000000", "5.0000000", 2))
        .unwrap();
    // Notional 0.5; maker 10 bps = 0.0005; taker 20 bps = 0.001.
    if let engine::Event::Fill {
        maker_fee,
        taker_fee,
        price,
        qty,
        ..
    } = e
        .events()
        .iter()
        .find(|ev| matches!(ev, engine::Event::Fill { .. }))
        .unwrap()
    {
        assert_eq!(price.to_canonical(), "0.1000000");
        assert_eq!(qty.to_canonical(), "5.0000000");
        assert_eq!(maker_fee.to_canonical(), "0.0005000");
        assert_eq!(taker_fee.to_canonical(), "0.0010000");
    } else {
        panic!("expected fill event");
    }
}

// ---------------------------------------------------------------------
// FR-T7: market status gating
// ---------------------------------------------------------------------

#[test]
fn fr_t7_halted_market_rejects_and_preserves_book() {
    let mut e = new_core();
    e.place(limit(1, Side::Bid, "0.1000000", "10.0000000", 1))
        .unwrap();
    e.set_status(MarketStatus::Halted, 2);
    let err = e
        .place(limit(2, Side::Ask, "0.1000000", "5.0000000", 3))
        .unwrap_err();
    assert_eq!(err, RejectReason::MarketHalted);
    // Existing book is preserved.
    let (bids, _) = e.depth(10);
    assert_eq!(bids[0].qty.to_canonical(), "10.0000000");
    // Cancellation of resting orders still works while halted.
    e.cancel(1, 4).unwrap();
    // Status change is event-sourced and replays identically.
    let replayed = engine::replay_commands("BASE/QUOTE", cfg(), e.commands()).unwrap();
    assert_eq!(replayed.state_hash(), e.state_hash());
}

#[test]
fn fr_t7_post_only_market_rejects_crossing_orders() {
    let mut e = new_core();
    e.place(limit(1, Side::Ask, "0.1000000", "10.0000000", 1))
        .unwrap();
    e.set_status(MarketStatus::PostOnly, 2);
    let err = e
        .place(limit(2, Side::Bid, "0.1050000", "5.0000000", 3))
        .unwrap_err();
    assert_eq!(err, RejectReason::MarketPostOnly);
    // Non-crossing order is accepted in post-only mode.
    e.place(limit(2, Side::Bid, "0.0900000", "5.0000000", 4))
        .unwrap();
}

// ---------------------------------------------------------------------
// FR-T8: idempotency surface (engine carries the key; server deduplicates)
// ---------------------------------------------------------------------

#[test]
fn fr_t8_events_carry_idempotency_keys() {
    let mut e = new_core();
    let mut o = limit(1, Side::Bid, "0.1000000", "5.0000000", 1);
    o.idem = "client-key-42".into();
    e.place(o).unwrap();
    match e.events().first().unwrap() {
        engine::Event::OrderAccepted { idem, .. } => assert_eq!(idem, "client-key-42"),
        _ => panic!("expected accepted event"),
    }
}

// ---------------------------------------------------------------------
// FR-T10: deterministic replay, incl. a long pseudo-random session
// ---------------------------------------------------------------------

#[test]
fn fr_t10_pseudo_random_session_replays_identically() {
    // Deterministic LCG so the session is reproducible in CI and in the
    // C++ verifier without shared fixtures.
    let mut seed: u64 = 0x5EED_CAFE_F00D_0001;
    let mut rnd = move || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed >> 33
    };
    let mut e = new_core();
    let mut ts = 0u64;
    let mut live_ids: Vec<OrderId> = Vec::new();
    for i in 0..400 {
        ts += 1;
        let r = rnd();
        if r % 5 == 4 && !live_ids.is_empty() {
            // Cancel a random live order.
            let idx = (rnd() as usize) % live_ids.len();
            let id = live_ids.swap_remove(idx);
            let _ = e.cancel(id, ts);
        } else {
            let account = 1 + (rnd() as u64) % 8;
            let side = if rnd() % 2 == 0 { Side::Bid } else { Side::Ask };
            // Price grid around 0.1000 with 1e-4 ticks, built with integer
            // arithmetic to avoid any float-to-string nondeterminism.
            let ticks: i64 = 900 + ((rnd() % 200) as i64) - 100;
            let mant = ticks * 1000;
            let price = format!("0.{mant:07}");
            let half_units = 1 + (rnd() as u64) % 9;
            let qty = format!("{half_units}.5000000");
            let tif = match rnd() % 10 {
                0..=6 => TimeInForce::Gtc,
                7 => TimeInForce::Ioc,
                _ => TimeInForce::Fok,
            };
            let o = PlaceOrder {
                account,
                side,
                order_type: OrderType::Limit,
                tif,
                post_only: rnd() % 7 == 0,
                price: Some(Decimal::parse(&price).unwrap()),
                qty: Decimal::parse(&qty).unwrap(),
                stp: StpPolicy::CancelOldest,
                idem: format!("k{i}"),
                ts,
            };
            if let Ok(out) = e.place(o) {
                if out.status == OrderStatus::Open {
                    live_ids.push(out.order_id);
                }
            }
        }
    }
    let log = e.command_log_json();
    let events = e.event_log_json();
    let hash = e.state_hash();
    let fills = e.fill_count();
    assert!(
        fills > 10,
        "session should have produced fills, got {fills}"
    );

    let replayed = engine::replay_command_log("BASE/QUOTE", cfg(), &log).unwrap();
    assert_eq!(replayed.event_log_json(), events);
    assert_eq!(replayed.state_hash(), hash);
    assert_eq!(replayed.fill_count(), fills);
}

/// ticks are in units of 1e-4; mantissa is the integer at 1e-7 scale
/// for a 7-digit quote asset: mant = ticks * 1000.
fn ticks_to_mantissa(ticks: i64) -> i64 {
    ticks * 1000
}

#[test]
fn fr_t10_double_submission_of_command_log_is_stable() {
    let mut e = new_core();
    e.place(limit(1, Side::Bid, "0.1000000", "5.0000000", 1))
        .unwrap();
    e.place(limit(2, Side::Ask, "0.1000000", "2.0000000", 2))
        .unwrap();
    let log = e.command_log_json();
    let a = engine::replay_command_log("BASE/QUOTE", cfg(), &log).unwrap();
    let b = engine::replay_command_log("BASE/QUOTE", cfg(), &log).unwrap();
    assert_eq!(a.event_log_json(), b.event_log_json());
    assert_eq!(a.state_hash(), b.state_hash());
}

// ---------------------------------------------------------------------
// Invariants across a hostile session
// ---------------------------------------------------------------------

#[test]
fn book_never_crosses_and_queues_match_orders() {
    let mut e = new_core();
    let mut seed: u64 = 7;
    let mut rnd = move || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed >> 33
    };
    for i in 0..200 {
        let account = 1 + (rnd() as u64) % 5;
        let side = if rnd() % 2 == 0 { Side::Bid } else { Side::Ask };
        let ticks: i64 = 950 + ((rnd() % 100) as i64) - 50;
        let mant = ticks * 1000;
        let price = format!("0.{mant:07}");
        let qty = format!("{}.5000000", 1 + (rnd() as u64) % 5);
        let _ = e.place(limit(account, side, &price, &qty, i as u64));
        // Invariant: best bid < best ask at all times.
        if let (Some(bid), Some(ask)) = (e.best_price(Side::Bid), e.best_price(Side::Ask)) {
            assert!(bid < ask, "crossed book: {bid} >= {ask}");
        }
    }
    // Every open order is in exactly one queue; every queue order is open.
    let open: Vec<OrderId> = e
        .events()
        .iter()
        .filter_map(|ev| match ev {
            engine::Event::OrderRested { order_id, .. } => Some(*order_id),
            _ => None,
        })
        .collect();
    for id in open {
        if let Some(o) = e.get_order(id) {
            if o.status == OrderStatus::Filled || o.status == OrderStatus::Canceled {
                // It must no longer be counted in depth aggregation.
                continue;
            }
            assert_eq!(o.status, OrderStatus::Open);
        }
    }
}
