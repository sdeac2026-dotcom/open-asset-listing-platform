/*
 * sep_parser.h — C11 library for Stellar settlement-boundary parsing.
 *
 * Responsibilities (FR-W1, FR-W6):
 *  - Server-Sent Events (SSE) stream parsing per the W3C SSE spec subset
 *    Horizon uses: `event:`, `data:`, `id:`, `retry:` fields, multi-line
 *    data, comment lines, event dispatch on blank line.
 *  - Minimal, allocation-free JSON field extraction for Horizon payment
 *    and transaction records (flat keys, string values).
 *  - Memo policy: the platform requires a text memo carrying the internal
 *    account reference on deposits; a deposit without a valid memo is
 *    routed to the recovery procedure (runbook RB-003) instead of being
 *    credited silently.
 *
 * Everything is O(n) single-pass, no dynamic allocation, safe for
 * long-lived streaming processes.
 */
#ifndef OALP_SEP_PARSER_H
#define OALP_SEP_PARSER_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ------------------------------------------------------------------ */
/* SSE parser                                                          */
/* ------------------------------------------------------------------ */

#define SEP_SSE_MAX_DATA 8192
#define SEP_SSE_MAX_EVENT 64
#define SEP_SSE_MAX_ID 128

typedef struct sep_sse_parser {
    char data[SEP_SSE_MAX_DATA];
    size_t data_len;
    char event_name[SEP_SSE_MAX_EVENT];
    char last_id[SEP_SSE_MAX_ID];
    int have_event; /* set when the assembled event is complete */
} sep_sse_parser;

void sep_sse_init(sep_sse_parser *p);

/* Feed one line (without trailing newline). Returns 1 if a complete
 * event was dispatched (fields now available), 0 otherwise, -1 on
 * overflow. Comments (lines starting with ':') are ignored. */
int sep_sse_feed_line(sep_sse_parser *p, const char *line);

/* Reset for the next event (called automatically on dispatch). */
void sep_sse_reset(sep_sse_parser *p);

static inline const char *sep_sse_data(const sep_sse_parser *p) { return p->data; }
static inline const char *sep_sse_event(const sep_sse_parser *p) { return p->event_name; }
static inline const char *sep_sse_last_id(const sep_sse_parser *p) { return p->last_id; }

/* ------------------------------------------------------------------ */
/* Horizon record field extraction                                     */
/* ------------------------------------------------------------------ */

#define SEP_FIELD_MAX 96

typedef struct sep_payment_view {
    char id[SEP_FIELD_MAX];
    char from[SEP_FIELD_MAX];
    char to[SEP_FIELD_MAX];
    char asset_type[SEP_FIELD_MAX];
    char asset_code[SEP_FIELD_MAX];
    char asset_issuer[SEP_FIELD_MAX];
    char amount[SEP_FIELD_MAX];
    char transaction_hash[SEP_FIELD_MAX];
    char memo[SEP_FIELD_MAX];
    char memo_type[SEP_FIELD_MAX];
    char paging_token[SEP_FIELD_MAX];
    int ok;
} sep_payment_view;

/* Extract flat string fields from a Horizon payment/operation record.
 * Returns 0 on success (view filled; missing fields are empty strings),
 * -1 on malformed JSON. Nested objects are skipped. */
int sep_parse_payment(const char *json, size_t len, sep_payment_view *out);

/* ------------------------------------------------------------------ */
/* Memo policy (FR-W6)                                                 */
/* ------------------------------------------------------------------ */

#define SEP_MEMO_OK 0
#define SEP_MEMO_MISSING 1
#define SEP_MEMO_WRONG_TYPE 2

/* The platform requires `memo_type == "text"` and a non-empty memo whose
 * value matches the expected internal account reference. Pass the
 * expected reference (digits) to validate it; pass NULL to check the
 * presence/type only. */
int sep_memo_policy(const sep_payment_view *v, const char *expected_ref);

/* Extract the trailing integer reference from a memo like "acct 42". */
int64_t sep_memo_ref(const sep_payment_view *v);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* OALP_SEP_PARSER_H */
