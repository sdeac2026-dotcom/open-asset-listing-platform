//! Central application state: registry, engines, ledger, accounts, market
//! data, kill switches, audit, and the trading operations that tie them
//! together. The in-process composition is deliberate (ADR-004): every
//! component is a replaceable module; the storage trait and per-market
//! engine sharding define the scale-out path.

use crate::auth::{Scope, SessionStore};
use crate::model::ApiKey;
use crate::model::*;
use crate::util;
use engine::types::*;
use engine::Decimal;
use engine::Event;
use engine::MatchingCore;
use ledger::{Ledger, LedgerEvent};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::broadcast;

/// Platform-controlled ledger accounts (shared across assets; the ledger
/// keys by (account, asset)).
pub const CUSTODY_HOT_ACCOUNT: u64 = 9_000_000_000_001;
pub const FEE_TREASURY_ACCOUNT: u64 = 9_000_000_000_002;

// ---------------------------------------------------------------------
// Fee schedules (FR-T6: versioned, prospective)
// ---------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScheduledConfig {
    pub activate_at_epoch_ms: u64,
    pub market_id: String,
    pub config: MarketConfig,
    pub scheduled_by: String,
}

// ---------------------------------------------------------------------
// Market data buffers (FR-D)
// ---------------------------------------------------------------------

#[derive(Clone, Debug, Serialize)]
pub struct OrderView {
    pub order_id: u64,
    pub market: String,
    pub account_id: u64,
    pub side: Side,
    #[serde(rename = "type")]
    pub order_type: OrderType,
    pub tif: TimeInForce,
    pub post_only: bool,
    pub price: Option<String>,
    pub qty: String,
    pub filled: String,
    pub status: OrderStatusView,
    pub idem: String,
    pub created_at: u64,
    pub updated_at: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderStatusView {
    Open,
    PartiallyFilled,
    Filled,
    Canceled,
    Rejected,
}

#[derive(Clone, Debug, Serialize)]
pub struct TradeView {
    pub trade_id: u64,
    pub market: String,
    pub price: String,
    pub qty: String,
    pub maker_order_id: u64,
    pub taker_order_id: u64,
    pub maker_account: u64,
    pub taker_account: u64,
    pub maker_fee: String,
    pub taker_fee: String,
    pub ts: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct TickerView {
    pub market: String,
    pub last: Option<String>,
    pub bid: Option<String>,
    pub ask: Option<String>,
    pub open: Option<String>,
    pub high: Option<String>,
    pub low: Option<String>,
    pub volume_base: String,
    pub volume_quote: String,
    pub trades: u64,
    pub ts: u64,
}

#[derive(Clone, Debug)]
pub struct Candle {
    pub open: Option<Decimal>,
    pub high: Option<Decimal>,
    pub low: Option<Decimal>,
    pub close: Option<Decimal>,
    pub volume: Decimal,
    pub quote_volume: Decimal,
    pub trades: u64,
}

impl Default for Candle {
    fn default() -> Self {
        Candle {
            open: None,
            high: None,
            low: None,
            close: None,
            volume: Decimal::zero(),
            quote_volume: Decimal::zero(),
            trades: 0,
        }
    }
}

pub type CandleMap = BTreeMap<u64, Candle>; // minute bucket -> candle

#[derive(Default)]
pub struct MarketDataState {
    pub trades: HashMap<String, VecDeque<TradeView>>,
    pub tickers: HashMap<String, TickerView>,
    pub open_price: HashMap<String, Option<Decimal>>,
    pub candles: HashMap<String, CandleMap>,
    /// market -> (order_id -> view)
    pub orders: HashMap<String, HashMap<u64, OrderView>>,
    /// account -> market -> order ids
    pub account_orders: HashMap<u64, HashMap<String, Vec<u64>>>,
    /// Next trade id.
    pub next_trade_id: u64,
    /// 24h rolling quote volume per market (for the transparency page).
    pub rolling_volume_quote: HashMap<String, Decimal>,
}

// ---------------------------------------------------------------------
// Idempotent response cache (FR-T8)
// ---------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CachedResponse {
    pub status: u16,
    pub body: serde_json::Value,
}

// ---------------------------------------------------------------------
// App state
// ---------------------------------------------------------------------

pub struct AppState {
    pub started_at: u64,
    pub config: crate::config::ServerConfig,
    pub registry: RwLock<Registry>,
    /// market id -> engine behind its own mutex (sharding unit, ADR-004).
    pub engines: RwLock<HashMap<String, std::sync::Mutex<MatchingCore>>>,
    pub ledger: Mutex<Ledger>,
    pub accounts: RwLock<HashMap<u64, Account>>,
    pub accounts_by_name: RwLock<HashMap<String, u64>>,
    pub api_keys: RwLock<HashMap<String, ApiKey>>,
    pub sessions: SessionStore,
    pub switches: RwLock<KillSwitchState>,
    /// Fast-path flags mirrored from KillSwitchState for the order path.
    pub trade_halted: AtomicBool,
    pub withdrawals_gated: AtomicBool,
    pub onboarding_frozen: AtomicBool,
    pub audit: Mutex<Vec<AuditEvent>>,
    pub withdrawals: RwLock<HashMap<u64, Withdrawal>>,
    pub withdrawal_idem: Mutex<HashMap<String, u64>>,
    pub order_idem: Mutex<HashMap<(u64, String), CachedResponse>>,
    /// (account, asset) -> reserved amount (base or quote units).
    pub reservations: Mutex<HashMap<(u64, String), Decimal>>,
    pub market_data: Mutex<MarketDataState>,
    /// (channel, json payload) broadcast to every connected WS client.
    pub hub: broadcast::Sender<(String, String)>,
    pub jurisdictions: RwLock<JurisdictionTable>,
    /// Withdrawal policy engine configuration.
    pub withdrawal_policy: RwLock<crate::policy::WithdrawalPolicy>,
    /// On-chain balances reported by settlement adapters (recon input).
    pub chain_balances: RwLock<HashMap<String, Decimal>>,
    pub recon_status: Mutex<Option<serde_json::Value>>,
    pub pending_configs: Mutex<Vec<ScheduledConfig>>,
    pub deposits: Mutex<Vec<serde_json::Value>>,
    pub nonce_used: Mutex<std::collections::HashSet<String>>,
}

pub struct Registry {
    pub assets: HashMap<String, AssetRecord>,
    pub markets: HashMap<String, MarketRecord>,
    pub listings: HashMap<u64, ListingApplication>,
    pub next_listing_id: u64,
}

impl AppState {
    pub fn new(config: crate::config::ServerConfig) -> Arc<Self> {
        let (hub, _) = broadcast::channel(4096);
        Arc::new(AppState {
            started_at: util::epoch_ms(),
            config,
            registry: RwLock::new(Registry {
                assets: HashMap::new(),
                markets: HashMap::new(),
                listings: HashMap::new(),
                next_listing_id: 1,
            }),
            engines: RwLock::new(HashMap::new()),
            ledger: Mutex::new(Ledger::new()),
            accounts: RwLock::new(HashMap::new()),
            accounts_by_name: RwLock::new(HashMap::new()),
            api_keys: RwLock::new(HashMap::new()),
            sessions: SessionStore::default(),
            switches: RwLock::new(KillSwitchState::default()),
            trade_halted: AtomicBool::new(false),
            withdrawals_gated: AtomicBool::new(false),
            onboarding_frozen: AtomicBool::new(false),
            audit: Mutex::new(Vec::new()),
            withdrawals: RwLock::new(HashMap::new()),
            withdrawal_idem: Mutex::new(HashMap::new()),
            order_idem: Mutex::new(HashMap::new()),
            reservations: Mutex::new(HashMap::new()),
            market_data: Mutex::new(MarketDataState::default()),
            hub,
            jurisdictions: RwLock::new(JurisdictionTable::default()),
            withdrawal_policy: RwLock::new(crate::policy::WithdrawalPolicy::default()),
            chain_balances: RwLock::new(HashMap::new()),
            recon_status: Mutex::new(None),
            pending_configs: Mutex::new(Vec::new()),
            deposits: Mutex::new(Vec::new()),
            nonce_used: Mutex::new(std::collections::HashSet::new()),
        })
    }

