//! WebSocket market data streaming (FR-D2): channels `book.{market}`,
//! `trades.{market}`, `ticker.{market}`, `platform`, and private
//! `user.{account}` streams. Snapshot on subscribe, sequenced deltas
//! after, documented heartbeat and resubscribe semantics.

use crate::state::{AppState, TickerView};
use crate::util;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::response::Response;
use futures_util::stream::SplitSink;
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use std::collections::HashSet;
use std::sync::Arc;
use tokio::sync::broadcast;

#[derive(Deserialize)]
pub struct WsAuth {
    #[serde(default)]
    pub token: Option<String>,
}

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    Query(auth): Query<WsAuth>,
    State(state): State<Arc<AppState>>,
) -> Response {
    ws.on_upgrade(move |socket| handle_socket(socket, state, auth.token))
}

async fn handle_socket(socket: WebSocket, state: Arc<AppState>, token: Option<String>) {
    // Resolve the account for private channels (best-effort at connect).
    let account_id = token.as_deref().and_then(|t| {
        let session = state.sessions.get(t)?;
        state
            .accounts_by_name
            .read()
            .unwrap()
            .get(&session.username)
            .copied()
    });
    let (mut sender, mut receiver) = socket.split();
    let mut hub_rx = state.hub.subscribe();
    let mut subscriptions: HashSet<String> = HashSet::new();
    let mut heartbeat = tokio::time::interval(std::time::Duration::from_secs(15));

    loop {
        tokio::select! {
            // Broadcast fan-out: filter by subscription.
            result = hub_rx.recv() => {
                match result {
                    Ok((channel, payload)) => {
                        if is_subscribed(&subscriptions, &channel, account_id) {
                            let _ = sender.send(Message::Text(payload.into())).await;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        // The client fell behind; documented resubscribe
                        // semantics apply (FR-D2).
                        let _ = sender.send(Message::Text(
                            serde_json::json!({ "type": "lagged", "skipped": skipped }).to_string().into(),
                        )).await;
                    }
                    Err(_) => break,
                }
            }
            // Heartbeat (documented: clients treat > 45s silence as stale).
            _ = heartbeat.tick() => {
                let _ = sender.send(Message::Text(
                    json_heartbeat().to_string().into(),
                )).await;
            }
            // Client messages: subscribe / unsubscribe.
            msg = receiver.next() => {
                match msg {
                    Some(Ok(Message::Text(text))) => {
                        handle_client_message(&state, &mut sender, &mut subscriptions, account_id, &text).await;
                    }
                    Some(Ok(Message::Ping(data))) => {
                        let _ = sender.send(Message::Pong(data)).await;
                    }
                    Some(Ok(Message::Close(_))) | None => break,
                    Some(Ok(_)) => {}
                    Some(Err(_)) => break,
                }
            }
        }
    }
}

fn json_heartbeat() -> serde_json::Value {
    serde_json::json!({ "type": "heartbeat", "ts": util::epoch_ms() })
}

fn is_subscribed(subscriptions: &HashSet<String>, channel: &str, account_id: Option<u64>) -> bool {
    if let Some(rest) = channel.strip_prefix("user.") {
        if let Some(id) = account_id {
            return rest == id.to_string() && subscriptions.contains(channel);
        }
        return false;
    }
    subscriptions.contains(channel)
}

async fn handle_client_message(
    state: &Arc<AppState>,
    sender: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    subscriptions: &mut HashSet<String>,
    account_id: Option<u64>,
    text: &str,
) {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        let _ = sender
            .send(Message::Text(
                serde_json::json!({ "type": "error", "error": "unparseable_message" })
                    .to_string()
                    .into(),
            ))
            .await;
        return;
    };
    let op = value.get("op").and_then(|v| v.as_str()).unwrap_or("");
    let channel = value
        .get("channel")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    match op {
        "subscribe" => {
            // Private channel authorization: the connection must hold a
            // session for exactly this account.
            if channel.starts_with("user.") {
                if let Some(rest) = channel.strip_prefix("user.") {
                    let want: Option<u64> = rest.parse().ok();
                    if want != account_id {
                        let _ = sender.send(Message::Text(
                            serde_json::json!({ "type": "error", "error": "channel_not_authorized", "channel": channel }).to_string().into(),
                        )).await;
                        return;
                    }
                }
            }
            // Validate the channel exists.
            let valid = if let Some(rest) = channel.strip_prefix("book.") {
                state.registry.read().unwrap().markets.contains_key(rest)
            } else if let Some(rest) = channel.strip_prefix("trades.") {
                state.registry.read().unwrap().markets.contains_key(rest)
            } else if let Some(rest) = channel.strip_prefix("ticker.") {
                state.registry.read().unwrap().markets.contains_key(rest)
            } else {
                channel == "platform" || channel.starts_with("user.")
            };
            if !valid {
                let _ = sender.send(Message::Text(
                    serde_json::json!({ "type": "error", "error": "unknown_channel", "channel": channel }).to_string().into(),
                )).await;
                return;
            }
            subscriptions.insert(channel.clone());
            // Book channels deliver a snapshot on subscribe (FR-D2).
            if let Some(market) = channel.strip_prefix("book.") {
                let snapshot = state.depth_snapshot(market, 25);
                let _ = sender
                    .send(Message::Text(
                        serde_json::json!({
                            "type": "snapshot",
                            "channel": channel,
                            "last_seq": snapshot.last_seq,
                            "bids": snapshot.bids.iter().map(|l| serde_json::json!({
                                "price": l.price.to_canonical(), "qty": l.qty.to_canonical(), "order_count": l.order_count,
                            })).collect::<Vec<_>>(),
                            "asks": snapshot.asks.iter().map(|l| serde_json::json!({
                                "price": l.price.to_canonical(), "qty": l.qty.to_canonical(), "order_count": l.order_count,
                            })).collect::<Vec<_>>(),
                        })
                        .to_string()
                        .into(),
                    ))
                    .await;
            }
            let _ = sender
                .send(Message::Text(
                    serde_json::json!({ "type": "subscribed", "channel": channel })
                        .to_string()
                        .into(),
                ))
                .await;
        }
        "unsubscribe" => {
            subscriptions.remove(&channel);
            let _ = sender
                .send(Message::Text(
                    serde_json::json!({ "type": "unsubscribed", "channel": channel })
                        .to_string()
                        .into(),
                ))
                .await;
        }
        _ => {
            let _ = sender
                .send(Message::Text(
                    serde_json::json!({ "type": "error", "error": "unknown_op" })
                        .to_string()
                        .into(),
                ))
                .await;
        }
    }
}

