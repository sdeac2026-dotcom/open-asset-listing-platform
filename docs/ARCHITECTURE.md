# Architecture

## Component view

```
                        ┌───────────────────────────────────────────┐
                        │                 Clients                   │
                        │  Web terminal (frontend/) · API clients   │
                        │  Market-maker bots (public API only)      │
                        └───────────────┬───────────────────────────┘
                                        │ HTTPS / WSS
                        ┌───────────────▼───────────────────────────┐
                        │        oalp-server (Rust, axum)           │
                        │  ┌─────────┐ ┌─────────┐ ┌─────────────┐  │
                        │  │ REST    │ │ WS hub  │ │ Static      │  │
                        │  │ /v1/*   │ │ book/   │ │ frontend    │  │
                        │  │ /admin  │ │ trades/ │ │ (ADR-006)   │  │
                        │  │         │ │ ticker/ │ │             │  │
                        │  │         │ │ user/   │ │             │  │
                        │  │         │ │ platform│ │             │  │
                        │  └────┬────┘ └────┬────┘ └─────────────┘  │
                        │       │           │                       │
                        │  ┌────▼───────────▼────┐  ┌────────────┐  │
                        │  │  AppState           │  │ Auth       │  │
                        │  │  · engines (per     │  │ sessions   │  │
                        │  │    market, sharded) │  │ TOTP       │  │
                        │  │  · ledger           │  │ HMAC keys  │  │
                        │  │  · registry/config  │  │ RBAC       │  │
                        │  │  · reservations     │  └────────────┘  │
                        │  │  · market data      │  ┌────────────┐  │
                        │  └────┬────────────────┘  │ Policy     │  │
                        │       │                   │ (withdraw) │  │
                        │  ┌────▼───────────────┐   └────────────┘  │
                        │  │ Background tasks   │                   │
                        │  │ ticker · config    │                   │
                        │  │ activation · recon │                   │
                        │  │ hot-wallet monitor │                   │
                        │  └────────────────────┘                   │
                        └───────┬───────────────────────┬───────────┘
                                │                       │
              ┌─────────────────▼──────┐   ┌────────────▼──────────────┐
              │  MatchingCore (Rust)   │   │ Horizon client (reqwest)  │
              │  deterministic engine  │   │ SEP-1 toml · accounts     │
              │  command journal →     │   │ assets · ed25519          │
              │  event journal         │   │ issuer challenges          │
              └───────────┬────────────┘   └────────────┬──────────────┘
                          │                             │
        ┌─────────────────▼───────────┐    ┌────────────▼──────────────┐
        │  C++ verifier (independent) │    │ cpp/ingest horizon_watch  │
        │  byte-identical replay      │    │ SSE deposit detection     │
        └─────────────────────────────┘    └────────────┬──────────────┘
                                                        │
                                    ┌───────────────────▼───────────┐
                                    │ Stellar (testnet/pubnet)      │
                                    │ Horizon REST + SSE            │
                                    │ Soroban listing registry      │
                                    │ (onchain governance, ADR-005) │
                                    └───────────────────────────────┘
```

## Data flow of a trade (RFP §5.2 checkpoints)

1. **Gateway** — authenticated order with idempotency key; pre-trade risk:
   kill-switch state, account tier/status/jurisdiction, balance
   sufficiency (balance minus resting-order reservations).
2. **Engine** — `MatchingCore::place`: validation (tick/min-qty/min-notional,
   market status, post-only), price-time-priority matching with
   self-trade prevention, FOK dry-run, fills emitted to the journal.
3. **Ledger** — every fill posts a balanced `trade_event` (buyer, seller,
   fee treasury) to the append-only double-entry journal; the journal is
   hash-chained and continuously verified.
4. **Settlement** — internal matching moves nothing on-chain; deposits and
   withdrawals cross the chain boundary through the adapter layer
   (`cpp/ingest` watcher → `/internal/deposits` callback → ledger).
5. **Market data** — fills broadcast to the WS hub (book deltas, trades,
   tickers at 1s cadence, user streams) within the same request path.

## Determinism and recovery

- The engine never reads wall-clock time, never iterates hash maps, and
  uses exact fixed-point arithmetic only.
- Every input is a `Command` in a durable journal; replaying the journal
  on a fresh engine reproduces a **byte-identical** event journal and the
  same SHA-256 state hash (tested in `engine` crate).
- The C++ verifier re-implements matching independently and asserts
  byte equality — cross-language proof (Gate G2 evidence).
- Crash recovery = load snapshot + replay command-log suffix + verify
  the state hash against the last persisted hash.

## Storage

ADR-004: the reference deployment composes components in one process
behind replaceable module boundaries. `db/schema.sql` defines the
durable PostgreSQL shapes (append-only triggers on `ledger_entries`);
the in-process ledger is the reference implementation of the same
invariants. `deploy/docker-compose.yml` runs the full stack with
PostgreSQL, Prometheus, and Grafana.

## Scaling path (NFR-7)

- Engines are sharded per market (`AppState.engines` map) — one mutex per
  market, no cross-market contention in the matching path.
- The WS hub is a single broadcast channel today; the scale-out path is
  per-shard channels with a sequencer per market.
- Stateless API nodes scale horizontally behind any load balancer; the
  ledger/store traits define the persistence seam.

## Observability (NFR-9)

- `/healthz` (liveness), `/readyz` (engines + ledger verification),
  `/metrics` (Prometheus text format: orders, trades, withdrawals,
  breaks, WS clients, uptime).
- Structured `tracing` logs across the server.
- Every alert-worthy condition has a runbook entry (docs/runbooks/).

## Security boundary

- Auth: sessions (Bearer) for the portal; scoped HMAC-SHA256 API keys for
  programmatic clients (30s freshness, constant-time comparison).
- TOTP enforced for withdrawal-relevant actions and API-key creation.
- Admin surface is RBAC-gated per role; dual control on listing approval
  and above-threshold withdrawals; every privileged action audit-logged
  with before/after state.
- Secrets never enter source control: seed passwords are development
  conveniences, rotated through the bootstrap runbook in staging.
