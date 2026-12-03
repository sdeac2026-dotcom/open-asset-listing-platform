# ADR-002: Event-sourced, deterministic matching

**Status**: Accepted
**Context**: FR-T2/T10 require deterministic, replayable execution:
"Replay of the UAT order log reproduces identical fills" and "a
deterministic event log permits full state reconstruction". NFR-1 sets
latency budgets; §4 demands recoverability over efficiency.

**Decision**:
1. The engine consumes a **command journal** and produces an **event
   journal**; both are canonical JSON-lines with exact decimal strings.
2. Matching uses only monotonic engine sequence numbers — never
   wall-clock time, never hash-map iteration order (BTreeMap only).
3. All arithmetic is checked fixed-point (`i128` mantissa + scale).
4. The FOK dry-run executes literally the same loop on a cloned state —
   a single source of truth for priority and STP rules.
5. An independent C++ implementation (`cpp/verifier`) re-executes
   journals and asserts byte-identical output.

**Consequences**:
- Crash recovery is snapshot + command-log suffix replay + hash
  verification.
- Cross-language byte equality is a strong regression gate for every
  matching-rule change (run in CI).
- Journal writes add work per order; the in-process composition keeps
  this within budget at launch scale, and journal persistence is
  append-only I/O (cheap to offload).

