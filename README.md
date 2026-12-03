# Open Asset Listing Platform

A neutral, production-shaped exchange listing venue: any qualified issuer
applies through one identical pipeline, an independent matching engine
executes under published rules, an append-only double-entry ledger keeps
the books explainable, listing governance is anchored onchain (Soroban /
Stellar), and everything — servers to database — is open source.

Built against the technical specification in
`Open-Asset-Listing-Platform_Technical-Specification-RFP.docx`
(requirement IDs like `FR-T2` / `NFR-1` are traceable end-to-end in
[docs/TRACEABILITY.md](docs/TRACEABILITY.md)).

---

## What is in this repository

| Component | Language | Purpose |
| --- | --- | --- |
| `rust/crates/engine` | Rust | Deterministic matching core: price-time priority, limit/market orders, GTC/IOC/FOK, post-only, self-trade prevention, versioned fees, event journal + byte-identical replay (FR-T1..T10) |
| `rust/crates/ledger` | Rust | Append-only double-entry ledger with SHA-256 hash chain, idempotent events, breaks, day-end closes (FR-R1..R6) |
| `rust/crates/onchain` | Rust (Soroban) | Onchain listing registry smart contract: issuer-challenge verification executed onchain, dual-control approvals, lifecycle state machine (ADR-005) |
| `rust/crates/server` | Rust (axum) | API gateway: REST `/v1`, WebSocket market data, sessions + TOTP + scoped HMAC API keys, listing pipeline (SEP-1 + Horizon + ed25519 challenge), withdrawal policy engine, kill-switches, admin console backend, serves the frontend |
| `cpp/verifier` | C++17 | **Independent** re-implementation of the matching core; re-executes command journals and proves byte-identical event logs and state hashes across languages (FR-T10, Gate G2 evidence) |
| `cpp/ingest` | C11 + C++17 | Settlement boundary: SSE parser + Horizon deposit watcher (OpenSSL TLS), memo policy (FR-W2, FR-W6) |
| `frontend/` | HTML/CSS/JS (no build step) | Responsive trading terminal + transparency page + admin console, with screen-size detection and auto-fit (`frontend/js/autofit.js`) |
| `db/` | SQL | PostgreSQL schema: append-only enforcement via triggers, exact NUMERIC money, full Section-9 data model |
| `deploy/` | Docker/IaC | docker-compose full stack, multi-stage Dockerfiles, Prometheus config |
| `tools/` | Node/bash | End-to-end platform check (50 assertions), reference market maker (public-API client only), asset-agnostic audit |
| `docs/` | Markdown/YAML | Architecture, ADRs, runbooks, traceability matrix, delivery plan, OpenAPI 3.1 |

**Asset-agnostic by construction**: no asset symbol, issuer, or
client-specific rule exists in engine, ledger, server, C/C++, or onchain
source. Asset facts live only in `config/seed.json` (data). This is a hard
RFP constraint (§4), enforced in CI by `tools/audit_asset_agnostic.sh`.

---

## Data on the frontend — works with or without a backend

The trading terminal never shows an empty screen again. On boot the UI
probes for a platform server (same-origin or the configured **Backend**
URL); if none answers within ~2.5 s it switches to **on-chain data
mode** and reads the public Stellar Horizon API directly from the
browser — no key, no account, read-only:

- **Live SDEX order books** for PESA/XLM and PESA/PUSD (real resting
  offers on the Stellar network), with a live per-market status
  (`live` / `one side` / `no book`) in the market selector.
- **Real executed trades** — the trades tape shows actual on-chain fills
  (price, size, time), not placeholders.
- **Real OHLCV candles** from Horizon trade aggregations; the starting
  interval auto-climbs (1m → 1d) so sparse markets still draw a chart.
- **Real asset facts** on the Transparency page: PESA fixed supply
  (100,000,000, issuer locked on-chain), PUSD supply and holders,
  native XLM supply from the newest ledger, and a live on-chain
  reconciliation (Horizon ledger + per-market book state).

The status pill in the top bar tells you which source is active:

| Pill | Meaning |
| --- | --- |
| `live` (green) | Exchange server connected — full trading, sign-in, wallet, admin |
| `on-chain` (blue) | No server; market data is LIVE from the public Stellar network (read-only) |
| `offline` (red) | Neither the server nor Horizon is reachable |

If a backend appears later, the terminal detects it within 60 s and
reconnects automatically. To point the UI at a testnet Horizon, visit
once with `?horizon=https://horizon-testnet.stellar.org`.

Verified by `node tools/e2e_chain.mjs` (33 assertions against the real
Horizon API — runs in CI on every push).

## Sign-in credentials (development seed)

Accounts live on the **exchange server** — they are created when the
server starts from `config/seed.json`. The interface cannot sign you in
without one (it will say so, and list these accounts, when it is in
on-chain mode).

