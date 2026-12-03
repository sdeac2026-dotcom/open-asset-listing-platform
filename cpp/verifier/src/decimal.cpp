#include "decimal.hpp"

#include <algorithm>
#include <cstdlib>

namespace oalp {

__int128 Decimal::pow10(int n) {
    __int128 v = 1;
    for (int i = 0; i < n; ++i) v *= 10;
    return v;
}

static bool checked_mul_i128(__int128 a, __int128 b, __int128& out) {
    // __builtin_mul_overflow is available on GCC/Clang for __int128.
    return !__builtin_mul_overflow(a, b, &out);
}

static bool checked_add_i128(__int128 a, __int128 b, __int128& out) {
    return !__builtin_add_overflow(a, b, &out);
}

// Stringify the magnitude of an __int128 (digits only, no sign).
static std::string u128_to_string(__int128 v) {
    if (v == 0) return "0";
    bool neg = v < 0;
    unsigned __int128 mag = neg ? -(unsigned __int128)v : (unsigned __int128)v;
    std::string digits;
    while (mag > 0) {
        digits.push_back('0' + (char)(mag % 10));
        mag /= 10;
    }
    if (neg) digits.push_back('-');
    std::reverse(digits.begin(), digits.end());
    return digits;
}

static bool parse_mantissa(const std::string& digits, __int128& out) {
    __int128 m = 0;
    for (char c : digits) {
        if (c < '0' || c > '9') return false;
        if (!checked_mul_i128(m, 10, m)) return false;
        if (!checked_add_i128(m, ( __int128)(c - '0'), m)) return false;
    }
    out = m;
    return true;
}

bool Decimal::parse(const std::string& s, Decimal& out) {
    if (s.empty()) return false;
    size_t pos = 0;
    bool neg = false;
    if (s[0] == '-') {
        neg = true;
        pos = 1;
    }
    if (pos >= s.size()) return false;
    size_t dot = s.find('.', pos);
    std::string int_part = dot == std::string::npos ? s.substr(pos) : s.substr(pos, dot - pos);
    if (int_part.empty()) return false;
    for (char c : int_part)
        if (c < '0' || c > '9') return false;
    std::string frac_part;
    if (dot != std::string::npos) {
        frac_part = s.substr(dot + 1);
        if (frac_part.empty()) return false; // trailing dot rejected
        for (char c : frac_part)
            if (c < '0' || c > '9') return false;
    }
    if (frac_part.size() > (size_t)kMaxScale) return false;
    __int128 m;
    if (!parse_mantissa(int_part + frac_part, m)) return false;
    out = Decimal(neg ? -m : m, (uint8_t)frac_part.size());
    return true;
}

std::string Decimal::to_canonical() const {
    std::string mag = u128_to_string(mantissa < 0 ? -mantissa : mantissa);
    bool neg = mantissa < 0;
    std::string out;
    if (neg) out.push_back('-');
    if (scale == 0) {
        out += mag;
    } else if (mag.size() <= (size_t)scale) {
        out += "0.";
        for (size_t i = 0; i < (size_t)scale - mag.size(); ++i) out.push_back('0');
        out += mag;
    } else {
        size_t split = mag.size() - scale;
        out += mag.substr(0, split);
        out.push_back('.');
        out += mag.substr(split);
    }
    return out;
}

bool Decimal::with_scale(uint8_t target, Decimal& out) const {
    if (target > kMaxScale) return false;
    if (target == scale) {
        out = *this;
        return true;
    }
    if (target > scale) {
        __int128 factor = pow10(target - scale);
        __int128 m;
        if (!checked_mul_i128(mantissa, factor, m)) return false;
        out = Decimal(m, target);
        return true;
    }
    // Downscale with half-up on magnitude (mirrors Rust).
    __int128 factor = pow10(scale - target);
    __int128 half = factor / 2;
    __int128 q = mantissa / factor;
    __int128 r = mantissa % factor;
    __int128 adjust = 0;
    __int128 mag_r = r < 0 ? -r : r;
    if (mag_r >= half) adjust = mantissa < 0 ? -1 : 1;
    out = Decimal(q + adjust, target);
    return true;
}

bool Decimal::checked_add(const Decimal& other, Decimal& out) const {
    uint8_t s = std::max(scale, other.scale);
    Decimal a, b;
    if (!with_scale(s, a) || !other.with_scale(s, b)) return false;
    __int128 m;
    if (!checked_add_i128(a.mantissa, b.mantissa, m)) return false;
    out = Decimal(m, s);
    return true;
}

bool Decimal::checked_sub(const Decimal& other, Decimal& out) const {
    Decimal neg(-other.mantissa, other.scale);
    return checked_add(neg, out);
}

bool Decimal::checked_mul(const Decimal& other, Decimal& out) const {
    int s = (int)scale + (int)other.scale;
    if (s > kMaxScale) return false;
    __int128 m;
    if (!checked_mul_i128(mantissa, other.mantissa, m)) return false;
    out = Decimal(m, (uint8_t)s);
    return true;
}

bool Decimal::mul_bps(uint32_t bps, Decimal& out) const {
    __int128 m;
    if (!checked_mul_i128(mantissa, (__int128)bps, m)) return false;
    __int128 q = m / 10000;
    __int128 r = m % 10000;
    __int128 mag_r = r < 0 ? -r : r;
    __int128 half_up = (mag_r * 2 >= 10000) ? (m > 0 ? 1 : (m < 0 ? -1 : 0)) : 0;
    out = Decimal(q + half_up, scale);
    return true;
}

int Decimal::compare(const Decimal& other) const {
    if (scale == other.scale) {
        if (mantissa < other.mantissa) return -1;
        if (mantissa > other.mantissa) return 1;
        return 0;
    }
    uint8_t s = std::max(scale, other.scale);
    if ((int)scale + (int)other.scale <= kMaxScale) {
        Decimal a, b;
        if (with_scale(s, a) && other.with_scale(s, b)) {
            if (a.mantissa < b.mantissa) return -1;
            if (a.mantissa > b.mantissa) return 1;
            return 0;
        }
    }
    // Cross-multiplication fallback.
    __int128 l, r;
    if (checked_mul_i128(mantissa, pow10(other.scale), l) &&
        checked_mul_i128(other.mantissa, pow10(scale), r)) {
        if (l < r) return -1;
        if (l > r) return 1;
        return 0;
    }
    if (mantissa < 0 && other.mantissa > 0) return -1;
    if (mantissa > 0 && other.mantissa < 0) return 1;
    return 0;
}

} // namespace oalp