/// Periodic ticker broadcast (1s cadence, Table 13).
pub async fn ticker_task(state: Arc<AppState>) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        interval.tick().await;
        let markets: Vec<String> = state
            .registry
            .read()
            .unwrap()
            .markets
            .keys()
            .cloned()
            .collect();
        for market in markets {
            let (best_bid, best_ask) = {
                let engines = state.engines.read().unwrap();
                match engines.get(&market) {
                    Some(engine) => {
                        let core = engine.lock().unwrap();
                        (
                            core.best_price(engine::Side::Bid),
                            core.best_price(engine::Side::Ask),
                        )
                    }
                    None => (None, None),
                }
            };
            let ticker = {
                let mut md = state.market_data.lock().unwrap();
                let trades = md.trades.get(&market);
                let last = trades
                    .and_then(|t| t.back())
                    .map(|t| (Decimal_from(&t.price), t.qty.clone(), t.trade_id, t.ts));
                let open = md.open_price.get(&market).cloned().flatten();
                let mut high = None;
                let mut low = None;
                let mut volume = engine::Decimal::zero();
                let mut quote_volume = engine::Decimal::zero();
                let mut count = 0u64;
                let cutoff = util::epoch_ms().saturating_sub(86_400_000);
                if let Some(trades) = trades {
                    for t in trades.iter().rev().take_while(|t| t.ts >= cutoff) {
                        let p = Decimal_from(&t.price);
                        high = Some(match high {
                            Some(h) if h >= p => h,
                            _ => p.clone(),
                        });
                        low = Some(match low {
                            Some(l) if l <= p => l,
                            _ => p,
                        });
                        volume = volume.checked_add(&Decimal_from(&t.qty)).unwrap_or(volume);
                        quote_volume = quote_volume
                            .checked_add(
                                &Decimal_from(&t.price)
                                    .checked_mul(&Decimal_from(&t.qty))
                                    .unwrap_or(engine::Decimal::zero()),
                            )
                            .unwrap_or(quote_volume);
                        count += 1;
                    }
                }
                let view = TickerView {
                    market: market.clone(),
                    last: last.as_ref().map(|l| l.0.to_canonical()),
                    bid: best_bid.map(|b| b.to_canonical()),
                    ask: best_ask.map(|a| a.to_canonical()),
                    open: open.map(|o| o.to_canonical()),
                    high: high.map(|h| h.to_canonical()),
                    low: low.map(|l| l.to_canonical()),
                    volume_base: volume.to_canonical(),
                    volume_quote: quote_volume.to_canonical(),
                    trades: count,
                    ts: util::epoch_ms(),
                };
                md.tickers.insert(market.clone(), view.clone());
                view
            };
            let _ = ticker;
            state.broadcast(
                &format!("ticker.{market}"),
                serde_json::json!({
                    "type": "ticker",
                    "channel": format!("ticker.{market}"),
                    "last": ticker.last,
                    "bid": ticker.bid,
                    "ask": ticker.ask,
                    "open": ticker.open,
                    "high": ticker.high,
                    "low": ticker.low,
                    "volume_base": ticker.volume_base,
                    "volume_quote": ticker.volume_quote,
                    "trades": ticker.trades,
                    "ts": util::iso8601(ticker.ts),
                }),
            );
        }
    }
}

