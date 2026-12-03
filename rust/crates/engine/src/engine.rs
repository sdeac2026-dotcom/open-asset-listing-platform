//! The deterministic matching core. One instance per market.
//!
//! Guarantees (see ADR-002):
//! - Strict price-time priority: better prices first; within a price,
//!   arrival order (FIFO by engine sequence). Nothing jumps the queue.
//! - Self-trade prevention with per-account policy resolved by the caller
//!   and carried on the incoming order (FR-T4).
//! - Determinism: the engine never reads wall-clock time, never iterates
//!   hash maps, and never uses floating point. Replaying the command log
//!   on a fresh instance reproduces a byte-identical event log and state
//!   hash (FR-T10).
//! - Asset-agnosticism: no symbol, issuer, or chain string exists here.

use crate::decimal::Decimal;
use crate::events::{BookSnapshot, DepthLevel, Event};
use crate::types::{
    AccountId, CancelError, CancelReason, Command, FeeSchedule, MarketConfig, MarketStatus, Order,
    OrderId, OrderStatus, OrderType, PlaceOrder, RejectReason, Side, StpPolicy, SubmitOutcome,
    TimeInForce,
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};

#[derive(Debug)]
pub struct MatchingCore {
    pub market_id: String,
    pub config: MarketConfig,
    /// Last assigned event sequence number.
    seq: u64,
    next_order_id: OrderId,
    /// Price mantissa (quote scale) -> FIFO queue of resting order ids.
    /// Bids: best (highest) is the LAST key. Asks: best (lowest) is the FIRST key.
    bids: BTreeMap<i128, VecDeque<OrderId>>,
    asks: BTreeMap<i128, VecDeque<OrderId>>,
    /// Every order this engine has accepted, including terminal ones, by id.
    orders: BTreeMap<OrderId, Order>,
    events: Vec<Event>,
    commands: Vec<Command>,
    fill_count: u64,
}

/// Replaceable matching state: the live path and the fill-or-kill dry run
/// execute literally the same loop over this struct (single source of truth
/// for priority, STP, and fee rules).
#[derive(Clone)]
struct MatchingState {
    bids: BTreeMap<i128, VecDeque<OrderId>>,
    asks: BTreeMap<i128, VecDeque<OrderId>>,
    orders: BTreeMap<OrderId, Order>,
}

impl MatchingCore {
    pub fn new(market_id: impl Into<String>, config: MarketConfig) -> Result<Self, String> {
        config.validate()?;
        Ok(MatchingCore {
            market_id: market_id.into(),
            config,
            seq: 0,
            next_order_id: 1,
            bids: BTreeMap::new(),
            asks: BTreeMap::new(),
            orders: BTreeMap::new(),
            events: Vec::new(),
            commands: Vec::new(),
            fill_count: 0,
        })
    }

    // ------------------------------------------------------------------
    // Public mutators. Each appends to the command log first, so that the
    // full input history is durable and replayable.
    // ------------------------------------------------------------------

    /// Submit an order. On rejection the engine emits an `OrderRejected`
    /// event and consumes no order id; on acceptance it returns the outcome.
    pub fn place(&mut self, p: PlaceOrder) -> Result<SubmitOutcome, RejectReason> {
        self.commands.push(Command::Place { order: p.clone() });
        self.place_inner(p)
    }