    pub fn broadcast(&self, channel: &str, payload: serde_json::Value) {
        let _ = self.hub.send((channel.to_string(), payload.to_string()));
    }

    pub fn audit(
        &self,
        actor: &str,
        action: &str,
        subject: &str,
        before: Option<serde_json::Value>,
        after: Option<serde_json::Value>,
        reason: Option<String>,
    ) {
        let entry = AuditEvent {
            audit_id: util::next_id(),
            ts: util::epoch_ms(),
            actor: actor.to_string(),
            action: action.to_string(),
            subject: subject.to_string(),
            before,
            after,
            reason,
        };
        self.audit.lock().unwrap().push(entry);
    }

    // -----------------------------------------------------------------
    // Reservations: funds locked by resting orders
    // -----------------------------------------------------------------

    fn reserved(&self, account: u64, asset: &str) -> Decimal {
        self.reservations
            .lock()
            .unwrap()
            .get(&(account, asset.to_string()))
            .cloned()
            .unwrap_or(Decimal::zero())
    }

    fn reserve_more(&self, account: u64, asset: &str, delta: Decimal) -> Result<(), String> {
        let mut map = self.reservations.lock().unwrap();
        let key = (account, asset.to_string());
        let cur = map.get(&key).cloned().unwrap_or(Decimal::zero());
        let next = cur
            .checked_add(&delta)
            .map_err(|_| "reservation overflow".to_string())?;
        map.insert(key, next);
        Ok(())
    }

    fn release(&self, account: u64, asset: &str, delta: Decimal) {
        let mut map = self.reservations.lock().unwrap();
        let key = (account, asset.to_string());
        let cur = map.get(&key).cloned().unwrap_or(Decimal::zero());
        let next = match cur.checked_sub(&delta) {
            Ok(v) if v.is_negative() => {
                // Over-release attempt: an invariant break that must never
                // be silently absorbed. Clamp at zero so `available` can
                // never exceed the ledger balance, and warn so the anomaly
                // is observable in logs (custody-grade accounting rule).
                tracing::warn!(
                    "reservation over-release clamped: account {account} asset {asset} \
                     reserved {cur}, attempted release {delta}"
                );
                Decimal::zero()
            }
            Ok(v) => v,
            Err(_) => Decimal::zero(),
        };
        if next.is_zero() {
            map.remove(&key);
        } else {
            map.insert(key, next);
        }
    }

    /// Available (spendable) balance = ledger balance - reserved.
    pub fn available(&self, account: u64, asset: &str) -> Decimal {
        let balance = self.ledger.lock().unwrap().balance(account, asset);
        balance
            .checked_sub(&self.reserved(account, asset))
            .unwrap_or(Decimal::zero())
    }

    // -----------------------------------------------------------------
    // Trading operations (the FR-T2 data flow of Section 5.2)
    // -----------------------------------------------------------------

