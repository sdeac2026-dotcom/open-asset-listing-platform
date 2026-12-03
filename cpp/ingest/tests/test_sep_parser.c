/* C11 unit tests for the SSE parser, Horizon field extraction, and the
 * memo policy. Exit code 0 = all pass. */

#include "../include/sep_parser.h"

#include <assert.h>
#include <stdio.h>
#include <string.h>

static void test_sse_basic() {
    sep_sse_parser p;
    sep_sse_init(&p);
    /* A standard Horizon SSE event. */
    assert(sep_sse_feed_line(&p, "event: message") == 0);
    assert(sep_sse_feed_line(&p, "data: {\"id\":\"1\"}") == 0);
    assert(sep_sse_feed_line(&p, "") == 1);
    assert(strcmp(sep_sse_event(&p), "message") == 0);
    assert(strcmp(sep_sse_data(&p), "{\"id\":\"1\"}") == 0);
    /* The parser resets after dispatch; read fields first (done above). */
}

static void test_sse_multiline_data_and_comments() {
    sep_sse_parser p;
    sep_sse_init(&p);
    assert(sep_sse_feed_line(&p, ": keep-alive comment") == 0);
    assert(sep_sse_feed_line(&p, "data: line1") == 0);
    assert(sep_sse_feed_line(&p, "data: line2") == 0);
    assert(sep_sse_feed_line(&p, "") == 1);
    assert(strcmp(sep_sse_data(&p), "line1\nline2") == 0);
    assert(p.event_name[0] == '\0');
}

static void test_sse_id_and_space() {
    sep_sse_parser p;
    sep_sse_init(&p);
    assert(sep_sse_feed_line(&p, "id: 8162370779328514") == 0);
    assert(sep_sse_feed_line(&p, "data:hi") == 0); /* no space after colon */
    assert(sep_sse_feed_line(&p, "") == 1);
    assert(strcmp(sep_sse_last_id(&p), "8162370779328514") == 0);
    assert(strcmp(sep_sse_data(&p), "hi") == 0);
}

static void test_sse_heartbeat_does_not_dispatch() {
    sep_sse_parser p;
    sep_sse_init(&p);
    assert(sep_sse_feed_line(&p, ":ping") == 0);
    assert(sep_sse_feed_line(&p, "") == 0); /* nothing pending: no dispatch */
}

static const char* kPaymentJson =
    "{\"_links\":{\"self\":{\"href\":\"https://horizon.example.org/operations/123\"},"
    "\"transaction\":{\"href\":\"https://horizon.example.org/transactions/abc\"}},"
    "\"id\":\"123\",\"paging_token\":\"123\",\"type_i\":1,\"type\":\"payment\","
    "\"from\":\"GFROMACCOUNT0000000000000000000000000000000000000000000000\","
    "\"to\":\"GTOACCOUNT0000000000000000000000000000000000000000000000000\","
    "\"asset_type\":\"credit_alphanum4\",\"asset_code\":\"PESA\","
    "\"asset_issuer\":\"GISSUERACCOUNT0000000000000000000000000000000000000000\","
    "\"amount\":\"10.0000000\","
    "\"transaction_hash\":\"abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789\"}";

static const char* kTransactionJson =
    "{\"id\":\"abc\",\"hash\":\"abcdef0123456789\",\"memo\":\"acct 42\",\"memo_type\":\"text\","
    "\"successful\":true,\"source_account\":\"GFROM\"}";

static void test_parse_payment() {
    sep_payment_view v;
    assert(sep_parse_payment(kPaymentJson, strlen(kPaymentJson), &v) == 0);
    assert(strcmp(v.id, "123") == 0);
    assert(strcmp(v.asset_code, "PESA") == 0);
    assert(strncmp(v.asset_issuer, "GISSUER", 7) == 0);
    assert(strcmp(v.amount, "10.0000000") == 0);
    assert(strncmp(v.to, "GTOACCOUNT", 10) == 0);
    assert(strncmp(v.transaction_hash, "abcdef0123", 10) == 0);
    /* Nested href strings must NOT leak into flat fields. */
    assert(strstr(v.to, "horizon.example") == NULL);
    assert(strcmp(v.paging_token, "123") == 0);
}

static void test_parse_transaction_memo() {
    sep_payment_view v;
    assert(sep_parse_payment(kTransactionJson, strlen(kTransactionJson), &v) == 0);
    assert(strcmp(v.memo, "acct 42") == 0);
    assert(strcmp(v.memo_type, "text") == 0);
}

static void test_memo_policy() {
    sep_payment_view v;
    sep_parse_payment(kTransactionJson, strlen(kTransactionJson), &v);
    assert(sep_memo_policy(&v, "42") == SEP_MEMO_OK);
    assert(sep_memo_policy(&v, "43") == SEP_MEMO_MISSING);
    assert(sep_memo_policy(&v, NULL) == SEP_MEMO_OK);

    sep_payment_view missing;
    memset(&missing, 0, sizeof(missing));
    assert(sep_memo_policy(&missing, NULL) == SEP_MEMO_MISSING);

    sep_payment_view wrong_type;
    memset(&wrong_type, 0, sizeof(wrong_type));
    strcpy(wrong_type.memo, "abc");
    strcpy(wrong_type.memo_type, "hash");
    assert(sep_memo_policy(&wrong_type, NULL) == SEP_MEMO_WRONG_TYPE);
}

static void test_malformed_json_rejected() {
    sep_payment_view v;
    assert(sep_parse_payment("", 0, &v) == -1);
    assert(sep_parse_payment("[1,2,3]", 7, &v) == -1);
}

int main(void) {
    test_sse_basic();
    test_sse_multiline_data_and_comments();
    test_sse_id_and_space();
    test_sse_heartbeat_does_not_dispatch();
    test_parse_payment();
    test_parse_transaction_memo();
    test_memo_policy();
    test_malformed_json_rejected();
    printf("all sep_parser tests passed\n");
    return 0;
}
