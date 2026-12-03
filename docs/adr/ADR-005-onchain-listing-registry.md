# ADR-005: Onchain listing registry (Soroban)

**Status**: Accepted
**Context**: Listing governance must be neutral, auditable, and tamper
evident; the venue settles on Stellar. "Everything onchain" — listing
proposals, approvals, and lifecycle transitions — gives regulators and
issuers a court of record independent of the platform operator.

**Decision**: `rust/crates/onchain` implements a Soroban smart contract
that:
- verifies the issuer-control challenge **onchain** (ed25519 signature
  over a single-use nonce — replay-protected),
- enforces dual control (verifier ≠ approver) on listing approval,
- enforces the lifecycle state machine (applied → verified → active →
  suspended → delisted, delisting final and two-step),
- publishes an event for every transition.

The off-chain registry mirrors to the contract when an RPC is configured
(`config.onchain_rpc_url`); the contract is independently executable and
tested with the Soroban test environment (`cargo test -p onchain`).

**Consequences**:
- Listing status has an onchain source of truth; the off-chain registry
  reconciles against it like any other chain fact.
- Frozen-issuer assets (master-weight 0, like the reference listing)
  work because the challenge is signed by the current authority holder
  recorded in the evidence bundle.