    /// Place an order: pre-trade risk, engine placement, ledger posting,
    /// reservation management, market data broadcast. Returns the response
    /// body (also cached for idempotent replays).
    pub fn place_order(
        &self,
        account_id: u64,
        market_id: &str,
        mut order: PlaceOrder,
    ) -> Result<serde_json::Value, (u16, String, String)> {
        // (status, code, detail) error triple.
        order.account = account_id;
        order.ts = util::epoch_ms();
        if order.idem.is_empty() {
            order.idem = format!("auto-{}", util::next_id());
        }
        let idem = order.idem.clone();

        // Idempotency (FR-T8).
        {
            let cache = self.order_idem.lock().unwrap();
            if let Some(hit) = cache.get(&(account_id, idem.clone())) {
                return Ok(json!({
                    "duplicate": true,
                    "original": hit.body,
                }));
            }
        }

        // Kill switch: global or per market (FR-M2, 2s target; in-process
        // it is immediate).
        if self.trade_halted.load(Ordering::SeqCst) {
            return Err((
                409,
                "trading_halted".to_string(),
                "global trade halt is active".into(),
            ));
        }
        {
            let switches = self.switches.read().unwrap();
            if switches.markets.get(market_id).copied().unwrap_or(false) {
                return Err((
                    409,
                    "trading_halted".to_string(),
                    format!("market {market_id} is halted"),
                ));
            }
        }

        // Account gating (FR-A1, FR-A3, FR-A7).
        {
            let accounts = self.accounts.read().unwrap();
            let account = accounts.get(&account_id).ok_or((
                403u16,
                "account_not_found".to_string(),
                "account missing".to_string(),
            ))?;
            if account.tier == AccountTier::Unverified {
                return Err((
                    403,
                    "tier_not_permitted".to_string(),
                    "unverified accounts cannot trade".into(),
                ));
            }
            if account.status == AccountStatus::Quarantined {
                return Err((
                    403,
                    "account_quarantined".to_string(),
                    "pending compliance review".into(),
                ));
            }
            if account.status == AccountStatus::Frozen {
                return Err((
                    403,
                    "account_frozen".to_string(),
                    "account is frozen".into(),
                ));
            }
            if let Some(level) = self
                .jurisdictions
                .read()
                .unwrap()
                .level_for(&account.jurisdiction)
            {
                if level == "block_trading" {
                    return Err((
                        403,
                        "jurisdiction_blocked".to_string(),
                        "trading not available in your jurisdiction".into(),
                    ));
                }
            }
        }

        // Market lookup.
        let (base, quote, quote_prec) = {
            let registry = self.registry.read().unwrap();
            let market = registry.markets.get(market_id).ok_or((
                404u16,
                "market_not_found".to_string(),
                format!("unknown market {market_id}"),
            ))?;
            let quote_prec = registry
                .assets
                .get(&market.quote)
                .map(|a| a.precision)
                .unwrap_or(7);
            (market.base.clone(), market.quote.clone(), quote_prec)
        };

        // Pre-trade balance sufficiency (Section 5.2 checkpoint 1).
        match (order.side, order.order_type, &order.price) {
            (Side::Ask, _, _) => {
                let qty = order.qty.with_scale(7).map_err(|_| {
                    (
                        400u16,
                        "invalid_qty".to_string(),
                        "quantity precision".to_string(),
                    )
                })?;
                let available = self.available(account_id, &base);
                if qty > available {
                    return Err((
                        400,
                        "insufficient_funds".to_string(),
                        format!("available {base}: {available}"),
                    ));
                }
            }
            (Side::Bid, OrderType::Market, _) => {
                let qty = order.qty.with_scale(7).map_err(|_| {
                    (
                        400u16,
                        "invalid_qty".to_string(),
                        "quantity precision".to_string(),
                    )
                })?;
                let est = {
                    let engines = self.engines.read().unwrap();
                    let engine = engines.get(market_id).ok_or((
                        404u16,
                        "market_not_found".to_string(),
                        "engine missing".to_string(),
                    ))?;
                    let core = engine.lock().unwrap();
                    match core.best_price(Side::Ask) {
                        Some(p) => p.notional(&qty).map_err(|_| {
                            (
                                400u16,
                                "math_overflow".to_string(),
                                "estimate overflow".to_string(),
                            )
                        })?,
                        None => Decimal::zero(),
                    }
                };
                let available = self.available(account_id, &quote);
                if est > available {
                    return Err((
                        400,
                        "insufficient_funds".to_string(),
                        format!("available {quote}: {available}"),
                    ));
                }
            }
            (Side::Bid, OrderType::Limit, Some(price)) => {
                let notional = price.notional(&order.qty).map_err(|_| {
                    (
                        400u16,
                        "math_overflow".to_string(),
                        "notional overflow".to_string(),
                    )
                })?;
                let available = self.available(account_id, &quote);
                if notional > available {
                    return Err((
                        400,
                        "insufficient_funds".to_string(),
                        format!("available {quote}: {available}"),
                    ));
                }
            }
            (Side::Bid, OrderType::Limit, None) => {
                return Err((
                    400,
                    "missing_price".to_string(),
                    "limit order requires price".into(),
                ))
            }
        }

        // Depth before (for delta computation).
        let depth_before = self.depth_snapshot(market_id, 50);

        // Engine placement.
        let (events, outcome) = {
            let engines = self.engines.read().unwrap();
            let engine_mutex = engines.get(market_id).ok_or((
                404u16,
                "market_not_found".to_string(),
                "engine missing".to_string(),
            ))?;
            let mut core = engine_mutex.lock().unwrap();
            let first_event_seq = core.last_seq();
            let outcome = core.place(order.clone());
            let events: Vec<Event> = core
                .events()
                .iter()
                .skip_while(|e| e.seq() <= first_event_seq)
                .cloned()
                .collect();
            (events, outcome)
        };

        let result = match outcome {
            Ok(out) => out,
            Err(reason) => {
                let body = json!({
                    "status": "rejected",
                    "reason": reason.code(),
                    "detail": reason.detail(),
                    "idem": idem,
                });
                return Err((400, reason.code().to_string(), reason.detail().to_string()));
            }
        };

        // Reserve resting funds and process fills through the ledger.
        self.process_engine_events(market_id, &base, &quote, quote_prec, &events, account_id);

        // Reserve the remaining resting GTC quantity.
        if result.status == OrderStatus::Open {
            match order.side {
                Side::Ask => {
                    let remaining = result.remaining;
                    self.reserve_more(account_id, &base, remaining)
                        .map_err(|e| (500u16, "internal".to_string(), e))?;
                }
                Side::Bid => {
                    if let Some(price) = order.price.as_ref() {
                        let remaining = result.remaining;
                        let notional = price.notional(&remaining).map_err(|_| {
                            (
                                500u16,
                                "math_overflow".to_string(),
                                "reservation overflow".to_string(),
                            )
                        })?;
                        self.reserve_more(account_id, &quote, notional)
                            .map_err(|e| (500u16, "internal".to_string(), e))?;
                    }
                }
            }
        }

        // Depth delta broadcast (FR-D2).
        let depth_after = self.depth_snapshot(market_id, 50);
        let delta = compute_depth_delta(&depth_before, &depth_after);
        if !delta.changes.is_empty() {
            self.broadcast(
                &format!("book.{market_id}"),
                json!({
                    "type": "delta",
                    "channel": format!("book.{market_id}"),
                    "last_seq": depth_after.last_seq,
                    "changes": delta.changes,
                }),
            );
        }

        let body = json!({
            "order_id": result.order_id,
            "market": market_id,
            "status": util::lc_snake(result.status),
            "filled": result.filled.to_canonical(),
            "remaining": result.remaining.to_canonical(),
            "taker_fee": result.taker_fee.to_canonical(),
            "fills": result.fills,
            "idem": idem,
        });

        // Cache the idempotent response.
        {
            let mut cache = self.order_idem.lock().unwrap();
            cache.insert(
                (account_id, idem),
                CachedResponse {
                    status: 200,
                    body: body.clone(),
                },
            );
        }
        Ok(body)
    }