fn Decimal_from(s: &str) -> engine::Decimal {
    engine::Decimal::parse(s).unwrap_or(engine::Decimal::zero())
}

/// Scheduled market configuration activation (FR-M4): fee schedules and
/// parameter changes activate at their planned time, prospectively.
pub async fn config_activation_task(state: Arc<AppState>) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        interval.tick().await;
        let now = util::epoch_ms();
        let due: Vec<crate::state::ScheduledConfig> = {
            let mut pending = state.pending_configs.lock().unwrap();
            let mut due = Vec::new();
            pending.retain(|c| {
                if c.activate_at_epoch_ms <= now {
                    due.push(c.clone());
                    false
                } else {
                    true
                }
            });
            due
        };
        for scheduled in due {
            let market_id = scheduled.market_id.clone();
            let config = scheduled.config.clone();
            let ts = util::epoch_ms();
            {
                let mut registry = state.registry.write().unwrap();
                if let Some(market) = registry.markets.get_mut(&market_id) {
                    // Preserve the live status; only parameters change.
                    let status = market.config.status;
                    let mut new_config = config.clone();
                    new_config.status = status;
                    market.config = new_config.clone();
                    let engines = state.engines.read().unwrap();
                    if let Some(engine) = engines.get(&market_id) {
                        let mut core = engine.lock().unwrap();
                        let _ = core.set_config(new_config, ts);
                    }
                }
            }
            state.audit(
                &format!("scheduler"),
                "market_config_activated",
                &market_id,
                None,
                Some(serde_json::to_value(&config).unwrap_or_default()),
                Some(format!("scheduled by {}", scheduled.scheduled_by)),
            );
            state.broadcast(
                "platform",
                serde_json::json!({ "type": "platform", "event": "config_activated", "market": market_id }),
            );
        }
    }
}

