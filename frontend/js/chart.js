/** Canvas candlestick chart: DPR-aware, layout-change aware, live updates
 * (from the trades stream), crosshair readout, theme-aware palette read
 * from CSS custom properties at draw time (so light/dark both render
 * correctly and switching themes repaints instantly). Zero dependencies. */
(function () {
  'use strict';

  function CandleChart(canvas) {
    this.canvas = canvas;
    this.ctx = canvas.getContext('2d');
    this.candles = [];
    this.crosshair = null;
    this.layoutMode = 'desktop';
    this.padRight = 70;

    var self = this;
    canvas.addEventListener('mousemove', function (ev) {
      var rect = canvas.getBoundingClientRect();
      self.crosshair = { x: ev.clientX - rect.left, y: ev.clientY - rect.top };
      self.draw();
    });
    canvas.addEventListener('mouseleave', function () {
      self.crosshair = null;
      self.draw();
    });
    canvas.addEventListener('touchstart', function (ev) {
      if (ev.touches.length === 1) {
        var rect = canvas.getBoundingClientRect();
        self.crosshair = { x: ev.touches[0].clientX - rect.left, y: ev.touches[0].clientY - rect.top };
        self.draw();
      }
    }, { passive: true });

    if (window.OALPAutofit) {
      window.OALPAutofit.onChange(function () { self.resize(); });
      document.addEventListener('oalp:panelshown', function () {
        // The chart panel became visible after a mobile tab switch.
        setTimeout(function () { self.resize(); }, 30);
      });
    }
    // Repaint with the new palette whenever the theme changes.
    if (window.OALPTheme) {
      window.OALPTheme.onChange(function () { self.draw(); });
    }
    window.addEventListener('resize', function () { self.resize(); });
  }

  CandleChart.prototype.setCandles = function (candles) {
    this.candles = candles || [];
    this.resize();
  };

  CandleChart.prototype.resize = function () {
    var parent = this.canvas.parentElement;
    if (!parent) return;
    var rect = parent.getBoundingClientRect();
    if (rect.width < 10 || rect.height < 10) return; // hidden panel
    var dpr = window.devicePixelRatio || 1;
    this.canvas.width = Math.round(rect.width * dpr);
    this.canvas.height = Math.round(rect.height * dpr);
    this.canvas.style.width = rect.width + 'px';
    this.canvas.style.height = rect.height + 'px';
    this.dpr = dpr;
    this.w = rect.width;
    this.h = rect.height;
    this.draw();
  };

  CandleChart.prototype.draw = function () {
    var ctx = this.ctx;
    var w = this.w, h = this.h;
    if (!w || !h) return;
    ctx.setTransform(this.dpr, 0, 0, this.dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);

    // Palette lives in CSS custom properties (css/app.css) and is read at
    // draw time so the canvas always matches the active theme.
    var css = getComputedStyle(document.documentElement);
    function tok(name, fallback) {
      var v = css.getPropertyValue(name);
      return (typeof v === 'string' && v.trim()) ? v.trim() : fallback;
    }
    var up = tok('--buy', '#2ebd85');
    var down = tok('--sell', '#f6465d');
    var grid = tok('--chart-grid', 'rgba(150,156,171,0.10)');
    var axis = tok('--chart-axis', 'rgba(150,156,171,0.75)');
    var lastLine = tok('--chart-last-line', 'rgba(76,141,255,0.55)');
    var accent = tok('--accent', '#4c8dff');
    var readoutBg = tok('--chart-readout-bg', '#232834');
    var readoutText = tok('--chart-readout-text', '#edeef2');
    var readoutBorder = tok('--chart-readout-border', 'rgba(150,156,171,0.5)');
    var crosshair = tok('--chart-crosshair', 'rgba(237,238,242,0.30)');
    var priceX = w - this.padRight + 6;

    if (!this.candles.length) {
      ctx.fillStyle = axis;
      ctx.font = '12px ' + getComputedStyle(document.body).fontFamily;
      ctx.fillText('No trades yet — market data will appear here.', 16, h / 2);
      return;
    }

    var pad = { top: 12, bottom: 26 };
    var plotW = w - this.padRight - 8;
    var plotH = h - pad.top - pad.bottom;

    var min = Infinity, max = -Infinity;
    this.candles.forEach(function (c) {
      if (c.low !== null && c.low < min) min = c.low;
      if (c.high !== null && c.high > max) max = c.high;
    });
    if (!isFinite(min) || !isFinite(max)) return;
    if (min === max) { min -= min * 0.001 || 0.001; max += max * 0.001 || 0.001; }
    // Vertical breathing room: candles never touch the plot edges, even
    // for a tight range or a single data point.
    var span = max - min;
    var padPct = Math.max(0.04, (span / (Math.abs(max) || 1)) * 0.35);
    var padAmt = span * padPct;
    min -= padAmt;
    max += padAmt;
    var range = max - min;

    var yFor = function (p) {
      return pad.top + plotH * (1 - (p - min) / range);
    };

    // Horizontal gridlines + price axis (5 levels).
    ctx.strokeStyle = grid;
    ctx.fillStyle = axis;
    ctx.lineWidth = 1;
    ctx.font = '10px ' + getComputedStyle(document.body).fontFamily;
    for (var i = 0; i <= 5; i++) {
      var p = min + (range * i) / 5;
      var y = Math.round(yFor(p)) + 0.5;
      ctx.beginPath();
      ctx.moveTo(0, y);
      ctx.lineTo(plotW + 8, y);
      ctx.stroke();
      ctx.fillText(p.toFixed(7), priceX, y + 3);
    }

    // Candles. Sparse history (a handful of buckets) must NOT stretch
    // into giant blocks: slot width is capped so bodies keep a normal,
    // readable size. The series is anchored to the RIGHT edge — the live
    // price sits at the right and unfilled history grows to the left,
    // exactly like production terminals.
    var n = this.candles.length;
    var slot = Math.min(plotW / n, 16);
    var bodyW = Math.max(2, Math.floor(slot * 0.62));
    var self = this;
    this.candles.forEach(function (c, idx) {
      var x = plotW - (n - idx) * slot + slot / 2;
      if (x < bodyW / 2) x = bodyW / 2;
      var open = c.open, close = c.close;
      if (open === null || close === null) return;
      var color = close >= open ? up : down;
      ctx.strokeStyle = color;
      ctx.fillStyle = color;
      // Wick.
      var yHigh = yFor(c.high !== null ? c.high : close);
      var yLow = yFor(c.low !== null ? c.low : close);
      ctx.beginPath();
      ctx.moveTo(Math.round(x) + 0.5, yHigh);
      ctx.lineTo(Math.round(x) + 0.5, yLow);
      ctx.stroke();
      // Body.
      var yOpen = yFor(open);
      var yClose = yFor(close);
      var top = Math.min(yOpen, yClose);
      var bh = Math.max(1, Math.abs(yClose - yOpen));
      ctx.globalAlpha = 0.9;
      ctx.fillRect(Math.round(x - bodyW / 2), top, bodyW, bh);
      ctx.globalAlpha = 1.0;
    });

    // Last price line.
    var last = this.candles[this.candles.length - 1].close;
    if (last !== null) {
      var y = yFor(last);
      ctx.setLineDash([4, 3]);
      ctx.strokeStyle = lastLine;
      ctx.beginPath();
      ctx.moveTo(0, y);
      ctx.lineTo(plotW + 8, y);
      ctx.stroke();
      ctx.setLineDash([]);
      ctx.fillStyle = accent;
      ctx.fillRect(priceX - 2, y - 8, 58, 16);
      ctx.fillStyle = '#fff';
      ctx.fillText(last.toFixed(7), priceX + 2, y + 3);
    }

    // Crosshair.
    if (this.crosshair && this.crosshair.x < plotW + 8) {
      var cx = this.crosshair.x, cy = this.crosshair.y;
      ctx.setLineDash([3, 3]);
      ctx.strokeStyle = crosshair;
      ctx.beginPath();
      ctx.moveTo(cx + 0.5, pad.top);
      ctx.lineTo(cx + 0.5, pad.top + plotH);
      ctx.moveTo(0, cy + 0.5);
      ctx.lineTo(plotW + 8, cy + 0.5);
      ctx.stroke();
      ctx.setLineDash([]);
      var priceAt = min + range * (1 - (cy - pad.top) / plotH);
      ctx.fillStyle = readoutBg;
      ctx.fillRect(priceX - 2, cy - 8, 58, 16);
      ctx.strokeStyle = readoutBorder;
      ctx.strokeRect(priceX - 2, cy - 8, 58, 16);
      ctx.fillStyle = readoutText;
      ctx.fillText(priceAt.toFixed(7), priceX + 2, cy + 3);
      // Candle readout.
      var idx = Math.min(n - 1, Math.max(0,
        n - 1 - Math.floor((plotW - cx) / slot)));
      var c = this.candles[idx];
      var label = 'O ' + fmt(c.open) + '  H ' + fmt(c.high) + '  L ' + fmt(c.low) + '  C ' + fmt(c.close) + '  V ' + c.volume;
      ctx.fillStyle = readoutBg;
      var tw = ctx.measureText(label).width + 12;
      ctx.fillRect(8, pad.top, tw, 18);
      ctx.strokeStyle = readoutBorder;
      ctx.strokeRect(8, pad.top, tw, 18);
      ctx.fillStyle = readoutText;
      ctx.fillText(label, 14, pad.top + 13);
    }

    function fmt(v) { return v === null || v === undefined ? '—' : Number(v).toFixed(5); }
  };

  window.OALPChart = CandleChart;
})();