| Account | Password | Role |
| --- | --- | --- |
| `trader` | `trader-dev-pass` | individual tier — trading demo |
| `makerbot` | `makerbot-dev-pass` | institutional tier — reference market maker |
| `listing1`, `listing2` | `listing1-dev-pass`, `listing2-dev-pass` | listing officers (dual control) |
| `compliance` | `compliance-dev-pass` | compliance officer |
| `treasury` | `treasury-dev-pass` | treasury operator (withdrawals) |
| `root` | `root-dev-pass` | superadmin (full admin console) |

These are development seed values: rotate all of them before staging
(change `config/seed.json`, or the server's bootstrap env documented in
the runbooks). There is deliberately no self-service sign-up — account
creation is an administrative/onboarding decision.

---

## Quickstart (one machine, < 10 minutes)

Prerequisites: Rust 1.75+ (or Docker), Node 22+.

```bash
# 1. Build and run (serves API + trading terminal on :8080)
cd rust
cargo run -p server -- --config-dir ../config --frontend-dir ../frontend --bind 127.0.0.1:8080

# 2. Open the terminal
#    http://127.0.0.1:8080

# 3. Sign in (development seed accounts, rotate before staging):
#    trader / trader-dev-pass          (individual tier)
#    makerbot / maker-dev-pass         (institutional tier, API access)
#    listing1, listing2, compliance, treasury, root  (admin roles)

# 4. Add liquidity with the reference market maker (a public-API client)
node tools/mm_bot.mjs --market PESA/XLM
```

Or with Docker (server + PostgreSQL + optional Prometheus/Grafana):

```bash
cd deploy
docker compose up oalp-server postgres        # production-shaped
docker compose --profile dev up              # + reference market maker
docker compose --profile observability up    # + Prometheus + Grafana
```

### Verify the whole platform

```bash
node tools/e2e_chain.mjs                    # 33 on-chain data-mode assertions (live Horizon)
node tools/e2e_check.mjs                     # 50 end-to-end assertions
cd cpp/verifier && make check                # cross-language determinism proof
bash tools/audit_asset_agnostic.sh           # asset-agnostic core audit
cargo test --workspace                       # unit + FR acceptance tests (rust/)
```

CI runs all of the above on every push (`.github/workflows/ci.yml`).

---

## The trading terminal

- **Light & dark themes, first-class both**: white institutional surfaces
  by default (system-following), the dark terminal one click away — a
  toggle in the top bar cycles system / light / dark, the choice persists
  per browser, the canvas chart repaints with the active palette, and the
  theme resolves before the stylesheet loads (no wrong-theme flash).
- **Fully responsive**: `frontend/js/autofit.js` detects viewport size,
  orientation, DPR, and touch capability, classifies the device
  (mobile / tablet / laptop / desktop / ultrawide), re-flows the grid,
  scales typography, switches to tab navigation on mobile, and enforces
  44px touch targets. Resize the window — no reloads, no breakage. The
  primary nav stays scrollable on mobile, so every view stays reachable.
- **Working buttons everywhere**: sign in, place/cancel orders (limit,
  market, post-only, IOC/FOK), click order-book prices to fill the form,
  CSV exports, market selector, interval switching, admin console
  actions — all wired to the live API and WebSocket stream.
- **Live data, even when the stream hiccups**: order book with sequenced
  deltas, trades tape, 1s tickers, candle chart (canvas, DPR-aware),
  private account stream. Ticker cards bootstrap from REST immediately,
  the book loads from REST on every market switch, and if the WebSocket
  drops the terminal keeps polling public REST endpoints so real data
  stays on screen until the stream reconnects.
- **Market rules in the open**: tick size, minimum quantity, minimum
  notional and maker/taker fees for the selected market are shown next
  to the order form and pre-validated locally (the engine re-validates
  authoritatively).
- **Wallet view — the full user lifecycle**: balances, deposit
  instructions (memo model), live transfer history (deposits and
  withdrawals with states, fees, tx references), withdrawal requests
  (asset, amount, destination, memo, TOTP-gated), and in-app TOTP
  enrollment — deposit → trade → hold → withdraw without leaving the UI.

## Frontend on GitHub Pages

The interface deploys as a static site to GitHub Pages via
`.github/workflows/pages.yml` — no build step (ADR-006). Pages serves the
frontend only. Thanks to on-chain data mode the Pages site is never
empty: it shows live books, trades, candles and asset facts straight
from Horizon the moment it loads. To trade on the venue's own books,
point it at a running platform server:

1. Deploy the server anywhere (Docker: `deploy/docker-compose.yml`, or
   `cargo run -p server`), on any domain with CORS/WebSocket access.
2. Open the Pages site, click **Backend** in the top bar, and enter the
   server URL — or visit the site once with `?api=https://your-server`
   (the value persists in `localStorage`, per browser). The terminal
   reconnects automatically once the server answers.
3. Without a backend the terminal runs in read-only on-chain data mode
   with a clear status; same-origin self-hosting remains unchanged
   (`cargo run -p server -- --frontend-dir ../frontend`).

## Hosting the backend

