//! Core order and market types.
//!
//! The engine is deliberately asset-agnostic: a market is configuration
//! (two asset scales, tick size, limits, fee schedule). No asset symbol,
//! issuer address, or client-specific rule lives here (see ADR-001).

use crate::decimal::{Decimal, DecimalError};
use serde::{Deserialize, Serialize};

pub type OrderId = u64;
pub type AccountId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Bid,
    Ask,
}

impl Side {
    pub fn opposite(self) -> Side {
        match self {
            Side::Bid => Side::Ask,
            Side::Ask => Side::Bid,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderType {
    Limit,
    Market,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeInForce {
    /// Good-till-cancelled: rests on the book until filled or cancelled.
    #[default]
    Gtc,
    /// Immediate-or-cancel: fills what crosses, cancels the remainder.
    Ioc,
    /// Fill-or-kill: fills entirely or rejects with no partial execution.
    Fok,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StpPolicy {
    /// Cancel the resting (older) order, the incoming order continues (default).
    #[default]
    CancelOldest,
    /// Cancel the incoming (newer) order.
    CancelNewest,
    /// Cancel both orders.
    CancelBoth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarketStatus {
    /// Orders cross and match normally.
    Open,
    /// Only non-crossing limit orders are accepted (pilot markets).
    PostOnly,
    /// No new orders accepted; existing book preserved (FR-T7).
    Halted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderStatus {
    Open,
    Filled,
    Canceled,
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancelReason {
    User,
    IocRemainder,
    MarketRemainder,
    SelfTrade,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RejectReason {
    MarketHalted,
    MarketPostOnly,
    PostOnlyWouldCross,
    MissingPrice,
    PriceNotPositive,
    InvalidPricePrecision,
    InvalidTickSize,
    InvalidQtyPrecision,
    QtyNotPositive,
    QtyBelowMin,
    NotionalBelowMin,
    InsufficientLiquidity,
    FokWouldNotFill,
    MathOverflow,
}

impl RejectReason {
    pub fn code(&self) -> &'static str {
        match self {
            RejectReason::MarketHalted => "market_halted",
            RejectReason::MarketPostOnly => "market_post_only",
            RejectReason::PostOnlyWouldCross => "post_only_would_cross",
            RejectReason::MissingPrice => "missing_price",
            RejectReason::PriceNotPositive => "price_not_positive",
            RejectReason::InvalidPricePrecision => "invalid_price_precision",
            RejectReason::InvalidTickSize => "invalid_tick_size",
            RejectReason::InvalidQtyPrecision => "invalid_qty_precision",
            RejectReason::QtyNotPositive => "qty_not_positive",
            RejectReason::QtyBelowMin => "qty_below_min",
            RejectReason::NotionalBelowMin => "notional_below_min",
            RejectReason::InsufficientLiquidity => "insufficient_liquidity",
            RejectReason::FokWouldNotFill => "fok_would_not_fill",
            RejectReason::MathOverflow => "math_overflow",
        }
    }

    pub fn detail(&self) -> &'static str {
        match self {
            RejectReason::MarketHalted => "market status is halted; no new orders accepted",
            RejectReason::MarketPostOnly => {
                "market is in post-only mode; crossing orders are rejected"
            }
            RejectReason::PostOnlyWouldCross => {
                "post-only flag rejects orders that would immediately match"
            }
            RejectReason::MissingPrice => "limit order requires a price",
            RejectReason::PriceNotPositive => "price must be strictly positive",
            RejectReason::InvalidPricePrecision => {
                "price has more precision than the quote asset allows"
            }
            RejectReason::InvalidTickSize => "price is not a multiple of the market tick size",
            RejectReason::InvalidQtyPrecision => {
                "quantity has more precision than the base asset allows"
            }
            RejectReason::QtyNotPositive => "quantity must be strictly positive",
            RejectReason::QtyBelowMin => "quantity is below the market minimum",
            RejectReason::NotionalBelowMin => "price * quantity is below the minimum notional",
            RejectReason::InsufficientLiquidity => "no resting liquidity available to match",
            RejectReason::FokWouldNotFill => {
                "fill-or-kill order cannot fill in full at this moment"
            }
            RejectReason::MathOverflow => "arithmetic overflow in decimal computation",
        }
    }
}

impl std::fmt::Display for RejectReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.code())
    }
}

/// Versioned, admin-configurable fee schedule (FR-T6). Fees are data.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeeSchedule {
    /// Monotonic schedule version; historical fees are immutable.
    pub schedule_id: u64,
    /// Maker fee in basis points of the fill notional, in the quote asset.
    pub maker_bps: u32,
    /// Taker fee in basis points of the fill notional, in the quote asset.
    pub taker_bps: u32,
}

/// Full per-market configuration. Every field is data; changing it is a
/// versioned, audited event (FR-M4).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarketConfig {
    /// Tick size as an exact decimal at quote precision.
    pub tick_size: Decimal,
    /// Minimum order quantity in base units.
    pub min_qty: Decimal,
    /// Minimum order notional (price * quantity) in quote units.
    pub min_notional: Decimal,
    /// Decimal places of the base asset (Stellar: 7).
    pub base_scale: u8,
    /// Decimal places of the quote asset (Stellar: 7).
    pub quote_scale: u8,
    pub status: MarketStatus,
    pub fee_schedule: FeeSchedule,
}

impl MarketConfig {
    /// Validate the internal consistency of a market configuration.
    /// Returns a human-readable error string on failure.
    pub fn validate(&self) -> Result<(), String> {
        if self.base_scale > crate::decimal::MAX_SCALE
            || self.quote_scale > crate::decimal::MAX_SCALE
        {
            return Err("asset scales exceed 18 digits".into());
        }
        if self.base_scale + self.quote_scale > crate::decimal::MAX_SCALE {
            return Err(
                "base + quote scales exceed 18; notional arithmetic would lose exactness".into(),
            );
        }
        // Tick size must be expressible at exactly quote scale.
        if self.tick_size.scale > self.quote_scale {
            return Err("tick size has more precision than the quote asset".into());
        }
        if self.tick_size.is_negative() || self.tick_size.is_zero() {
            return Err("tick size must be strictly positive".into());
        }
        if self.min_qty.scale > self.base_scale {
            return Err("min quantity has more precision than the base asset".into());
        }
        if self.min_qty.is_negative() {
            return Err("min quantity must be non-negative".into());
        }
        if self.min_notional.scale > self.quote_scale {
            return Err("min notional has more precision than the quote asset".into());
        }
        if self.min_notional.is_negative() {
            return Err("min notional must be non-negative".into());
        }
        if self.fee_schedule.maker_bps > 10_000 || self.fee_schedule.taker_bps > 10_000 {
            return Err("fee basis points exceed 10000 (100%)".into());
        }
        Ok(())
    }
}

/// An order request entering the engine.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlaceOrder {
    pub account: AccountId,
    pub side: Side,
    #[serde(rename = "type")]
    pub order_type: OrderType,
    #[serde(default)]
    pub tif: TimeInForce,
    #[serde(default)]
    pub post_only: bool,
    /// None for market orders; required for limit orders.
    pub price: Option<Decimal>,
    pub qty: Decimal,
    #[serde(default)]
    pub stp: StpPolicy,
    /// Idempotency key assigned by the caller (server layer caches results).
    #[serde(default)]
    pub idem: String,
    /// Logical timestamp supplied by the caller. Matching priority never uses
    /// wall-clock time; it uses engine sequence. This field exists for audit.
    pub ts: u64,
}

/// Resting or in-flight order as tracked inside the engine.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Order {
    pub id: OrderId,
    pub account: AccountId,
    pub side: Side,
    #[serde(rename = "type")]
    pub order_type: OrderType,
    pub tif: TimeInForce,
    pub post_only: bool,
    pub price: Option<Decimal>,
    pub qty: Decimal,
    pub filled: Decimal,
    pub stp: StpPolicy,
    pub idem: String,
    /// Arrival sequence; with price, this defines time priority.
    pub seq: u64,
    pub ts: u64,
    pub status: OrderStatus,
    /// Price mantissa normalized to quote scale, for book placement.
    #[serde(skip)]
    pub price_mant: i128,
}

