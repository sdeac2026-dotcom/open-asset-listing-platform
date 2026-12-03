// horizon_watch — Stellar Horizon SSE deposit watcher (FR-W2).
//
// Streams `GET /accounts/{account}/payments?cursor=now` from a Horizon
// server (testnet or pubnet), parses each SSE event with the C
// sep_parser, filters payments TO the watched account, and emits one
// JSON line per deposit candidate on stdout for the Rust settlement
// adapter to confirm (transaction fetch + memo policy + confirmation
// policy happen there; this component only detects and normalizes).
//
// Usage:
//   horizon_watch [--insecure] [--host horizon-testnet.stellar.org]
//                 [--account G...] [--cursor now] [--path /accounts/...]
//
// --insecure uses plain HTTP (local/test use); default is TLS via OpenSSL.

#include "sep_parser.h"

#include <openssl/err.h>
#include <openssl/ssl.h>

#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <memory>
#include <netdb.h>
#include <string>
#include <unistd.h>

namespace {

struct Args {
    std::string host = "horizon-testnet.stellar.org";
    int port = 443;
    std::string account;
    std::string cursor = "now";
    bool insecure = false;
};

Args parse_args(int argc, char** argv) {
    Args a;
    for (int i = 1; i < argc; ++i) {
        std::string arg = argv[i];
        if (arg == "--insecure") a.insecure = true;
        else if (arg == "--host" && i + 1 < argc) a.host = argv[++i];
        else if (arg == "--port" && i + 1 < argc) a.port = std::atoi(argv[++i]);
        else if (arg == "--account" && i + 1 < argc) a.account = argv[++i];
        else if (arg == "--cursor" && i + 1 < argc) a.cursor = argv[++i];
        else {
            fprintf(stderr, "usage: horizon_watch [--insecure] [--host H] [--port P] "
                             "[--account G...] [--cursor C]\n");
            exit(2);
        }
    }
    if (a.account.empty()) {
        fprintf(stderr, "horizon_watch: --account is required\n");
        exit(2);
    }
    if (a.insecure && a.port == 443) a.port = 80;
    return a;
}

int tcp_connect(const std::string& host, int port) {
    char port_str[16];
    snprintf(port_str, sizeof(port_str), "%d", port);
    struct addrinfo hints{};
    hints.ai_family = AF_UNSPEC;
    hints.ai_socktype = SOCK_STREAM;
    struct addrinfo* res = nullptr;
    if (getaddrinfo(host.c_str(), port_str, &hints, &res) != 0 || !res) {
        perror("getaddrinfo");
        return -1;
    }
    int fd = -1;
    for (struct addrinfo* ai = res; ai; ai = ai->ai_next) {
        fd = socket(ai->ai_family, ai->ai_socktype, ai->ai_protocol);
        if (fd < 0) continue;
        if (connect(fd, ai->ai_addr, ai->ai_addrlen) == 0) break;
        close(fd);
        fd = -1;
    }
    freeaddrinfo(res);
    return fd;
}

struct SslCtxGuard {
    SSL_CTX* ctx = nullptr;
    ~SslCtxGuard() {
        if (ctx) SSL_CTX_free(ctx);
    }
};

struct SslGuard {
    SSL* ssl = nullptr;
    ~SslGuard() {
        if (ssl) SSL_free(ssl);
    }
};

// Minimal JSON string escaper for the watcher's output lines.
std::string jesc(const char* s) {
    std::string out;
    for (const char* p = s; p && *p; ++p) {
        switch (*p) {
            case '"': out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\n': out += "\\n"; break;
            default: out.push_back(*p);
        }
    }
    return out;
}

void emit_deposit_candidate(const sep_payment_view& v, const char* cursor_id) {
    printf("{\"kind\":\"deposit_candidate\",\"to\":\"%s\",\"asset_type\":\"%s\","
           "\"asset_code\":\"%s\",\"asset_issuer\":\"%s\",\"amount\":\"%s\","
           "\"tx_hash\":\"%s\",\"stream_id\":\"%s\"}\n",
           jesc(v.to).c_str(), jesc(v.asset_type).c_str(), jesc(v.asset_code).c_str(),
           jesc(v.asset_issuer).c_str(), jesc(v.amount).c_str(),
           jesc(v.transaction_hash).c_str(), jesc(cursor_id ? cursor_id : "").c_str());
    fflush(stdout);
}

} // namespace