    fn place_inner(&mut self, p: PlaceOrder) -> Result<SubmitOutcome, RejectReason> {
        let ts = p.ts;

        // ---- Market status gates (FR-T7) --------------------------------
        if self.config.status == MarketStatus::Halted {
            return self.reject(ts, p.account, RejectReason::MarketHalted, &p.idem);
        }
        if self.config.status == MarketStatus::PostOnly && p.order_type == OrderType::Market {
            return self.reject(ts, p.account, RejectReason::MarketPostOnly, &p.idem);
        }

        // ---- Quantity validation (FR-T3) --------------------------------
        if p.qty.scale > self.config.base_scale {
            return self.reject(ts, p.account, RejectReason::InvalidQtyPrecision, &p.idem);
        }
        let qty = p
            .qty
            .with_scale(self.config.base_scale)
            .map_err(|_| RejectReason::MathOverflow)?;
        if !qty.is_positive() {
            return self.reject(ts, p.account, RejectReason::QtyNotPositive, &p.idem);
        }
        let min_qty = self
            .config
            .min_qty
            .with_scale(self.config.base_scale)
            .map_err(|_| RejectReason::MathOverflow)?;
        if qty < min_qty {
            return self.reject(ts, p.account, RejectReason::QtyBelowMin, &p.idem);
        }

        // ---- Price validation (FR-T3) -----------------------------------
        let (price, price_mant) = match (p.order_type, p.price) {
            (OrderType::Limit, Some(raw_price)) => {
                if raw_price.scale > self.config.quote_scale {
                    return self.reject(
                        ts,
                        p.account,
                        RejectReason::InvalidPricePrecision,
                        &p.idem,
                    );
                }
                let price = raw_price
                    .with_scale(self.config.quote_scale)
                    .map_err(|_| RejectReason::MathOverflow)?;
                if !price.is_positive() {
                    return self.reject(ts, p.account, RejectReason::PriceNotPositive, &p.idem);
                }
                let tick = self
                    .config
                    .tick_size
                    .with_scale(self.config.quote_scale)
                    .map_err(|_| RejectReason::MathOverflow)?;
                if price.mantissa % tick.mantissa != 0 {
                    return self.reject(ts, p.account, RejectReason::InvalidTickSize, &p.idem);
                }
                (Some(price), price.mantissa)
            }
            (OrderType::Limit, None) => {
                return self.reject(ts, p.account, RejectReason::MissingPrice, &p.idem)
            }
            // Market orders carry no price.
            (OrderType::Market, _) => (None, 0),
        };

        // ---- Notional and crossing pre-checks (FR-T3, FR-T1) ------------
        match p.order_type {
            OrderType::Limit => {
                let limit_price = price.expect("limit price validated above");
                let notional = limit_price
                    .notional(&qty)
                    .map_err(|_| RejectReason::MathOverflow)?;
                if notional < self.config.min_notional {
                    return self.reject(ts, p.account, RejectReason::NotionalBelowMin, &p.idem);
                }
                if p.post_only && self.would_cross(p.side, price_mant) {
                    return self.reject(ts, p.account, RejectReason::PostOnlyWouldCross, &p.idem);
                }
                if self.config.status == MarketStatus::PostOnly
                    && self.would_cross(p.side, price_mant)
                {
                    return self.reject(ts, p.account, RejectReason::MarketPostOnly, &p.idem);
                }
            }
            OrderType::Market => {
                let Some(best) = self.best_price(p.side.opposite()) else {
                    return self.reject(
                        ts,
                        p.account,
                        RejectReason::InsufficientLiquidity,
                        &p.idem,
                    );
                };
                let est = best
                    .notional(&qty)
                    .map_err(|_| RejectReason::MathOverflow)?;
                if est < self.config.min_notional {
                    return self.reject(ts, p.account, RejectReason::NotionalBelowMin, &p.idem);
                }
            }
        }

        // ---- Fill-or-kill feasibility (FR-T1) ----------------------------
        // A dry run on a cloned matching state proves the order can fill in
        // full before any event is emitted.
        let mut taker = Order {
            id: 0,
            account: p.account,
            side: p.side,
            order_type: p.order_type,
            tif: p.tif,
            post_only: p.post_only,
            price,
            qty,
            filled: Decimal::zero(),
            stp: p.stp,
            idem: p.idem.clone(),
            seq: 0,
            ts,
            status: OrderStatus::Open,
            price_mant,
        };
        if p.order_type == OrderType::Limit
            && p.tif == TimeInForce::Fok
            && self.dry_run_fillable(&taker) < qty
        {
            return self.reject(ts, p.account, RejectReason::FokWouldNotFill, &p.idem);
        }

        // ---- Accept ------------------------------------------------------
        let order_id = self.next_order_id;
        self.next_order_id += 1;
        taker.id = order_id;
        taker.seq = self.seq + 1; // arrival sequence (informational; priority is FIFO)
        self.push_event(Event::OrderAccepted {
            seq: 0,
            ts,
            order_id,
            account: p.account,
            side: p.side,
            order_type: p.order_type,
            tif: p.tif,
            post_only: p.post_only,
            price,
            qty,
            stp: p.stp,
            idem: p.idem.clone(),
        });

        // ---- Match -------------------------------------------------------
        self.match_taker(&mut taker);
        self.orders.insert(order_id, taker.clone());

        // ---- Post-match disposition --------------------------------------
        let remaining = taker.remaining();
        if remaining.is_positive() && taker.status == OrderStatus::Open {
            if p.order_type == OrderType::Market || p.tif == TimeInForce::Ioc {
                taker.status = OrderStatus::Canceled;
                self.push_event(Event::OrderCanceled {
                    seq: 0,
                    ts,
                    order_id,
                    account: p.account,
                    reason: if p.order_type == OrderType::Market {
                        CancelReason::MarketRemainder
                    } else {
                        CancelReason::IocRemainder
                    },
                    remaining,
                });
                self.orders.insert(order_id, taker.clone());
            } else {
                // GTC (FOK cannot have a remainder by construction).
                let rest_price = taker.price.expect("resting limit order has price");
                let mant = taker.price_mant;
                let book = match taker.side {
                    Side::Bid => &mut self.bids,
                    Side::Ask => &mut self.asks,
                };
                book.entry(mant).or_default().push_back(order_id);
                taker.status = OrderStatus::Open;
                self.orders.insert(order_id, taker.clone());
                self.push_event(Event::OrderRested {
                    seq: 0,
                    ts,
                    order_id,
                    account: p.account,
                    price: rest_price,
                    remaining,
                });
            }
        }

        // ---- Outcome summary (fees/fills derived from the journal) -------
        let mut taker_fee = Decimal::zero();
        let mut fills = 0u64;
        for e in self.events.iter().rev() {
            match e {
                Event::Fill {
                    taker_order_id,
                    taker_fee: f,
                    ..
                } if *taker_order_id == order_id => {
                    fills += 1;
                    taker_fee = taker_fee.checked_add(f).unwrap_or(taker_fee);
                }
                // Everything before this order's acceptance is irrelevant.
                Event::OrderAccepted { order_id: id, .. } if *id == order_id => break,
                _ => {}
            }
        }
        Ok(SubmitOutcome {
            order_id,
            status: taker.status,
            filled: taker.filled,
            remaining: taker.remaining(),
            taker_fee,
            fills,
        })
    }