The server is a stateful process (matching engines, ledger, WebSocket
stream), so the UI host (GitHub Pages) cannot serve it — put it on any
always-on host. The repository ships cloud-neutral deploy configs; the
server binds `0.0.0.0:$PORT` automatically on every PaaS that injects
`PORT` (Railway, Coolify, Fly.io, Cloud Run), and explicit `OALP_*`
environment variables override file config everywhere (precedence:
server.json file → environment → CLI flags).

### Option A — Railway (managed, ~2 minutes)

`railway.json` at the repo root already tells Railway to build
`deploy/Dockerfile.server`, health-check `/readyz`, and restart on
failure:

1. On [railway.com](https://railway.com): **New Project → Deploy from
   GitHub repo** → select `open-asset-listing-platform`. No extra setup —
   the builder picks up `railway.json`.
2. When the deploy is green: **Settings → Networking → Generate Domain**
   → you get `https://<app>.up.railway.app`.
3. Set service variables (Railway → Variables):
   `OALP_HORIZON_URL=https://horizon-mainnet.stellar.org` (the seeded
   PESA/PUSD issuers live on mainnet), `RUST_LOG=info`.
4. Point the frontend at it: open the GitHub Pages site once with
   `?api=https://<app>.up.railway.app` (or use the **Backend** button in
   the top bar). CORS and WebSocket are already permissive.
5. Verify: `curl https://<app>.up.railway.app/readyz` → `{"status":"ok"}`.

Pricing note: Railway is not free forever — the trial credit is followed
by the $5/mo Hobby plan. If that matters, use Option B.

### Option B — Coolify (open source, your own VM, $0 software)

[Coolify](https://coolify.io) (Apache-2.0) is the self-hosted
Heroku/Render/Railway equivalent: Git-push deploys, automatic TLS,
health checks, one web UI. It runs on any Linux VM — including the
**Oracle Cloud Always-Free ARM VM** (4 cores / 24 GB, free forever) or a
~€5 Hetzner/DigitalOcean box:

```bash
# on a fresh Ubuntu 22.04+/Debian 12 VM, then open http://<vm-ip>:8000
curl -fsSL https://cdn.coollabs.io/coolify/install.sh | bash
```

In Coolify: **New Resource → Docker Compose (build)** → pick this repo
and `deploy/docker-compose.yml` (server + PostgreSQL), or **Dockerfile**
→ `deploy/Dockerfile.server` for a single service. Set the domain, map
port 8080, set the same two variables as above, done.

Same-category open-source alternatives, all deploy this repo unchanged:
**Dokploy** (MIT), **CapRover** (Apache-2.0), **Dokku** (MIT, classic
`git push` deploys), **Kamal** (MIT, deploy from your laptop to any VPS).

### Option C — plain Docker Compose on any VM

```bash
git clone https://github.com/sdeac2026-dotcom/open-asset-listing-platform
cd open-asset-listing-platform/deploy
OALP_HORIZON_URL=https://horizon-mainnet.stellar.org docker compose up -d oalp-server postgres
```


## API

- REST surface and WS protocol: [docs/api/openapi.yaml](docs/api/openapi.yaml)
  (OpenAPI 3.1), also served by the reference implementation.
- Error codes are semantic (`invalid_tick_size`, `insufficient_funds`,
  `dual_control_required`, ...) with human-readable detail.
- Idempotency keys on every mutating trading/withdrawal call.

## Security model (implemented)

- PBKDF2-HMAC-SHA256 password hashing, constant-time comparisons
- Reservation accounting invariant (regression-tested): `reserved >= 0`
  and `available == balance − reserved` always — fully-filled taker
  orders settle through the ledger and never hold a reservation, and a
  release can never push `available` above the ledger balance
  (`rust/crates/server/src/state.rs` → `reservation_tests`)
- TOTP (RFC 6238) second factor enforced for withdrawals and API-key
  creation; API keys are scoped (`read`/`trade`/`withdraw`) and
  HMAC-SHA256 request-signed with a 30s freshness window
- Sessions are revocable per-device with immediate effect
- RBAC: viewer / listing officer / compliance officer / treasury
  operator / superadmin; dual control on listing approval and large
  withdrawals
- Kill-switches: global trade halt, per-market halt, withdrawal gate,
  onboarding freeze — each independently and reversibly engaged
  (runbook RB-001)
- Append-only ledger with SHA-256 hash chain and tamper detection

## Documentation

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) — component view, data flow,
  environment topology
- [docs/TRACEABILITY.md](docs/TRACEABILITY.md) — every RFP requirement ID →
  code + tests
- [docs/adr/](docs/adr/) — architecture decision records
- [docs/runbooks/](docs/runbooks/) — operational runbooks (kill switches,
  replay recovery, no-memo deposits, withdrawal crash recovery, hot wallet
  rebalancing)
- [docs/DELIVERY.md](docs/DELIVERY.md) — milestone/gate mapping for the
  RFP delivery sequence

## License

Apache-2.0. All third-party dependencies are permissively licensed
(Rust crates, OpenSSL, Node); the software bill of materials is derivable
from `rust/Cargo.lock` and lockfiles.
