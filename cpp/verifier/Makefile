# Independent C++ replay verifier (FR-T10 cross-language determinism).
# Build: make
# Test:  make test        (unit tests)
#        make check      (regenerates fixtures via cargo, then verifies)

CXX ?= g++
CXXFLAGS ?= -std=c++17 -O2 -Wall -Wextra -Wno-unused-parameter
LDFLAGS ?= -lssl -lcrypto

SRCS := src/decimal.cpp src/json.cpp src/engine.cpp src/main.cpp
TEST_SRCS := src/decimal.cpp src/json.cpp src/engine.cpp tests/test_core.cpp

.PHONY: all clean test check

all: verifier

verifier: $(SRCS)
	$(CXX) $(CXXFLAGS) -o $@ $(SRCS) $(LDFLAGS)

test_core: $(TEST_SRCS)
	$(CXX) $(CXXFLAGS) -o $@ $(TEST_SRCS) $(LDFLAGS)

test: test_core
	./test_core

# Full cross-language determinism proof against the Rust engine.
# Requires the Rust toolchain; regenerates fixtures deterministically.
check: verifier
	../../rust/target/debug/examples/dump_session fixtures > /dev/null
	./verifier fixtures

clean:
	rm -f verifier test_core
