/** REST API client with session handling. All monetary values are exact
 * decimal strings; all mutating trading calls carry idempotency keys. */
(function () {
  'use strict';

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

    // ---- public market data ----
    markets: function () { return request('GET', '/v1/markets'); },
    assets: function () { return request('GET', '/v1/assets'); },
    depth: function (market) { return request('GET', '/v1/markets/' + encodeURIComponent(market) + '/depth?level=25'); },
    trades: function (market) { return request('GET', '/v1/markets/' + encodeURIComponent(market) + '/trades?limit=50'); },
    candles: function (market, interval) { return request('GET', '/v1/markets/' + encodeURIComponent(market) + '/candles?interval=' + interval + '&limit=200'); },
    transparency: function () { return request('GET', '/v1/transparency'); },
    reconciliation: function () { return request('GET', '/v1/transparency/reconciliation'); },

    // ---- auth ----
    login: async function (username, password) {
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

    // ---- trading ----
    placeOrder: function (market, params) {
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

    // ---- wallet: transfers, withdrawals, 2FA (FR-W, FR-A4) ----
    transfers: function () { return request('GET', '/v1/transfers'); },
    withdraw: function (payload) {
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
    totpEnroll: function () { return request('POST', '/v1/auth/totp/enroll', {}); },

    // ---- admin ----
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
    health: function () { return request('GET', '/healthz'); }
  };
})();
