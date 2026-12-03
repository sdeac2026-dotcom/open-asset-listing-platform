# Delivery plan mapping (RFP §13)

The repository state maps to the RFP's milestone sequence. Calendar
duration is an agency proposal item; this mapping fixes the *sequence
and evidence*.

| Milestone | RFP scope | Repository state | Exit evidence |
| --- | --- | --- | --- |
| M0 — Mobilization | team, access, working agreements | repo + CI + docs skeleton | this repository, CI green |
| M1 — Architecture | design docs, data model, API contracts, threat model, IaC skeleton | `docs/ARCHITECTURE.md`, ADR-001..006, `db/schema.sql`, `docs/api/openapi.yaml`, `deploy/` | Gate G1 artifacts present; traceability matrix in `docs/TRACEABILITY.md` |
| M2 — Core MVP | registry, matching engine, ledger, Stellar testnet adapter, basic console | `engine` + `ledger` + `onchain` crates fully tested; server with trading + custody callbacks | **Gate G2**: deterministic replay demo — `cargo test -p engine`, byte-identical C++ verifier (`cpp/verifier`), ledger invariant suite |
| M3 — Full feature set | KYC tiers, custody hot/cold, market data, transparency, admin console | tiers, TOTP, API keys, withdrawal policy + dual approval, WS channels, transparency page, admin console | Feature-complete on the e2e suite: `node tools/e2e_check.mjs` (50 assertions) |
| M4 — Hardening | load tests, chaos, pen-test, runbooks, ceremony rehearsal | runbooks RB-001..005, hot-wallet monitor, kill-switch drills, metrics; load harness plan below | Gates G4/G5 on staging (requires staging infra + external pen-test — Client-side scheduling) |
| M5 — Launch | production deploy, first listing through the pipeline, pilot users | reference listing config (`config/seed.json`, RFP Appendix A as data); listing pipeline proven for arbitrary assets in e2e | Gate G6; the third-party-asset acceptance test (RFP §3.3) is e2e's listing flow with a fresh asset |
| M6 — Stabilize and handover | soak, defect burn-down, training, handover package | documentation set, runbooks, ADRs, this delivery map | Gate G7 (30-day soak on production infra) |

## Load-test plan (Gate G4)

1. **Order path**: replay generated command journals through
   `POST /v1/orders` (the same generator as
   `engine/examples/dump_session.rs`), measuring p95 place→ack and
   fill→stream latency. The journal format doubles as the load script.
2. **WS fan-out**: N subscribers on `book.*`/`trades.*` channels; the
   broadcast path is the fill request path, so fill latency bounds
   stream latency.
3. **Recovery drill**: kill -9 mid-session, restart, replay journal,
   assert state hash equals the last persisted hash (RB-002), then
   release the halt.
4. Targets: NFR-1 (p95 < 150ms place→ack, < 50ms engine-internal,
   < 1s fill→stream), NFR-2 (1,000 orders/s sustained with 2× headroom),
   NFR-3 (10,000 WS connections).

## Production rollout notes

- Secrets: development seed credentials rotate through the bootstrap
  procedure before staging (see README).
- Environments: four per RFP §5.3, promoted only through CI; the docker
  compose file is the environment template.
- The reference market maker (`tools/mm_bot.mjs`) is a public-API client
  for dev liquidity only — it is disabled by profile in compose and is
  NOT part of the platform (RFP §3.2).