/// Continuous reconciliation (FR-R3): ledger expectations vs adapter
/// reported on-chain balances; discrepancies file breaks.
pub async fn reconciliation_task(state: Arc<AppState>) {
    let interval_secs = state.config.recon_interval_secs.max(5);
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(interval_secs));
    loop {
        interval.tick().await;
        let assets: Vec<String> = state
            .registry
            .read()
            .unwrap()
            .assets
            .keys()
            .cloned()
            .collect();
        let mut summary = Vec::new();
        for asset in assets {
            let expected = {
                let ledger = state.ledger.lock().unwrap();
                ledger
                    .balance(crate::state::CUSTODY_HOT_ACCOUNT, &asset)
                    .checked_neg()
                    .unwrap_or(engine::Decimal::zero())
            };
            let actual = state
                .chain_balances
                .read()
                .unwrap()
                .get(&asset)
                .cloned()
                .unwrap_or(engine::Decimal::zero());
            let scope = format!("custody:hot:{asset}");
            let break_id = {
                let mut ledger = state.ledger.lock().unwrap();
                ledger.reconcile_scope(&scope, expected, actual, util::epoch_ms())
            };
            summary.push(serde_json::json!({
                "scope": scope,
                "expected": expected.to_canonical(),
                "actual": actual.to_canonical(),
                "delta": expected.checked_sub(&actual).unwrap_or(engine::Decimal::zero()).to_canonical(),
                "break_id": break_id,
            }));
        }
        let open_breaks = {
            let ledger = state.ledger.lock().unwrap();
            ledger
                .breaks()
                .iter()
                .filter(|b| b.status == ledger::BreakStatus::Open)
                .count()
        };
        let report = serde_json::json!({
            "status": if open_breaks == 0 { "clean" } else { "breaks" },
            "scopes": summary,
            "open_breaks": open_breaks,
            "ts": util::iso8601(util::epoch_ms()),
        });
        *state.recon_status.lock().unwrap() = Some(report);
    }
}

/// Hot wallet ratio monitor (FR-W4): breaches alert and auto-gate
/// withdrawals until rebalanced.
pub async fn hot_wallet_monitor(state: Arc<AppState>) {
    let mut interval = tokio::time::interval(std::time::Duration::from_secs(30));
    loop {
        interval.tick().await;
        let assets: Vec<String> = state
            .registry
            .read()
            .unwrap()
            .assets
            .keys()
            .cloned()
            .collect();
        for asset in assets {
            // FR-W4 bounds the ON-CHAIN hot wallet holdings (reported by
            // settlement adapters) against platform-tracked value; cold
            // storage holds the remainder.
            let hot = state
                .chain_balances
                .read()
                .unwrap()
                .get(&asset)
                .cloned()
                .unwrap_or(engine::Decimal::zero());
            let tracked = {
                let ledger = state.ledger.lock().unwrap();
                let mut tracked = engine::Decimal::zero();
                for entry in ledger.entries() {
                    if entry.asset == asset
                        && entry.account != crate::state::CUSTODY_HOT_ACCOUNT
                        && entry.account != crate::state::FEE_TREASURY_ACCOUNT
                    {
                        tracked = tracked.checked_add(&entry.amount).unwrap_or(tracked);
                    }
                }
                tracked
            };
            if tracked.is_zero() {
                continue;
            }
            let ratio = hot.mantissa as f64 / tracked.mantissa as f64;
            if ratio > state.config.hot_wallet_max_ratio {
                tracing::warn!(
                    "hot wallet ratio {ratio:.3} for {asset} exceeds {:.3}; gating withdrawals",
                    state.config.hot_wallet_max_ratio
                );
                if !state
                    .withdrawals_gated
                    .load(std::sync::atomic::Ordering::SeqCst)
                {
                    state
                        .withdrawals_gated
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                    state.switches.write().unwrap().withdrawals = true;
                    state.broadcast(
                        "platform",
                        serde_json::json!({
                            "type": "platform",
                            "event": "hot_wallet_breach",
                            "asset": asset,
                            "ratio": ratio,
                            "action": "withdrawals_gated",
                        }),
                    );
                }
            }
        }
    }
}

/// Broadcast channel bookkeeping helper for tests.
pub fn hub_capacity() -> usize {
    // Capacity is fixed at construction (4096 in AppState::new).
    4096
}
