// Decision-for-decision mirror of rust/crates/engine/src/engine.rs.
// See the header for the cross-language determinism contract.

#include "engine.hpp"

#include <openssl/sha.h>

#include <algorithm>
#include <cstdio>

namespace oalp {

// ---------------------------------------------------------------------
// Strings
// ---------------------------------------------------------------------

const char* MatchingCore::side_str(Side s) { return s == Side::Bid ? "bid" : "ask"; }
const char* MatchingCore::order_type_str(OrderType t) { return t == OrderType::Limit ? "limit" : "market"; }
const char* MatchingCore::tif_str(TimeInForce t) {
    switch (t) {
        case TimeInForce::Gtc: return "gtc";
        case TimeInForce::Ioc: return "ioc";
        case TimeInForce::Fok: return "fok";
    }
    return "gtc";
}
const char* MatchingCore::stp_str(StpPolicy p) {
    switch (p) {
        case StpPolicy::CancelOldest: return "cancel_oldest";
        case StpPolicy::CancelNewest: return "cancel_newest";
        case StpPolicy::CancelBoth: return "cancel_both";
    }
    return "cancel_oldest";
}
const char* MatchingCore::status_str(MarketStatus s) {
    switch (s) {
        case MarketStatus::Open: return "open";
        case MarketStatus::PostOnly: return "post_only";
        case MarketStatus::Halted: return "halted";
    }
    return "open";
}

// Reject reason codes, mirroring RejectReason::code() in types.rs.
static const char* reject_code(int reason) {
    static const char* codes[] = {
        "market_halted",         "market_post_only",      "post_only_would_cross",
        "missing_price",         "price_not_positive",    "invalid_price_precision",
        "invalid_tick_size",     "invalid_qty_precision", "qty_not_positive",
        "qty_below_min",         "notional_below_min",    "insufficient_liquidity",
        "fok_would_not_fill",    "math_overflow",
    };
    return codes[reason];
}
enum RejectReason {
    kMarketHalted = 0, kMarketPostOnly, kPostOnlyWouldCross, kMissingPrice, kPriceNotPositive,
    kInvalidPricePrecision, kInvalidTickSize, kInvalidQtyPrecision, kQtyNotPositive,
    kQtyBelowMin, kNotionalBelowMin, kInsufficientLiquidity, kFokWouldNotFill, kMathOverflow,
};

static const char* cancel_reason_str(int reason) {
    static const char* codes[] = {"user", "ioc_remainder", "market_remainder", "self_trade"};
    return codes[reason];
}
enum CancelReason { kUser = 0, kIocRemainder, kMarketRemainder, kSelfTrade };

static std::string i128_to_string(__int128 v) {
    if (v == 0) return "0";
    bool neg = v < 0;
    unsigned __int128 mag = neg ? -(unsigned __int128)v : (unsigned __int128)v;
    std::string s;
    while (mag > 0) {
        s.push_back('0' + (char)(mag % 10));
        mag /= 10;
    }
    if (neg) s.push_back('-');
    std::reverse(s.begin(), s.end());
    return s;
}

static Decimal zero() { return Decimal(0, 0); }

Decimal Order::remaining() const {
    // qty and filled are always kept at base scale (same scale).
    return Decimal(qty.mantissa - filled.mantissa, qty.scale);
}

// ---------------------------------------------------------------------
// Construction
// ---------------------------------------------------------------------

MatchingCore::MatchingCore(std::string market_id, MarketConfig config)
    : market_id_(std::move(market_id)), config_(std::move(config)) {}

bool MatchingCore::validate_config(const MarketConfig& c) {
    if (c.base_scale > Decimal::kMaxScale || c.quote_scale > Decimal::kMaxScale) return false;
    if ((int)c.base_scale + (int)c.quote_scale > Decimal::kMaxScale) return false;
    if (c.tick_size.scale > c.quote_scale) return false;
    if (c.tick_size.is_zero() || c.tick_size.is_negative()) return false;
    if (c.min_qty.scale > c.base_scale) return false;
    if (c.min_qty.is_negative()) return false;
    if (c.min_notional.scale > c.quote_scale) return false;
    if (c.min_notional.is_negative()) return false;
    if (c.fee_schedule.maker_bps > 10000 || c.fee_schedule.taker_bps > 10000) return false;
    return true;
}

// ---------------------------------------------------------------------
// Event emission (canonical serde_json-compatible JSON)
// ---------------------------------------------------------------------

void MatchingCore::push_event(const std::string& event_json) {
    ++seq_;
    // The caller has already substituted the seq into the JSON string.
    events_.push_back(event_json);
}

static std::string number_field(uint64_t v) { return std::to_string(v); }

void MatchingCore::push_rejected(uint64_t ts, uint64_t account, const char* reason,
                                  const std::string& idem) {
    std::string ev = "{\"type\":\"order_rejected\",\"seq\":";
    ev += std::to_string(seq_ + 1);
    ev += ",\"ts\":" + std::to_string(ts);
    ev += ",\"account\":" + std::to_string(account);
    ev += ",\"reason\":\"" + std::string(reason) + "\"";
    ev += ",\"idem\":\"" + json_escape(idem) + "\"}";
    push_event(ev);
}

void MatchingCore::push_canceled(uint64_t ts, uint64_t order_id, uint64_t account,
                                 const char* reason, const Decimal& remaining) {
    std::string ev = "{\"type\":\"order_canceled\",\"seq\":";
    ev += std::to_string(seq_ + 1);
    ev += ",\"ts\":" + std::to_string(ts);
    ev += ",\"order_id\":" + std::to_string(order_id);
    ev += ",\"account\":" + std::to_string(account);
    ev += ",\"reason\":\"" + std::string(reason) + "\"";
    ev += ",\"remaining\":\"" + remaining.to_canonical() + "\"}";
    push_event(ev);
}

void MatchingCore::push_stp_canceled(const Order& order, uint64_t ts) {
    push_canceled(ts, order.id, order.account, cancel_reason_str(kSelfTrade), order.remaining());
}

// ---------------------------------------------------------------------
// Introspection helpers
// ---------------------------------------------------------------------

bool MatchingCore::has_best(Side side) const {
    return side == Side::Bid ? !state_.bids.empty() : !state_.asks.empty();
}

__int128 MatchingCore::best_mant(Side side) const {
    return side == Side::Bid ? state_.bids.rbegin()->first : state_.asks.begin()->first;
}

Decimal MatchingCore::best_price(Side side) const {
    return Decimal(best_mant(side), config_.quote_scale);
}

bool MatchingCore::would_cross(Side side, __int128 price_mant) const {
    if (side == Side::Bid) {
        return !state_.asks.empty() && price_mant >= state_.asks.begin()->first;
    }
    return !state_.bids.empty() && price_mant <= state_.bids.rbegin()->first;
}

void MatchingCore::unrest(uint64_t order_id) {
    auto it = state_.orders.find(order_id);
    if (it == state_.orders.end()) return;
    Side side = it->second.side;
    __int128 mant = it->second.price_mant;
    auto& book = side == Side::Bid ? state_.bids : state_.asks;
    auto lit = book.find(mant);
    if (lit != book.end()) {
        auto& q = lit->second;
        q.erase(std::remove(q.begin(), q.end(), order_id), q.end());
        if (q.empty()) book.erase(lit);
    }
}

// ---------------------------------------------------------------------
// place()
// ---------------------------------------------------------------------

bool MatchingCore::place(const PlaceOrder& p) {
    uint64_t ts = p.ts;

    // ---- Market status gates (FR-T7) ----
    if (config_.status == MarketStatus::Halted) {
        push_rejected(ts, p.account, reject_code(kMarketHalted), p.idem);
        return false;
    }
    if (config_.status == MarketStatus::PostOnly && p.order_type == OrderType::Market) {
        push_rejected(ts, p.account, reject_code(kMarketPostOnly), p.idem);
        return false;
    }

    // ---- Quantity validation (FR-T3) ----
    if (p.qty.scale > config_.base_scale) {
        push_rejected(ts, p.account, reject_code(kInvalidQtyPrecision), p.idem);
        return false;
    }
    Decimal qty;
    if (!p.qty.with_scale(config_.base_scale, qty)) return false;
    if (!qty.is_positive()) {
        push_rejected(ts, p.account, reject_code(kQtyNotPositive), p.idem);
        return false;
    }
    Decimal min_qty;
    if (!config_.min_qty.with_scale(config_.base_scale, min_qty)) return false;
    if (qty < min_qty) {
        push_rejected(ts, p.account, reject_code(kQtyBelowMin), p.idem);
        return false;
    }

    // ---- Price validation ----
    bool has_price = false;
    Decimal price = zero();
    __int128 price_mant = 0;
    if (p.order_type == OrderType::Limit) {
        if (!p.has_price) {
            push_rejected(ts, p.account, reject_code(kMissingPrice), p.idem);
            return false;
        }
        if (p.price.scale > config_.quote_scale) {
            push_rejected(ts, p.account, reject_code(kInvalidPricePrecision), p.idem);
            return false;
        }
        if (!p.price.with_scale(config_.quote_scale, price)) return false;
        if (!price.is_positive()) {
            push_rejected(ts, p.account, reject_code(kPriceNotPositive), p.idem);
            return false;
        }
        Decimal tick;
        if (!config_.tick_size.with_scale(config_.quote_scale, tick)) return false;
        if (price.mantissa % tick.mantissa != 0) {
            push_rejected(ts, p.account, reject_code(kInvalidTickSize), p.idem);
            return false;
        }
        has_price = true;
        price_mant = price.mantissa;
    }

    // ---- Notional and crossing pre-checks ----
    if (p.order_type == OrderType::Limit) {
        Decimal notional;
        if (!price.checked_mul(qty, notional)) return false;
        if (notional < config_.min_notional) {
            push_rejected(ts, p.account, reject_code(kNotionalBelowMin), p.idem);
            return false;
        }
        if (p.post_only && would_cross(p.side, price_mant)) {
            push_rejected(ts, p.account, reject_code(kPostOnlyWouldCross), p.idem);
            return false;
        }
        if (config_.status == MarketStatus::PostOnly && would_cross(p.side, price_mant)) {
            push_rejected(ts, p.account, reject_code(kMarketPostOnly), p.idem);
            return false;
        }
    } else {
        Side opposite = p.side == Side::Bid ? Side::Ask : Side::Bid;
        if (!has_best(opposite)) {
            push_rejected(ts, p.account, reject_code(kInsufficientLiquidity), p.idem);
            return false;
        }
        Decimal est;
        if (!best_price(opposite).checked_mul(qty, est)) return false;
        if (est < config_.min_notional) {
            push_rejected(ts, p.account, reject_code(kNotionalBelowMin), p.idem);
            return false;
        }
    }

    // ---- Fill-or-kill feasibility ----
    Order taker;
    taker.id = 0;
    taker.account = p.account;
    taker.side = p.side;
    taker.order_type = p.order_type;
    taker.tif = p.tif;
    taker.post_only = p.post_only;
    taker.has_price = has_price;
    taker.price = price;
    taker.qty = qty;
    taker.filled = zero();
    taker.stp = p.stp;
    taker.idem = p.idem;
    taker.ts = ts;
    taker.status = OrderStatus::Open;
    taker.price_mant = price_mant;
    if (p.order_type == OrderType::Limit && p.tif == TimeInForce::Fok) {
        if (dry_run_fillable(taker) < qty) {
            push_rejected(ts, p.account, reject_code(kFokWouldNotFill), p.idem);
            return false;
        }
    }

    // ---- Accept ----
    uint64_t order_id = next_order_id_;
    ++next_order_id_;
    taker.id = order_id;
    taker.seq = seq_ + 1;
    {
        std::string ev = "{\"type\":\"order_accepted\",\"seq\":";
        ev += std::to_string(seq_ + 1);
        ev += ",\"ts\":" + std::to_string(ts);
        ev += ",\"order_id\":" + std::to_string(order_id);
        ev += ",\"account\":" + std::to_string(p.account);
        ev += ",\"side\":\"" + std::string(side_str(p.side)) + "\"";
        ev += ",\"order_type\":\"" + std::string(order_type_str(p.order_type)) + "\"";
        ev += ",\"tif\":\"" + std::string(tif_str(p.tif)) + "\"";
        ev += ",\"post_only\":";
        ev += p.post_only ? "true" : "false";
        ev += ",\"price\":";
        ev += has_price ? "\"" + price.to_canonical() + "\"" : std::string("null");
        ev += ",\"qty\":\"" + qty.to_canonical() + "\"";
        ev += ",\"stp\":\"" + std::string(stp_str(p.stp)) + "\"";
        ev += ",\"idem\":\"" + json_escape(p.idem) + "\"}";
        push_event(ev);
    }

    // ---- Match ----
    match_taker(taker);
    state_.orders[order_id] = taker;

    // ---- Post-match disposition ----
    Decimal rem = taker.remaining();
    if (rem.is_positive() && taker.status == OrderStatus::Open) {
        if (p.order_type == OrderType::Market || p.tif == TimeInForce::Ioc) {
            taker.status = OrderStatus::Canceled;
            state_.orders[order_id] = taker;
            push_canceled(ts, order_id, p.account,
                          cancel_reason_str(p.order_type == OrderType::Market ? kMarketRemainder
                                                                             : kIocRemainder),
                          rem);
        } else {
            auto& book = taker.side == Side::Bid ? state_.bids : state_.asks;
            book[price_mant].push_back(order_id);
            taker.status = OrderStatus::Open;
            state_.orders[order_id] = taker;
            std::string ev = "{\"type\":\"order_rested\",\"seq\":";
            ev += std::to_string(seq_ + 1);
            ev += ",\"ts\":" + std::to_string(ts);
            ev += ",\"order_id\":" + std::to_string(order_id);
            ev += ",\"account\":" + std::to_string(p.account);
            ev += ",\"price\":\"" + price.to_canonical() + "\"";
            ev += ",\"remaining\":\"" + rem.to_canonical() + "\"}";
            push_event(ev);
        }
    }
    return true;
}

bool MatchingCore::cancel(uint64_t order_id, uint64_t ts) {
    auto it = state_.orders.find(order_id);
    if (it == state_.orders.end()) return false;
    if (it->second.status != OrderStatus::Open) return false;
    uint64_t account = it->second.account;
    Decimal rem = it->second.remaining();
    unrest(order_id);
    state_.orders[order_id].status = OrderStatus::Canceled;
    push_canceled(ts, order_id, account, cancel_reason_str(kUser), rem);
    return true;
}

void MatchingCore::set_status(MarketStatus status, uint64_t ts) {
    MarketStatus from = config_.status;
    if (from != status) {
        config_.status = status;
        std::string ev = "{\"type\":\"status_changed\",\"seq\":";
        ev += std::to_string(seq_ + 1);
        ev += ",\"ts\":" + std::to_string(ts);
        ev += ",\"from\":\"" + std::string(status_str(from)) + "\"";
        ev += ",\"to\":\"" + std::string(status_str(status)) + "\"}";
        push_event(ev);
    }
}

bool MatchingCore::set_config(const MarketConfig& config, uint64_t ts) {
    if (!validate_config(config)) return false;
    config_ = config;
    std::string ev = "{\"type\":\"config_changed\",\"seq\":";
    ev += std::to_string(seq_ + 1);
    ev += ",\"ts\":" + std::to_string(ts);
    ev += ",\"config\":{\"tick_size\":\"" + config.tick_size.to_canonical() + "\"";
    ev += ",\"min_qty\":\"" + config.min_qty.to_canonical() + "\"";
    ev += ",\"min_notional\":\"" + config.min_notional.to_canonical() + "\"";
    ev += ",\"base_scale\":" + std::to_string((int)config.base_scale);
    ev += ",\"quote_scale\":" + std::to_string((int)config.quote_scale);
    ev += ",\"status\":\"" + std::string(status_str(config.status)) + "\"";
    ev += ",\"fee_schedule\":{\"schedule_id\":" + std::to_string(config.fee_schedule.schedule_id);
    ev += ",\"maker_bps\":" + std::to_string(config.fee_schedule.maker_bps);
    ev += ",\"taker_bps\":" + std::to_string(config.fee_schedule.taker_bps) + "}}}";
    push_event(ev);
    return true;
}

// ---------------------------------------------------------------------
// Matching loop (single source of truth; emit=false is the FOK dry run)
// ---------------------------------------------------------------------

Decimal MatchingCore::dry_run_fillable(const Order& taker) const {
    MatchingState sim;
    sim.bids = state_.bids;
    sim.asks = state_.asks;
    sim.orders = state_.orders;
    Order t = taker;
    // A const_cast-free trick: operate on a local core mirror is overkill;
    // replicate by temporarily swapping into a scratch core.
    MatchingCore scratch(market_id_, config_);
    scratch.state_ = std::move(sim);
    scratch.seq_ = seq_;
    scratch.fill_count_ = fill_count_;
    scratch.next_order_id_ = next_order_id_;
    scratch.match_taker_on(scratch.state_, t, false);
    return t.filled;
}

void MatchingCore::match_taker(Order& taker) {
    match_taker_on(state_, taker, true);
}

void MatchingCore::match_taker_on(MatchingState& state, Order& taker, bool emit) {
    while (true) {
        // 1. Best opposing level and front-of-queue maker (price-time).
        __int128 level_mant;
        uint64_t maker_id;
        if (taker.side == Side::Bid) {
            if (state.asks.empty()) break;
            auto& q = state.asks.begin()->second;
            if (q.empty()) break;
            level_mant = state.asks.begin()->first;
            maker_id = q.front();
        } else {
            if (state.bids.empty()) break;
            auto& q = state.bids.rbegin()->second;
            if (q.empty()) break;
            level_mant = state.bids.rbegin()->first;
            maker_id = q.front();
        }

        // 2. Crossing check (market orders always cross).
        if (taker.order_type == OrderType::Limit) {
            bool crosses = taker.side == Side::Bid ? taker.price_mant >= level_mant
                                                   : taker.price_mant <= level_mant;
            if (!crosses) break;
        }

        // 3. Self-trade prevention (FR-T4).
        auto maker_it = state.orders.find(maker_id);
        if (maker_it == state.orders.end()) break;
        if (maker_it->second.account == taker.account) {
            switch (taker.stp) {
                case StpPolicy::CancelOldest: {
                    Order maker_snapshot = maker_it->second;
                    remove_from_state(state, maker_id);
                    if (emit) push_stp_canceled(maker_snapshot, taker.ts);
                    continue;
                }
                case StpPolicy::CancelNewest: {
                    taker.status = OrderStatus::Canceled;
                    if (emit) push_stp_canceled(taker, taker.ts);
                    return;
                }
                case StpPolicy::CancelBoth: {
                    Order maker_snapshot = maker_it->second;
                    remove_from_state(state, maker_id);
                    if (emit) push_stp_canceled(maker_snapshot, taker.ts);
                    taker.status = OrderStatus::Canceled;
                    if (emit) push_stp_canceled(taker, taker.ts);
                    return;
                }
            }
        }

        // 4. Execute at the maker's price.
        __int128 taker_rem = taker.qty.mantissa - taker.filled.mantissa;
        __int128 maker_rem = maker_it->second.qty.mantissa - maker_it->second.filled.mantissa;
        __int128 fill_mant = taker_rem < maker_rem ? taker_rem : maker_rem;
        if (fill_mant <= 0) break;
        uint8_t base_scale = taker.qty.scale;
        Decimal fill_qty(fill_mant, base_scale);
        Decimal price(level_mant, config_.quote_scale);
        Decimal notional;
        if (!price.checked_mul(fill_qty, notional)) break;
        Decimal raw_maker_fee, raw_taker_fee;
        if (!notional.mul_bps(config_.fee_schedule.maker_bps, raw_maker_fee)) raw_maker_fee = zero();
        if (!notional.mul_bps(config_.fee_schedule.taker_bps, raw_taker_fee)) raw_taker_fee = zero();
        Decimal maker_fee, taker_fee;
        if (!raw_maker_fee.with_scale(config_.quote_scale, maker_fee)) maker_fee = zero();
        if (!raw_taker_fee.with_scale(config_.quote_scale, taker_fee)) taker_fee = zero();

        maker_it->second.filled = Decimal(maker_it->second.filled.mantissa + fill_mant, base_scale);
        taker.filled = Decimal(taker.filled.mantissa + fill_mant, base_scale);
        Decimal maker_remaining(maker_it->second.qty.mantissa - maker_it->second.filled.mantissa,
                                base_scale);
        Decimal taker_remaining(taker.qty.mantissa - taker.filled.mantissa, base_scale);
        if (emit) {
            std::string ev = "{\"type\":\"fill\",\"seq\":";
            ev += std::to_string(seq_ + 1);
            ev += ",\"ts\":" + std::to_string(taker.ts);
            ev += ",\"maker_order_id\":" + std::to_string(maker_id);
            ev += ",\"maker_account\":" + std::to_string(maker_it->second.account);
            ev += ",\"taker_order_id\":" + std::to_string(taker.id);
            ev += ",\"taker_account\":" + std::to_string(taker.account);
            ev += ",\"price\":\"" + price.to_canonical() + "\"";
            ev += ",\"qty\":\"" + fill_qty.to_canonical() + "\"";
            ev += ",\"maker_fee\":\"" + maker_fee.to_canonical() + "\"";
            ev += ",\"taker_fee\":\"" + taker_fee.to_canonical() + "\"";
            ev += ",\"maker_remaining\":\"" + maker_remaining.to_canonical() + "\"";
            ev += ",\"taker_remaining\":\"" + taker_remaining.to_canonical() + "\"}";
            push_event(ev);
            ++fill_count_;
        }
        bool maker_done = maker_it->second.filled.mantissa == maker_it->second.qty.mantissa;
        if (maker_done) {
            pop_maker(state, taker.side, level_mant, maker_id);
            state.orders[maker_id].status = OrderStatus::Filled;
        }
        if (taker.qty.mantissa == taker.filled.mantissa) {
            taker.status = OrderStatus::Filled;
            return;
        }
    }
}

void MatchingCore::remove_from_state(MatchingState& state, uint64_t order_id) {
    auto it = state.orders.find(order_id);
    if (it == state.orders.end()) return;
    it->second.status = OrderStatus::Canceled;
    Side side = it->second.side;
    __int128 mant = it->second.price_mant;
    auto& book = side == Side::Bid ? state.bids : state.asks;
    auto lit = book.find(mant);
    if (lit != book.end()) {
        auto& q = lit->second;
        q.erase(std::remove(q.begin(), q.end(), order_id), q.end());
        if (q.empty()) book.erase(lit);
    }
}

void MatchingCore::pop_maker(MatchingState& state, Side taker_side, __int128 level_mant,
                             uint64_t maker_id) {
    auto& book = taker_side == Side::Bid ? state.asks : state.bids;
    auto lit = book.find(level_mant);
    if (lit != book.end()) {
        auto& q = lit->second;
        if (!q.empty() && q.front() == maker_id) q.pop_front();
        if (q.empty()) book.erase(lit);
    }
}

// ---------------------------------------------------------------------
// Journal output and state hash
// ---------------------------------------------------------------------

std::string MatchingCore::event_log_json() const {
    std::string out;
    for (const auto& e : events_) {
        out += e;
        out.push_back('\n');
    }
    return out;
}

std::string MatchingCore::state_hash() const {
    std::string feed;
    auto line = [&](const std::string& s) {
        feed += s;
        feed.push_back('\n');
    };
    line(market_id_);
    line("next_order_id=" + i128_to_string((__int128)next_order_id_));
    line("event_count=" + std::to_string(events_.size()));
    line("fill_count=" + std::to_string(fill_count_));
    line("tick_size=" + config_.tick_size.to_canonical());
    line("min_qty=" + config_.min_qty.to_canonical());
    line("min_notional=" + config_.min_notional.to_canonical());
    line("base_scale=" + std::to_string((int)config_.base_scale));
    line("quote_scale=" + std::to_string((int)config_.quote_scale));
    line(std::string("status=\"") + status_str(config_.status) + "\"");
    line("fee_schedule_id=" + std::to_string(config_.fee_schedule.schedule_id));
    line("maker_bps=" + std::to_string(config_.fee_schedule.maker_bps));
    line("taker_bps=" + std::to_string(config_.fee_schedule.taker_bps));
    for (const auto& kv : state_.orders) {
        const Order& o = kv.second;
        if (o.status != OrderStatus::Open) continue;
        line("order=" + std::to_string(kv.first) + "|" + std::to_string(o.account) + "|" +
             side_str(o.side) + "|" + i128_to_string(o.price_mant) + "|" + o.qty.to_canonical() +
             "|" + o.filled.to_canonical() + "|" + stp_str(o.stp) + "|" +
             (o.post_only ? "true" : "false") + "|" + std::to_string(o.seq) + "|" +
             order_type_str(o.order_type));
    }
    for (const auto& kv : state_.asks) {
        std::string ids;
        for (size_t i = 0; i < kv.second.size(); ++i) {
            if (i) ids.push_back(',');
            ids += std::to_string(kv.second[i]);
        }
        line("ask_level=" + i128_to_string(kv.first) + "|" + ids);
    }
    for (const auto& kv : state_.bids) {
        std::string ids;
        for (size_t i = 0; i < kv.second.size(); ++i) {
            if (i) ids.push_back(',');
            ids += std::to_string(kv.second[i]);
        }
        line("bid_level=" + i128_to_string(kv.first) + "|" + ids);
    }
    unsigned char digest[SHA256_DIGEST_LENGTH];
    SHA256((const unsigned char*)feed.data(), feed.size(), digest);
    static const char* hexd = "0123456789abcdef";
    std::string out;
    out.reserve(SHA256_DIGEST_LENGTH * 2);
    for (int i = 0; i < SHA256_DIGEST_LENGTH; ++i) {
        out.push_back(hexd[digest[i] >> 4]);
        out.push_back(hexd[digest[i] & 0xF]);
    }
    return out;
}

// ---------------------------------------------------------------------
// Journal parsing
// ---------------------------------------------------------------------

static bool parse_side(const std::string& s, Side& out) {
    if (s == "bid") { out = Side::Bid; return true; }
    if (s == "ask") { out = Side::Ask; return true; }
    return false;
}
static bool parse_order_type(const std::string& s, OrderType& out) {
    if (s == "limit") { out = OrderType::Limit; return true; }
    if (s == "market") { out = OrderType::Market; return true; }
    return false;
}
static bool parse_tif(const std::string& s, TimeInForce& out) {
    if (s == "gtc") { out = TimeInForce::Gtc; return true; }
    if (s == "ioc") { out = TimeInForce::Ioc; return true; }
    if (s == "fok") { out = TimeInForce::Fok; return true; }
    return false;
}
static bool parse_stp(const std::string& s, StpPolicy& out) {
    if (s == "cancel_oldest") { out = StpPolicy::CancelOldest; return true; }
    if (s == "cancel_newest") { out = StpPolicy::CancelNewest; return true; }
    if (s == "cancel_both") { out = StpPolicy::CancelBoth; return true; }
    return false;
}
static bool parse_status(const std::string& s, MarketStatus& out) {
    if (s == "open") { out = MarketStatus::Open; return true; }
    if (s == "post_only") { out = MarketStatus::PostOnly; return true; }
    if (s == "halted") { out = MarketStatus::Halted; return true; }
    return false;
}
static bool dec_from_json(const JsonPtr* j, Decimal& out) {
    if (!j || !(*j)->is_string()) return false;
    return Decimal::parse((*j)->str(), out);
}

bool MatchingCore::parse_config(const JsonPtr& j, MarketConfig& out) {
    if (!j || !j->is_object()) return false;
    const JsonPtr* fs = j->find("fee_schedule");
    if (!fs || !(*fs)->is_object()) return false;
    if (!dec_from_json(j->find("tick_size"), out.tick_size)) return false;
    if (!dec_from_json(j->find("min_qty"), out.min_qty)) return false;
    if (!dec_from_json(j->find("min_notional"), out.min_notional)) return false;
    const JsonPtr* bs = j->find("base_scale");
    const JsonPtr* qs = j->find("quote_scale");
    const JsonPtr* st = j->find("status");
    if (!bs || !qs || !st) return false;
    out.base_scale = (uint8_t)(*bs)->as_u64();
    out.quote_scale = (uint8_t)(*qs)->as_u64();
    if (!parse_status((*st)->str(), out.status)) return false;
    const JsonPtr* sid = (*fs)->find("schedule_id");
    const JsonPtr* mb = (*fs)->find("maker_bps");
    const JsonPtr* tb = (*fs)->find("taker_bps");
    if (!sid || !mb || !tb) return false;
    out.fee_schedule.schedule_id = (*sid)->as_u64();
    out.fee_schedule.maker_bps = (uint32_t)(*mb)->as_u64();
    out.fee_schedule.taker_bps = (uint32_t)(*tb)->as_u64();
    return true;
}

bool MatchingCore::parse_place_order(const JsonPtr& j, PlaceOrder& out) {
    if (!j || !j->is_object()) return false;
    const JsonPtr* acc = j->find("account");
    const JsonPtr* sd = j->find("side");
    const JsonPtr* ot = j->find("type");
    const JsonPtr* tf = j->find("tif");
    const JsonPtr* qt = j->find("qty");
    const JsonPtr* ts = j->find("ts");
    if (!acc || !sd || !ot || !tf || !qt || !ts) return false;
    out.account = (*acc)->as_u64();
    if (!parse_side((*sd)->str(), out.side)) return false;
    if (!parse_order_type((*ot)->str(), out.order_type)) return false;
    if (!parse_tif((*tf)->str(), out.tif)) return false;
    const JsonPtr* po = j->find("post_only");
    out.post_only = po && (*po)->type == Json::Type::Bool && (*po)->bool_value;
    const JsonPtr* price = j->find("price");
    if (price && (*price)->is_string()) {
        if (!Decimal::parse((*price)->str(), out.price)) return false;
        out.has_price = true;
    } else {
        out.has_price = false;
    }
    if (!dec_from_json(qt, out.qty)) return false;
    const JsonPtr* sp = j->find("stp");
    if (sp && (*sp)->is_string()) {
        if (!parse_stp((*sp)->str(), out.stp)) return false;
    }
    const JsonPtr* idem = j->find("idem");
    out.idem = idem && (*idem)->is_string() ? (*idem)->str() : "";
    out.ts = (*ts)->as_u64();
    return true;
}

} // namespace oalp
