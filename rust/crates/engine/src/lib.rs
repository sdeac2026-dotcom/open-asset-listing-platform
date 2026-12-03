//! # engine
//!
//! Deterministic, asset-agnostic order matching core for the Open Asset
//! Listing Platform.
//!
//! - Exact fixed-point arithmetic (`decimal::Decimal`), no floats anywhere.
//! - One `MatchingCore` per market: strict price-time priority, limit
//!   (GTC/IOC/FOK/post-only) and market orders, self-trade prevention,
//!   parameterized tick/min-qty/min-notional enforcement, versioned fee
//!   schedules.
//! - Event-sourced: every accepted input is a `Command` in a durable
//!   journal; every effect is an `Event`. Replaying the command log on a
//!   fresh core reproduces a byte-identical event journal (FR-T10), which
//!   the independent C++ verifier cross-checks.
//! - Zero async, zero I/O, zero asset knowledge: safe to embed in the
//!   server, shard per market, or run headless in replay tooling.

pub mod decimal;
pub mod engine;
pub mod events;
pub mod replay;
pub mod types;

pub use decimal::{Decimal, DecimalError};
pub use engine::MatchingCore;
pub use events::{BookSnapshot, DepthLevel, Event};
pub use replay::{replay_command_log, replay_commands};
pub use types::{
    AccountId, CancelError, CancelReason, Command, FeeSchedule, MarketConfig, MarketStatus, Order,
    OrderId, OrderStatus, OrderType, PlaceOrder, RejectReason, Side, StpPolicy, SubmitOutcome,
    TimeInForce,
};
