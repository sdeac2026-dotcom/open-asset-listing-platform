/** On-chain data mode (zero-backend): reads the public Stellar Horizon
 * REST API directly from the browser so the trading terminal ALWAYS has
 * real data on screen — live SDEX order books, executed trades, OHLCV
 * candles and asset facts — even when no platform server is running
 * (e.g. the interface is opened from GitHub Pages or a file).
 *
 * The adapter returns the SAME response shapes as the platform server's
 * /v1 public endpoints, so the rest of the frontend is unaware of the
 * data source. When a backend is reachable, api.js routes to it instead
 * (server data is authoritative for trading; on-chain data is the
 * always-available view of the same markets).
 *
 * Default catalog mirrors config/seed.json (presentation-layer fallback;
 * the engine itself stays asset-agnostic — ADR-001). Horizon URL can be
 * overridden per browser via ?horizon=… or localStorage "oalp_horizon"
 * (e.g. https://horizon-testnet.stellar.org for sandbox play).
 *
 * Tested by tools/e2e_chain.mjs (run in CI on every push).
 */
(function () {
  'use strict';

  var DEFAULT_HORIZON = 'https://horizon.stellar.org';

  // Presentation-layer mirror of config/seed.json markets/assets, used
  // only when no server is connected. The server (when present) is the
  // single source of truth for market rules.
  var CATALOG = {
    assets: [
      { symbol: 'XLM', code: 'XLM', issuer: '', native: true, precision: 7 },
      { symbol: 'PESA', code: 'PESA', issuer: 'GCGEH2GSQU7APPLAR7L2XZPBQDWMB4JNWM2747MYIGO5OGR6P5BR7M7M', precision: 7 },
      { symbol: 'PUSD', code: 'PUSD', issuer: 'GBP6BIB757PENS2W5H7DLTRQGPONV2LLU46TXDMVUYAYSK2IQ4OBFPZC', precision: 7 }
    ],
    markets: [
      { id: 'PESA/XLM', base: 'PESA', quote: 'XLM', tick_size: '0.0000001', min_qty: '0.0000001', min_notional: '0.0000001' },
      { id: 'PESA/PUSD', base: 'PESA', quote: 'PUSD', tick_size: '0.0000001', min_qty: '0.0000001', min_notional: '0.0000001' },
      { id: 'PUSD/XLM', base: 'PUSD', quote: 'XLM', tick_size: '0.0000001', min_qty: '0.0000001', min_notional: '0.0000001' }
    ],
    fees: { maker_bps: 10, taker_bps: 20 }
  };

  var INTERVALS = { '1m': 60000, '5m': 300000, '15m': 900000, '1h': 3600000, '1d': 86400000 };

  function horizonBase() {
    try {
      var qs = new URLSearchParams(typeof location !== 'undefined' ? location.search : '').get('horizon');
      if (qs) {
        var clean = String(qs).replace(/\/+$/, '');
        try { localStorage.setItem('oalp_horizon', clean); } catch (e) { /* ignore */ }
        return clean;
      }
      var saved = null;
      try { saved = localStorage.getItem('oalp_horizon'); } catch (e) { /* ignore */ }
      if (saved) return String(saved).replace(/\/+$/, '');
    } catch (e) { /* storage unavailable */ }
    return DEFAULT_HORIZON;
  }

  function fetchJson(path, timeoutMs) {
    var base = horizonBase();
    var ctrl = null;
    try { ctrl = new AbortController(); } catch (e) { ctrl = null; }
    var init = { method: 'GET' };
    if (ctrl) {
      init.signal = ctrl.signal;
      setTimeout(function () { try { ctrl.abort(); } catch (e) { /* ignore */ } }, timeoutMs || 8000);
    }
    return fetch(base + path, init).then(function (resp) {
      if (!resp.ok) throw new Error('Horizon HTTP ' + resp.status);
      return resp.json();
    });
  }

  function assetParams(asset, prefix) {
    if (asset.native || !asset.issuer) return prefix + '_asset_type=native';
    return prefix + '_asset_type=credit_alphanum4&' + prefix + '_asset_code=' +
      encodeURIComponent(asset.code) + '&' + prefix + '_asset_issuer=' + encodeURIComponent(asset.issuer);
  }

  function assetBySymbol(sym) {
    for (var i = 0; i < CATALOG.assets.length; i++) {
      if (CATALOG.assets[i].symbol === sym) return CATALOG.assets[i];
    }
    throw new Error('unknown asset ' + sym);
  }

  function marketById(id) {
    for (var i = 0; i < CATALOG.markets.length; i++) {
      if (CATALOG.markets[i].id === id) return CATALOG.markets[i];
    }
    throw new Error('unknown market ' + id);
  }

  function pairParams(marketId) {
    var m = marketById(marketId);
    return assetParams(assetBySymbol(m.base), 'base') + '&' + assetParams(assetBySymbol(m.quote), 'counter');
  }

  function bookRaw(marketId, limit) {
    var m = marketById(marketId);
    return fetchJson('/order_book?' + assetParams(assetBySymbol(m.base), 'selling') + '&' +
      assetParams(assetBySymbol(m.quote), 'buying') + '&limit=' + (limit || 25));
  }

  // Effective executed price = counter amount / base amount, displayed
  // with up to 7 decimals (asset precision), more only when the price is
  // smaller than the smallest representable 7-dp step.
  function fmtPrice(counter, base) {
    var c = Number(counter), b = Number(base);
    if (!isFinite(c) || !isFinite(b) || b === 0) return String(counter);
    var r = c / b;
    var s = r >= 1e-7 ? r.toFixed(7) : r.toFixed(12);
    if (s.indexOf('.') >= 0) s = s.replace(/0+$/, '').replace(/\.$/, '');
    return s;
  }

  function trimNum(v) {
    var s = Number(v).toFixed(7);
    s = s.replace(/0+$/, '').replace(/\.$/, '');
    return s || '0';
  }

  function bookStatus(book) {
    var bids = (book && book.bids) || [];
    var asks = (book && book.asks) || [];
    if (bids.length && asks.length) return 'live';
    if (bids.length || asks.length) return 'one side';
    return 'no book';
  }

  // ------------------------------------------------------------------
  // Public adapter API — shapes mirror the platform server /v1 surface.
  // ------------------------------------------------------------------
  var api = {
    horizonBase: horizonBase,
    catalog: CATALOG,

    healthy: async function () {
      try {
        var d = await fetchJson('/ledgers?order=desc&limit=1', 5000);
        var rec = d._embedded.records[0] || {};
        return { ok: true, ledger: Number(rec.sequence) || 0, closed_at: rec.closed_at || null };
      } catch (e) {
        return { ok: false, error: String(e.message || e) };
      }
    },

    markets: async function () {
      var out = CATALOG.markets.map(function (m) {
        return {
          id: m.id, base: m.base, quote: m.quote,
          tick_size: m.tick_size, min_qty: m.min_qty, min_notional: m.min_notional,
          maker_bps: CATALOG.fees.maker_bps, taker_bps: CATALOG.fees.taker_bps,
          status: 'open'
        };
      });
      // Live per-market status from the on-chain book (both sides = live).
      await Promise.all(out.map(function (m) {
        return bookRaw(m.id, 1).then(function (b) {
          m.status = bookStatus(b);
        }).catch(function () {
          m.status = 'no book';
        });
      }));
      return { markets: out, source: 'horizon' };
    },

    assets: async function () {
      var rows = await Promise.all(CATALOG.assets.map(async function (a) {
        if (a.native) {
          // Native XLM: protocol supply from the newest ledger header.
          try {
            var led = await fetchJson('/ledgers?order=desc&limit=1');
            var rec = led._embedded.records[0] || {};
            return {
              symbol: a.symbol, issuer: '', lifecycle: 'public',
              supply: rec.total_coins || '0', holder_count: 0,
              flags: {}, note: 'Native asset; supply is protocol-defined.'
            };
          } catch (e) {
            return { symbol: a.symbol, issuer: '', lifecycle: 'public', supply: '0', holder_count: 0, flags: {} };
          }
        }
        var supply = '0', holders = 0, flags = {};
        try {
          var d = await fetchJson('/assets?asset_code=' + encodeURIComponent(a.code) +
            '&asset_issuer=' + encodeURIComponent(a.issuer));
          var r = (d._embedded.records || [])[0] || {};
          supply = (r.balances && r.balances.authorized) || r.amount || '0';
          holders = (r.accounts && r.accounts.authorized) || r.num_accounts || 0;
          var f = r.flags || {};
          flags = { auth_revocable: !!f.auth_revocable, auth_clawback: !!f.auth_clawback_enabled };
        } catch (e) { /* asset row stays zeroed */ }
        // Issuer lock state from the issuing account (auth_immutable or
        // zero master weight means the issuer can never mint more).
        try {
          var acc = await fetchJson('/accounts/' + encodeURIComponent(a.issuer));
          var af = acc.flags || {};
          flags.issuer_locked = !!af.auth_immutable || acc.master_weight === 0;
        } catch (e) {
          flags.issuer_locked = false;
        }
        return { symbol: a.symbol, issuer: a.issuer, lifecycle: 'public', supply: supply, holder_count: holders, flags: flags };
      }));
      return { assets: rows, source: 'horizon' };
    },

    depth: async function (market) {
      var b = await bookRaw(market, 25);
      return {
        market: market,
        bids: (b.bids || []).map(function (l) { return { price: l.price, qty: l.amount, order_count: '' }; }),
        asks: (b.asks || []).map(function (l) { return { price: l.price, qty: l.amount, order_count: '' }; }),
        last_seq: Date.now(),
        source: 'horizon'
      };
    },

    trades: async function (market) {
      var d = await fetchJson('/trades?' + pairParams(market) + '&limit=50&order=desc');
      var recs = (d._embedded && d._embedded.records) || [];
      var cut = Date.now() - 86400000;
      var vol = 0, cnt = 0;
      var list = recs.map(function (r) {
        var ts = Date.parse(r.ledger_close_time);
        if (ts >= cut) { vol += Number(r.base_amount); cnt += 1; }
        return { price: fmtPrice(r.counter_amount, r.base_amount), qty: r.base_amount, ts: ts };
      });
      list.reverse(); // ascending: newest last, matches server semantics
      return {
        trades: list,
        stats: { volume24h_base: trimNum(vol), trades24h: cnt, window: '24h', truncated: cnt >= 50 },
        source: 'horizon'
      };
    },

    candles: async function (market, interval) {
      var res = INTERVALS[interval] || 60000;
      var d = await fetchJson('/trade_aggregations?' + pairParams(market) +
        '&resolution=' + res + '&limit=200&order=desc');
      var recs = (d._embedded && d._embedded.records) || [];
      var list = recs.map(function (r) {
        return {
          open: r.open, high: r.high, low: r.low, close: r.close,
          volume: r.base_volume, bucket_start_ms: Number(r.timestamp)
        };
      });
      list.reverse(); // ascending
      return { candles: list, source: 'horizon' };
    },

    transparency: async function () {
      var volumes = {};
      // True trailing-24h window: Horizon returns the most recent NON-EMPTY
      // buckets by default, which can span months on sparse markets — so
      // the window is bounded explicitly with start_time/end_time.
      var now = Date.now(), from = now - 86400000;
      await Promise.all(CATALOG.markets.map(async function (m) {
        volumes[m.id] = '0.0000000';
        try {
          var d = await fetchJson('/trade_aggregations?' + pairParams(m.id) +
            '&resolution=3600000&limit=24&order=desc' +
            '&start_time=' + from + '&end_time=' + now);
          var recs = (d._embedded && d._embedded.records) || [];
          var vol = 0;
          recs.forEach(function (r) {
            // Guard: only buckets actually inside the window.
            if (Number(r.timestamp) >= from) vol += Number(r.counter_volume);
          });
          volumes[m.id] = trimNum(vol);
        } catch (e) { /* market has no history */ }
      }));
      return {
        volumes_24h_quote: volumes,
        fee_schedules: CATALOG.markets.map(function (m) {
          return { market: m.id, maker_bps: CATALOG.fees.maker_bps, taker_bps: CATALOG.fees.taker_bps };
        }),
        custody: { assets: [], note: 'Custody reporting is produced by the platform server (liability tracking, hot ratios). Connect a backend to view it.' },
        source: 'horizon'
      };
    },

    reconciliation: async function () {
      var health = await api.healthy();
      var out = {
        mode: 'on-chain',
        horizon: horizonBase(),
        horizon_ok: health.ok,
        horizon_ledger: health.ledger || null,
        checked_at: new Date().toISOString(),
        markets: []
      };
      await Promise.all(CATALOG.markets.map(async function (m) {
        var row = { market: m.id, status: 'unreachable', best_bid: null, best_ask: null };
        try {
          var b = await bookRaw(m.id, 1);
          row.status = bookStatus(b);
          row.best_bid = (b.bids && b.bids[0]) ? b.bids[0].price : null;
          row.best_ask = (b.asks && b.asks[0]) ? b.asks[0].price : null;
        } catch (e) { /* keep unreachable */ }
        out.markets.push(row);
      }));
      return out;
    }
  };

  // Browser global + CommonJS export (Node tests / tools/e2e_chain.mjs).
  if (typeof window !== 'undefined') window.OALPChain = api;
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
})();
