# RB-003 — Deposit without the required text memo (FR-W6)

**Scope**: deposits that reach the hot wallet without a memo carrying
the internal account reference.

1. The watcher (`cpp/ingest/horizon_watch`) emits every payment to the
   watched account regardless of memo; the memo policy (`sep_memo_policy`)
   classifies the record: OK / MISSING / WRONG_TYPE.
2. Unmatched deposits are **not** auto-credited. They appear in the
   reconciliation view as custody-side value without a ledger claim.
3. Recovery: compliance identifies the depositor off-chain (payment
   source account, amount, timestamp), then posts the credit with an
   adjustment event referencing the tx hash:
   ```http
   POST /internal/deposits
   {"account_id": <id>, "asset": "PESA", "amount": "...", "tx_hash": "..."}
   ```
   The callback is idempotent on the tx hash.
4. If the depositor cannot be identified within the policy window, the
   funds are returned from the hot wallet and the break is resolved with
   notes.