    /// Cancel a resting order (FR-T5: partial-fill remainder cancels cleanly).
    pub fn cancel(&mut self, order_id: OrderId, ts: u64) -> Result<(), CancelError> {
        self.commands.push(Command::Cancel { order_id, ts });
        let Some(order) = self.orders.get(&order_id) else {
            return Err(CancelError {
                order_id,
                code: "order_not_found",
            });
        };
        if order.status != OrderStatus::Open {
            return Err(CancelError {
                order_id,
                code: "order_not_open",
            });
        }
        let account = order.account;
        let remaining = order.remaining();
        self.unrest(order_id);
        if let Some(o) = self.orders.get_mut(&order_id) {
            o.status = OrderStatus::Canceled;
        }
        self.push_event(Event::OrderCanceled {
            seq: 0,
            ts,
            order_id,
            account,
            reason: CancelReason::User,
            remaining,
        });
        Ok(())
    }

    /// Change market status (FR-T7). Event-sourced so replays reproduce it.
    pub fn set_status(&mut self, status: MarketStatus, ts: u64) {
        self.commands.push(Command::SetStatus { status, ts });
        let from = self.config.status;
        if from != status {
            self.config.status = status;
            self.push_event(Event::StatusChanged {
                seq: 0,
                ts,
                from,
                to: status,
            });
        }
    }