    /// Process engine events: ledger posting for fills, reservation
    /// releases, trade records, user-channel broadcasts.
    fn process_engine_events(
        &self,
        market_id: &str,
        base: &str,
        quote: &str,
        quote_prec: u8,
        events: &[Event],
        taker_account: u64,
    ) {
        for event in events {
            match event {
                Event::Fill {
                    seq,
                    ts,
                    maker_order_id,
                    maker_account,
                    taker_order_id,
                    taker_account,
                    price,
                    qty,
                    maker_fee,
                    taker_fee,
                    ..
                } => {
                    let buyer =
                        if side_of_order(self, market_id, *maker_order_id) == Some(Side::Bid) {
                            *maker_account
                        } else {
                            *taker_account
                        };
                    let seller = if buyer == *maker_account {
                        *taker_account
                    } else {
                        *maker_account
                    };
                    // Post the balanced trade event to the ledger (FR-R in
                    // the trade path: paired entries for buyer and seller).
                    // Notional at quote precision: keeps ledger legs on a
                    // single scale per asset (balances render exactly).
                    let quote_qty = price
                        .notional(qty)
                        .and_then(|n| n.with_scale(quote_prec))
                        .unwrap_or(Decimal::zero());
                    let event_id = format!("trade:{market_id}:{seq}");
                    let ledger_event = ledger::trade_event(
                        event_id,
                        *ts,
                        buyer,
                        seller,
                        FEE_TREASURY_ACCOUNT,
                        base,
                        quote,
                        qty.clone(),
                        quote_qty,
                        if buyer == *taker_account {
                            taker_fee.clone()
                        } else {
                            maker_fee.clone()
                        },
                        if seller == *taker_account {
                            taker_fee.clone()
                        } else {
                            maker_fee.clone()
                        },
                    );
                    if let Err(e) = self.ledger.lock().unwrap().post(ledger_event) {
                        tracing::error!("ledger post failed for fill: {e}");
                    }
                    // Release the maker's reservation for the filled qty
                    // (the resting order reserved exactly this qty).
                    release_fill_reservations(
                        self,
                        market_id,
                        base,
                        quote,
                        *maker_order_id,
                        *maker_account,
                        price,
                        qty,
                    );
                    // Taker view refresh only — NO reservation release:
                    // the taker's filled quantity is settled directly by
                    // the ledger trade event above, and only the resting
                    // REMAINDER of a GTC taker order is ever reserved
                    // (reserved after the fills, in place_order), so a
                    // release here would over-release and push `available`
                    // above the ledger balance.
                    if *taker_order_id > 0 {
                        refresh_taker_order_view(self, market_id, *taker_order_id);
                    }
                    // Market data: trade record + candle + ticker inputs.
                    let trade = self.record_trade(market_id, event);
                    self.broadcast(
                        &format!("trades.{market_id}"),
                        json!({ "type": "trade", "channel": format!("trades.{market_id}"), "trade": trade }),
                    );
                    // Private user events.
                    self.broadcast(
                        &format!("user.{buyer}"),
                        json!({ "type": "fill", "side": "buy", "market": market_id, "price": price.to_canonical(), "qty": qty.to_canonical() }),
                    );
                    self.broadcast(
                        &format!("user.{seller}"),
                        json!({ "type": "fill", "side": "sell", "market": market_id, "price": price.to_canonical(), "qty": qty.to_canonical() }),
                    );
                    let _ = taker_account;
                }
                Event::OrderCanceled {
                    order_id,
                    remaining,
                    account,
                    ..
                } => {
                    self.release_resting_reservation(
                        market_id,
                        base,
                        quote,
                        *order_id,
                        *account,
                        remaining.clone(),
                    );
                    self.update_order_status(market_id, *order_id, OrderStatusView::Canceled);
                    self.broadcast(
                        &format!("user.{account}"),
                        json!({ "type": "order_canceled", "market": market_id, "order_id": order_id }),
                    );
                }
                Event::OrderAccepted { order_id, .. } => {
                    self.record_order_accepted(market_id, taker_account, *order_id, events);
                    let _ = order_id;
                }
                Event::OrderRejected {
                    account, reason, ..
                } => {
                    self.broadcast(
                        &format!("user.{account}"),
                        json!({ "type": "order_rejected", "market": market_id, "reason": reason.code() }),
                    );
                }
                Event::OrderRested {
                    order_id,
                    price,
                    remaining,
                    account,
                    ..
                } => {
                    self.record_order_rested(
                        market_id,
                        *order_id,
                        price.clone(),
                        remaining.clone(),
                    );
                    self.broadcast(
                        &format!("user.{account}"),
                        json!({ "type": "order_open", "market": market_id, "order_id": order_id, "price": price.to_canonical(), "remaining": remaining.to_canonical() }),
                    );
                }
                _ => {}
            }
        }
    }

