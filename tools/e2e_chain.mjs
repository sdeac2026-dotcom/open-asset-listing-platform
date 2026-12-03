// tools/e2e_chain.mjs — zero-backend on-chain data mode check.
// Loads frontend/js/chain.js exactly as the browser does (CommonJS export
// path) and asserts the REAL Stellar Horizon data it returns matches the
// shapes the terminal renders: markets with live book status, depth,
// executed trades (ascending), candles, asset facts (supply / holders /
// issuer lock), transparency volumes and reconciliation health.
//
// Requires network access to the public Horizon API (no key, read-only).
// Exit code 0 = all checks pass. Run in CI on every push.

import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const require = createRequire(import.meta.url);
const here = path.dirname(fileURLToPath(import.meta.url));
const chain = require(path.join(here, '../frontend/js/chain.js'));

let passed = 0, failed = 0;
function ok(name, cond, extra) {
  if (cond) { passed++; console.log(`  PASS ${name}`); }
  else { failed++; console.log(`  FAIL ${name}${extra ? ' — ' + extra : ''}`); }
}
function num(v) { return typeof v === 'string' && /^-?\d+(\.\d+)?$/.test(v); }

console.log('on-chain data mode (Horizon ' + chain.horizonBase() + ')');

// 1. Health: public Horizon must be reachable.
const health = await chain.healthy();
ok('horizon healthy', health.ok === true && health.ledger > 0, JSON.stringify(health));

// 2. Markets: catalog + live status per market.
const mkts = await chain.markets();
ok('markets: three listed', (mkts.markets || []).length === 3, JSON.stringify(mkts.markets && mkts.markets.map(m => m.id)));
const pxlm = mkts.markets.find(m => m.id === 'PESA/XLM');
const ppusd = mkts.markets.find(m => m.id === 'PESA/PUSD');
ok('markets: PESA/XLM book live', !!pxlm && pxlm.status === 'live', pxlm && pxlm.status);
ok('markets: PESA/PUSD book live', !!ppusd && ppusd.status === 'live', ppusd && ppusd.status);
ok('markets: rules present', !!pxlm && num(pxlm.tick_size) && num(pxlm.min_qty) && pxlm.maker_bps > 0);

// 3. Depth: real SDEX book, numeric price/qty strings, best bid <= best ask.
const depth = await chain.depth('PESA/XLM');
ok('depth: shape', depth.market === 'PESA/XLM' && Array.isArray(depth.bids) && Array.isArray(depth.asks));
const totalLevels = depth.bids.length + depth.asks.length;
ok('depth: PESA/XLM has resting orders', totalLevels > 0, `levels=${totalLevels}`);
if (depth.bids.length && depth.asks.length) {
  ok('depth: levels numeric', num(depth.bids[0].price) && num(depth.bids[0].qty) &&
    num(depth.asks[0].price) && num(depth.asks[0].qty));
  ok('depth: best bid <= best ask', Number(depth.bids[0].price) <= Number(depth.asks[0].price),
    `${depth.bids[0].price} vs ${depth.asks[0].price}`);
}
const dppusd = await chain.depth('PESA/PUSD');
ok('depth: PESA/PUSD has resting orders', dppusd.bids.length + dppusd.asks.length > 0);

// 4. Trades: real executed trades, ascending timestamps, numeric price/qty.
const txlm = await chain.trades('PESA/XLM');
ok('trades: PESA/XLM has history', (txlm.trades || []).length > 0, `count=${(txlm.trades || []).length}`);
if (txlm.trades.length) {
  const t = txlm.trades[0];
  ok('trades: row shape', num(t.price) && num(t.qty) && Number.isFinite(t.ts) && t.ts > 0, JSON.stringify(t));
  let asc = true;
  for (let i = 1; i < txlm.trades.length; i++) {
    if (txlm.trades[i].ts < txlm.trades[i - 1].ts) { asc = false; break; }
  }
  ok('trades: ascending order (newest last)', asc);
}
const tppusd = await chain.trades('PESA/PUSD');
ok('trades: PESA/PUSD has history', (tppusd.trades || []).length > 0, `count=${(tppusd.trades || []).length}`);
ok('trades: 24h stats present', txlm.stats && num(txlm.stats.volume24h_base) && txlm.stats.trades24h >= 0);

// 5. Candles: OHLCV rows, ascending buckets, numeric fields.
for (const interval of ['1h', '1d']) {
  const c = await chain.candles('PESA/XLM', interval);
  const rows = c.candles || [];
  ok(`candles: ${interval} shape`, Array.isArray(rows));
  if (rows.length) {
    const r = rows[0];
    ok(`candles: ${interval} row numeric`, num(r.open) && num(r.high) && num(r.low) &&
      num(r.close) && num(r.volume) && Number.isFinite(r.bucket_start_ms));
    let asc = true;
    for (let i = 1; i < rows.length; i++) {
      if (rows[i].bucket_start_ms < rows[i - 1].bucket_start_ms) { asc = false; break; }
    }
    ok(`candles: ${interval} ascending`, asc);
    ok(`candles: ${interval} OHLC sane`, rows.every(r2 =>
      Number(r2.low) <= Number(r2.open) && Number(r2.low) <= Number(r2.close) &&
      Number(r2.high) >= Number(r2.open) && Number(r2.high) >= Number(r2.close)));
  }
}

// 6. Asset facts: on-chain supply, holders, issuer lock (verified live).
const assets = await chain.assets();
const byId = {};
(assets.assets || []).forEach(a => { byId[a.symbol] = a; });
const pesa = byId.PESA, pusd = byId.PUSD, xlm = byId.XLM;
ok('assets: PESA fixed supply 100,000,000', !!pesa && pesa.supply === '100000000.0000000', pesa && pesa.supply);
ok('assets: PESA issuer locked', !!pesa && pesa.flags && pesa.flags.issuer_locked === true);
ok('assets: PESA holders tracked', !!pesa && pesa.holder_count > 0, String(pesa && pesa.holder_count));
ok('assets: PUSD supply ~7.89M', !!pusd && Math.abs(Number(pusd.supply) - 7890000) < 100000, pusd && pusd.supply);
ok('assets: PUSD issuer not locked', !!pusd && pusd.flags && pusd.flags.issuer_locked === false);
ok('assets: native XLM supply > 100B', !!xlm && Number(xlm.supply) > 1e11, xlm && xlm.supply);

// 7. Transparency + reconciliation.
const tr = await chain.transparency();
ok('transparency: volumes for all markets', tr.volumes_24h_quote &&
  ['PESA/XLM', 'PESA/PUSD', 'PUSD/XLM'].every(k => num(tr.volumes_24h_quote[k])));
ok('transparency: fee schedule rows', (tr.fee_schedules || []).length === 3 &&
  tr.fee_schedules[0].maker_bps > 0 && tr.fee_schedules[0].taker_bps > 0);
const rec = await chain.reconciliation();
ok('reconciliation: on-chain mode, horizon ok', rec.mode === 'on-chain' && rec.horizon_ok === true);
ok('reconciliation: per-market book state', (rec.markets || []).length === 3 &&
  rec.markets.every(m => m.market && typeof m.status === 'string'));

console.log(`\n${passed} passed, ${failed} failed (on-chain data mode)`);
process.exit(failed ? 1 : 0);
