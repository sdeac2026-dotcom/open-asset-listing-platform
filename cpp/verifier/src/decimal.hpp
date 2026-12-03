// Exact fixed-point decimal arithmetic, mirroring rust/crates/engine/src/decimal.rs.
// No floating point anywhere; __int128 mantissas; checked operations.
#pragma once

#include <cstdint>
#include <string>

namespace oalp {

class Decimal {
public:
    __int128 mantissa = 0;
    uint8_t scale = 0; // 0..18

    Decimal() = default;
    Decimal(__int128 m, uint8_t s) : mantissa(m), scale(s) {}

    static const int kMaxScale = 18;

    // Parse "-?digits(.digits)?" exactly like Rust Decimal::parse.
    // Returns false on malformed input or scale > 18.
    static bool parse(const std::string& s, Decimal& out);

    // Canonical string: sign, integer digits, exactly `scale` fraction digits.
    std::string to_canonical() const;

    bool is_zero() const { return mantissa == 0; }
    bool is_positive() const { return mantissa > 0; }
    bool is_negative() const { return mantissa < 0; }

    // Exact rescale up; half-up rounding down (mirrors with_scale).
    bool with_scale(uint8_t target, Decimal& out) const;

    // Checked addition at aligned scale.
    bool checked_add(const Decimal& other, Decimal& out) const;
    bool checked_sub(const Decimal& other, Decimal& out) const;
    // Multiply: result scale = sum of scales (must be <= 18).
    bool checked_mul(const Decimal& other, Decimal& out) const;
    // Multiply by basis points with half-up rounding (mirrors mul_bps).
    bool mul_bps(uint32_t bps, Decimal& out) const;

    int compare(const Decimal& other) const;
    bool operator<(const Decimal& o) const { return compare(o) < 0; }
    bool operator<=(const Decimal& o) const { return compare(o) <= 0; }
    bool operator>(const Decimal& o) const { return compare(o) > 0; }
    bool operator>=(const Decimal& o) const { return compare(o) >= 0; }
    bool operator==(const Decimal& o) const { return compare(o) == 0; }

    static __int128 pow10(int n);
};

} // namespace oalp