    /// Replace market configuration (versioned, prospective; FR-M4/FR-T6).
    pub fn set_config(&mut self, config: MarketConfig, ts: u64) -> Result<(), String> {
        config.validate()?;
        self.commands.push(Command::SetConfig {
            config: config.clone(),
            ts,
        });
        self.config = config;
        self.push_event(Event::ConfigChanged {
            seq: 0,
            ts,
            config: self.config.clone(),
        });
        Ok(())
    }

    // ------------------------------------------------------------------
    // Internal helpers
    // ------------------------------------------------------------------

    fn push_event(&mut self, mut event: Event) {
        self.seq += 1;
        set_seq(&mut event, self.seq);
        self.events.push(event);
    }

    fn reject(
        &mut self,
        ts: u64,
        account: AccountId,
        reason: RejectReason,
        idem: &str,
    ) -> Result<SubmitOutcome, RejectReason> {
        self.push_event(Event::OrderRejected {
            seq: 0,
            ts,
            account,
            reason: reason.clone(),
            idem: idem.to_string(),
        });
        Err(reason)
    }

    fn would_cross(&self, side: Side, price_mant: i128) -> bool {
        match side {
            Side::Bid => match self.asks.keys().next() {
                Some(&best_ask) => price_mant >= best_ask,
                None => false,
            },
            Side::Ask => match self.bids.keys().next_back() {
                Some(&best_bid) => price_mant <= best_bid,
                None => false,
            },
        }
    }

    fn dry_run_fillable(&self, taker: &Order) -> Decimal {
        let mut sim = MatchingState {
            bids: self.bids.clone(),
            asks: self.asks.clone(),
            orders: self.orders.clone(),
        };
        let mut t = taker.clone();
        let fee = self.config.fee_schedule.clone();
        let quote_scale = self.config.quote_scale;
        let mut seq = 0u64;
        let mut events = Vec::new();
        let mut fills = 0u64;
        match_taker_on(
            &mut sim,
            &mut t,
            &fee,
            quote_scale,
            false,
            &mut seq,
            &mut events,
            &mut fills,
        );
        t.filled
    }

    fn match_taker(&mut self, taker: &mut Order) {
        let fee = self.config.fee_schedule.clone();
        let quote_scale = self.config.quote_scale;
        let mut state = MatchingState {
            bids: std::mem::take(&mut self.bids),
            asks: std::mem::take(&mut self.asks),
            orders: std::mem::take(&mut self.orders),
        };
        let mut seq = self.seq;
        let mut fills = self.fill_count;
        let mut events = std::mem::take(&mut self.events);
        match_taker_on(
            &mut state,
            taker,
            &fee,
            quote_scale,
            true,
            &mut seq,
            &mut events,
            &mut fills,
        );
        self.bids = state.bids;
        self.asks = state.asks;
        self.orders = state.orders;
        self.events = events;
        self.seq = seq;
        self.fill_count = fills;
    }

    /// Remove an order from its book queue (it stays in `orders` as terminal).
    fn unrest(&mut self, order_id: OrderId) {
        let Some(order) = self.orders.get(&order_id) else {
            return;
        };
        let side = order.side;
        let mant = order.price_mant;
        let book = match side {
            Side::Bid => &mut self.bids,
            Side::Ask => &mut self.asks,
        };
        if let Some(queue) = book.get_mut(&mant) {
            queue.retain(|&id| id != order_id);
            if queue.is_empty() {
                book.remove(&mant);
            }
        }
    }

    // ------------------------------------------------------------------
    // Introspection
    // ------------------------------------------------------------------

    pub fn events(&self) -> &[Event] {
        &self.events
    }

    pub fn commands(&self) -> &[Command] {
        &self.commands
    }

    pub fn last_seq(&self) -> u64 {
        self.seq
    }

    pub fn fill_count(&self) -> u64 {
        self.fill_count
    }

    pub fn get_order(&self, id: OrderId) -> Option<&Order> {
        self.orders.get(&id)
    }

    pub fn open_orders(&self, account: AccountId) -> Vec<&Order> {
        self.orders
            .values()
            .filter(|o| o.status == OrderStatus::Open && o.account == account)
            .collect()
    }

    pub fn open_order_count(&self) -> usize {
        self.orders.values().filter(|o| o.is_open()).count()
    }