    fn record_trade(&self, market_id: &str, event: &Event) -> TradeView {
        if let Event::Fill {
            seq,
            ts,
            price,
            qty,
            maker_order_id,
            taker_order_id,
            maker_account,
            taker_account,
            maker_fee,
            taker_fee,
            ..
        } = event
        {
            let mut md = self.market_data.lock().unwrap();
            let trade_id = md.next_trade_id + 1;
            md.next_trade_id = trade_id;
            let view = TradeView {
                trade_id,
                market: market_id.to_string(),
                price: price.to_canonical(),
                qty: qty.to_canonical(),
                maker_order_id: *maker_order_id,
                taker_order_id: *taker_order_id,
                maker_account: *maker_account,
                taker_account: *taker_account,
                maker_fee: maker_fee.to_canonical(),
                taker_fee: taker_fee.to_canonical(),
                ts: *ts,
            };
            let deque = md.trades.entry(market_id.to_string()).or_default();
            deque.push_back(view.clone());
            while deque.len() > 5000 {
                deque.pop_front();
            }
            // Candle accumulation (1-minute buckets, UTC).
            let minute = ts / 60_000;
            let map = md.candles.entry(market_id.to_string()).or_default();
            let candle = map.entry(minute).or_default();
            if candle.open.is_none() {
                candle.open = Some(price.clone());
            }
            candle.high = match candle.high.take() {
                Some(h) if h >= *price => Some(h),
                _ => Some(price.clone()),
            };
            candle.low = match candle.low.take() {
                Some(l) if l <= *price => Some(l),
                _ => Some(price.clone()),
            };
            candle.close = Some(price.clone());
            candle.volume = candle
                .volume
                .checked_add(qty)
                .unwrap_or(candle.volume.clone());
            let quote_qty = price.notional(qty).unwrap_or(Decimal::zero());
            candle.quote_volume = candle
                .quote_volume
                .checked_add(&quote_qty)
                .unwrap_or(candle.quote_volume.clone());
            candle.trades += 1;
            // Rolling 24h quote volume for transparency.
            let rv = md
                .rolling_volume_quote
                .entry(market_id.to_string())
                .or_insert(Decimal::zero());
            *rv = rv.checked_add(&quote_qty).unwrap_or(rv.clone());
            // Session open price (ticker "open") is the first trade of the
            // process; record it once.
            md.open_price
                .entry(market_id.to_string())
                .or_insert(Some(price.clone()));
            view
        } else {
            unreachable!("record_trade expects a fill event")
        }
    }

    fn record_order_accepted(
        &self,
        market_id: &str,
        account: u64,
        order_id: u64,
        events: &[Event],
    ) {
        let accepted = events.iter().rev().find_map(|e| match e {
            Event::OrderAccepted {
                order_id: id,
                side,
                order_type,
                tif,
                post_only,
                price,
                qty,
                idem,
                ..
            } if *id == order_id => Some((
                *side,
                *order_type,
                *tif,
                *post_only,
                price.clone(),
                qty.clone(),
                idem.clone(),
            )),
            _ => None,
        });
        let Some((side, order_type, tif, post_only, price, qty, idem)) = accepted else {
            return;
        };
        let now = util::epoch_ms();
        let mut md = self.market_data.lock().unwrap();
        let view = OrderView {
            order_id,
            market: market_id.to_string(),
            account_id: account,
            side,
            order_type,
            tif,
            post_only,
            price: price.map(|p| p.to_canonical()),
            qty: qty.to_canonical(),
            filled: Decimal::zero().to_canonical(),
            status: OrderStatusView::Open,
            idem,
            created_at: now,
            updated_at: now,
        };
        md.orders
            .entry(market_id.to_string())
            .or_default()
            .insert(order_id, view);
        md.account_orders
            .entry(account)
            .or_default()
            .entry(market_id.to_string())
            .or_default()
            .push(order_id);
    }

    fn record_order_rested(
        &self,
        market_id: &str,
        order_id: u64,
        price: Decimal,
        remaining: Decimal,
    ) {
        let mut md = self.market_data.lock().unwrap();
        if let Some(orders) = md.orders.get_mut(market_id) {
            if let Some(view) = orders.get_mut(&order_id) {
                view.status = if remaining < view_qty(&view.qty) {
                    OrderStatusView::PartiallyFilled
                } else {
                    OrderStatusView::Open
                };
                view.updated_at = util::epoch_ms();
                let _ = price;
            }
        }
    }

    fn update_order_status(&self, market_id: &str, order_id: u64, status: OrderStatusView) {
        let mut md = self.market_data.lock().unwrap();
        if let Some(orders) = md.orders.get_mut(market_id) {
            if let Some(view) = orders.get_mut(&order_id) {
                view.status = status;
                view.updated_at = util::epoch_ms();
            }
        }
    }

    fn release_resting_reservation(
        &self,
        market_id: &str,
        base: &str,
        quote: &str,
        order_id: u64,
        account: u64,
        remaining: Decimal,
    ) {
        let side = side_of_order(self, market_id, order_id);
        match side {
            Some(Side::Ask) => self.release(account, base, remaining),
            Some(Side::Bid) => {
                // Price needed to convert remaining qty to quote.
                let price = price_of_order(self, market_id, order_id);
                if let Some(p) = price {
                    let notional = p
                        .notional(&remaining)
                        .and_then(|n| n.with_scale(p.scale))
                        .unwrap_or(Decimal::zero());
                    self.release(account, quote, notional);
                }
            }
            None => {}
        }
    }

    /// Top-N depth snapshot for market data.
    pub fn depth_snapshot(&self, market_id: &str, levels: usize) -> engine::events::BookSnapshot {
        let engines = self.engines.read().unwrap();
        if let Some(engine) = engines.get(market_id) {
            let core = engine.lock().unwrap();
            core.book_snapshot(levels)
        } else {
            engine::events::BookSnapshot {
                market: market_id.to_string(),
                last_seq: 0,
                bids: Vec::new(),
                asks: Vec::new(),
            }
        }
    }

