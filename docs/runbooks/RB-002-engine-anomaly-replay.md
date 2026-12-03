# RB-002 — Matching engine anomaly: halt, snapshot, replay

**Scope**: RFP §11.3 playbook; FR-T10; Gate G2 evidence.

1. **Halt**: engage `trade_global` (RB-001). Books and journals persist.
2. **Snapshot**: the command journal is append-only; copy the current
   journal files and the last state hash.
3. **Replay**: on a fresh instance (or the C++ verifier) replay the
   command log:
   ```bash
   cargo run -p engine --example dump_session -- /tmp/journal   # regenerate
   cpp/verifier/verifier /tmp/journal                            # byte-compare
   ```
   Divergence between live events and replayed events = engine defect;
   equality = state is reconstructable and correct.
4. **Restore**: start a fresh process, replay the journal, verify the
   state hash matches the last persisted hash, release the halt.
5. **Evidence**: attach journals, hashes, and verifier output to the
   incident record.

