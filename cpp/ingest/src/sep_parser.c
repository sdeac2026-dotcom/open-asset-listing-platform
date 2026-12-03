/*
 * sep_parser.c — C11 implementation. See sep_parser.h for the contract.
 */

#include "sep_parser.h"

#include <string.h>
#include <stdlib.h>
#include <ctype.h>

void sep_sse_init(sep_sse_parser *p) {
    memset(p, 0, sizeof(*p));
}

void sep_sse_reset(sep_sse_parser *p) {
    p->data_len = 0;
    p->data[0] = '\0';
    p->event_name[0] = '\0';
    p->have_event = 0;
}

static void sse_append(sep_sse_parser *p, const char *s, size_t n) {
    if (p->data_len + n + 1 > SEP_SSE_MAX_DATA) {
        /* Truncate conservatively; the caller treats very large events as
         * protocol errors upstream (Horizon events fit comfortably). */
        return;
    }
    memcpy(p->data + p->data_len, s, n);
    p->data_len += n;
    p->data[p->data_len] = '\0';
}

static void sse_append_data(sep_sse_parser *p, const char *value) {
    if (p->data_len > 0) sse_append(p, "\n", 1);
    sse_append(p, value, strlen(value));
}

int sep_sse_feed_line(sep_sse_parser *p, const char *line) {
    if (line == NULL) return 0;

    /* Blank line dispatches the event. */
    if (line[0] == '\0') {
        if (p->data_len > 0 || p->event_name[0] != '\0') {
            p->have_event = 1;
            return 1;
        }
        return 0;
    }

    /* Comment lines are ignored. */
    if (line[0] == ':') return 0;

    const char *colon = strchr(line, ':');
    const char *field = line;
    size_t field_len = colon ? (size_t)(colon - line) : strlen(line);
    const char *value = "";
    if (colon) {
        value = colon + 1;
        if (value[0] == ' ') value++; /* single optional leading space */
    }

    if (field_len == 4 && strncmp(field, "data", 4) == 0) {
        sse_append_data(p, value);
    } else if (field_len == 5 && strncmp(field, "event", 5) == 0) {
        strncpy(p->event_name, value, SEP_SSE_MAX_EVENT - 1);
    } else if (field_len == 2 && strncmp(field, "id", 2) == 0) {
        strncpy(p->last_id, value, SEP_SSE_MAX_ID - 1);
    } else if (field_len == 6 && strncmp(field, "retry", 6) == 0) {
        /* Reconnection hint; the C++ watcher owns reconnect policy. */
    }
    return 0;
}

/* ------------------------------------------------------------------ */
/* Minimal flat JSON string field extractor                            */
/* ------------------------------------------------------------------ */

/* Copy a JSON string literal (handling \" \\ \/ \n \t \u00xx escapes for
 * the ASCII subset Horizon emits) into dest. Returns 0 on success. */
static int json_copy_string(const char *begin, const char *end, char *dest, size_t cap) {
    size_t out = 0;
    for (const char *s = begin; s < end; ++s) {
        char c = *s;
        if (c != '\\') {
            if (out + 1 >= cap) return -1;
            dest[out++] = c;
            continue;
        }
        ++s;
        if (s >= end) return -1;
        char e = *s;
        switch (e) {
            case '"': case '\\': case '/':
                if (out + 1 >= cap) return -1;
                dest[out++] = e; break;
            case 'n': if (out + 1 >= cap) return -1; dest[out++] = '\n'; break;
            case 't': if (out + 1 >= cap) return -1; dest[out++] = '\t'; break;
            case 'r': if (out + 1 >= cap) return -1; dest[out++] = '\r'; break;
            case 'b': if (out + 1 >= cap) return -1; dest[out++] = '\b'; break;
            case 'f': if (out + 1 >= cap) return -1; dest[out++] = '\f'; break;
            case 'u': {
                if (s + 4 >= end) return -1;
                /* Horizon emits ASCII; decode the BMP code point. */
                unsigned code = 0;
                for (int i = 1; i <= 4; ++i) {
                    char h = s[i];
                    code <<= 4;
                    if (h >= '0' && h <= '9') code |= (unsigned)(h - '0');
                    else if (h >= 'a' && h <= 'f') code |= (unsigned)(h - 'a' + 10);
                    else if (h >= 'A' && h <= 'F') code |= (unsigned)(h - 'A' + 10);
                    else return -1;
                }
                s += 4;
                if (code < 0x80) {
                    if (out + 1 >= cap) return -1;
                    dest[out++] = (char)code;
                } else {
                    /* Multi-byte: keep the raw bytes for strkey safety. */
                    if (out + 3 >= cap) return -1;
                    if (code < 0x800) {
                        dest[out++] = (char)(0xC0 | (code >> 6));
                        dest[out++] = (char)(0x80 | (code & 0x3F));
                    } else {
                        dest[out++] = (char)(0xE0 | (code >> 12));
                        dest[out++] = (char)(0x80 | ((code >> 6) & 0x3F));
                        dest[out++] = (char)(0x80 | (code & 0x3F));
                    }
                }
                break;
            }
            default:
                return -1;
        }
    }
    dest[out] = '\0';
    return 0;
}

