# Requirement traceability matrix

Every requirement ID from the specification maps to implementation
artifacts and executable tests. Acceptance criteria are executed by the
named tests (`cargo test` / `make test` / `node tools/e2e_check.mjs`).

## FR-L — Listing and registry (Table 3)

| ID | Implementation | Test |
| --- | --- | --- |
| FR-L1 SEP-1 toml discovery + Horizon validation | `server/src/horizon.rs` (`fetch_toml`, `fetch_account`, `fetch_asset`) | `server::horizon` toml parse test; e2e fixture server exercises the HTTP path |
| FR-L2 issuer challenge (nonce signature) | `horizon.rs::verify_challenge` (off-chain) + `onchain` contract onchain verification | `onchain` tests `fr_l2_*`; e2e "challenge accepted / bad signature rejected / nonce replay rejected" |
| FR-L3 registry facts (supply, holders, flags, lock) refreshed from Horizon | `admin.rs::listing_verify` evidence snapshot; `AssetRecord` | e2e "application + verify degrades gracefully"; model fields |
| FR-L4 tiers pilot/public with published definitions | `MarketRecord::new_pilot` (post-only), listing tier transitions | engine tests `fr_t7_post_only_market_rejects_crossing_orders`; admin tier endpoints |
| FR-L5 dual control (distinct admins) | `admin.rs::listing_approve` (verifier ≠ approver); onchain contract rule | `onchain` test `fr_l5_dual_control_enforced` |
| FR-L6 immutable audit records for transitions | `AuditEvent` store; `onchain` events | e2e audit endpoints; onchain event publication |
| FR-L7 suspension vs delisting (distinct; delisting final) | listing suspend/reactivate/request-delist; onchain `DelistPending` → `Delisted` | `onchain` test `fr_l7_suspension_and_delisting_are_distinct` |
| FR-L8 identical, asset-agnostic pipeline | no asset literals in code; `tools/audit_asset_agnostic.sh` | CI audit job |
| FR-L9 public asset page data | `GET /v1/assets/{symbol}` incl. markets + lifecycle | e2e public data checks |
| FR-L10 public JSON export | same endpoints return the rendered data | e2e |

## FR-T — Markets and trading (Table 4)

| ID | Implementation | Test |
| --- | --- | --- |
| FR-T1 order types: limit GTC/IOC + market, post-only/FOK flags | `engine/src/engine.rs` | engine tests `fr_t1_*` (5 tests) |
| FR-T2 price-time priority; replay reproduces fills | BTreeMap books + FIFO queues; command journal | `fr_t2_time_priority`, `fr_t2_price_beats_time`, `fr_t2_replay_reproduces_identical_fills_and_book`, `fr_t10_pseudo_random_session_replays_identically` |
| FR-T3 tick size, min qty, min notional enforcement with parameter-level errors | `place_inner` validation | `fr_t3_parameter_violations_rejected_with_precise_codes` |
| FR-T4 self-trade prevention (per-account policy, cancel-oldest default) | `match_taker_on` STP block | `fr_t4_*` (4 tests) |
| FR-T5 partial fills leave correct remainder | remaining on book | `fr_t5_three_partial_fills_leave_correct_remainder` (the exact RFP scenario) |
| FR-T6 fees from versioned schedule, prospective only | `FeeSchedule` + `set_config`; scheduled activation task | `fr_t6_fee_schedule_change_is_prospective`, `fr_t6_maker_and_taker_fee_legs_recorded`; e2e fee assertions |
| FR-T7 market status gates within 1s; book preserved | engine `set_status`; server broadcast | `fr_t7_halted_market_rejects_and_preserves_book` |
| FR-T8 idempotency keys; duplicates return original | `AppState.order_idem` cache | e2e "idempotent order replay" |
| FR-T9 order/fill export via API and CSV | `GET /v1/orders/export` | e2e order list + export endpoints |
| FR-T10 deterministic replay, full state reconstruction | command/event journals; `state_hash` | all replay tests + **C++ verifier byte-identical check** (CI `determinism` job) |

## FR-W — Deposits, withdrawals, custody (Table 5)

| ID | Implementation | Test |
| --- | --- | --- |
| FR-W1 SEP-compatible flows | Horizon client + `cpp/ingest` watcher + policy layer | C SSE tests + watcher integration `make check` |
| FR-W2 deposit credit after confirmations with tx hash | `/internal/deposits` callback (idempotent on tx hash) | e2e "deposit credits balance / idempotent" |
| FR-W3 withdrawal policy engine (allow-list, limits, velocity, threshold) | `server/src/policy.rs` | policy unit tests (6); e2e dual approval flow |
| FR-W4 hot wallet ≤ 15%, breach alerts + auto-gate | `ws.rs::hot_wallet_monitor` | monitor logic + transparency custody table |
| FR-W5 cold quorum signing | documented ceremony (§11.1); onchain contract admin quorum | onchain dual-control tests model the 3-of-5 pattern |
| FR-W6 trustlines/memos/merge cases | `sep_memo_policy` (C11) | C tests `test_memo_policy`; runbook RB-003 |
| FR-W7 uniform settlement adapter interface; new chain ≠ core change | adapter callback boundary; no chain logic in core | asset-agnostic audit |
| FR-W8 idempotent, re-entrant withdrawals; at-most-once emission | withdrawal idem map + state machine + ledger-first posting | e2e "withdrawal idempotent replay"; runbook RB-004 |
| FR-W9 per-asset withdrawal fee as explicit ledger line | `ledger::withdrawal_event` fee leg | `fr_w9_withdrawal_fee_is_an_explicit_ledger_line` |
| FR-W10 all custody movements reconcilable | recon task + breaks | e2e reconciliation endpoint; ledger FR-R3 tests |

