// Unit tests for the verifier's decimal, JSON, and matching mirror.

#include "../src/engine.hpp"
#include "../src/json.hpp"

#include <cassert>
#include <cstdio>
#include <string>

using namespace oalp;

static void test_decimal_roundtrip() {
    const char* cases[] = {"0", "1", "1.5", "-1.5", "0.0000001", "123456789.012345678",
                           "0.0807000", "0.0000000"};
    for (const char* c : cases) {
        Decimal d;
        assert(Decimal::parse(c, d));
        assert(d.to_canonical() == c);
    }
    const char* bad[] = {"", "-", ".", "1.", "1e5", "+1", " 1", "0x10", "1.2.3", "-.5"};
    for (const char* c : bad) {
        Decimal d;
        assert(!Decimal::parse(c, d));
    }
    printf("decimal roundtrip OK\n");
}

static void test_decimal_ops() {
    Decimal a, b;
    assert(Decimal::parse("1.5", a) && Decimal::parse("2.2500", b));
    Decimal sum;
    assert(a.checked_add(b, sum));
    assert(sum.to_canonical() == "3.7500");
    Decimal diff;
    assert(b.checked_sub(a, diff));
    assert(diff.to_canonical() == "0.7500");

    // bps half-up: 0.15 * 10% = 0.015 -> 0.02 at scale 2.
    Decimal h;
    assert(Decimal::parse("0.15", h));
    Decimal fee;
    assert(h.mul_bps(1000, fee));
    assert(fee.to_canonical() == "0.02");
    Decimal n;
    assert(Decimal::parse("-0.15", n));
    Decimal nfee;
    assert(n.mul_bps(1000, nfee));
    assert(nfee.to_canonical() == "-0.02");

    // Cross-scale comparisons.
    Decimal x, y, z;
    assert(Decimal::parse("1.5", x) && Decimal::parse("1.50000", y) && Decimal::parse("1.50001", z));
    assert(x == y);
    assert(z > y);

    // Rescale half-up.
    Decimal r;
    assert(Decimal::parse("1.005", r));
    Decimal r2;
    assert(r.with_scale(2, r2));
    assert(r2.to_canonical() == "1.01");
    printf("decimal ops OK\n");
}

static void test_json() {
    JsonPtr j = Json::parse("{\"type\":\"place\",\"order\":{\"account\":4,\"side\":\"ask\","
                            "\"type\":\"limit\",\"tif\":\"ioc\",\"post_only\":false,"
                            "\"price\":\"0.0807000\",\"qty\":\"3.5000000\","
                            "\"stp\":\"cancel_oldest\",\"idem\":\"k0\",\"ts\":1}}");
    assert(j && j->is_object());
    assert((*j->find("type"))->str() == "place");
    const JsonPtr* o = j->find("order");
    assert(o && (*o)->is_object());
    assert((*(*o)->find("account"))->as_u64() == 4);
    assert((*(*o)->find("price"))->str() == "0.0807000");
    assert((*(*o)->find("ts"))->as_u64() == 1);
    assert((*(*o)->find("post_only"))->type == Json::Type::Bool);
    // Compact dump matches serde_json layout.
    JsonPtr obj = Json::make_object();
    obj->object_items = {
        {"type", Json::make_string("order_rejected")},
        {"seq", Json::make_number((uint64_t)7)},
        {"reason", Json::make_string("qty_below_min")},
    };
    assert(obj->dump() == "{\"type\":\"order_rejected\",\"seq\":7,\"reason\":\"qty_below_min\"}");
    // Bad input is rejected.
    assert(!Json::parse("{oops"));
    assert(!Json::parse(""));
    printf("json OK\n");
}

static void test_matching_mirror_basics() {
    MarketConfig cfg;
    assert(Decimal::parse("0.0001000", cfg.tick_size));
    assert(Decimal::parse("0.5000000", cfg.min_qty));
    assert(Decimal::parse("0.1000000", cfg.min_notional));
    cfg.base_scale = 7;
    cfg.quote_scale = 7;
    cfg.status = MarketStatus::Open;
    cfg.fee_schedule = {1, 10, 20};

    MatchingCore core("BASE/QUOTE", cfg);
    // One maker, three partial takers, remainder stays (FR-T5 scenario).
    auto mk = [&](uint64_t acct, Side side, const char* price, const char* qty, uint64_t ts) {
        PlaceOrder p;
        p.account = acct;
        p.side = side;
        p.order_type = OrderType::Limit;
        p.tif = TimeInForce::Gtc;
        p.post_only = false;
        assert(Decimal::parse(price, p.price));
        p.has_price = true;
        assert(Decimal::parse(qty, p.qty));
        p.stp = StpPolicy::CancelOldest;
        p.idem = "k" + std::to_string(ts);
        p.ts = ts;
        return p;
    };
    assert(core.place(mk(1, Side::Ask, "0.1000000", "100.0000000", 1)));
    assert(core.place(mk(2, Side::Bid, "0.1000000", "30.0000000", 2)));
    assert(core.place(mk(3, Side::Bid, "0.1000000", "30.0000000", 3)));
    assert(core.place(mk(4, Side::Bid, "0.1000000", "20.0000000", 4)));
    assert(core.fill_count() == 3);
    // Journal has accepted + 3 fills + nothing resting for takers.
    size_t accepted = 0, fills = 0;
    for (const auto& e : core.events()) {
        if (e.find("\"order_accepted\"") != std::string::npos) ++accepted;
        if (e.find("\"type\":\"fill\"") != std::string::npos) ++fills;
    }
    assert(accepted == 4);
    assert(fills == 3);
    // Determinism: same input, same hash.
    MatchingCore twin("BASE/QUOTE", cfg);
    twin.place(mk(1, Side::Ask, "0.1000000", "100.0000000", 1));
    twin.place(mk(2, Side::Bid, "0.1000000", "30.0000000", 2));
    twin.place(mk(3, Side::Bid, "0.1000000", "30.0000000", 3));
    twin.place(mk(4, Side::Bid, "0.1000000", "20.0000000", 4));
    assert(twin.state_hash() == core.state_hash());
    printf("matching mirror basics OK\n");
}

int main() {
    test_decimal_roundtrip();
    test_decimal_ops();
    test_json();
    test_matching_mirror_basics();
    printf("all verifier unit tests passed\n");
    return 0;
}
