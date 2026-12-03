/** Reconnecting WebSocket market data client (FR-D2 semantics):
 *  - subscribe/unsubscribe ops per channel
 *  - snapshot on book subscribe, sequenced deltas after
 *  - sequence-gap detection triggers automatic resubscribe
 *  - heartbeat watchdog (server pings every 15s; > 45s silence reconnects)
 */
(function () {
  'use strict';

  function WsClient() {
    this.ws = null;
    this.channels = new Set();
    this.handlers = {};
    this.lastSeq = {};
    this.watchdog = null;
    this.backoff = 500;
    this.closedByUser = false;
    this.onStatus = null;
  }

  WsClient.prototype.status = function (s) {
    if (this.onStatus) this.onStatus(s);
  };

  WsClient.prototype.connect = function (token) {
    var self = this;
    this.closedByUser = false;
    var proto = location.protocol === 'https:' ? 'wss:' : 'ws:';
    var url;
    var base = '';
    try {
      base = (window.OALPApi && typeof window.OALPApi.apiBase === 'function')
        ? window.OALPApi.apiBase() : '';
    } catch (e) { base = ''; }
    if (base) {
      // Separate hosting (e.g. GitHub Pages): derive the stream URL from the
      // configured backend base.
      var host = base.replace(/^https?:\/\//, '');
      var wsProto = base.indexOf('https://') === 0 ? 'wss://' :
                    base.indexOf('http://') === 0 ? 'ws://' : (proto + '//');
      url = wsProto + host + '/v1/stream';
    } else {
      // Same-origin (served by the platform server itself).
      url = proto + '//' + location.host + '/v1/stream';
    }
    this.status('connecting');
    var ws;
    try {
      ws = new WebSocket(url);
    } catch (e) {
      this.scheduleReconnect();
      return;
    }
    this.ws = ws;

    ws.onopen = function () {
      self.backoff = 500;
      self.status('live');
      self.armWatchdog();
      // Re-subscribe everything after a reconnect.
      self.channels.forEach(function (ch) { self.send({ op: 'subscribe', channel: ch }); });
    };

    ws.onmessage = function (ev) {
      self.armWatchdog();
      var msg;
      try { msg = JSON.parse(ev.data); } catch (e) { return; }
      if (msg.type === 'snapshot') {
        self.lastSeq[msg.channel] = msg.last_seq || 0;
        self.emit(msg.channel, msg);
        return;
      }
      if (msg.type === 'delta') {
        // Gap detection: a jump in last_seq means missed deltas.
        var prev = self.lastSeq[msg.channel];
        if (typeof prev === 'number' && typeof msg.last_seq === 'number') {
          if (msg.last_seq > prev + 1) {
            // Resync: resubscribe to pull a fresh snapshot.
            self.send({ op: 'unsubscribe', channel: msg.channel });
            self.send({ op: 'subscribe', channel: msg.channel });
          }
        }
        self.lastSeq[msg.channel] = msg.last_seq || prev || 0;
        self.emit(msg.channel, msg);
        return;
      }
      if (msg.channel) {
        self.emit(msg.channel, msg);
      } else if (msg.type === 'heartbeat') {
        // Watchdog already re-armed.
      }
    };

    ws.onclose = function () {
      self.status('offline');
      if (!self.closedByUser) self.scheduleReconnect();
    };
    ws.onerror = function () { /* onclose follows */ };
  };

  WsClient.prototype.armWatchdog = function () {
    var self = this;
    if (this.watchdog) clearTimeout(this.watchdog);
    this.watchdog = setTimeout(function () {
      // 45s of silence: force a reconnect.
      if (self.ws) { try { self.ws.close(); } catch (e) { /* ignore */ } }
    }, 45000);
  };

  WsClient.prototype.scheduleReconnect = function () {
    var self = this;
    if (this.reconnectTimer) return;
    this.reconnectTimer = setTimeout(function () {
      self.reconnectTimer = null;
      self.connect();
    }, this.backoff);
    this.backoff = Math.min(this.backoff * 2, 10000);
  };

  WsClient.prototype.send = function (obj) {
    if (this.ws && this.ws.readyState === WebSocket.OPEN) {
      this.ws.send(JSON.stringify(obj));
    }
  };

  WsClient.prototype.subscribe = function (channel) {
    this.channels.add(channel);
    this.send({ op: 'subscribe', channel: channel });
  };

  WsClient.prototype.unsubscribe = function (channel) {
    this.channels.delete(channel);
    this.send({ op: 'unsubscribe', channel: channel });
  };

  WsClient.prototype.on = function (channel, fn) {
    if (!this.handlers[channel]) this.handlers[channel] = [];
    this.handlers[channel].push(fn);
  };

  WsClient.prototype.emit = function (channel, msg) {
    var list = this.handlers[channel] || [];
    // Also allow prefix handlers: book.*, trades.*, ticker.*.
    var dot = channel.indexOf('.');
    if (dot > 0) {
      var prefix = channel.slice(0, dot + 1) + '*';
      (this.handlers[prefix] || []).forEach(function (fn) { fn(channel, msg); });
    }
    list.forEach(function (fn) { fn(channel, msg); });
  };

  WsClient.prototype.close = function () {
    this.closedByUser = true;
    if (this.watchdog) clearTimeout(this.watchdog);
    if (this.ws) { try { this.ws.close(); } catch (e) { /* ignore */ } }
  };

  window.OALPWs = WsClient;
})();