/* Find the string value of a top-level (depth-1 or deeper-but-flat)
 * "key":"value" pair in a Horizon record. We scan key/string tokens and
 * track brace depth so nested objects (like "transaction": {...}) are
 * skipped correctly. */
static int json_find_string(const char *json, size_t len, const char *key,
                             char *dest, size_t cap) {
    size_t klen = strlen(key);
    size_t depth = 0;
    size_t i = 0;
    dest[0] = '\0';
    while (i < len) {
        char c = json[i];
        if (c == '{' || c == '[') {
            depth++;
            i++;
        } else if (c == '}' || c == ']') {
            depth--;
            i++;
        } else if (c == '"') {
            /* Read the key string. */
            size_t ks = i + 1;
            size_t ke = ks;
            while (ke < len && json[ke] != '"') {
                if (json[ke] == '\\') ke++;
                ke++;
            }
            if (ke >= len) return -1;
            size_t string_len = ke - ks;
            /* Expect ':' next (skipping spaces). */
            size_t j = ke + 1;
            while (j < len && (json[j] == ' ' || json[j] == '\t')) j++;
            if (j < len && json[j] == ':') {
                j++;
                while (j < len && (json[j] == ' ' || json[j] == '\t')) j++;
                if (j < len && json[j] == '"') {
                    size_t vs = j + 1;
                    size_t ve = vs;
                    while (ve < len && json[ve] != '"') {
                        if (json[ve] == '\\') ve++;
                        ve++;
                    }
                    if (ve >= len) return -1;
                    if (depth <= 1 && string_len == klen &&
                        strncmp(json + ks, key, klen) == 0) {
                        if (json_copy_string(json + vs, json + ve, dest, cap) != 0) return -1;
                        return 0;
                    }
                    i = ve + 1;
                } else {
                    /* Non-string value: skip to next comma at this depth. */
                    i = j;
                }
            } else {
                i = ke + 1;
            }
        } else {
            i++;
        }
    }
    return 0; /* key absent: dest is empty */
}

int sep_parse_payment(const char *json, size_t len, sep_payment_view *out) {
    if (json == NULL || out == NULL || len == 0) return -1;
    memset(out, 0, sizeof(*out));
    /* Cheap well-formedness gate. */
    if (json[0] != '{' || json[len - 1] != '}') return -1;
    int rc = 0;
    rc |= json_find_string(json, len, "id", out->id, sizeof(out->id));
    rc |= json_find_string(json, len, "from", out->from, sizeof(out->from));
    rc |= json_find_string(json, len, "to", out->to, sizeof(out->to));
    rc |= json_find_string(json, len, "asset_type", out->asset_type, sizeof(out->asset_type));
    rc |= json_find_string(json, len, "asset_code", out->asset_code, sizeof(out->asset_code));
    rc |= json_find_string(json, len, "asset_issuer", out->asset_issuer, sizeof(out->asset_issuer));
    rc |= json_find_string(json, len, "amount", out->amount, sizeof(out->amount));
    rc |= json_find_string(json, len, "transaction_hash", out->transaction_hash,
                           sizeof(out->transaction_hash));
    rc |= json_find_string(json, len, "memo", out->memo, sizeof(out->memo));
    rc |= json_find_string(json, len, "memo_type", out->memo_type, sizeof(out->memo_type));
    rc |= json_find_string(json, len, "paging_token", out->paging_token, sizeof(out->paging_token));
    out->ok = (rc == 0);
    return rc;
}

/* ------------------------------------------------------------------ */
/* Memo policy                                                         */
/* ------------------------------------------------------------------ */

int64_t sep_memo_ref(const sep_payment_view *v) {
    if (v == NULL || v->memo[0] == '\0') return -1;
    /* Accept a bare integer or "text + trailing integer": back up over
     * the trailing digit run, then parse it. */
    const char *s = v->memo + strlen(v->memo);
    while (s > v->memo && isdigit((unsigned char)*(s - 1))) s--;
    if (!isdigit((unsigned char)*s)) return -1;
    return (int64_t)strtoll(s, NULL, 10);
}

int sep_memo_policy(const sep_payment_view *v, const char *expected_ref) {
    if (v == NULL) return SEP_MEMO_MISSING;
    if (v->memo_type[0] != '\0' && strcmp(v->memo_type, "text") != 0) return SEP_MEMO_WRONG_TYPE;
    if (v->memo[0] == '\0') return SEP_MEMO_MISSING;
    if (expected_ref != NULL) {
        int64_t ref = sep_memo_ref(v);
        if (ref < 0) return SEP_MEMO_MISSING;
        int64_t want = strtoll(expected_ref, NULL, 10);
        if (ref != want) return SEP_MEMO_MISSING;
    }
    return SEP_MEMO_OK;
}