    /// Best price currently available on the given side of the book.
    pub fn best_price(&self, side: Side) -> Option<Decimal> {
        let mant = match side {
            Side::Bid => self.bids.keys().next_back().copied(),
            Side::Ask => self.asks.keys().next().copied(),
        }?;
        Some(Decimal::new(mant, self.config.quote_scale).expect("validated scale"))
    }

    /// Aggregated depth (FR-D1). Returns (bids, asks), best first.
    pub fn depth(&self, levels: usize) -> (Vec<DepthLevel>, Vec<DepthLevel>) {
        let quote_scale = self.config.quote_scale;
        let base_scale = self.config.base_scale;
        let agg = |book: &BTreeMap<i128, VecDeque<OrderId>>, best_first: bool| -> Vec<DepthLevel> {
            let mut prices: Vec<i128> = book.keys().copied().collect();
            if best_first {
                prices.reverse(); // bids: highest first
            }
            prices
                .into_iter()
                .take(levels)
                .map(|mant| {
                    let queue = &book[&mant];
                    let mut total: i128 = 0;
                    for &id in queue {
                        if let Some(o) = self.orders.get(&id) {
                            total += o.remaining().mantissa;
                        }
                    }
                    DepthLevel {
                        price: Decimal::new(mant, quote_scale).expect("validated scale"),
                        qty: Decimal::new(total, base_scale).expect("validated scale"),
                        order_count: queue.len() as u64,
                    }
                })
                .collect()
        };
        (agg(&self.bids, true), agg(&self.asks, false))
    }

    pub fn book_snapshot(&self, levels: usize) -> BookSnapshot {
        let (bids, asks) = self.depth(levels);
        BookSnapshot {
            market: self.market_id.clone(),
            last_seq: self.seq,
            bids,
            asks,
        }
    }

    /// Deterministic SHA-256 state hash. The C++ verifier reproduces this
    /// value with an independent implementation (FR-T10 cross-check).
    pub fn state_hash(&self) -> String {
        let mut h = Sha256::new();
        let mut feed = |s: String| {
            h.update(s.as_bytes());
            h.update(b"\n");
        };
        feed(self.market_id.clone());
        feed(format!("next_order_id={}", self.next_order_id));
        feed(format!("event_count={}", self.events.len()));
        feed(format!("fill_count={}", self.fill_count));
        feed(format!(
            "tick_size={}",
            self.config.tick_size.to_canonical()
        ));
        feed(format!("min_qty={}", self.config.min_qty.to_canonical()));
        feed(format!(
            "min_notional={}",
            self.config.min_notional.to_canonical()
        ));
        feed(format!("base_scale={}", self.config.base_scale));
        feed(format!("quote_scale={}", self.config.quote_scale));
        feed(format!(
            "status={}",
            serde_json::to_string(&self.config.status).unwrap_or_default()
        ));
        feed(format!(
            "fee_schedule_id={}",
            self.config.fee_schedule.schedule_id
        ));
        feed(format!("maker_bps={}", self.config.fee_schedule.maker_bps));
        feed(format!("taker_bps={}", self.config.fee_schedule.taker_bps));
        for (id, o) in &self.orders {
            if o.status == OrderStatus::Open {
                feed(format!(
                    "order={}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
                    id,
                    o.account,
                    side_code(o.side),
                    o.price_mant,
                    o.qty.to_canonical(),
                    o.filled.to_canonical(),
                    stp_code(o.stp),
                    o.post_only,
                    o.seq,
                    match o.order_type {
                        OrderType::Limit => "limit",
                        OrderType::Market => "market",
                    }
                ));
            }
        }
        // Pin the exact queue layout of both sides of the book.
        for (mant, queue) in self.asks.iter() {
            let ids: Vec<String> = queue.iter().map(|i| i.to_string()).collect();
            feed(format!("ask_level={}|{}", mant, ids.join(",")));
        }
        for (mant, queue) in self.bids.iter() {
            let ids: Vec<String> = queue.iter().map(|i| i.to_string()).collect();
            feed(format!("bid_level={}|{}", mant, ids.join(",")));
        }
        hex::encode(h.finalize())
    }

