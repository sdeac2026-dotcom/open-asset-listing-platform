# RB-005 — Hot wallet ratio breach and rebalancing (FR-W4)

**Trigger**: hot-wallet monitor logs a warning, broadcasts
`hot_wallet_breach`, and auto-gates withdrawals when the on-chain hot
balance exceeds 15% of platform-tracked value per asset.

1. Confirm the ratio on the transparency page (custody table).
2. Rebalance: move excess from hot to cold through the quorum ceremony
   (3-of-5 cold signers; §11.1). The chain-side adapter updates the
   reported hot balance.
3. The monitor re-evaluates within 30 seconds; the withdrawal gate
   releases automatically once the ratio is under the limit (manual
   release is possible but must be justified in the audit trail).
4. If the ratio is wrong because tracked value changed (e.g. mass
   withdrawals), reconcile first — do not release the gate on an
   unexplained difference.