impl Order {
    pub fn remaining(&self) -> Decimal {
        // qty and filled are always kept at base scale.
        self.qty
            .checked_sub(&self.filled)
            .unwrap_or(crate::decimal::Decimal::zero())
    }

    pub fn is_open(&self) -> bool {
        self.status == OrderStatus::Open
    }
}

/// Commands are the durable input log. Replaying a command log on a fresh
/// engine reproduces the identical event stream and book state (FR-T10).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Command {
    Place { order: PlaceOrder },
    Cancel { order_id: OrderId, ts: u64 },
    SetStatus { status: MarketStatus, ts: u64 },
    SetConfig { config: MarketConfig, ts: u64 },
}

/// Result summary returned to the caller for one placement.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SubmitOutcome {
    pub order_id: OrderId,
    pub status: OrderStatus,
    /// Quantity filled immediately (as canonical decimal string).
    pub filled: Decimal,
    /// Quantity still resting on the book.
    pub remaining: Decimal,
    /// Fees charged to the taker so far on this order.
    pub taker_fee: Decimal,
    /// Number of fills produced.
    pub fills: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CancelError {
    pub order_id: OrderId,
    pub code: &'static str,
}

pub fn dec_err_to_reject(_e: DecimalError) -> RejectReason {
    RejectReason::MathOverflow
}