    /// One JSON object per line, canonical field order (journal format).
    pub fn event_log_json(&self) -> String {
        let mut out = String::new();
        for e in &self.events {
            out.push_str(&serde_json::to_string(e).expect("event serializes"));
            out.push('\n');
        }
        out
    }

    pub fn command_log_json(&self) -> String {
        let mut out = String::new();
        for c in &self.commands {
            out.push_str(&serde_json::to_string(c).expect("command serializes"));
            out.push('\n');
        }
        out
    }
}

fn set_seq(event: &mut Event, seq: u64) {
    match event {
        Event::OrderAccepted { seq: s, .. }
        | Event::OrderRejected { seq: s, .. }
        | Event::Fill { seq: s, .. }
        | Event::OrderCanceled { seq: s, .. }
        | Event::OrderRested { seq: s, .. }
        | Event::StatusChanged { seq: s, .. }
        | Event::ConfigChanged { seq: s, .. } => *s = seq,
    }
}

fn side_code(side: Side) -> &'static str {
    match side {
        Side::Bid => "bid",
        Side::Ask => "ask",
    }
}

fn stp_code(stp: StpPolicy) -> &'static str {
    match stp {
        StpPolicy::CancelOldest => "cancel_oldest",
        StpPolicy::CancelNewest => "cancel_newest",
        StpPolicy::CancelBoth => "cancel_both",
    }
}

// ----------------------------------------------------------------------
// The matching loop as a free function over a replaceable state struct.
// `emit == false` is the fill-or-kill dry run: identical decisions, zero
// journal side effects.
// ----------------------------------------------------------------------