    /// Cancel an order: engine cancel, reservation release, broadcast.
    pub fn cancel_order(
        &self,
        account_id: u64,
        market_id: &str,
        order_id: u64,
    ) -> Result<serde_json::Value, (u16, String, String)> {
        // Ownership check.
        {
            let md = self.market_data.lock().unwrap();
            let owned = md
                .orders
                .get(market_id)
                .and_then(|m| m.get(&order_id))
                .map(|o| o.account_id == account_id)
                .unwrap_or(false);
            if !owned {
                // Engine may still know it (terminal orders stay queryable).
                let engines = self.engines.read().unwrap();
                if let Some(engine) = engines.get(market_id) {
                    let core = engine.lock().unwrap();
                    match core.get_order(order_id) {
                        Some(o) if o.account == account_id => {}
                        Some(_) => {
                            return Err((
                                403,
                                "not_owner".to_string(),
                                "order belongs to another account".into(),
                            ))
                        }
                        None => {
                            return Err((
                                404,
                                "order_not_found".to_string(),
                                "no such order".into(),
                            ))
                        }
                    }
                } else {
                    return Err((404, "market_not_found".to_string(), "no such market".into()));
                }
            }
        }
        let (base, quote, quote_prec) = {
            let registry = self.registry.read().unwrap();
            let market = registry.markets.get(market_id).ok_or((
                404u16,
                "market_not_found".to_string(),
                "no such market".into(),
            ))?;
            let quote_prec = registry
                .assets
                .get(&market.quote)
                .map(|a| a.precision)
                .unwrap_or(7);
            (market.base.clone(), market.quote.clone(), quote_prec)
        };
        let depth_before = self.depth_snapshot(market_id, 50);
        let (events, result) = {
            let engines = self.engines.read().unwrap();
            let engine_mutex = engines.get(market_id).ok_or((
                404u16,
                "market_not_found".to_string(),
                "engine missing".to_string(),
            ))?;
            let mut core = engine_mutex.lock().unwrap();
            let first_event_seq = core.last_seq();
            let result = core.cancel(order_id, util::epoch_ms());
            let events: Vec<Event> = core
                .events()
                .iter()
                .skip_while(|e| e.seq() <= first_event_seq)
                .cloned()
                .collect();
            (events, result)
        };
        result.map_err(|e| {
            (
                404,
                e.code.to_string(),
                format!("cancel failed: {}", e.code),
            )
        })?;
        self.process_engine_events(market_id, &base, &quote, quote_prec, &events, account_id);
        let depth_after = self.depth_snapshot(market_id, 50);
        let delta = compute_depth_delta(&depth_before, &depth_after);
        if !delta.changes.is_empty() {
            self.broadcast(
                &format!("book.{market_id}"),
                json!({
                    "type": "delta",
                    "channel": format!("book.{market_id}"),
                    "last_seq": depth_after.last_seq,
                    "changes": delta.changes,
                }),
            );
        }
        Ok(json!({ "order_id": order_id, "market": market_id, "status": "canceled" }))
    }
}

// ---------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------

fn view_qty(qty: &str) -> Decimal {
    Decimal::parse(qty).unwrap_or(Decimal::zero())
}

fn side_of_order(state: &AppState, market_id: &str, order_id: u64) -> Option<Side> {
    let engines = state.engines.read().unwrap();
    let engine = engines.get(market_id)?;
    let core = engine.lock().unwrap();
    core.get_order(order_id).map(|o| o.side)
}

fn price_of_order(state: &AppState, market_id: &str, order_id: u64) -> Option<Decimal> {
    let engines = state.engines.read().unwrap();
    let engine = engines.get(market_id)?;
    let core = engine.lock().unwrap();
    core.get_order(order_id).and_then(|o| o.price)
}

/// Release the maker's reservation for the filled quantity.
#[allow(clippy::too_many_arguments)]
fn release_fill_reservations(
    state: &AppState,
    market_id: &str,
    base: &str,
    quote: &str,
    maker_order_id: u64,
    maker_account: u64,
    price: &Decimal,
    qty: &Decimal,
) {
    let side = side_of_order(state, market_id, maker_order_id);
    match side {
        Some(Side::Ask) => state.release(maker_account, base, qty.clone()),
        Some(Side::Bid) => {
            let notional = price
                .notional(qty)
                .and_then(|n| n.with_scale(price.scale))
                .unwrap_or(Decimal::zero());
            state.release(maker_account, quote, notional);
        }
        None => {}
    }
    // Update the order view's filled quantity.
    let filled_now = {
        let engines = state.engines.read().unwrap();
        engines
            .get(market_id)
            .map(|e| {
                let core = e.lock().unwrap();
                core.get_order(maker_order_id).map(|o| o.filled)
            })
            .flatten()
    };
    if let Some(filled) = filled_now {
        let mut md = state.market_data.lock().unwrap();
        if let Some(orders) = md.orders.get_mut(market_id) {
            if let Some(view) = orders.get_mut(&maker_order_id) {
                view.filled = filled.to_canonical();
                view.status = if filled >= view_qty(&view.qty) {
                    OrderStatusView::Filled
                } else if filled.is_positive() {
                    OrderStatusView::PartiallyFilled
                } else {
                    OrderStatusView::Open
                };
                view.updated_at = util::epoch_ms();
            }
        }
    }
}

/// Keep the taker order's view (filled quantity / status) in sync after
/// a fill. No reservation release happens here — see the call site for
/// the accounting rationale.
fn refresh_taker_order_view(state: &AppState, market_id: &str, taker_order_id: u64) {
    let filled_now = {
        let engines = state.engines.read().unwrap();
        engines
            .get(market_id)
            .map(|e| {
                let core = e.lock().unwrap();
                core.get_order(taker_order_id).map(|o| o.filled)
            })
            .flatten()
    };
    if let Some(filled) = filled_now {
        let mut md = state.market_data.lock().unwrap();
        if let Some(orders) = md.orders.get_mut(market_id) {
            if let Some(view) = orders.get_mut(&taker_order_id) {
                view.filled = filled.to_canonical();
                view.status = if filled >= view_qty(&view.qty) {
                    OrderStatusView::Filled
                } else if filled.is_positive() {
                    OrderStatusView::PartiallyFilled
                } else {
                    OrderStatusView::Open
                };
                view.updated_at = util::epoch_ms();
            }
        }
    }
}

// ---------------------------------------------------------------------
// Depth delta computation (FR-D2: snapshot on subscribe, deltas after)
// ---------------------------------------------------------------------

#[derive(Serialize)]
pub struct DepthDelta {
    pub changes: Vec<serde_json::Value>,
}

pub fn compute_depth_delta(
    before: &engine::events::BookSnapshot,
    after: &engine::events::BookSnapshot,
) -> DepthDelta {
    let mut before_qty: HashMap<(char, String), String> = HashMap::new();
    for l in &before.bids {
        before_qty.insert(('b', l.price.to_canonical()), l.qty.to_canonical());
    }
    for l in &before.asks {
        before_qty.insert(('a', l.price.to_canonical()), l.qty.to_canonical());
    }
    let mut changes = Vec::new();
    let mut emit = |side: &str, price: String, qty: String, count: u64, old: Option<&String>| {
        let changed = match old {
            Some(old_qty) => *old_qty != qty,
            None => qty != "0",
        };
        if changed {
            changes.push(json!({ "side": side, "price": price, "qty": qty, "order_count": count }));
        }
    };
    let mut after_set: std::collections::HashSet<(char, String)> = std::collections::HashSet::new();
    for l in &after.bids {
        let price = l.price.to_canonical();
        after_set.insert(('b', price.clone()));
        emit(
            "bid",
            price,
            l.qty.to_canonical(),
            l.order_count,
            before_qty.get(&('b', l.price.to_canonical())),
        );
    }
    for l in &after.asks {
        let price = l.price.to_canonical();
        after_set.insert(('a', price.clone()));
        emit(
            "ask",
            price,
            l.qty.to_canonical(),
            l.order_count,
            before_qty.get(&('a', l.price.to_canonical())),
        );
    }
    // Removed levels.
    for (side_char, price) in before_qty.keys() {
        if !after_set.contains(&(*side_char, price.clone())) {
            let side = if *side_char == 'b' { "bid" } else { "ask" };
            changes.push(json!({ "side": side, "price": price, "qty": "0", "order_count": 0 }));
        }
    }
    DepthDelta { changes }
}

// Side detection for delta emission uses contains(); the canonical
// implementation below avoids the linear scan.
impl AppState {
    /// Compute the depth delta with canonical side tagging.
    pub fn depth_delta_canonical(
        &self,
        market_id: &str,
        before: &engine::events::BookSnapshot,
    ) -> serde_json::Value {
        let after = self.depth_snapshot(market_id, 50);
        let mut changes = Vec::new();
        let mut before_qty: HashMap<(char, String), (String, u64)> = HashMap::new();
        for l in &before.bids {
            before_qty.insert(
                ('b', l.price.to_canonical()),
                (l.qty.to_canonical(), l.order_count),
            );
        }
        for l in &before.asks {
            before_qty.insert(
                ('a', l.price.to_canonical()),
                (l.qty.to_canonical(), l.order_count),
            );
        }
        let mut emit =
            |side: &str, price: &str, qty: &str, count: u64, before: Option<&(String, u64)>| {
                let changed = match before {
                    Some((old_qty, _)) => *old_qty != qty,
                    None => qty != "0",
                };
                if changed {
                    changes.push(
                        json!({ "side": side, "price": price, "qty": qty, "order_count": count }),
                    );
                }
            };
        let after_bids: HashMap<String, (String, u64)> = after
            .bids
            .iter()
            .map(|l| {
                (
                    l.price.to_canonical(),
                    (l.qty.to_canonical(), l.order_count),
                )
            })
            .collect();
        let after_asks: HashMap<String, (String, u64)> = after
            .asks
            .iter()
            .map(|l| {
                (
                    l.price.to_canonical(),
                    (l.qty.to_canonical(), l.order_count),
                )
            })
            .collect();
        for (price, (qty, count)) in &after_bids {
            emit(
                "bid",
                price,
                qty,
                *count,
                before_qty.get(&('b', price.clone())),
            );
        }
        for ((side_char, price), (qty, count)) in &before_qty {
            if *side_char == 'b' && !after_bids.contains_key(price) {
                emit("bid", price, "0", 0, None);
            }
            let _ = count;
        }
        for (price, (qty, count)) in &after_asks {
            emit(
                "ask",
                price,
                qty,
                *count,
                before_qty.get(&('a', price.clone())),
            );
        }
        for ((side_char, price), (qty, count)) in &before_qty {
            if *side_char == 'a' && !after_asks.contains_key(price) {
                emit("ask", price, "0", 0, None);
            }
            let _ = (qty, count);
        }
        json!({
            "type": "delta",
            "channel": format!("book.{market_id}"),
            "last_seq": after.last_seq,
            "changes": changes,
        })
    }
}

// ---------------------------------------------------------------------
// Reservation accounting invariants (regression tests).
//
// Found during live verification: a fully-filled marketable order never
// reserves anything (only the RESTING remainder of a GTC order is
// reserved, after its fills), yet the fill path used to release the
// taker's "reservation" anyway → reserved went negative → `available`
// exceeded the ledger balance. These tests pin the invariants:
//   1. reserved >= 0 always, and available == balance - reserved;
//   2. a fully-filled taker holds no reservation at all;
//   3. resting-then-cancelled orders return reservations to exactly 0.
// ---------------------------------------------------------------------
#[cfg(test)]
mod reservation_tests {
    use super::*;
    use std::sync::Arc;

