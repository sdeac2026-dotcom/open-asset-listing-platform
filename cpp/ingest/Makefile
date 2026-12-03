# Settlement-boundary ingestion components (C11 parser + C++17 watcher).
CFLAGS ?= -std=c11 -Wall -Wextra -O2
CXXFLAGS ?= -std=c++17 -Wall -Wextra -O2
LDFLAGS ?= -lssl -lcrypto

.PHONY: all clean test check

all: horizon_watch

sep_parser.o: src/sep_parser.c include/sep_parser.h
	$(CC) $(CFLAGS) -Iinclude -c -o $@ $<

horizon_watch: src/horizon_watch.cpp sep_parser.o include/sep_parser.h
	$(CXX) $(CXXFLAGS) -Iinclude -o $@ src/horizon_watch.cpp sep_parser.o $(LDFLAGS)

test_sep: tests/test_sep_parser.c src/sep_parser.c include/sep_parser.h
	$(CC) $(CFLAGS) -Iinclude -o $@ $< src/sep_parser.c

test: test_sep
	./test_sep

# End-to-end check against a local Node SSE server (plain HTTP).
# The readiness probe removes the start-up race: loaded CI runners
# sometimes needed more than a fixed `sleep 1` for the fixture server.
check: horizon_watch
	node tests/sse_server.js & \
	SERVER_PID=$$!; \
	node tests/wait_for_server.mjs || \
		{ echo "fixture server did not start"; kill $$SERVER_PID 2>/dev/null; exit 1; }; \
	./horizon_watch --insecure --host 127.0.0.1 --port 8791 \
		--account GHCUSTOMERWALLET0000000000000000000000000000000 > /tmp/watch_out.jsonl; \
	kill $$SERVER_PID 2>/dev/null; \
	grep -c '"kind":"deposit_candidate"' /tmp/watch_out.jsonl | grep -q '^2$$' && \
	echo "watcher check PASS (2 deposit candidates)" || \
	{ echo "watcher check FAIL"; cat /tmp/watch_out.jsonl; exit 1; }

clean:
	rm -f horizon_watch test_sep sep_parser.o
