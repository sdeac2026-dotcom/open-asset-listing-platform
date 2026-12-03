//! Dumps a deterministic matching session to files so the independent C++
//! verifier (`cpp/verifier`) can re-execute the command log and prove
//! byte-identical determinism across implementations (FR-T10, Gate G2).
//!
//! Usage: `cargo run -p engine --example dump_session -- <out_dir>`
//! Writes: command_log.jsonl, event_log.jsonl, state_hash.txt

use engine::types::*;
use engine::{Decimal, MatchingCore};

fn cfg() -> MarketConfig {
    MarketConfig {
        tick_size: Decimal::parse("0.0001000").unwrap(),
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

fn main() {
    let out_dir = std::env::args().nth(1).unwrap_or_else(|| "fixtures".into());
    std::fs::create_dir_all(&out_dir).expect("create output dir");

    let mut e = MatchingCore::new("BASE/QUOTE", cfg()).unwrap();

    // Deterministic pseudo-random session: fixed LCG, no wall clock.
    let mut seed: u64 = 0x5EED_CAFE_F00D_0001;
    let mut rnd = move || {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        seed >> 33
    };
    let mut ts = 0u64;
    let mut live_ids: Vec<OrderId> = Vec::new();
    for i in 0..300 {
        ts += 1;
        let r = rnd();
        if r % 5 == 4 && !live_ids.is_empty() {
            let idx = (rnd() as usize) % live_ids.len();
            let id = live_ids.swap_remove(idx);
            let _ = e.cancel(id, ts);
        } else {
            let account = 1 + (rnd() as u64) % 6;
            let side = if rnd() % 2 == 0 { Side::Bid } else { Side::Ask };
            let ticks: i64 = 900 + ((rnd() % 200) as i64) - 100;
            let mant = ticks * 1000;
            let price = format!("0.{mant:07}");
            let qty = format!("{}.5000000", 1 + (rnd() as u64) % 9);
            let tif = match rnd() % 10 {
                0..=6 => TimeInForce::Gtc,
                7 => TimeInForce::Ioc,
                _ => TimeInForce::Fok,
            };
            let order = PlaceOrder {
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
            if let Ok(out) = e.place(order) {
                if out.status == OrderStatus::Open {
                    live_ids.push(out.order_id);
                }
            }
        }
    }

    let config_json = serde_json::to_string(&cfg()).unwrap();
    std::fs::write(format!("{out_dir}/config.json"), config_json).unwrap();
    std::fs::write(format!("{out_dir}/command_log.jsonl"), e.command_log_json()).unwrap();
    std::fs::write(format!("{out_dir}/event_log.jsonl"), e.event_log_json()).unwrap();
    std::fs::write(format!("{out_dir}/state_hash.txt"), e.state_hash()).unwrap();
    println!(
        "wrote {} events, fills={}, state_hash={}",
        e.events().len(),
        e.fill_count(),
        e.state_hash()
    );
    // Keep a known-good small scenario for documentation.
    let _ = limit(1, Side::Bid, "0.0950000", "1.0000000", 0);
}
