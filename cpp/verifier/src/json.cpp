#include "json.hpp"

#include <cctype>
#include <cstdio>
#include <cstdlib>

namespace oalp {

JsonPtr Json::make_null() { return std::make_shared<Json>(); }
JsonPtr Json::make_bool(bool v) {
    auto j = std::make_shared<Json>();
    j->type = Type::Bool;
    j->bool_value = v;
    return j;
}
JsonPtr Json::make_number(const std::string& token) {
    auto j = std::make_shared<Json>();
    j->type = Type::Number;
    j->number_token = token;
    return j;
}
JsonPtr Json::make_number(uint64_t v) {
    auto j = std::make_shared<Json>();
    j->type = Type::Number;
    j->number_token = std::to_string(v);
    return j;
}
JsonPtr Json::make_string(const std::string& v) {
    auto j = std::make_shared<Json>();
    j->type = Type::String;
    j->string_value = v;
    return j;
}
JsonPtr Json::make_array() {
    auto j = std::make_shared<Json>();
    j->type = Type::Array;
    return j;
}
JsonPtr Json::make_object() {
    auto j = std::make_shared<Json>();
    j->type = Type::Object;
    return j;
}

const JsonPtr* Json::find(const std::string& key) const {
    for (const auto& kv : object_items) {
        if (kv.first == key) return &kv.second;
    }
    return nullptr;
}

uint64_t Json::as_u64() const {
    if (type == Type::Number) {
        return (uint64_t)strtoll(number_token.c_str(), nullptr, 10);
    }
    if (type == Type::Bool) return bool_value ? 1 : 0;
    return 0;
}

std::string json_escape(const std::string& s) {
    std::string out;
    out.reserve(s.size() + 2);
    for (unsigned char c : s) {
        switch (c) {
            case '"': out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\n': out += "\\n"; break;
            case '\r': out += "\\r"; break;
            case '\t': out += "\\t"; break;
            case '\b': out += "\\b"; break;
            case '\f': out += "\\f"; break;
            default:
                if (c < 0x20) {
                    char buf[8];
                    snprintf(buf, sizeof(buf), "\\u%04x", c);
                    out += buf;
                } else {
                    out.push_back((char)c);
                }
        }
    }
    return out;
}

std::string Json::dump() const {
    switch (type) {
        case Type::Null: return "null";
        case Type::Bool: return bool_value ? "true" : "false";
        case Type::Number: return number_token;
        case Type::String: return "\"" + json_escape(string_value) + "\"";
        case Type::Array: {
            std::string out = "[";
            for (size_t i = 0; i < array_items.size(); ++i) {
                if (i) out.push_back(',');
                out += array_items[i]->dump();
            }
            out.push_back(']');
            return out;
        }
        case Type::Object: {
            std::string out = "{";
            for (size_t i = 0; i < object_items.size(); ++i) {
                if (i) out.push_back(',');
                out += "\"" + json_escape(object_items[i].first) + "\":";
                out += object_items[i].second->dump();
            }
            out.push_back('}');
            return out;
        }
    }
    return "null";
}

// ---------------------------------------------------------------------
// Parser
// ---------------------------------------------------------------------

namespace {

struct Parser {
    const std::string& text;
    size_t pos = 0;

    explicit Parser(const std::string& t) : text(t) {}

    void skip_ws() {
        while (pos < text.size() && isspace((unsigned char)text[pos])) ++pos;
    }

    bool at_end() {
        skip_ws();
        return pos >= text.size();
    }

    bool consume(char c) {
        skip_ws();
        if (pos < text.size() && text[pos] == c) {
            ++pos;
            return true;
        }
        return false;
    }

    bool peek(char c) {
        skip_ws();
        return pos < text.size() && text[pos] == c;
    }

    JsonPtr parse_value() {
        skip_ws();
        if (pos >= text.size()) return nullptr;
        char c = text[pos];
        if (c == '{') return parse_object();
        if (c == '[') return parse_array();
        if (c == '"') return parse_string();
        if (c == 't') return parse_literal("true", true);
        if (c == 'f') return parse_literal("false", true);
        if (c == 'n') return parse_literal("null", false);
        return parse_number();
    }

