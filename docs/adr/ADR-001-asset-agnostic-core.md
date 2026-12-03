# ADR-001: Asset-agnostic core

**Status**: Accepted
**Context**: RFP §4 makes asset-agnosticism a MUST: "No asset symbol,
issuer address, or client-specific rule may appear in engine code", and a
code-search audit for PESA/PUSD returning engine-level hits is a delivery
failure. The first listing (PESA, RFP Appendix A) must flow through the
same pipeline as any third-party asset — including the frozen-issuer
case.

**Decision**: All asset facts (symbol, code, issuer, precision, supply,
flags, home domain, lifecycle) are registry *data* records loaded from
`config/seed.json` (or created through the listing pipeline). Engine,
ledger, server, C/C++, and onchain code contain no asset literals.
CI enforces this with `tools/audit_asset_agnostic.sh`.

**Consequences**:
- The reference PESA listing is pure configuration; deleting the seed
  entry removes every trace of it from a running system.
- Adding a chain or asset never touches compiled logic (FR-L8, FR-W7).
- Market behavior differences are expressed through per-market
  configuration, not code paths.