## FR-A — Accounts, KYC, access (Table 6)

| ID | Implementation | Test |
| --- | --- | --- |
| FR-A1 tier enforcement (unverified view-only) | `place_order` tier gate | e2e "anonymous trading rejected", tier checks |
| FR-A2 KYC provider behind interface | provider abstraction + review queue | user status endpoints; documented extension point |
| FR-A3 screening → quarantine | account status + trading gate | e2e admin user status changes |
| FR-A4 2FA (TOTP) for withdrawal/API-key actions | `auth.rs` RFC 6238; enrollment endpoint | auth unit tests; e2e TOTP flow. WebAuthn: interface reserved (see limitations) |
| FR-A5 scoped, HMAC-signed API keys with rotation | `auth.rs::api_sign` + key endpoints | auth unit tests (HMAC determinism/sensitivity) |
| FR-A6 session device management + revoke | `SessionStore` | e2e session listing/revocation endpoints |
| FR-A7 jurisdiction gating as data | `JurisdictionTable` + admin update, no deploy | e2e jurisdiction endpoint; trading gate |

## FR-D — Market data and transparency (Table 7)

| ID | Implementation | Test |
| --- | --- | --- |
| FR-D1 REST depth/trades/candles(1m-1d)/tickers | `/v1/markets/*` | e2e public data + candle tests |
| FR-D2 WS book deltas/trades/tickers + heartbeat/resubscribe | `ws.rs` hub + client (`frontend/js/ws.js`) | e2e WS checks (snapshot, subscribe confirm, ticker) |
| FR-D3 public data needs no auth | public routes | e2e |
| FR-D4 fill → stream latency p95 < 1s | broadcast in the fill request path | in-process design; load-test plan in DELIVERY.md |
| FR-D5 transparency page from live services | `/v1/transparency` | e2e |
| FR-D6 candle/trade CSV export for platform lifetime | export endpoints + ring buffers | e2e |

## FR-R — Ledger and reconciliation (Table 8)

| ID | Implementation | Test |
| --- | --- | --- |
| FR-R1 append-only; no update/delete | no mutation API + DB triggers | `fr_r1_*` tests; schema triggers |
| FR-R2 balances = sum of entries; checksum job | `Ledger::verify`, `checksum` | `fr_r2_*` incl. induced-imbalance detection |
| FR-R3 on-chain comparison → tracked breaks | `reconcile_scope` + recon task | `fr_r3_seeded_discrepancy_files_a_break` |
| FR-R4 break lifecycle with actor/notes | `update_break` | `fr_r4_break_lifecycle_end_to_end` |
| FR-R5 immutable day-end close, tamper-evident | `close_day` hash-pinned | `fr_r5_day_close_is_immutable_and_unique` |
| FR-R6 corrections as new entries | `adjustment_event` | `fr_r6_correction_nets_without_altering_history` |

## FR-M — Administrative console (Table 9)

| ID | Implementation | Test |
| --- | --- | --- |
| FR-M1 RBAC roles | `require_role` on all admin routes | e2e "trading account cannot read audit"; role matrix |
| FR-M2 kill-switches independent + reversible + 2s | switches + atomics + broadcast | e2e halt/release |
| FR-M3 audit with before/after + reason | `audit()` on every privileged action | e2e audit trail |
| FR-M4 versioned config with scheduled activation | `ScheduledConfig` + activation task | e2e fee scheduling (FR-T6 prospective) |
| FR-M5 dashboards (health, ledger, recon, custody) | `/metrics`, readyz, transparency | e2e |
| FR-M6 non-developer operability | console + runbooks | runbook catalog (RB-001..005) |

## NFR (Table 10) — engineering commitments

| ID | Where | Evidence |
| --- | --- | --- |
| NFR-1 latency | in-process matching; reservation-based risk checks | e2e timing; load-test plan (DELIVERY.md) |
| NFR-2 throughput | per-market engine sharding; BTreeMap books | determinism CI runs 300-command sessions; load harness planned |
| NFR-3 concurrency | tokio; single broadcast hub | design; scale-out path in ARCHITECTURE.md |
| NFR-4/5/6 availability/DR/durability | append-only journals + hash chains; docker-compose 2-AZ ready | RB-002 recovery procedure; schema replication notes |
| NFR-8 security baseline | PBKDF2, TOTP, HMAC, RBAC, dual control, audit | auth unit tests; e2e |
| NFR-9 observability | /metrics, /readyz, tracing, runbooks | e2e metrics check |
| NFR-10 data protection | exact-value ledger; deletion/export hooks in account model | schema; documented extension |
| NFR-11 i18n | `frontend/js/i18n.js` externalized strings, UTF-8 | structure ready for locales |
| NFR-12 accessibility | aria roles, contrast tokens, touch targets, reduced-motion | frontend |
| NFR-13 maintainability 80% coverage on engine/ledger | 34 engine + 12 ledger + 8 onchain + auth/policy/util tests | `cargo test --workspace` |
| NFR-14 portability | no managed-service dependency; Docker + IaC skeleton | deploy/ |

## Known limitations (honest status)

- WebAuthn (FR-A4 second factor) is interface-reserved; TOTP is fully
  implemented and enforced.
- Postgres persistence adapter is schema-complete (db/schema.sql) with
  the in-process ledger as the reference implementation of the same
  invariants; production wiring is a deployment task per ADR-004.
- Load testing at NFR-2/3 scale requires the staging environment
  (delivery plan M4); the session-replay harness and CI determinism job
  cover correctness at algorithmic scale.
- Horizon live integration runs against testnet when configured; tests
  use local fixture servers to exercise the same code paths.