    const MARKET: &str = "AAA/BBB";

    fn asset(symbol: &str) -> AssetRecord {
        AssetRecord {
            symbol: symbol.into(),
            code: symbol.into(),
            issuer: format!("G{symbol}"),
            chain: "stellar".into(),
            precision: 7,
            lifecycle: AssetLifecycle::Public,
            supply: Decimal::parse("1000000.0000000").unwrap(),
            holder_count: 1,
            flags: AssetFlags {
                auth_revocable: false,
                auth_clawback: false,
                issuer_locked: false,
            },
            home_domain: String::new(),
            toml_verified: true,
            last_refresh_at: 0,
            evidence_hash: String::new(),
        }
    }

    fn account(id: u64, name: &str) -> Account {
        Account {
            id,
            username: name.into(),
            password_hash: String::new(),
            tier: AccountTier::Individual,
            totp_secret: String::new(),
            jurisdiction: String::new(),
            status: AccountStatus::Active,
            role: None,
        }
    }

    /// One market (AAA/BBB), two funded individual accounts.
    fn test_state() -> Arc<AppState> {
        let state = AppState::new(crate::config::ServerConfig::default());

        let config = MarketConfig {
            tick_size: Decimal::parse("0.0001000").unwrap(),
            min_qty: Decimal::parse("0.1000000").unwrap(),
            min_notional: Decimal::parse("0.1000000").unwrap(),
            base_scale: 7,
            quote_scale: 7,
            status: MarketStatus::Open,
            fee_schedule: FeeSchedule {
                schedule_id: 1,
                maker_bps: 10,
                taker_bps: 20,
            },
        };
        {
            let mut registry = state.registry.write().unwrap();
            registry.assets.insert("AAA".into(), asset("AAA"));
            registry.assets.insert("BBB".into(), asset("BBB"));
            registry.markets.insert(
                MARKET.into(),
                MarketRecord {
                    id: MARKET.into(),
                    base: "AAA".into(),
                    quote: "BBB".into(),
                    config: config.clone(),
                },
            );
        }
        state.engines.write().unwrap().insert(
            MARKET.to_string(),
            std::sync::Mutex::new(
                MatchingCore::new(MARKET.to_string(), config).expect("market config"),
            ),
        );

        {
            let mut accounts = state.accounts.write().unwrap();
            let mut by_name = state.accounts_by_name.write().unwrap();
            for (id, name) in [(1u64, "alice"), (2u64, "bob")] {
                accounts.insert(id, account(id, name));
                by_name.insert(name.into(), id);
            }
        }

        // Fund both accounts through the ledger (custody pairs the credit).
        let ts = util::epoch_ms();
        for (acct, pesa, pusd) in [
            (1u64, "500.0000000", "100.0000000"),
            (2u64, "200.0000000", "500.0000000"),
        ] {
            for (sym, amt) in [("AAA", pesa), ("BBB", pusd)] {
                let event = ledger::deposit_event(
                    format!("seed:{acct}:{sym}"),
                    ts,
                    acct,
                    CUSTODY_HOT_ACCOUNT,
                    sym,
                    Decimal::parse(amt).unwrap(),
                );
                state
                    .ledger
                    .lock()
                    .unwrap()
                    .post(event)
                    .expect("seed deposit posts");
            }
        }
        state
    }