// The argument list mirrors the matching state exactly; grouping into a
// struct would obscure the hot-path call sites. Kept explicit by design.
#[allow(clippy::too_many_arguments)]
fn match_taker_on(
    state: &mut MatchingState,
    taker: &mut Order,
    fee: &FeeSchedule,
    quote_scale: u8,
    emit: bool,
    seq: &mut u64,
    events: &mut Vec<Event>,
    fill_count: &mut u64,
) {
    loop {
        // 1. Best opposing level and front-of-queue maker (price-time).
        let (level_mant, maker_id) = match taker.side {
            Side::Bid => {
                let Some((&p, queue)) = state.asks.first_key_value() else {
                    break;
                };
                match queue.front().copied() {
                    Some(id) => (p, id),
                    None => break,
                }
            }
            Side::Ask => {
                let Some((&p, queue)) = state.bids.last_key_value() else {
                    break;
                };
                match queue.front().copied() {
                    Some(id) => (p, id),
                    None => break,
                }
            }
        };

        // 2. Crossing check (market orders always cross).
        if taker.order_type == OrderType::Limit {
            let crosses = match taker.side {
                Side::Bid => taker.price_mant >= level_mant,
                Side::Ask => taker.price_mant <= level_mant,
            };
            if !crosses {
                break;
            }
        }

        // 3. Self-trade prevention (FR-T4). The incoming order's policy
        //    governs; the server resolves per-account policy into it.
        let maker_account = state.orders.get(&maker_id).map(|o| o.account);
        if maker_account == Some(taker.account) {
            match taker.stp {
                StpPolicy::CancelOldest => {
                    // The resting order is the older one: cancel it, the
                    // incoming order continues down the book.
                    remove_stp_canceled(state, maker_id, emit, taker.ts, seq, events);
                    continue;
                }
                StpPolicy::CancelNewest => {
                    taker.status = OrderStatus::Canceled;
                    if emit {
                        *seq += 1;
                        events.push(Event::OrderCanceled {
                            seq: *seq,
                            ts: taker.ts,
                            order_id: taker.id,
                            account: taker.account,
                            reason: CancelReason::SelfTrade,
                            remaining: taker.remaining(),
                        });
                    }
                    return;
                }
                StpPolicy::CancelBoth => {
                    remove_stp_canceled(state, maker_id, emit, taker.ts, seq, events);
                    taker.status = OrderStatus::Canceled;
                    if emit {
                        *seq += 1;
                        events.push(Event::OrderCanceled {
                            seq: *seq,
                            ts: taker.ts,
                            order_id: taker.id,
                            account: taker.account,
                            reason: CancelReason::SelfTrade,
                            remaining: taker.remaining(),
                        });
                    }
                    return;
                }
            }
        }

        // 4. Execute against the maker at the maker's price.
        let Some(maker) = state.orders.get_mut(&maker_id) else {
            break;
        };
        let taker_remaining_mant = taker.remaining().mantissa;
        let maker_remaining_mant = maker.remaining().mantissa;
        let fill_mant = taker_remaining_mant.min(maker_remaining_mant);
        if fill_mant <= 0 {
            break;
        }
        let base_scale = taker.qty.scale;
        let fill_qty = Decimal::new(fill_mant, base_scale).expect("validated base scale");
        let price = Decimal::new(level_mant, quote_scale).expect("validated quote scale");
        let notional = match price.notional(&fill_qty) {
            Ok(n) => n,
            Err(_) => break, // unreachable under validated configs; defensive stop
        };
        let maker_fee = notional
            .mul_bps(fee.maker_bps)
            .and_then(|f| f.with_scale(quote_scale))
            .unwrap_or(Decimal::zero());
        let taker_fee = notional
            .mul_bps(fee.taker_bps)
            .and_then(|f| f.with_scale(quote_scale))
            .unwrap_or(Decimal::zero());

        maker.filled = Decimal {
            mantissa: maker.filled.mantissa + fill_mant,
            scale: base_scale,
        };
        taker.filled = Decimal {
            mantissa: taker.filled.mantissa + fill_mant,
            scale: base_scale,
        };
        let maker_remaining = maker.remaining();
        let maker_account_id = maker.account;
        let maker_done = maker_remaining.is_zero();
        if emit {
            *seq += 1;
            events.push(Event::Fill {
                seq: *seq,
                ts: taker.ts,
                maker_order_id: maker_id,
                maker_account: maker_account_id,
                taker_order_id: taker.id,
                taker_account: taker.account,
                price,
                qty: fill_qty,
                maker_fee,
                taker_fee,
                maker_remaining,
                taker_remaining: taker.remaining(),
            });
            *fill_count += 1;
        }
        if maker_done {
            pop_maker(state, taker.side, level_mant, maker_id);
            if let Some(m) = state.orders.get_mut(&maker_id) {
                m.status = OrderStatus::Filled;
            }
        }
        if taker.remaining().is_zero() {
            taker.status = OrderStatus::Filled;
            return;
        }
    }
}

fn remove_stp_canceled(
    state: &mut MatchingState,
    order_id: OrderId,
    emit: bool,
    ts: u64,
    seq: &mut u64,
    events: &mut Vec<Event>,
) {
    let Some(order) = state.orders.get(&order_id) else {
        return;
    };
    let side = order.side;
    let mant = order.price_mant;
    let account = order.account;
    let remaining = order.remaining();
    if let Some(o) = state.orders.get_mut(&order_id) {
        o.status = OrderStatus::Canceled;
    }
    let book = match side {
        Side::Bid => &mut state.bids,
        Side::Ask => &mut state.asks,
    };
    if let Some(queue) = book.get_mut(&mant) {
        queue.retain(|&id| id != order_id);
        if queue.is_empty() {
            book.remove(&mant);
        }
    }
    if emit {
        *seq += 1;
        events.push(Event::OrderCanceled {
            seq: *seq,
            ts,
            order_id,
            account,
            reason: CancelReason::SelfTrade,
            remaining,
        });
    }
}

fn pop_maker(state: &mut MatchingState, taker_side: Side, level_mant: i128, maker_id: OrderId) {
    let book = match taker_side {
        Side::Bid => &mut state.asks,
        Side::Ask => &mut state.bids,
    };
    if let Some(queue) = book.get_mut(&level_mant) {
        if queue.front() == Some(&maker_id) {
            queue.pop_front();
        }
        if queue.is_empty() {
            book.remove(&level_mant);
        }
    }
}
