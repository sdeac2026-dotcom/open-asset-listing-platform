# RB-001 — Kill switches

**Scope**: FR-M2. Independent, reversible, effective within 2 seconds.

## Switches
| Switch | Effect | Reversal |
| --- | --- | --- |
| `trade_global` | All order placement rejected (409 `trading_halted`); books preserved | Set engaged=false |
| per-market `halted` | One market rejects orders; book preserved | Set market status open |
| `withdrawals` | Withdrawal policy rejects new requests (`withdrawals_gated`) | Release + verify hot ratio |
| `onboarding` | New logins frozen; existing sessions unaffected | Release |

## Procedure (console, no developer required)
1. Sign in as superadmin / compliance officer / treasury operator.
2. Admin → Operations → Kill switches → engage the required switch.
3. Verify: the platform channel broadcasts `kill_switch`; place a test
   order to confirm rejection; check `/metrics` for the change.
4. To reverse: engage=false, then verify a test order is accepted.

## Automated breach path (FR-W4)
The hot-wallet monitor engages `withdrawals` automatically when the
on-chain hot ratio exceeds 15% and broadcasts `hot_wallet_breach`.
Reversal requires rebalancing first (RB-005).

