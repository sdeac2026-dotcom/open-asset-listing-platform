//! The engine event journal.
//!
//! Events are the durable output log. Serialization is canonical: field order
//! follows struct declaration order and every decimal is an exact string, so
//! the same command log always produces byte-identical event output. The C++
//! verifier (`cpp/verifier`) re-implements this emission independently and
//! asserts byte equality (FR-T10, Gate G2 evidence).

use crate::decimal::Decimal;
use crate::types::{
    AccountId, CancelReason, MarketConfig, MarketStatus, OrderId, OrderType, RejectReason, Side,
    StpPolicy, TimeInForce,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// An order passed validation and entered the engine.
    OrderAccepted {
        seq: u64,
        ts: u64,
        order_id: OrderId,
        account: AccountId,
        side: Side,
        order_type: OrderType,
        tif: TimeInForce,
        post_only: bool,
        price: Option<Decimal>,
        qty: Decimal,
        stp: StpPolicy,
        idem: String,
    },
    /// An order failed validation; no state changed.
    OrderRejected {
        seq: u64,
        ts: u64,
        account: AccountId,
        reason: RejectReason,
        idem: String,
    },
    /// One execution between a resting maker and an incoming taker.
    Fill {
        seq: u64,
        ts: u64,
        maker_order_id: OrderId,
        maker_account: AccountId,
        taker_order_id: OrderId,
        taker_account: AccountId,
        /// Execution price is always the resting maker's price.
        price: Decimal,
        qty: Decimal,
        /// Maker fee on this fill (quote asset).
        maker_fee: Decimal,
        /// Taker fee on this fill (quote asset).
        taker_fee: Decimal,
        maker_remaining: Decimal,
        taker_remaining: Decimal,
    },
    /// An order was canceled (user, STP, IOC/market remainder).
    OrderCanceled {
        seq: u64,
        ts: u64,
        order_id: OrderId,
        account: AccountId,
        reason: CancelReason,
        remaining: Decimal,
    },
    /// An order finished crossing and rests on the book.
    OrderRested {
        seq: u64,
        ts: u64,
        order_id: OrderId,
        account: AccountId,
        price: Decimal,
        remaining: Decimal,
    },
    /// Market status changed (open / post_only / halted).
    StatusChanged {
        seq: u64,
        ts: u64,
        from: MarketStatus,
        to: MarketStatus,
    },
    /// Market configuration changed (versioned, prospective effect).
    ConfigChanged {
        seq: u64,
        ts: u64,
        config: MarketConfig,
    },
}

impl Event {
    pub fn seq(&self) -> u64 {
        match self {
            Event::OrderAccepted { seq, .. }
            | Event::OrderRejected { seq, .. }
            | Event::Fill { seq, .. }
            | Event::OrderCanceled { seq, .. }
            | Event::OrderRested { seq, .. }
            | Event::StatusChanged { seq, .. }
            | Event::ConfigChanged { seq, .. } => *seq,
        }
    }
}

/// One aggregated depth level for public market data.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DepthLevel {
    pub price: Decimal,
    pub qty: Decimal,
    pub order_count: u64,
}

/// Rolling book snapshot for market data publication.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BookSnapshot {
    pub market: String,
    pub last_seq: u64,
    pub bids: Vec<DepthLevel>,
    pub asks: Vec<DepthLevel>,
}
