# ADR-004: Modular monolith with sharded engines

**Status**: Accepted
**Context**: RFP §5.1 describes independently deployable services;
NFR-7 requires horizontal scaling and per-market sharding without
architecture change. But §4 also demands recoverability-first and the
delivery plan fixes "trading correctness before breadth".

**Decision**: The reference deployment composes engine, ledger, registry,
and market data inside one process (`oalp-server`) behind module
boundaries that mirror the service decomposition:
- `AppState.engines` is a per-market map of `Mutex<MatchingCore>` — the
  sharding unit.
- The ledger is a module with append-only invariants identical to the
  PostgreSQL schema (`db/schema.sql`).
- The storage/persistence seam is explicit, so extracting services is a
  deployment change, not a redesign.

**Consequences**:
- One process to operate at launch; every component individually
  testable and extractable.
- Matches ADR-002 recovery: command journals + hash chains make state
  reconstructable regardless of process topology.

