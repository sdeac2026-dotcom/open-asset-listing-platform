# RB-004 — Withdrawal crash between approval and broadcast (FR-W8)

**Scope**: at-most-once on-chain emission after a crash.

1. Withdrawal states: `created → awaiting_approval → approved →
   broadcast`. The transition to `broadcast` is guarded: the ledger
   event `withdrawal:{id}` is posted **before** the adapter emission, and
   the emission key is derived from the withdrawal id — replaying the
   flow for an already-posted id is rejected by ledger idempotency.
2. After a crash, restart and list withdrawals in `approved` state:
   those without a tx hash have NOT been emitted (the ledger debit is
   already recorded; the adapter re-emits at most once per id).
3. Broadcast results carry the tx hash; reconciliation (FR-R3) compares
   ledger expectations to chain reality and files breaks on any
   discrepancy.
4. Never manually re-submit an emission for a withdrawal that already
   has a tx hash; resolve through the break workflow instead.