    JsonPtr parse_object() {
        if (!consume('{')) return nullptr;
        auto obj = Json::make_object();
        if (consume('}')) return obj;
        while (true) {
            skip_ws();
            if (pos >= text.size() || text[pos] != '"') return nullptr;
            std::string key;
            if (!parse_string_raw(key)) return nullptr;
            if (!consume(':')) return nullptr;
            JsonPtr value = parse_value();
            if (!value) return nullptr;
            obj->object_items.emplace_back(key, value);
            if (consume(',')) continue;
            if (consume('}')) return obj;
            return nullptr;
        }
    }

    JsonPtr parse_array() {
        if (!consume('[')) return nullptr;
        auto arr = Json::make_array();
        if (consume(']')) return arr;
        while (true) {
            JsonPtr value = parse_value();
            if (!value) return nullptr;
            arr->array_items.push_back(value);
            if (consume(',')) continue;
            if (consume(']')) return arr;
            return nullptr;
        }
    }

    JsonPtr parse_string() {
        std::string s;
        if (!parse_string_raw(s)) return nullptr;
        return Json::make_string(s);
    }

    bool parse_string_raw(std::string& out) {
        skip_ws();
        if (pos >= text.size() || text[pos] != '"') return false;
        ++pos;
        out.clear();
        while (pos < text.size()) {
            char c = text[pos++];
            if (c == '"') return true;
            if (c == '\\') {
                if (pos >= text.size()) return false;
                char e = text[pos++];
                switch (e) {
                    case '"': out.push_back('"'); break;
                    case '\\': out.push_back('\\'); break;
                    case '/': out.push_back('/'); break;
                    case 'n': out.push_back('\n'); break;
                    case 't': out.push_back('\t'); break;
                    case 'r': out.push_back('\r'); break;
                    case 'b': out.push_back('\b'); break;
                    case 'f': out.push_back('\f'); break;
                    case 'u': {
                        if (pos + 4 > text.size()) return false;
                        // The platform's journal is pure ASCII; \u is decoded
                        // only for the BMP range and appended as UTF-8.
                        unsigned code = 0;
                        for (int i = 0; i < 4; ++i) {
                            char h = text[pos++];
                            code <<= 4;
                            if (h >= '0' && h <= '9') code |= (unsigned)(h - '0');
                            else if (h >= 'a' && h <= 'f') code |= (unsigned)(h - 'a' + 10);
                            else if (h >= 'A' && h <= 'F') code |= (unsigned)(h - 'A' + 10);
                            else return false;
                        }
                        if (code < 0x80) {
                            out.push_back((char)code);
                        } else if (code < 0x800) {
                            out.push_back((char)(0xC0 | (code >> 6)));
                            out.push_back((char)(0x80 | (code & 0x3F)));
                        } else {
                            out.push_back((char)(0xE0 | (code >> 12)));
                            out.push_back((char)(0x80 | ((code >> 6) & 0x3F)));
                            out.push_back((char)(0x80 | (code & 0x3F)));
                        }
                        break;
                    }
                    default: return false;
                }
            } else {
                out.push_back(c);
            }
        }
        return false;
    }

    JsonPtr parse_literal(const char* lit, bool is_bool) {
        size_t len = strlen_static(lit);
        if (text.compare(pos, len, lit) == 0) {
            pos += len;
            return is_bool ? Json::make_bool(lit[0] == 't') : Json::make_null();
        }
        return nullptr;
    }

    static size_t strlen_static(const char* s) {
        size_t n = 0;
        while (s[n]) ++n;
        return n;
    }

    JsonPtr parse_number() {
        skip_ws();
        size_t start = pos;
        if (pos < text.size() && text[pos] == '-') ++pos;
        while (pos < text.size() && isdigit((unsigned char)text[pos])) ++pos;
        // Fraction digits are kept in the token for exactness; exponents are
        // not produced by the platform's journals.
        if (pos < text.size() && text[pos] == '.') {
            ++pos;
            while (pos < text.size() && isdigit((unsigned char)text[pos])) ++pos;
        }
        if (pos == start) return nullptr;
        return Json::make_number(text.substr(start, pos - start));
    }
};

} // namespace

JsonPtr Json::parse(const std::string& text) {
    Parser p(text);
    JsonPtr v = p.parse_value();
    if (!v) return nullptr;
    if (!p.at_end()) return nullptr;
    return v;
}

} // namespace oalp
