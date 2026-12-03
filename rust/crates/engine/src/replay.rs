//! Deterministic replay (FR-T10).
//!
//! The command journal is the durable input log. A fresh engine fed the
//! same initial configuration and the same command sequence reproduces a
//! byte-identical event journal and the same state hash. Crash recovery
//! therefore reduces to: load the last snapshot, replay the command log
//! suffix, verify the state hash against the last persisted hash.

use crate::engine::MatchingCore;
use crate::types::{Command, MarketConfig};

pub fn replay_commands(
    market_id: &str,
    initial_config: MarketConfig,
    commands: &[Command],
) -> Result<MatchingCore, String> {
    let mut core = MatchingCore::new(market_id, initial_config)?;
    for cmd in commands {
        match cmd {
            Command::Place { order } => {
                // Rejections are part of the journal; the outcome is
                // reproduced deterministically, we simply ignore it here.
                let _ = core.place(order.clone());
            }
            Command::Cancel { order_id, ts } => {
                let _ = core.cancel(*order_id, *ts);
            }
            Command::SetStatus { status, ts } => core.set_status(*status, *ts),
            Command::SetConfig { config, ts } => core.set_config(config.clone(), *ts)?,
        }
    }
    Ok(core)
}

/// Replay a newline-delimited JSON command journal.
pub fn replay_command_log(
    market_id: &str,
    initial_config: MarketConfig,
    log: &str,
) -> Result<MatchingCore, String> {
    let mut commands = Vec::new();
    for (i, line) in log.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let cmd: Command =
            serde_json::from_str(line).map_err(|e| format!("command log line {}: {e}", i + 1))?;
        commands.push(cmd);
    }
    replay_commands(market_id, initial_config, &commands)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decimal::Decimal;
    use crate::types::*;

    fn config() -> MarketConfig {
        MarketConfig {
            tick_size: Decimal::parse("0.0000001").unwrap(),
            min_qty: Decimal::parse("0.0000001").unwrap(),
            min_notional: Decimal::parse("0.0000001").unwrap(),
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

    fn order(account: AccountId, side: Side, price: &str, qty: &str, ts: u64) -> PlaceOrder {
        PlaceOrder {
            account,
            side,
            order_type: OrderType::Limit,
            tif: TimeInForce::Gtc,
            post_only: false,
            price: Some(Decimal::parse(price).unwrap()),
            qty: Decimal::parse(qty).unwrap(),
            stp: StpPolicy::default(),
            idem: format!("idem-{ts}"),
            ts,
        }
    }

    #[test]
    fn replay_reproduces_identical_journal_and_hash() {
        let cmds: Vec<Command> = vec![
            Command::Place {
                order: order(1, Side::Bid, "0.0950000", "100.0000000", 1),
            },
            Command::Place {
                order: order(2, Side::Bid, "0.0950000", "50.0000000", 2),
            },
            Command::Place {
                order: order(3, Side::Bid, "0.0940000", "70.0000000", 3),
            },
            Command::Place {
                order: order(4, Side::Ask, "0.0960000", "80.0000000", 4),
            },
            Command::Place {
                order: order(5, Side::Ask, "0.0960000", "80.0000000", 5),
            },
            Command::Place {
                order: order(6, Side::Ask, "0.0950000", "120.0000000", 6),
            },
            Command::Cancel { order_id: 4, ts: 7 },
            Command::Place {
                order: order(7, Side::Bid, "0.1000000", "200.0000000", 8),
            },
            Command::Place {
                order: order(8, Side::Ask, "0.0900000", "90.0000000", 9),
            },
            Command::SetStatus {
                status: MarketStatus::Halted,
                ts: 10,
            },
            Command::Place {
                order: order(9, Side::Bid, "0.0950000", "10.0000000", 11),
            },
        ];
        let mut live = replay_commands("TEST/X", config(), &cmds).unwrap();
        let log = live.command_log_json();
        let events_live = live.event_log_json();
        let hash_live = live.state_hash();

        let replayed = replay_command_log("TEST/X", config(), &log).unwrap();
        assert_eq!(
            replayed.event_log_json(),
            events_live,
            "event journal must be byte-identical"
        );
        assert_eq!(replayed.state_hash(), hash_live, "state hash must match");
        assert_eq!(replayed.last_seq(), live.last_seq());
        // Engine instances are fully interchangeable after replay.
        let _ = &mut live;
    }
}
