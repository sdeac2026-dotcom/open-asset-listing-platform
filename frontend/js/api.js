/** REST API client with session handling. All monetary values are exact
 * decimal strings; all mutating trading calls carry idempotency keys.
 *
 * Data source routing: the platform SERVER is authoritative when one is
 * reachable (same-origin or a configured Backend URL). When it is not —
 * e.g. the interface is opened from GitHub Pages or a plain static host —
 * the client switches to ON-CHAIN data mode and serves public market
 * data (books, trades, candles, asset facts) straight from the public
 * Stellar Horizon API via js/chain.js, so the terminal is never empty.
 * Sign-in, trading, wallet and admin actions always require the server
 * and fail with a clear explanation in on-chain mode. */
(function () {
  'use strict';

  // 'backend' (server reachable) or 'chain' (server absent, live on-chain
  // data). Resolved once at boot by detect() and re-checked periodically.
  var mode = 'backend';

  var session = {
    token: null,
    username: null,
    accountId: null,
    tier: null,
    role: null,
    totpEnrolled: null
  };

  function tryRestore() {
    try {
      var raw = sessionStorage.getItem('oalp_session');
      if (raw) {
        var parsed = JSON.parse(raw);
        if (parsed && parsed.token) {
          session = parsed;
        }
      }
    } catch (e) { /* fresh session */ }
  }
  tryRestore();

  // Backend base URL: same-origin by default (self-hosted mode). When the
  // interface is hosted separately (e.g. GitHub Pages), point it at a running
  // platform server via the ?api= query parameter (persisted), localStorage,
  // or window.OALP_API_BASE.
  function apiBase() {
    if (window.OALP_API_BASE) {
      return String(window.OALP_API_BASE).replace(/\/+$/, '');
    }
    try {
      var qs = new URLSearchParams(location.search).get('api');
      if (qs) {
        var clean = String(qs).replace(/\/+$/, '');
        localStorage.setItem('oalp_api_base', clean);
        return clean;
      }
      var saved = localStorage.getItem('oalp_api_base');
      if (saved) return String(saved).replace(/\/+$/, '');
    } catch (e) { /* storage unavailable */ }
    return '';
  }

  function setApiBase(url) {
    try {
      var clean = String(url || '').replace(/\/+$/, '');
      if (clean) localStorage.setItem('oalp_api_base', clean);
      else localStorage.removeItem('oalp_api_base');
    } catch (e) { /* storage unavailable */ }
  }

  // Probe the backend with a short timeout. Non-2xx (e.g. a static host
  // answering 404 for /healthz) or a network error means: no server →
  // on-chain data mode. Never throws.
  async function detect() {
    var base = apiBase();
    try {
      var ctrl = new AbortController();
      var t = setTimeout(function () { try { ctrl.abort(); } catch (e) { /* ignore */ } }, 2500);
      var resp = await fetch(base + '/healthz', { signal: ctrl.signal, method: 'GET' });
      clearTimeout(t);
      mode = resp.ok ? 'backend' : 'chain';
    } catch (e) {
      mode = 'chain';
    }
    if (mode === 'chain' && typeof window !== 'undefined' && !window.OALPChain) {
      // chain.js missing (unusual deployment) — behave like before.
      mode = 'backend';
    }
    return mode;
  }

  function chainOr(what) {
    if (mode !== 'chain') return null;
    var err = new Error('No exchange server is connected. This screen is showing live ' +
      'on-chain market data (read-only). ' + what + ' runs on the platform server — ' +
      'start it (README → “Quickstart” / “Hosting the backend”) and press the Backend ' +
      'button in the top bar to connect this browser.');
    err.code = 'server_required';
    throw err;
  }

  function authHeaders(extra) {
    var h = extra || {};
    if (session.token) h['Authorization'] = 'Bearer ' + session.token;
    return h;
  }

  async function request(method, path, body, opts) {
    opts = opts || {};
    var headers = authHeaders({ 'Content-Type': 'application/json' });
    var init = { method: method, headers: headers };
    if (body !== undefined && body !== null) {
      init.body = JSON.stringify(body);
    }
    var resp = await fetch(apiBase() + path, init);
    var text = await resp.text();
    var data = null;
    try { data = text ? JSON.parse(text) : null; } catch (e) { data = text; }
    if (!resp.ok) {
      var code = data && data.error ? data.error.code : resp.status;
      var detail = data && data.error ? data.error.detail : text;
      var err = new Error(detail || ('HTTP ' + resp.status));
      err.code = code;
      err.status = resp.status;
      if (resp.status === 401) { clearSession(); }
      throw err;
    }
    return data;
  }

  function clearSession() {
    session = { token: null, username: null, accountId: null, tier: null, role: null, totpEnrolled: null };
    try { sessionStorage.removeItem('oalp_session'); } catch (e) { /* ignore */ }
  }

  function persist() {
    try { sessionStorage.setItem('oalp_session', JSON.stringify(session)); } catch (e) { /* ignore */ }
  }

  var idemCounter = Date.now();

  function newIdem(prefix) {
    idemCounter += 1;
    return (prefix || 'web') + '-' + idemCounter + '-' +
      Math.random().toString(36).slice(2, 10);
  }

  window.OALPApi = {
    get session() { return session; },
    apiBase: apiBase,
    setApiBase: setApiBase,
    get mode() { return mode; },
    detect: detect,

    // ---- public market data (server, or live on-chain without one) ----
    markets: function () {
      if (mode === 'chain') return window.OALPChain.markets();
      return request('GET', '/v1/markets');
    },
    assets: function () {
      if (mode === 'chain') return window.OALPChain.assets();
      return request('GET', '/v1/assets');
    },
    depth: function (market) {
      if (mode === 'chain') return window.OALPChain.depth(market);
      return request('GET', '/v1/markets/' + encodeURIComponent(market) + '/depth?level=25');
    },
    trades: function (market) {
      if (mode === 'chain') return window.OALPChain.trades(market);
      return request('GET', '/v1/markets/' + encodeURIComponent(market) + '/trades?limit=50');
    },
    candles: function (market, interval) {
      if (mode === 'chain') return window.OALPChain.candles(market, interval);
      return request('GET', '/v1/markets/' + encodeURIComponent(market) + '/candles?interval=' + interval + '&limit=200');
    },
    transparency: function () {
      if (mode === 'chain') return window.OALPChain.transparency();
      return request('GET', '/v1/transparency');
    },
    reconciliation: function () {
      if (mode === 'chain') return window.OALPChain.reconciliation();
      return request('GET', '/v1/transparency/reconciliation');
    },

    // ---- auth (server only) ----
    login: async function (username, password) {
      chainOr('Sign-in');
      var data = await request('POST', '/v1/auth/login', { username: username, password: password });
      session.token = data.session_token;
      session.username = username;
      session.accountId = data.account_id;
      session.tier = data.tier;
      session.role = data.role || null;
      session.totpEnrolled = !!data.totp_enrolled;
      persist();
      return data;
    },
    logout: async function () {
      try { await request('POST', '/v1/auth/logout', {}); } catch (e) { /* best effort */ }
      clearSession();
    },
    balances: function () { return request('GET', '/v1/balances'); },
    orders: function () { return request('GET', '/v1/orders?limit=200'); },

    // ---- trading (server only) ----
    placeOrder: function (market, params) {
      chainOr('Order placement');
      var body = {
        market: market,
        side: params.side,
        type: params.type,
        tif: params.tif,
        post_only: !!params.post_only,
        qty: params.qty,
        idem: params.idem || newIdem('order')
      };
      if (params.price) body.price = params.price;
      return request('POST', '/v1/orders', body);
    },
    cancelOrder: function (market, orderId) {
      return request('DELETE', '/v1/orders/' + encodeURIComponent(market + '-' + orderId));
    },

    // ---- wallet: transfers, withdrawals, 2FA (FR-W, FR-A4; server only) ----
    transfers: function () {
      chainOr('Transfer history');
      return request('GET', '/v1/transfers');
    },
    withdraw: function (payload) {
      chainOr('Withdrawals');
      var body = {
        asset: payload.asset,
        amount: payload.amount,
        destination: payload.destination,
        memo: payload.memo || '',
        totp_code: payload.totpCode,
        idem: payload.idem || newIdem('wd')
      };
      return request('POST', '/v1/withdrawals', body);
    },
    totpEnroll: function () {
      chainOr('2FA enrollment');
      return request('POST', '/v1/auth/totp/enroll', {});
    },

    // ---- admin (server only) ----
    adminLogin: function (username, password) { return this.login(username, password); },
    listings: function () { return request('GET', '/admin/listings'); },
    listingApply: function (payload) { return request('POST', '/admin/listings/apply', payload); },
    listingVerify: function (id) { return request('POST', '/admin/listings/' + id + '/verify', {}); },
    listingApprove: function (id) { return request('POST', '/admin/listings/' + id + '/approve', {}); },
    listingTier: function (id, tier) { return request('POST', '/admin/listings/' + id + '/tier', { tier: tier }); },
    listingSuspend: function (id) { return request('POST', '/admin/listings/' + id + '/suspend', {}); },
    killSwitch: function (sw, engaged) { return request('POST', '/admin/kill-switch', { switch: sw, engaged: engaged }); },
    marketStatus: function (market, status) { return request('POST', '/admin/markets/' + encodeURIComponent(market) + '/status', { status: status }); },
    audit: function () { return request('GET', '/admin/audit'); },
    withdrawals: function () { return request('GET', '/admin/withdrawals'); },
    withdrawalApprove: function (id) { return request('POST', '/admin/withdrawals/' + id + '/approve', {}); },
    scheduleFee: function (payload) { return request('POST', '/admin/fee-schedules', payload); },

    // ---- health ----
    health: function () {
      if (mode === 'chain') {
        return window.OALPChain.healthy().then(function (h) {
          return { status: h.ok ? 'ok' : 'down', source: 'horizon', ledger: h.ledger || null };
        });
      }
      return request('GET', '/healthz');
    }
  };
})();