    fn order(side: Side, price: &str, qty: &str, idem: &str) -> PlaceOrder {
        PlaceOrder {
            account: 0,
            side,
            order_type: OrderType::Limit,
            tif: TimeInForce::Gtc,
            post_only: false,
            price: Some(Decimal::parse(price).unwrap()),
            qty: Decimal::parse(qty).unwrap(),
            stp: StpPolicy::default(),
            idem: idem.into(),
            ts: 0,
        }
    }

    fn reserved_of(state: &AppState, acct: u64, asset: &str) -> Decimal {
        state.reserved(acct, asset)
    }

    fn assert_invariants(state: &AppState, acct: u64, asset: &str) {
        let reserved = reserved_of(state, acct, asset);
        assert!(
            !reserved.is_negative(),
            "reserved went negative for account {acct} {asset}: {reserved} \
             (available would exceed the ledger balance)"
        );
        let balance = state.ledger.lock().unwrap().balance(acct, asset);
        let available = state.available(acct, asset);
        assert!(
            available == balance.checked_sub(&reserved).unwrap_or(Decimal::zero()),
            "available != balance - reserved for account {acct} {asset}"
        );
    }

    #[test]
    fn fully_filled_taker_never_holds_a_reservation() {
        let state = test_state();
        // bob rests an ask; alice takes it fully.
        state
            .place_order(2, MARKET, order(Side::Ask, "0.0950000", "50.0000000", "m1"))
            .expect("resting ask accepted");
        let out = state
            .place_order(1, MARKET, order(Side::Bid, "0.0955000", "50.0000000", "t1"))
            .expect("marketable bid accepted");
        assert_eq!(out["status"], "filled", "taker should fully fill: {out}");

        // The taker never reserved (nothing rested); the maker's
        // reservation is fully released by the fill.
        assert_eq!(reserved_of(&state, 1, "BBB"), Decimal::zero());
        assert_eq!(reserved_of(&state, 1, "AAA"), Decimal::zero());
        assert_eq!(reserved_of(&state, 2, "AAA"), Decimal::zero());
        for acct in [1u64, 2u64] {
            for asset in ["AAA", "BBB"] {
                assert_invariants(&state, acct, asset);
            }
        }
        // Settlement actually happened through the ledger.
        let pesa = state.ledger.lock().unwrap().balance(1, "AAA");
        assert_eq!(
            pesa.to_canonical(),
            "550.0000000",
            "alice received the base"
        );
    }

    #[test]
    fn resting_remainder_reserved_then_released_on_cancel() {
        let state = test_state();
        // bob rests a big ask; alice takes part of it; bob cancels.
        state
            .place_order(
                2,
                MARKET,
                order(Side::Ask, "0.0950000", "100.0000000", "m2"),
            )
            .expect("resting ask accepted");
        state
            .place_order(1, MARKET, order(Side::Bid, "0.0950000", "30.0000000", "t2"))
            .expect("partial take accepted");

        // bob's remaining 70 base units must be reserved exactly.
        assert_eq!(
            reserved_of(&state, 2, "AAA").to_canonical(),
            "70.0000000",
            "resting remainder is reserved"
        );
        assert_invariants(&state, 2, "AAA");

        let out = state.cancel_order(2, MARKET, 1).expect("cancel accepted");
        assert_eq!(out["status"], "canceled", "cancel response: {out}");
        assert_eq!(
            reserved_of(&state, 2, "AAA"),
            Decimal::zero(),
            "cancel returns the reservation to exactly zero"
        );
        assert_invariants(&state, 2, "AAA");
        assert_invariants(&state, 1, "BBB");
    }

    #[test]
    fn bid_resting_reservation_uses_limit_price_and_releases_on_fill() {
        let state = test_state();
        // alice rests a bid; bob takes it fully.
        state
            .place_order(
                1,
                MARKET,
                order(Side::Bid, "0.0900000", "100.0000000", "m3"),
            )
            .expect("resting bid accepted");
        // 100 × 0.09 = 9 quote units reserved for alice.
        assert_eq!(
            reserved_of(&state, 1, "BBB"),
            Decimal::parse("9.0000000").unwrap(),
            "bid reserves quote notional at its limit price"
        );
        state
            .place_order(
                2,
                MARKET,
                order(Side::Ask, "0.0900000", "100.0000000", "t3"),
            )
            .expect("take accepted");
        assert_eq!(
            reserved_of(&state, 1, "BBB"),
            Decimal::zero(),
            "maker bid fully released on fill"
        );
        for acct in [1u64, 2u64] {
            for asset in ["AAA", "BBB"] {
                assert_invariants(&state, acct, asset);
            }
        }
    }

    #[test]
    fn release_saturates_at_zero_instead_of_going_negative() {
        let state = test_state();
        // No reservation exists; a buggy release path must not push the
        // account into negative reserved (which would inflate available
        // above the ledger balance).
        state.release(1, "BBB", Decimal::parse("1000.0000000").unwrap());
        assert_eq!(
            reserved_of(&state, 1, "BBB"),
            Decimal::zero(),
            "over-release clamps at zero"
        );
        assert_invariants(&state, 1, "BBB");
    }
}
