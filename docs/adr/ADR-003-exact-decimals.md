# ADR-003: Exact fixed-point decimals everywhere

**Status**: Accepted
**Context**: RFP §9: "All monetary amounts are stored as exact decimals
with explicit asset precision, never floating point." Stellar assets
carry 7 decimals; general assets may differ.

**Decision**: `engine::Decimal` = `i128` mantissa + `u8` scale (≤18),
with checked add/sub/mul, half-up rounding at documented points (fee
presentation, bps), canonical string serialization, and cross-scale
comparisons. The ledger aligns leg scales before zero-sum checks.
The C++ verifier mirrors the semantics with `__int128`.

**Consequences**:
- No float rounding anywhere in the trading or accounting path; fee
  checks balance exactly.
- Overflow is an explicit error path, never a panic.
- API amounts are strings ("exact decimal amounts as strings", §10).

