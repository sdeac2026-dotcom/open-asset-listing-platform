/** Terminal application: wires panels to the live API and stream. */
(function () {
  'use strict';

  var $ = function (sel) { return document.querySelector(sel); };
  var $$ = function (sel) { return Array.prototype.slice.call(document.querySelectorAll(sel)); };

  var state = {
    market: null,
    markets: [],
    interval: '1m',
    side: 'buy',
    type: 'limit',
    book: { bids: [], asks: [] },
    candles: {},
    ws: null,
    chart: null,
    view: 'terminal',
    wsLive: false,
    restTimer: null,
    bookSeq: 0,
    walletInit: false,
    walletBalances: []
  };

  var T = window.OALPStrings.t;

  // ------------------------------------------------------------------
  // View switching (easy navigation, works in every layout mode)
  // ------------------------------------------------------------------
  function showView(name) {
    state.view = name;
    ['terminal', 'wallet', 'transparency', 'admin'].forEach(function (v) {
      var el = $('#view-' + v);
      if (el) el.classList.toggle('hidden', v !== name);
    });
    $$('.topnav .nav-btn').forEach(function (b) {
      b.classList.toggle('active', b.getAttribute('data-view') === name);
      if (b.getAttribute('data-view') === name) b.setAttribute('aria-current', 'page');
      else b.removeAttribute('aria-current');
    });
    if (name === 'transparency') loadTransparency();
    if (name === 'wallet') loadWallet();
    if (name === 'admin') initAdmin();
    if (name === 'terminal' && state.chart) setTimeout(function () { state.chart.resize(); }, 30);
    $('#nav-home').blur();
  }

  $$('.topnav .nav-btn').forEach(function (b) {
    b.addEventListener('click', function () { showView(b.getAttribute('data-view')); });
  });
  $('#nav-home').addEventListener('click', function () { showView('terminal'); });

  // ------------------------------------------------------------------
  // Connection status + session UI
  // ------------------------------------------------------------------
  function setConn(s) {
    var el = $('#conn-status');
    var isChain = s === 'chain';
    el.textContent = isChain ? 'on-chain' : s;
    el.title = isChain
      ? 'Live market data read directly from the public Stellar network (Horizon). Read-only: trading, sign-in and wallet actions need the platform server.'
      : '';
    el.classList.toggle('live', s === 'live' || isChain);
    el.classList.toggle('chain', isChain);
    el.classList.toggle('offline', s === 'offline');
    var right = $('#status-right');
    var base = window.OALPApi.apiBase();
    if (isChain) {
      right.textContent = 'Live data · Stellar network (read-only). No exchange server connected — press Backend to add one.';
    } else if (s === 'offline') {
      right.textContent = base ? 'Backend: ' + base
        : 'No backend configured — click Backend to connect.';
    } else if (s === 'live') {
      right.textContent = base ? 'Backend: ' + base : 'Same-origin backend.';
    }
    // REST fallback: when the stream is down, keep real data on screen by
    // polling the public REST endpoints (depth / trades) directly. In
    // on-chain mode the poll reads Horizon (public API) — slower cadence.
    state.wsLive = (s === 'live');
    if (!state.wsLive) startRestFallback(); else stopRestFallback();
  }

  function startRestFallback() {
    if (state.restTimer) return;
    var chain = window.OALPApi.mode === 'chain';
    state.restTimer = setInterval(function () {
      loadBookRest();
      loadTrades();
    }, chain ? 7000 : 2500);
    loadBookRest();
    loadTrades();
  }

  function stopRestFallback() {
    if (state.restTimer) { clearInterval(state.restTimer); state.restTimer = null; }
  }

  function refreshSessionUi() {
    var s = window.OALPApi.session;
    var btn = $('#login-btn');
    var chip = $('#user-chip');
    if (s.token) {
      btn.classList.add('hidden');
      chip.classList.remove('hidden');
      chip.innerHTML = '';
      var name = document.createElement('span');
      name.textContent = s.username + (s.role ? ' · ' + s.role : '');
      var out = document.createElement('button');
      out.textContent = '✕';
      out.setAttribute('aria-label', 'Sign out');
      out.addEventListener('click', async function () {
        await window.OALPApi.logout();
        refreshSessionUi();
        loadOrders();
        loadBalances();
        $('#status-left').textContent = 'Signed out.';
      });
      chip.appendChild(name);
      chip.appendChild(out);
    } else {
      btn.classList.remove('hidden');
      chip.classList.add('hidden');
    }
  }

  $('#login-btn').addEventListener('click', function () {
    refreshLoginHint();
    $('#login-modal').showModal();
    $('#login-user').focus();
  });

  // In on-chain data mode (no server) the sign-in form explains itself:
  // accounts exist on the exchange server only, and lists the development
  // seed credentials that work once a server is running (config/seed.json,
  // README → Quickstart). Rotation before staging is documented there.
  function refreshLoginHint() {
    var hint = $('#login-hint');
    if (!hint) return;
    if (window.OALPApi.mode !== 'chain') { hint.hidden = true; return; }
    hint.hidden = false;
    hint.textContent = 'No exchange server is connected, so accounts cannot sign in yet ' +
      '(this screen shows live on-chain market data). Development seed accounts — ' +
      'trader / trader-dev-pass (individual), makerbot / maker-dev-pass (institutional), ' +
      'root / root-dev-pass (superadmin) — become signable the moment a server runs: ' +
      '“cargo run -p server” or Docker (README → Quickstart), then press Backend above. ' +
      'Rotate all seed passwords before staging.';
  }
  $('#login-cancel').addEventListener('click', function () {
    $('#login-modal').close();
  });
  $('#login-form').addEventListener('submit', async function (ev) {
    ev.preventDefault();
    var msg = $('#login-msg');
    msg.textContent = '';
    try {
      var data = await window.OALPApi.login($('#login-user').value.trim(), $('#login-pass').value);
      $('#login-modal').close();
      $('#login-pass').value = '';
      refreshSessionUi();
      loadOrders();
      loadBalances();
      if (state.view === 'admin') initAdmin();
      if (state.view === 'wallet') loadWallet();
      $('#status-left').textContent = 'Signed in as ' + data.username + '.';
      // Private stream for this account.
      state.ws.subscribe('user.' + data.account_id);
    } catch (e) {
      msg.textContent = e.message;
      msg.className = 'form-msg err';
    }
  });

  // ------------------------------------------------------------------
  // Backend connection (separately hosted frontend, e.g. GitHub Pages)
  // ------------------------------------------------------------------
  $('#api-btn').addEventListener('click', function () {
    $('#api-url').value = window.OALPApi.apiBase();
    $('#api-msg').textContent = '';
    $('#api-msg').className = 'form-msg';
    $('#api-modal').showModal();
  });
  $('#api-clear').addEventListener('click', function () {
    $('#api-url').value = '';
  });
  $('#api-form').addEventListener('submit', function (ev) {
    ev.preventDefault();
    var raw = $('#api-url').value.trim().replace(/\/+$/, '');
    if (raw && !/^https?:\/\//i.test(raw)) {
      $('#api-msg').textContent = 'URL must start with http:// or https://';
      $('#api-msg').className = 'form-msg err';
      return;
    }
    window.OALPApi.setApiBase(raw);
    $('#api-modal').close();
    location.reload();
  });

  // ------------------------------------------------------------------
  // Markets + tickers
  // ------------------------------------------------------------------
  async function loadMarkets() {
    var data = await window.OALPApi.markets();
    state.markets = data.markets || [];
    var sel = $('#market-select');
    sel.innerHTML = '';
    state.markets.forEach(function (m) {
      var opt = document.createElement('option');
      opt.value = m.id;
      opt.textContent = m.id + ' · ' + m.status;
      sel.appendChild(opt);
    });
    if (!state.market && state.markets.length) {
      state.market = state.markets[0].id;
    }
    sel.value = state.market;
    $('#chart-title').textContent = state.market;
    renderTickerStrip(data.markets);
    renderMarketRules();
    bootstrapTickers();
  }

  // Fill ticker cards with a last price immediately from REST (the WS
  // ticker stream overwrites within a second when connected). Data on
  // screen without waiting for the stream; markets without history say
  // so instead of showing a bare dash. On-chain mode also carries 24h
  // volume / trade-count stats from the same response, and sparse
  // markets show when their last trade actually happened.
  function timeAgo(ts) {
    var s = Math.max(0, Math.floor((Date.now() - ts) / 1000));
    if (s < 60) return s + 's ago';
    if (s < 3600) return Math.floor(s / 60) + 'm ago';
    if (s < 86400) return Math.floor(s / 3600) + 'h ago';
    return Math.floor(s / 86400) + 'd ago';
  }

  function bootstrapTickers() {
    (state.markets || []).forEach(function (m) {
      window.OALPApi.trades(m.id).then(function (data) {
        var list = (data && data.trades) || [];
        var card = document.querySelector('.ticker[data-market="' + m.id + '"]');
        if (!card) return;
        if (!list.length) {
          var meta = card.querySelector('.t-meta');
          if (meta && !meta.textContent) meta.textContent = 'no trades yet' +
            (window.OALPApi.mode === 'chain' ? ' on-chain' : '');
          return;
        }
        var last = list[list.length - 1];
        var stats = data && data.stats;
        var t = { last: last.price, volume_base: null, trades: null };
        if (stats) {
          if (Number(stats.trades24h) > 0) {
            t.volume_base = stats.volume24h_base;
            t.trades = stats.trades24h + (stats.truncated ? '+' : '');
          } else {
            // Quiet last 24h: say when the market last traded instead of
            // reading like a dead feed.
            t.quiet = true;
            var meta2 = card.querySelector('.t-meta');
            if (meta2) meta2.textContent = 'last trade ' + timeAgo(last.ts);
          }
        }
        updateTickerCard(m.id, t);
      }).catch(function () { /* no trades yet */ });
    });
  }

  // Engine-enforced rules for the selected market, shown next to the
  // order form and used for local pre-flight validation.
  function marketInfo(id) {
    return (state.markets || []).find(function (m) { return m.id === (id || state.market); }) || null;
  }

  function renderMarketRules() {
    var el = $('#order-rules');
    if (!el) return;
    var m = marketInfo();
    if (!m) { el.textContent = '—'; return; }
    el.textContent = 'tick ' + trim(m.tick_size) +
      ' · min qty ' + trim(m.min_qty) +
      ' · min notional ' + trim(m.min_notional) +
      ' · fees ' + m.maker_bps + ' / ' + m.taker_bps + ' bps';
  }

  function renderTickerStrip(markets) {
    var strip = $('#ticker-strip');
    strip.innerHTML = '';
    (markets || []).forEach(function (m) {
      var el = document.createElement('div');
      el.className = 'ticker';
      el.setAttribute('data-market', m.id);
      el.innerHTML = '<div class="t-market"></div><div class="t-last">—</div><div class="t-meta"></div>';
      el.querySelector('.t-market').textContent = m.id;
      el.addEventListener('click', function () { switchMarket(m.id); });
      strip.appendChild(el);
    });
  }

  function switchMarket(marketId) {
    if (state.market === marketId) return;
    // Unsubscribe old channels.
    if (state.ws) {
      state.ws.unsubscribe('book.' + state.market);
      state.ws.unsubscribe('trades.' + state.market);
      state.ws.unsubscribe('ticker.' + state.market);
    }
    state.market = marketId;
    $('#market-select').value = marketId;
    $('#chart-title').textContent = marketId;
    state.book = { bids: [], asks: [] };
    state.bookSeq = 0;
    renderBook();
    $('#trades').innerHTML = '';
    renderMarketRules();
    loadBookRest(); // data on screen immediately, WS snapshot follows
    subscribeMarket();
    loadTrades();
    loadCandles();
  }

  $('#market-select').addEventListener('change', function () {
    switchMarket(this.value);
  });

  // ------------------------------------------------------------------
  // WebSocket stream wiring
  // ------------------------------------------------------------------
  function connectStream() {
    var WsClient = window.OALPWs;
    var ws = new WsClient();
    state.ws = ws;
    ws.onStatus = setConn;
    ws.on('book.*', function (channel, msg) {
      if (channel !== 'book.' + state.market) return;
      if (msg.type === 'snapshot') {
        state.book = { bids: msg.bids || [], asks: msg.asks || [] };
        state.bookSeq = msg.last_seq || 0;
        $('#book-seq').textContent = 'seq ' + (msg.last_seq || 0);
      } else if (msg.type === 'delta') {
        applyDelta(msg.changes || []);
        state.bookSeq = msg.last_seq || state.bookSeq || 0;
        $('#book-seq').textContent = 'seq ' + (msg.last_seq || 0);
      }
      renderBook();
    });
    ws.on('trades.*', function (channel, msg) {
      if (channel !== 'trades.' + state.market) return;
      if (msg.type === 'trade') prependTrade(msg.trade);
    });
    ws.on('ticker.*', function (channel, msg) {
      if (msg.type !== 'ticker') return;
      updateTickerCard(channel.replace('ticker.', ''), msg);
      if (channel === 'ticker.' + state.market) {
        $('#book-spread').textContent =
          (msg.bid ? msg.bid : '—') + ' / ' + (msg.ask ? msg.ask : '—');
      }
    });
    ws.on('platform', function (channel, msg) {
      $('#status-left').textContent = 'Platform: ' + (msg.event || 'update');
      if (state.view === 'admin') refreshAdminTables();
      if (state.view === 'transparency') loadTransparency();
    });
    ws.on('user.*', function (channel, msg) {
      // Private updates: orders, fills, balances, transfers.
      if (msg.type === 'fill' || msg.type === 'order_open' || msg.type === 'order_canceled' ||
          msg.type === 'order_rejected' || msg.type === 'deposit' || msg.type === 'withdrawal_created') {
        loadOrders();
        loadBalances();
        if (state.view === 'wallet') loadWallet();
        $('#status-left').textContent = 'Update: ' + msg.type.replace('_', ' ');
      }
    });
    var s = window.OALPApi.session;
    ws.connect(s.token);
    subscribeMarket();
  }

  function subscribeMarket() {
    if (!state.ws || !state.market) return;
    state.ws.subscribe('book.' + state.market);
    state.ws.subscribe('trades.' + state.market);
    state.ws.subscribe('ticker.' + state.market);
    state.ws.subscribe('platform');
    var s = window.OALPApi.session;
    if (s.accountId) state.ws.subscribe('user.' + s.accountId);
  }

  function applyDelta(changes) {
    changes.forEach(function (ch) {
      var list = ch.side === 'bid' ? state.book.bids : state.book.asks;
      var found = false;
      for (var i = 0; i < list.length; i++) {
        if (list[i].price === ch.price) {
          if (ch.qty === '0' || Number(ch.qty) === 0) {
            list.splice(i, 1);
          } else {
            list[i] = { price: ch.price, qty: ch.qty, order_count: ch.order_count };
          }
          found = true;
          break;
        }
      }
      if (!found && !(ch.qty === '0' || Number(ch.qty) === 0)) {
        list.push({ price: ch.price, qty: ch.qty, order_count: ch.order_count });
      }
    });
    state.book.bids.sort(function (a, b) { return Number(b.price) - Number(a.price); });
    state.book.asks.sort(function (a, b) { return Number(a.price) - Number(b.price); });
  }

  // ------------------------------------------------------------------
  // Order book rendering (click a price to fill the form — working
  // buttons everywhere)
  // ------------------------------------------------------------------
  async function loadBookRest() {
    if (!state.market) return;
    try {
      var data = await window.OALPApi.depth(state.market);
      if (!data || data.market !== state.market) return;
      var seq = data.last_seq || 0;
      // Adopt the REST snapshot only if it is not older than what is on
      // screen (REST is the bootstrap / degraded-mode path, never an
      // overwrite of fresher stream data).
      if (seq >= (state.bookSeq || 0)) {
        state.book = { bids: data.bids || [], asks: data.asks || [] };
        state.bookSeq = seq;
        $('#book-seq').textContent = 'seq ' + seq + (state.wsLive ? '' : ' (rest)');
        renderBook();
        // Spread from the adopted snapshot (chain mode has no ticker
        // stream to maintain it; backend REST fallback benefits too).
        var b = state.book.bids[0], a = state.book.asks[0];
        if (b || a) {
          $('#book-spread').textContent =
            (b ? trim(b.price) : '—') + ' / ' + (a ? trim(a.price) : '—');
        }
      }
    } catch (e) { /* market may not exist or server offline */ }
  }

  function renderBook() {
    var asksEl = $('#asks');
    var bidsEl = $('#bids');
    asksEl.innerHTML = '';
    bidsEl.innerHTML = '';
    var maxQty = 0;
    state.book.bids.concat(state.book.asks).forEach(function (l) {
      var q = Number(l.qty);
      if (q > maxQty) maxQty = q;
    });
    // Asks: worst (highest) first visually, best last (adjacent to spread).
    var asks = state.book.asks.slice(0, 14);
    asks.slice().reverse().forEach(function (l) { asksEl.appendChild(bookRow(l, 'ask', maxQty)); });
    var bids = state.book.bids.slice(0, 14);
    bids.forEach(function (l) { bidsEl.appendChild(bookRow(l, 'bid', maxQty)); });
    if (!state.book.bids.length && !state.book.asks.length) {
      var p = document.createElement('p');
      p.className = 'empty';
      p.textContent = 'No resting orders yet.';
      bidsEl.appendChild(p);
    }
  }

  function bookRow(level, side, maxQty) {
    var row = document.createElement('div');
    row.className = 'book-row ' + side;
    var q = Number(level.qty) || 0;
    var pct = maxQty > 0 ? Math.max(4, Math.round((q / maxQty) * 100)) : 0;
    row.innerHTML =
      '<span class="price"></span><span class="qty"></span><span class="cnt"></span>' +
      '<span class="depth-bar" style="width:' + pct + '%"></span>';
    row.querySelector('.price').textContent = level.price;
    row.querySelector('.qty').textContent = level.qty;
    row.querySelector('.cnt').textContent = level.order_count;
    // Clicking a price fills the order form (working interaction).
    row.addEventListener('click', function () {
      $('#order-price').value = level.price;
      setSide(side === 'ask' ? 'buy' : 'sell');
      updateEstimate();
      if (window.OALPAutofit.mode() === 'mobile') {
        document.querySelector('.mobile-tabs .tab[data-panel="panel-form"]').click();
      }
    });
    return row;
  }

  // ------------------------------------------------------------------
  // Trades
  // ------------------------------------------------------------------
  async function loadTrades() {
    try {
      var data = await window.OALPApi.trades(state.market);
      var list = $('#trades');
      list.innerHTML = '';
      if (!(data.trades || []).length) {
        var p = document.createElement('p');
        p.className = 'empty';
        p.textContent = 'No trades yet' +
          (window.OALPApi.mode === 'chain' ? ' on-chain for this market.' : '.');
        list.appendChild(p);
        return;
      }
      (data.trades || []).slice(-40).forEach(function (t) {
        list.appendChild(tradeRow(t));
      });
    } catch (e) { /* market may have no trades yet */ }
  }

  function prependTrade(t) {
    var list = $('#trades');
    list.insertBefore(tradeRow(t), list.firstChild);
    while (list.children.length > 60) list.removeChild(list.lastChild);
    // Live candle update: fold into the current 1m bucket via refetch (simple + correct).
    scheduleCandleRefresh();
  }

  var candleTimer = null;
  function scheduleCandleRefresh() {
    if (candleTimer) return;
    candleTimer = setTimeout(function () {
      candleTimer = null;
      loadCandles();
    }, 800);
  }

  function tradeRow(t) {
    var row = document.createElement('div');
    row.className = 'trades-row';
    var time = new Date(t.ts ? (t.ts > 1e12 ? t.ts : t.ts * 1000) : Date.now());
    var hh = String(time.getUTCHours()).padStart(2, '0');
    var mm = String(time.getUTCMinutes()).padStart(2, '0');
    var ss = String(time.getUTCSeconds()).padStart(2, '0');
    row.innerHTML = '<span class="p"></span><span class="s"></span><span class="time"></span>';
    var pEl = row.querySelector('.p');
    pEl.textContent = t.price;
    pEl.classList.add(state.lastTradeDir === 'down' ? 'down' : 'up');
    row.querySelector('.s').textContent = t.qty;
    row.querySelector('.time').textContent = hh + ':' + mm + ':' + ss;
    return row;
  }

  // ------------------------------------------------------------------
  // Chart
  // ------------------------------------------------------------------
  async function loadCandles() {
    try {
      var data = await window.OALPApi.candles(state.market, state.interval);
      var candles = (data.candles || []).map(function (c) {
        return {
          open: num(c.open), high: num(c.high), low: num(c.low), close: num(c.close),
          volume: c.volume || '0', bucket_start_ms: c.bucket_start_ms
        };
      });
      state.chart.setCandles(candles);
      return candles.length;
    } catch (e) { /* empty market */ }
    return 0;
  }

  function num(v) { return v === null || v === undefined ? null : Number(v); }

  // Display helper: strip decimal noise beyond 7 places.
  function trim(v) {
    if (typeof v !== 'string') return v;
    var m = v.match(/^(\d+)\.(\d{0,7})/);
    return m ? (m[2] ? m[1] + '.' + m[2] : m[1]) : v;
  }

  $$('.iv-btn').forEach(function (b) {
    b.addEventListener('click', function () {
      $$('.iv-btn').forEach(function (x) { x.classList.remove('active'); });
      b.classList.add('active');
      state.interval = b.getAttribute('data-interval');
      loadCandles();
    });
  });

  function updateTickerCard(market, t) {
    var card = document.querySelector('.ticker[data-market="' + market + '"]');
    if (!card) return;
    var lastEl = card.querySelector('.t-last');
    var prev = Number(lastEl.textContent) || null;
    lastEl.textContent = t.last || '—';
    card.classList.toggle('up', t.last !== null && prev !== null && Number(t.last) >= prev);
    card.classList.toggle('down', t.last !== null && prev !== null && Number(t.last) < prev);
    if (!t.quiet) {
      card.querySelector('.t-meta').textContent =
        'V ' + (t.volume_base || '0') + ' · ' + (t.trades || 0) + ' trades';
    }
  }

  // ------------------------------------------------------------------
  // Order form
  // ------------------------------------------------------------------
  function setSide(side) {
    state.side = side;
    $('#side-buy').classList.toggle('active', side === 'buy');
    $('#side-sell').classList.toggle('active', side === 'sell');
    $('#side-buy').setAttribute('aria-selected', side === 'buy');
    $('#side-sell').setAttribute('aria-selected', side === 'sell');
    var submit = $('#order-submit');
    submit.textContent = side === 'buy' ? T('order.buy') : T('order.sell');
    submit.className = 'btn ' + (side === 'buy' ? 'btn-buy' : 'btn-sell');
  }

  $('#side-buy').addEventListener('click', function () { setSide('buy'); });
  $('#side-sell').addEventListener('click', function () { setSide('sell'); });

  $$('.type-btn').forEach(function (b) {
    b.addEventListener('click', function () {
      $$('.type-btn').forEach(function (x) { x.classList.remove('active'); });
      b.classList.add('active');
      state.type = b.getAttribute('data-type');
      $('#price-field').classList.toggle('hidden', state.type === 'market');
      $('#order-price').required = state.type === 'limit';
      updateEstimate();
    });
  });

  // Local pre-flight check against the market's engine rules (tick size,
  // min qty, min notional). The server re-validates authoritatively; this
  // gives instant feedback instead of a round trip for obvious errors.
  function validateOrderForm() {
    var m = marketInfo();
    var problems = [];
    var price = Number($('#order-price').value);
    var qty = Number($('#order-qty').value);
    if (!m) return problems;
    var tick = Number(m.tick_size);
    var minQty = Number(m.min_qty);
    var minNotional = Number(m.min_notional);
    if (state.type === 'limit' && $('#order-price').value && tick > 0) {
      var steps = price / tick;
      if (Math.abs(steps - Math.round(steps)) > 1e-6) {
        problems.push('price must be a multiple of tick ' + trim(m.tick_size));
      }
    }
    if ($('#order-qty').value && qty < minQty) {
      problems.push('qty below minimum ' + trim(m.min_qty));
    }
    if (state.type === 'limit' && price > 0 && qty > 0 && price * qty < minNotional) {
      problems.push('notional below minimum ' + trim(m.min_notional));
    }
    return problems;
  }

  function updateEstimate() {
    var est = $('#order-est');
    var price = Number($('#order-price').value);
    var qty = Number($('#order-qty').value);
    var msg = $('#form-msg');
    var problems = validateOrderForm();
    if (problems.length && !msg.classList.contains('ok')) {
      msg.textContent = problems.join(' · ');
      msg.className = 'form-msg err';
    } else if (problems.length === 0 && msg.className === 'form-msg err' && !msg.textContent.startsWith(T('order.rejected'))) {
      msg.textContent = '';
      msg.className = 'form-msg';
    }
    if (state.type === 'limit' && price > 0 && qty > 0) {
      est.textContent = 'Est. value: ' + (price * qty).toFixed(7);
    } else if (state.type === 'market' && qty > 0 && state.book.asks.length && state.side === 'buy') {
      est.textContent = 'Est. at ask: ' + (Number(state.book.asks[0].price) * qty).toFixed(7);
    } else if (state.type === 'market' && qty > 0 && state.book.bids.length && state.side === 'sell') {
      est.textContent = 'Est. at bid: ' + (Number(state.book.bids[0].price) * qty).toFixed(7);
    } else {
      est.textContent = '';
    }
  }
  $('#order-price').addEventListener('input', updateEstimate);
  $('#order-qty').addEventListener('input', updateEstimate);

  $('#order-form').addEventListener('submit', async function (ev) {
    ev.preventDefault();
    var msg = $('#form-msg');
    msg.textContent = '';
    msg.className = 'form-msg';
    var s = window.OALPApi.session;
    if (!s.token) {
      msg.textContent = T('msg.loginRequired');
      msg.className = 'form-msg err';
      $('#login-modal').showModal();
      return;
    }
    var problems = validateOrderForm();
    if (problems.length) {
      msg.textContent = problems.join(' · ');
      msg.className = 'form-msg err';
      return;
    }
    var market = state.market;
    var submitBtn = $('#order-submit');
    submitBtn.disabled = true;
    try {
      var result = await window.OALPApi.placeOrder(market, {
        side: state.side,
        type: state.type,
        tif: (document.querySelector('input[name="tif"]:checked') || {}).value || 'gtc',
        post_only: $('#order-postonly').checked,
        price: state.type === 'limit' ? $('#order-price').value.trim() : undefined,
        qty: $('#order-qty').value.trim()
      });
      msg.textContent = T('order.placed') +
        (result.status ? ' (' + result.status + ')' : '') +
        (result.fills ? ' fills: ' + result.fills : '');
      msg.className = 'form-msg ok';
      loadOrders();
      loadBalances();
    } catch (e) {
      msg.textContent = T('order.rejected') + (e.code ? e.code + ': ' : '') + e.message;
      msg.className = 'form-msg err';
    } finally {
      submitBtn.disabled = false;
    }
  });

  // ------------------------------------------------------------------
  // Orders + balances
  // ------------------------------------------------------------------
  async function loadOrders() {
    var list = $('#orders');
    var s = window.OALPApi.session;
    if (!s.token) {
      list.innerHTML = '<p class="empty">' + T('empty.orders') + '</p>';
      return;
    }
    try {
      var data = await window.OALPApi.orders();
      var orders = data.orders || [];
      if (!orders.length) {
        list.innerHTML = '<p class="empty">No orders yet.</p>';
        return;
      }
      list.innerHTML = '';
      orders.slice().reverse().forEach(function (o) {
        var row = document.createElement('div');
        row.className = 'orders-row';
        row.innerHTML =
          '<span class="side"></span><span class="type"></span><span class="price"></span>' +
          '<span class="qty"></span><span class="status"></span><button class="btn btn-ghost btn-sm cancel-btn">✕</button>';
        row.querySelector('.side').textContent = o.side;
        row.querySelector('.side').style.color = o.side === 'buy' ? 'var(--buy)' : 'var(--sell)';
        row.querySelector('.type').textContent = o.type;
        row.querySelector('.price').textContent = o.price || 'mkt';
        row.querySelector('.qty').textContent = o.filled + '/' + o.qty;
        var tag = row.querySelector('.status');
        tag.textContent = o.status;
        tag.className = 'status tag ' + (o.status === 'filled' ? 'ok' : o.status === 'canceled' || o.status === 'rejected' ? 'err' : '');
        var cancelBtn = row.querySelector('.cancel-btn');
        if (o.status === 'open' || o.status === 'partially_filled') {
          cancelBtn.addEventListener('click', async function () {
            try {
              await window.OALPApi.cancelOrder(o.market, o.order_id);
              loadOrders();
            } catch (e) {
              $('#status-left').textContent = 'Cancel failed: ' + e.message;
            }
          });
        } else {
          cancelBtn.disabled = true;
        }
        list.appendChild(row);
      });
    } catch (e) {
      list.innerHTML = '<p class="empty">' + e.message + '</p>';
    }
  }

  $('#cancel-all').addEventListener('click', async function () {
    var s = window.OALPApi.session;
    if (!s.token) return;
    try {
      var data = await window.OALPApi.orders();
      var open = (data.orders || []).filter(function (o) {
        return o.status === 'open' || o.status === 'partially_filled';
      });
      for (var i = 0; i < open.length; i++) {
        await window.OALPApi.cancelOrder(open[i].market, open[i].order_id);
      }
      loadOrders();
      $('#status-left').textContent = 'Cancelled ' + open.length + ' order(s).';
    } catch (e) {
      $('#status-left').textContent = 'Cancel-all failed: ' + e.message;
    }
  });

  async function loadBalances() {
    var list = $('#balances');
    var s = window.OALPApi.session;
    if (!s.token) {
      list.innerHTML = '<p class="empty">' + T('empty.balances') + '</p>';
      return;
    }
    try {
      var data = await window.OALPApi.balances();
      var rows = data.balances || [];
      if (!rows.length) {
        list.innerHTML = '<p class="empty">No balances.</p>';
        return;
      }
      list.innerHTML = '';
      rows.forEach(function (b) {
        var row = document.createElement('div');
        row.className = 'bal-row';
        row.innerHTML = '<span class="asset"></span><span class="avail"></span><span class="total"></span>';
        row.querySelector('.asset').textContent = b.asset;
        row.querySelector('.avail').textContent = trim(b.available);
        row.querySelector('.total').textContent = trim(b.balance) + ' · rsv ' + trim(b.reserved);
        row.title = b.asset + ' balance ' + b.balance + ' reserved ' + b.reserved;
        list.appendChild(row);
      });
    } catch (e) {
      list.innerHTML = '<p class="empty">' + e.message + '</p>';
    }
  }

  // ------------------------------------------------------------------
  // Wallet view: balances, transfer history (deposits + withdrawals),
  // withdrawal requests and TOTP enrollment — the full user lifecycle
  // (deposit → trade → hold → withdraw) surfaced in the UI (FR-W).
  // ------------------------------------------------------------------
  function initWallet() {
    if (state.walletInit) return;
    state.walletInit = true;

    $('#wd-open').addEventListener('click', function () {
      var s = window.OALPApi.session;
      if (!s.token) {
        $('#login-modal').showModal();
        $('#login-user').focus();
        return;
      }
      openWithdrawDialog();
    });
    $('#wd-cancel').addEventListener('click', function () {
      $('#wd-modal').close();
    });

    $('#wd-form').addEventListener('submit', async function (ev) {
      ev.preventDefault();
      var msg = $('#wd-msg');
      msg.textContent = '';
      msg.className = 'form-msg';
      var asset = $('#wd-asset').value;
      var amount = $('#wd-amount').value.trim();
      var dest = $('#wd-dest').value.trim();
      var memo = $('#wd-memo').value.trim();
      var totp = $('#wd-totp').value.trim();
      if (!/^\d+(\.\d+)?$/.test(amount)) {
        wdError('amount must be a plain decimal, e.g. 12.5000000');
        return;
      }
      if (!/^G[A-Z2-7]{55}$/.test(dest)) {
        wdError('destination must be a Stellar public key (starts with G, 56 chars)');
        return;
      }
      if (!/^\d{6,8}$/.test(totp)) {
        wdError('2FA code must be 6 digits');
        return;
      }
      var submit = $('#wd-submit');
      submit.disabled = true;
      try {
        var res = await window.OALPApi.withdraw({
          asset: asset, amount: amount, destination: dest,
          memo: memo, totpCode: totp
        });
        var w = res && res.withdrawal ? res.withdrawal : null;
        msg.textContent = (res && res.duplicate ? 'Existing request returned (idempotent). ' : '') +
          (w ? ('Withdrawal ' + w.state + (w.approvals && w.approvals.length ?
            ' — approvals: ' + w.approvals.join(', ') : '') + '.') :
          'Withdrawal requested.');
        msg.className = 'form-msg ok';
        $('#wd-totp').value = '';
        loadWallet();
        setTimeout(function () { $('#wd-modal').close(); }, 1600);
      } catch (e) {
        wdError((e.code ? e.code + ': ' : '') + e.message);
      } finally {
        submit.disabled = false;
      }
      function wdError(text) {
        msg.textContent = text;
        msg.className = 'form-msg err';
      }
    });

    // TOTP enrollment dialog.
    $('#totp-open').addEventListener('click', function () {
      var s = window.OALPApi.session;
      if (!s.token) {
        $('#login-modal').showModal();
        $('#login-user').focus();
        return;
      }
      $('#totp-msg').textContent = '';
      $('#totp-msg').className = 'form-msg';
      $('#totp-uri').textContent = '';
      $('#totp-modal').showModal();
    });
    $('#totp-cancel').addEventListener('click', function () {
      $('#totp-modal').close();
    });
    $('#totp-form').addEventListener('submit', async function (ev) {
      ev.preventDefault();
      var msg = $('#totp-msg');
      msg.textContent = '';
      msg.className = 'form-msg';
      try {
        var res = await window.OALPApi.totpEnroll();
        $('#totp-uri').textContent = res.otpauth_uri || '';
        window.OALPApi.session.totpEnrolled = true;
        updateTotpHint();
        msg.textContent = 'Enrolled. Scan or type the URI into your authenticator now.';
        msg.className = 'form-msg ok';
      } catch (e) {
        msg.textContent = (e.code ? e.code + ': ' : '') + e.message;
        msg.className = 'form-msg err';
      }
    });
  }

  function openWithdrawDialog() {
    // Asset options come from live balances (only assets the account holds).
    var sel = $('#wd-asset');
    sel.innerHTML = '';
    var balances = state.walletBalances || [];
    balances.forEach(function (b) {
      var opt = document.createElement('option');
      opt.value = b.asset;
      opt.textContent = b.asset + ' · avail ' + trim(b.available);
      sel.appendChild(opt);
    });
    if (!sel.options.length) {
      var opt = document.createElement('option');
      opt.value = '';
      opt.textContent = 'no balances';
      sel.appendChild(opt);
    }
    $('#wd-amount').value = '';
    $('#wd-totp').value = '';
    updateWdEst();
    $('#wd-msg').textContent = '';
    $('#wd-msg').className = 'form-msg';
    $('#wd-modal').showModal();
    $('#wd-amount').focus();
  }

  function updateWdEst() {
    var est = $('#wd-est');
    var sel = $('#wd-asset');
    var b = (state.walletBalances || []).find(function (x) {
      return x.asset === (sel && sel.value);
    });
    est.textContent = b ? ('Available: ' + trim(b.available) + ' ' + b.asset) : '';
  }
  $('#wd-amount').addEventListener('input', updateWdEst);
  $('#wd-asset').addEventListener('change', updateWdEst);

  function updateTotpHint() {
    var hint = $('#totp-hint');
    if (!hint) return;
    var s = window.OALPApi.session;
    hint.textContent = s.token
      ? (s.totpEnrolled
        ? '2FA enrolled — TOTP codes unlock withdrawals and API keys.'
        : '2FA not enrolled — use the 2FA… button to enable it before withdrawing.')
      : '';
  }

  async function loadWallet() {
    initWallet();
    var s = window.OALPApi.session;
    var balEl = $('#w-balances');
    var tbody = document.querySelector('#w-transfers tbody');
    if (!s.token) {
      balEl.innerHTML = '<p class="empty">Sign in to view balances.</p>';
      tbody.innerHTML = '';
      var tr = document.createElement('tr');
      var td = document.createElement('td');
      td.colSpan = 7;
      td.className = 'empty';
      td.textContent = 'Sign in to view your deposits and withdrawals.';
      tr.appendChild(td);
      tbody.appendChild(tr);
      updateTotpHint();
      return;
    }
    // Balances (same source as the terminal panel, wallet context).
    try {
      var data = await window.OALPApi.balances();
      state.walletBalances = data.balances || [];
      balEl.innerHTML = '';
      if (!state.walletBalances.length) {
        balEl.innerHTML = '<p class="empty">No balances.</p>';
      }
      state.walletBalances.forEach(function (b) {
        var row = document.createElement('div');
        row.className = 'bal-row';
        row.innerHTML = '<span class="asset"></span><span class="avail"></span><span class="total"></span>';
        row.querySelector('.asset').textContent = b.asset;
        row.querySelector('.avail').textContent = trim(b.available);
        row.querySelector('.total').textContent = trim(b.balance) + ' · rsv ' + trim(b.reserved);
        balEl.appendChild(row);
      });
    } catch (e) {
      balEl.innerHTML = '<p class="empty">' + e.message + '</p>';
    }
    // Transfer history.
    try {
      var tr2 = await window.OALPApi.transfers();
      renderTransfers(tr2.deposits || [], tr2.withdrawals || []);
    } catch (e) {
      tbody.innerHTML = '';
      var trE = document.createElement('tr');
      var tdE = document.createElement('td');
      tdE.colSpan = 7;
      tdE.className = 'empty';
      tdE.textContent = 'Transfers unavailable: ' + e.message;
      trE.appendChild(tdE);
      tbody.appendChild(trE);
    }
    updateTotpHint();
    $('#w-updated').textContent = 'updated ' + new Date().toISOString().slice(11, 19) + 'Z';
  }

  function renderTransfers(deposits, withdrawals) {
    var tbody = document.querySelector('#w-transfers tbody');
    tbody.innerHTML = '';
    var rows = [];
    withdrawals.forEach(function (w) {
      rows.push({
        kind: 'withdrawal',
        asset: w.asset,
        amount: '-' + trim(w.amount),
        fee: trim(w.fee),
        dest: w.destination + (w.memo ? ' · memo ' + w.memo : ''),
        state: w.state,
        ts: w.created_at || ''
      });
    });
    deposits.forEach(function (d) {
      rows.push({
        kind: 'deposit',
        asset: d.asset,
        amount: '+' + trim(d.amount),
        fee: '—',
        dest: d.tx_hash ? ('tx ' + String(d.tx_hash).slice(0, 18) + '…') : '—',
        state: d.duplicate ? 'duplicate (ignored)' : 'credited',
        ts: d.ts || ''
      });
    });
    if (!rows.length) {
      var tr = document.createElement('tr');
      var td = document.createElement('td');
      td.colSpan = 7;
      td.className = 'empty';
      td.textContent = 'No transfers yet — deposits appear here once the onchain watcher confirms them.';
      tr.appendChild(td);
      tbody.appendChild(tr);
      return;
    }
    rows.sort(function (a, b) { return String(b.ts).localeCompare(String(a.ts)); });
    rows.forEach(function (r) {
      var tr = document.createElement('tr');
      var cells = [];
      var kind = document.createElement('span');
      kind.className = 'tag ' + (r.kind === 'deposit' ? 'ok' : '');
      kind.textContent = r.kind;
      cells.push(kind, r.asset, r.amount, r.fee, r.dest, stateCell(r.state), r.ts);
      cells.forEach(function (c) {
        var td = document.createElement('td');
        if (c instanceof Node) td.appendChild(c);
        else {
          td.textContent = c;
          if (c === r.amount) {
            td.style.color = r.kind === 'deposit' ? 'var(--buy)' : 'var(--sell)';
          }
        }
        tr.appendChild(td);
      });
      tbody.appendChild(tr);
    });
  }

  // ------------------------------------------------------------------
  // Transparency view (FR-D5: values from the live services)
  // ------------------------------------------------------------------
  async function loadTransparency() {
    try {
      var data = await window.OALPApi.transparency();
      var assets = await window.OALPApi.assets();
      fillTable('#t-listings', (assets.assets || []).map(function (a) {
        return [a.symbol, a.issuer ? a.issuer.slice(0, 12) + '…' : 'native', stateTag(a.lifecycle),
          a.supply, a.holder_count, flagsText(a)];
      }));
      fillTable('#t-volumes', Object.keys(data.volumes_24h_quote || {}).map(function (k) {
        return [k, data.volumes_24h_quote[k]];
      }));
      fillTable('#t-fees', (data.fee_schedules || []).map(function (f) {
        return [f.market, f.maker_bps, f.taker_bps];
      }));
      fillTable('#t-custody', (data.custody.assets || []).map(function (c) {
        return [c.asset, c.hot_liability, c.tracked, c.hot_ratio.toFixed(3)];
      }));
      var recon = await window.OALPApi.reconciliation();
      $('#t-recon').textContent = JSON.stringify(recon, null, 2);
    } catch (e) {
      $('#t-recon').textContent = 'Transparency data unavailable: ' + e.message;
    }
  }

  function stateTag(s) {
    var tag = document.createElement('span');
    tag.className = 'tag ' + (s === 'public' ? 'ok' : s === 'suspended' || s === 'delisted' ? 'err' : 'warn');
    tag.textContent = s;
    return tag;
  }

  function flagsText(a) {
    var flags = [];
    if (a.flags && a.flags.issuer_locked) flags.push('locked');
    if (a.flags && a.flags.auth_revocable) flags.push('revocable');
    if (a.flags && a.flags.auth_clawback) flags.push('clawback');
    return flags.join(',') || '—';
  }

  function fillTable(sel, rows) {
    var tbody = document.querySelector(sel + ' tbody');
    if (!tbody) return;
    tbody.innerHTML = '';
    (rows || []).forEach(function (r) {
      var tr = document.createElement('tr');
      r.forEach(function (cell) {
        var td = document.createElement('td');
        if (cell instanceof Node) td.appendChild(cell);
        else td.textContent = cell;
        tr.appendChild(td);
      });
      tbody.appendChild(tr);
    });
  }

  // ------------------------------------------------------------------
  // Admin console
  // ------------------------------------------------------------------
  var adminInitialised = false;
  function initAdmin() {
    if (adminInitialised) return;
    adminInitialised = true;
    // On-chain mode: the console form explains why sign-in needs a server
    // and which seeded role accounts exist (config/seed.json).
    var aHint = $('#admin-hint');
    if (aHint && window.OALPApi.mode === 'chain') {
      aHint.hidden = false;
      aHint.textContent = 'Administrator accounts live on the exchange server (none is ' +
        'connected — this browser is in on-chain data mode). Seeded roles once a server ' +
        'runs: listing1/listing2 (listing officers), compliance, treasury, ' +
        'root (superadmin) — passwords in README → Quickstart.';
    }
    $$('.admin-tabs .nav-btn').forEach(function (b) {
      b.addEventListener('click', function () {
        $$('.admin-tabs .nav-btn').forEach(function (x) { x.classList.remove('active'); });
        b.classList.add('active');
        var tab = b.getAttribute('data-atab');
        ['listings', 'ops', 'audit'].forEach(function (t) {
          var el = $('#atab-' + t);
          if (el) el.classList.toggle('hidden', t !== tab);
        });
        if (tab === 'audit') refreshAdminTables();
      });
    });
    $('#admin-login-form').addEventListener('submit', async function (ev) {
      ev.preventDefault();
      var msg = $('#admin-msg');
      try {
        var data = await window.OALPApi.adminLogin($('#admin-user').value.trim(), $('#admin-pass').value);
        $('#admin-pass').value = '';
        if (!data.role) {
          msg.textContent = 'This account has no console role.';
          msg.className = 'form-msg err';
          return;
        }
        refreshAdminIdentity();
        refreshAdminTables();
      } catch (e) {
        msg.textContent = e.message;
        msg.className = 'form-msg err';
      }
    });
    $('#listing-apply-form').addEventListener('submit', async function (ev) {
      ev.preventDefault();
      var msg = $('#la-msg');
      try {
        var res = await window.OALPApi.listingApply({
          code: $('#la-code').value.trim(),
          issuer: $('#la-issuer').value.trim(),
          home_domain: $('#la-domain').value.trim(),
          nonce: $('#la-nonce').value.trim(),
          signature: $('#la-signature').value.trim()
        });
        msg.textContent = 'Application submitted: listing ' + res.listing_id;
        msg.className = 'form-msg ok';
        refreshAdminTables();
      } catch (e) {
        msg.textContent = e.message;
        msg.className = 'form-msg err';
      }
    });
    $('#fee-form').addEventListener('submit', async function (ev) {
      ev.preventDefault();
      var msg = $('#fee-msg');
      try {
        var delay = Number($('#fee-delay').value) || 30;
        var res = await window.OALPApi.scheduleFee({
          market_id: $('#fee-market').value.trim(),
          maker_bps: Number($('#fee-maker').value) || 0,
          taker_bps: Number($('#fee-taker').value) || 0,
          activate_at: Date.now() + delay * 1000
        });
        msg.textContent = 'Scheduled: ' + res.activates_at;
        msg.className = 'form-msg ok';
      } catch (e) {
        msg.textContent = e.message;
        msg.className = 'form-msg err';
      }
    });
    $$('#killswitches button').forEach(function (b) {
      b.addEventListener('click', async function () {
        var sw = b.getAttribute('data-switch');
        var engaged = !b.classList.contains('engaged');
        try {
          await window.OALPApi.killSwitch(sw, engaged);
          b.classList.toggle('engaged', engaged);
          b.textContent = engaged ? releaseLabel(sw) : engageLabel(sw);
          $('#status-left').textContent = 'Kill switch ' + sw + ' ' + (engaged ? 'ENGAGED' : 'released');
        } catch (e) {
          $('#status-left').textContent = 'Kill switch failed: ' + e.message;
        }
      });
    });
  }

  function engageLabel(sw) {
    return { trade_global: 'Halt ALL trading', withdrawals: 'Gate withdrawals', onboarding: 'Freeze onboarding' }[sw];
  }
  function releaseLabel(sw) {
    return { trade_global: 'Resume trading', withdrawals: 'Open withdrawals', onboarding: 'Resume onboarding' }[sw];
  }

  function refreshAdminIdentity() {
    var s = window.OALPApi.session;
    var isAdmin = s.token && s.role;
    $('#admin-login').classList.toggle('hidden', !!isAdmin);
    $('#admin-panel').classList.toggle('hidden', !isAdmin);
    $('#admin-identity').textContent = s.username ? s.username + ' · ' + s.role : '';
  }

  async function refreshAdminTables() {
    var s = window.OALPApi.session;
    refreshAdminIdentity();
    if (!s.token || !s.role) return;
    try {
      var listings = await window.OALPApi.listings();
      var tbody = document.querySelector('#a-listings tbody');
      tbody.innerHTML = '';
      (listings.listings || []).forEach(function (l) {
        var tr = document.createElement('tr');
        var actions = [];
        if (l.state === 'applied') {
          actions.push(actionBtn('Verify', function () { return window.OALPApi.listingVerify(l.listing_id); }));
        }
        if (l.state === 'verified') {
          actions.push(actionBtn('Approve (dual control)', function () { return window.OALPApi.listingApprove(l.listing_id); }));
        }
        if (l.state === 'pilot') {
          actions.push(actionBtn('Set public', function () { return window.OALPApi.listingTier(l.listing_id, 'public'); }));
        }
        if (l.state === 'public' || l.state === 'pilot') {
          actions.push(actionBtn('Suspend', function () { return window.OALPApi.listingSuspend(l.listing_id); }));
        }
        var cells = [l.listing_id, l.code + ' / ' + (l.issuer || '').slice(0, 10) + '…', stateCell(l.state),
          l.verified_by || '—', l.approved_by || '—'];
        cells.forEach(function (c) {
          var td = document.createElement('td');
          if (c instanceof Node) td.appendChild(c); else td.textContent = c;
          tr.appendChild(td);
        });
        var td = document.createElement('td');
        actions.forEach(function (a) { td.appendChild(a); });
        tr.appendChild(td);
        tbody.appendChild(tr);
      });
    } catch (e) { /* role may not permit */ }

    try {
      var markets = await window.OALPApi.markets();
      var tbody = document.querySelector('#a-markets tbody');
      tbody.innerHTML = '';
      (markets.markets || []).forEach(function (m) {
        var tr = document.createElement('tr');
        [m.id, stateCell(m.status)].forEach(function (c) {
          var td = document.createElement('td');
          if (c instanceof Node) td.appendChild(c); else td.textContent = c;
          tr.appendChild(td);
        });
        var td = document.createElement('td');
        if (m.status !== 'halted') {
          td.appendChild(actionBtn('Halt', function () { return window.OALPApi.marketStatus(m.id, 'halted'); }));
        } else {
          td.appendChild(actionBtn('Resume', function () { return window.OALPApi.marketStatus(m.id, 'open'); }));
        }
        tr.appendChild(td);
        tbody.appendChild(tr);
      });
    } catch (e) { /* ignore */ }

    try {
      var withdrawals = await window.OALPApi.withdrawals();
      var tbody = document.querySelector('#a-withdrawals tbody');
      tbody.innerHTML = '';
      (withdrawals.withdrawals || []).forEach(function (w) {
        var tr = document.createElement('tr');
        [w.withdrawal_id, w.account_id, w.asset, w.amount, stateCell(w.state), (w.approvals || []).join(', ')].forEach(function (c) {
          var td = document.createElement('td');
          if (c instanceof Node) td.appendChild(c); else td.textContent = c;
          tr.appendChild(td);
        });
        var td = document.createElement('td');
        if (w.state === 'awaiting_approval' || (w.state === 'approved' && (w.approvals || []).length < 2)) {
          td.appendChild(actionBtn('Approve', function () { return window.OALPApi.withdrawalApprove(w.withdrawal_id); }));
        } else {
          td.textContent = '—';
        }
        tr.appendChild(td);
        tbody.appendChild(tr);
      });
    } catch (e) { /* treasury only */ }

    try {
      var audit = await window.OALPApi.audit();
      var tbody = document.querySelector('#a-audit tbody');
      tbody.innerHTML = '';
      (audit.audit || []).slice(0, 80).forEach(function (a) {
        var tr = document.createElement('tr');
        var detail = '';
        if (a.after) detail = JSON.stringify(a.after);
        if (a.reason) detail += (detail ? ' · ' : '') + a.reason;
        [a.ts, a.actor, a.action, a.subject, detail].forEach(function (c) {
          var td = document.createElement('td');
          td.textContent = c;
          tr.appendChild(td);
        });
        tbody.appendChild(tr);
      });
    } catch (e) { /* ignore */ }
  }

  function stateCell(s) {
    var tag = document.createElement('span');
    tag.className = 'tag ' + (s === 'public' || s === 'open' || s === 'approved' || s === 'broadcast' ? 'ok' : s === 'halted' || s === 'delisted' || s === 'suspended' ? 'err' : 'warn');
    tag.textContent = s;
    return tag;
  }

  function actionBtn(label, fn) {
    var b = document.createElement('button');
    b.className = 'btn btn-ghost btn-sm';
    b.textContent = label;
    b.addEventListener('click', async function () {
      b.disabled = true;
      try {
        await fn();
        $('#status-left').textContent = label + ' done.';
      } catch (e) {
        $('#status-left').textContent = label + ' failed: ' + (e.code ? e.code + ' — ' : '') + e.message;
      } finally {
        b.disabled = false;
        refreshAdminTables();
      }
    });
    return b;
  }

  // ------------------------------------------------------------------
  // Boot
  // ------------------------------------------------------------------
  // In on-chain mode the sparse per-market history decides the starting
  // candle interval: climb the ladder until a chart is actually visible.
  var INTERVAL_LADDER = ['1m', '5m', '15m', '1h', '1d'];
  async function autoInterval() {
    for (var i = 0; i < INTERVAL_LADDER.length; i++) {
      var n = await loadCandles();
      if (n >= 8) return;
      var next = INTERVAL_LADDER[i + 1];
      if (!next) return;
      state.interval = next;
      $$('.iv-btn').forEach(function (b) {
        b.classList.toggle('active', b.getAttribute('data-interval') === next);
      });
    }
  }

  async function boot() {
    state.chart = new window.OALPChart($('#chart'));
    refreshSessionUi();
    setConn('connecting');

    // Resolve the data source first: platform server if one answers, live
    // on-chain data (public Horizon) otherwise. Never a blank terminal.
    await window.OALPApi.detect();
    refreshLoginHint();

    if (window.OALPApi.mode === 'chain') {
      // On-chain data mode: no server → no WS stream. Real books, trades,
      // candles and tickers arrive from Horizon on a poll; status reads
      // “on-chain”. Sign-in / trading keep their server-required error.
      try {
        await loadMarkets();
        setConn('chain');
        loadTrades();
        loadOrders();
        loadBalances();
        autoInterval();
        $('#status-left').textContent = 'Live on-chain data (Stellar). Connect a backend to trade.';
      } catch (e) {
        setConn('offline');
        $('#status-left').textContent = 'On-chain data unavailable: ' + e.message;
      }
      // Keep the tape and tickers fresh from the public API.
      setInterval(bootstrapTickers, 20000);
      setInterval(loadCandles, 60000);
      // If a backend appears later (user starts the server), switch to it.
      setInterval(async function () {
        var m = await window.OALPApi.detect();
        if (m === 'backend') {
          $('#status-left').textContent = 'Exchange server detected — reconnecting…';
          setTimeout(function () { location.reload(); }, 1200);
        }
      }, 60000);
      return;
    }

    try {
      await loadMarkets();
      connectStream();
      loadTrades();
      loadCandles();
      loadOrders();
      loadBalances();
      $('#status-left').textContent = 'Ready.';
    } catch (e) {
      setConn('offline');
      $('#status-left').textContent = 'API unavailable: ' + e.message;
    }
    // Periodic refresh of transparency/wallet when visible.
    setInterval(function () {
      if (state.view === 'transparency') loadTransparency();
      if (state.view === 'wallet' && window.OALPApi.session.token) loadWallet();
    }, 10000);
  }

  boot();
})();
