// Independent C++ re-implementation of the matching core, mirroring
// rust/crates/engine/src/engine.rs decision-for-decision so that its
// journal and state hash are byte-identical to the Rust engine's
// (FR-T10 cross-language determinism proof, Gate G2 evidence).
#pragma once

#include "decimal.hpp"
#include "json.hpp"

#include <cstdint>
#include <deque>
#include <map>
#include <string>
#include <vector>

namespace oalp {

enum class Side { Bid, Ask };
enum class OrderType { Limit, Market };
enum class TimeInForce { Gtc, Ioc, Fok };
enum class StpPolicy { CancelOldest, CancelNewest, CancelBoth };
enum class MarketStatus { Open, PostOnly, Halted };
enum class OrderStatus { Open, Filled, Canceled, Rejected };

struct FeeSchedule {
    uint64_t schedule_id = 0;
    uint32_t maker_bps = 0;
    uint32_t taker_bps = 0;
};

struct MarketConfig {
    Decimal tick_size;
    Decimal min_qty;
    Decimal min_notional;
    uint8_t base_scale = 7;
    uint8_t quote_scale = 7;
    MarketStatus status = MarketStatus::Open;
    FeeSchedule fee_schedule;
};

struct PlaceOrder {
    uint64_t account = 0;
    Side side = Side::Bid;
    OrderType order_type = OrderType::Limit;
    TimeInForce tif = TimeInForce::Gtc;
    bool post_only = false;
    bool has_price = false;
    Decimal price;
    Decimal qty;
    StpPolicy stp = StpPolicy::CancelOldest;
    std::string idem;
    uint64_t ts = 0;
};

struct Order {
    uint64_t id = 0;
    uint64_t account = 0;
    Side side = Side::Bid;
    OrderType order_type = OrderType::Limit;
    TimeInForce tif = TimeInForce::Gtc;
    bool post_only = false;
    bool has_price = false;
    Decimal price;
    Decimal qty;
    Decimal filled;
    StpPolicy stp = StpPolicy::CancelOldest;
    std::string idem;
    uint64_t seq = 0;
    uint64_t ts = 0;
    OrderStatus status = OrderStatus::Open;
    __int128 price_mant = 0;

    Decimal remaining() const; // qty - filled, both at base scale
};

/// Replaceable matching state: the live path and the fill-or-kill dry run
/// execute literally the same loop over this struct.
struct MatchingState {
    std::map<__int128, std::deque<uint64_t>> bids;
    std::map<__int128, std::deque<uint64_t>> asks;
    std::map<uint64_t, Order> orders;
};

// Mirror of the Rust MatchingCore.
class MatchingCore {
public:
    MatchingCore(std::string market_id, MarketConfig config);

    const MarketConfig& config() const { return config_; }
    const std::vector<std::string>& events() const { return events_; }
    uint64_t fill_count() const { return fill_count_; }
    uint64_t last_seq() const { return seq_; }
    uint64_t next_order_id() const { return next_order_id_; }

    // Returns true when the placement was accepted.
    bool place(const PlaceOrder& p);
    // Returns true when the cancel succeeded.
    bool cancel(uint64_t order_id, uint64_t ts);
    void set_status(MarketStatus status, uint64_t ts);
    bool set_config(const MarketConfig& config, uint64_t ts);

    std::string state_hash() const;
    std::string event_log_json() const; // newline-delimited

    // Parsing helpers for the command journal.
    static bool parse_config(const JsonPtr& j, MarketConfig& out);
    static bool parse_place_order(const JsonPtr& j, PlaceOrder& out);

    // Shared serialization helpers (serde_json-compatible strings).
    static const char* side_str(Side s);
    static const char* order_type_str(OrderType t);
    static const char* tif_str(TimeInForce t);
    static const char* stp_str(StpPolicy p);
    static const char* status_str(MarketStatus s);

private:
    std::string market_id_;
    MarketConfig config_;
    uint64_t seq_ = 0;
    uint64_t next_order_id_ = 1;
    MatchingState state_;
    std::vector<std::string> events_;
    uint64_t fill_count_ = 0;

    void push_event(const std::string& event_json);
    void push_rejected(uint64_t ts, uint64_t account, const char* reason, const std::string& idem);
    void push_canceled(uint64_t ts, uint64_t order_id, uint64_t account, const char* reason,
                       const Decimal& remaining);
    void push_stp_canceled(const Order& order, uint64_t ts);

    bool would_cross(Side side, __int128 price_mant) const;
    bool has_best(Side side) const;
    __int128 best_mant(Side side) const;
    Decimal best_price(Side side) const;
    Decimal dry_run_fillable(const Order& taker) const;
    void match_taker(Order& taker);
    void match_taker_on(MatchingState& state, Order& taker, bool emit);
    void unrest(uint64_t order_id);
    static void remove_from_state(MatchingState& state, uint64_t order_id);
    static void pop_maker(MatchingState& state, Side taker_side, __int128 level_mant,
                          uint64_t maker_id);
    static bool validate_config(const MarketConfig& c);
};

} // namespace oalp
