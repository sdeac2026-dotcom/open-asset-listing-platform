// Minimal, dependency-free JSON parser and canonical writer for the
// verifier. Numbers are preserved as raw token strings so full __int128
// precision survives parsing; the writer emits serde_json-compatible
// compact JSON (no spaces, stable field order).
#pragma once

#include <cstdint>
#include <map>
#include <memory>
#include <string>
#include <vector>

namespace oalp {

class Json;
using JsonPtr = std::shared_ptr<Json>;

class Json {
public:
    enum class Type { Null, Bool, Number, String, Array, Object };

    Type type = Type::Null;
    bool bool_value = false;
    std::string number_token; // raw digits, possibly with '-'
    std::string string_value;
    std::vector<JsonPtr> array_items;
    // Object preserves insertion order (canonical emission).
    std::vector<std::pair<std::string, JsonPtr>> object_items;

    static JsonPtr make_null();
    static JsonPtr make_bool(bool v);
    static JsonPtr make_number(const std::string& token);
    static JsonPtr make_number(uint64_t v);
    static JsonPtr make_string(const std::string& v);
    static JsonPtr make_array();
    static JsonPtr make_object();

    bool is_null() const { return type == Type::Null; }
    bool is_string() const { return type == Type::String; }
    bool is_number() const { return type == Type::Number; }
    bool is_object() const { return type == Type::Object; }
    bool is_array() const { return type == Type::Array; }

    const JsonPtr* find(const std::string& key) const;
    std::string str() const { return string_value; }
    uint64_t as_u64() const;
    std::string as_number_token() const { return number_token; }

    // Compact serde_json-compatible serialization.
    std::string dump() const;

    // Parse a complete JSON document; returns nullptr on error.
    static JsonPtr parse(const std::string& text);
};

// Escapes a string for JSON output the way serde_json does for the ASCII
// subset used by the platform (control chars, quotes, backslash).
std::string json_escape(const std::string& s);

} // namespace oalp