int main(int argc, char** argv) {
    Args args = parse_args(argc, argv);

    int fd = tcp_connect(args.host, args.port);
    if (fd < 0) {
        fprintf(stderr, "horizon_watch: connect failed to %s:%d\n", args.host.c_str(), args.port);
        return 1;
    }

    SSL_CTX* ctx = nullptr;
    SSL* ssl = nullptr;
    if (!args.insecure) {
        SSL_library_init();
        SSL_load_error_strings();
        ctx = SSL_CTX_new(TLS_client_method());
        if (!ctx) {
            fprintf(stderr, "horizon_watch: SSL_CTX_new failed\n");
            return 1;
        }
        SSL_CTX_set_verify(ctx, SSL_VERIFY_PEER, nullptr);
        if (!SSL_CTX_set_default_verify_paths(ctx)) {
            fprintf(stderr, "horizon_watch: no CA paths available\n");
            return 1;
        }
        ssl = SSL_new(ctx);
        SSL_set_fd(ssl, fd);
        SSL_set_tlsext_host_name(ssl, args.host.c_str());
        if (SSL_connect(ssl) != 1) {
            fprintf(stderr, "horizon_watch: TLS handshake failed\n");
            ERR_print_errors_fp(stderr);
            return 1;
        }
        if (SSL_get_verify_result(ssl) != X509_V_OK) {
            fprintf(stderr, "horizon_watch: certificate verification failed\n");
            return 1;
        }
    }

    std::string request = "GET /accounts/" + args.account +
                          "/payments?cursor=" + args.cursor +
                          " HTTP/1.1\r\n"
                          "Host: " +
                          args.host +
                          "\r\n"
                          "Accept: text/event-stream\r\n"
                          "Cache-Control: no-cache\r\n"
                          "Connection: close\r\n"
                          "\r\n";
    if (ssl) {
        if (SSL_write(ssl, request.data(), (int)request.size()) <= 0) {
            fprintf(stderr, "horizon_watch: SSL_write failed\n");
            return 1;
        }
    } else {
        if (write(fd, request.data(), request.size()) <= 0) {
            fprintf(stderr, "horizon_watch: write failed\n");
            return 1;
        }
    }

    // Read loop with line reassembly (handles both \n and \r\n).
    sep_sse_parser parser;
    sep_sse_init(&parser);
    std::string buffer;
    bool headers_done = false;
    char chunk[4096];
    long events_seen = 0;
    long deposits_seen = 0;
    while (true) {
        int n;
        if (ssl) {
            n = SSL_read(ssl, chunk, sizeof(chunk));
            if (n <= 0) break;
        } else {
            n = (int)read(fd, chunk, sizeof(chunk));
            if (n <= 0) break;
        }
        buffer.append(chunk, (size_t)n);
        // Strip HTTP headers once.
        if (!headers_done) {
            size_t sep = buffer.find("\r\n\r\n");
            if (sep == std::string::npos) {
                if (buffer.size() > 16384) {
                    fprintf(stderr, "horizon_watch: malformed HTTP response\n");
                    return 1;
                }
                continue;
            }
            if (buffer.compare(0, 5, "HTTP/") != 0) {
                fprintf(stderr, "horizon_watch: not an HTTP response\n");
                return 1;
            }
            buffer.erase(0, sep + 4);
            headers_done = true;
        }
        // Process complete lines.
        size_t start = 0;
        while (true) {
            size_t nl = buffer.find('\n', start);
            if (nl == std::string::npos) break;
            std::string line = buffer.substr(start, nl - start);
            if (!line.empty() && line.back() == '\r') line.pop_back();
            start = nl + 1;
            if (sep_sse_feed_line(&parser, line.c_str()) == 1) {
                ++events_seen;
                sep_payment_view view;
                const char* data = sep_sse_data(&parser);
                if (sep_parse_payment(data, strlen(data), &view) == 0) {
                    if (view.to[0] != '\0' && view.to == args.account &&
                        view.amount[0] != '\0') {
                        emit_deposit_candidate(view, sep_sse_last_id(&parser));
                        ++deposits_seen;
                    }
                } else {
                    fprintf(stderr, "horizon_watch: unparseable event data (%zu bytes)\n",
                            strlen(data));
                }
                sep_sse_reset(&parser);
            }
        }
        buffer.erase(0, start);
    }
    fprintf(stderr, "horizon_watch: stream ended: %ld events, %ld deposit candidates\n",
            events_seen, deposits_seen);
    if (ssl) {
        SSL_shutdown(ssl);
        SSL_free(ssl);
        SSL_CTX_free(ctx);
    }
    close(fd);
    return 0;
}
