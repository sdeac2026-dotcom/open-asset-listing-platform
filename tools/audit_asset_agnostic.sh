#!/usr/bin/env bash
# Asset-agnostic audit (RFP §4 hard constraint, FR-L8):
# A code-search for asset names in ENGINE-LEVEL source code is a delivery
# failure. This script scans the compiled logic (engine, ledger, server
# sources, the C parser, and the C++ verifier) and fails CI if any asset
# symbol from the registry seed appears. Asset facts live ONLY in
# configuration data and documentation.
#
# Usage: tools/audit_asset_agnostic.sh [repo_root]

set -euo pipefail

ROOT="${1:-$(cd "$(dirname "$0")/.." && pwd)}"

# Reference asset names from the seed data (the RFP's acceptance search).
NEEDLES=("PESA" "PUSD" "PesaRail")

# Engine-level source: compiled platform logic only.
TARGETS=(
  "$ROOT/rust/crates/engine/src"
  "$ROOT/rust/crates/ledger/src"
  "$ROOT/rust/crates/server/src"
  "$ROOT/cpp/verifier/src"
  "$ROOT/cpp/ingest/src"
  "$ROOT/cpp/ingest/include"
)

fail=0
for target in "${TARGETS[@]}"; do
  if [ ! -d "$target" ]; then
    echo "audit: missing target $target" >&2
    fail=1
    continue
  fi
  for needle in "${NEEDLES[@]}"; do
    hits=$(grep -rn "$needle" "$target" || true)
    if [ -n "$hits" ]; then
      echo "FAIL: '$needle' found in engine-level code ($target):"
      echo "$hits"
      fail=1
    fi
  done
done

# Soroban contract: same rule applies to onchain logic.
if [ -d "$ROOT/rust/crates/onchain/src" ]; then
  for needle in "${NEEDLES[@]}"; do
    hits=$(grep -rn "$needle" "$ROOT/rust/crates/onchain/src" || true)
    if [ -n "$hits" ]; then
      echo "FAIL: '$needle' found in onchain contract code:"
      echo "$hits"
      fail=1
    fi
  done
fi

if [ "$fail" -ne 0 ]; then
  echo "audit: FAILED — asset-agnostic core violated (RFP §4 MUST constraint)"
  exit 1
fi

echo "audit: PASS — engine, ledger, server, C/C++, and onchain sources are asset-agnostic"
echo "audit: asset facts confined to config/ and docs/ (data, not code)"
