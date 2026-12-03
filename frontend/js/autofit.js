/**
 * OALP autofit — screen-size detection and automatic layout fitting.
 *
 * Responsibilities:
 *  - Detect viewport metrics (width, height, orientation, DPR, touch).
 *  - Classify the device into a layout mode: mobile | tablet | laptop |
 *    desktop | ultrawide (breakpoints below).
 *  - Apply the mode to <html data-layout="..."> and drive CSS custom
 *    properties (--ui-scale, --touch-min) so the whole UI re-flows and
 *    re-scales without page reloads.
 *  - Listen to resize (debounced), orientationchange, visualViewport
 *    changes (mobile keyboards) and prefers-* media queries.
 *  - Dispatch `oalp:layoutchange` events with the new mode so panels
 *    (chart, book) can re-render at the correct size.
 *
 * Public API: window.OALPAutofit = { mode(), metrics(), onChange(cb) }
 */
(function () {
  'use strict';

  var LayoutBreaks = {
    mobile: 640,    // below 640px: single column + bottom tabs
    tablet: 1024,   // below 1024px: two columns
    laptop: 1440,   // below 1440px: three columns, tightened
    desktop: 2200,  // below 2200px: standard three-column terminal
    ultrawide: Infinity
  };

  var state = {
    mode: 'desktop',
    width: 0,
    height: 0,
    dpr: 1,
    touch: false,
    orientation: 'landscape',
    compactHeight: false
  };

  var listeners = [];

  function clamp(v, lo, hi) { return Math.max(lo, Math.min(hi, v)); }

  function detectTouch() {
    var hasTouch = ('ontouchstart' in window) ||
      (navigator.maxTouchPoints || 0) > 0 ||
      (navigator.msMaxTouchPoints || 0) > 0;
    // Hybrids: only treat as touch-primary when the pointer is coarse.
    var coarse = false;
    try { coarse = window.matchMedia('(pointer: coarse)').matches; } catch (e) { /* no-op */ }
    return hasTouch && coarse;
  }

  function computeMetrics() {
    var vv = window.visualViewport || null;
    state.width = vv ? Math.round(vv.width) : window.innerWidth;
    state.height = vv ? Math.round(vv.height) : window.innerHeight;
    state.dpr = clamp(window.devicePixelRatio || 1, 1, 3);
    state.touch = detectTouch();
    state.orientation = state.width >= state.height ? 'landscape' : 'portrait';
    // Compact height: short landscape phones / split view.
    state.compactHeight = state.height < 520 && state.width < 1024;
  }

  function classify() {
    var w = state.width;
    var mode;
    if (w < LayoutBreaks.mobile) mode = 'mobile';
    else if (w < LayoutBreaks.tablet) mode = 'tablet';
    else if (w < LayoutBreaks.laptop) mode = 'laptop';
    else if (w < LayoutBreaks.desktop) mode = 'desktop';
    else mode = 'ultrawide';
    // A short tablet (landscape phone-class) behaves like mobile.
    if (mode === 'tablet' && state.compactHeight) mode = 'mobile';
    return mode;
  }

  function uiScale(mode) {
    // Typographic scale: fluid between breakpoints, clamped.
    var w = state.width;
    var base;
    switch (mode) {
      case 'mobile': base = 0.92; break;
      case 'tablet': base = 0.96; break;
      case 'laptop': base = 1.0; break;
      case 'desktop': base = 1.04; break;
      default: base = 1.1; break;
    }
    // Small adjustments for very small or very large widths.
    var adjust = clamp((w - 1280) / 8000, -0.05, 0.08);
    return clamp(base + adjust, 0.85, 1.2);
  }

  function apply() {
    computeMetrics();
    var mode = classify();
    var changed = mode !== state.mode;
    state.mode = mode;

    var root = document.documentElement;
    root.setAttribute('data-layout', mode);
    root.setAttribute('data-touch', state.touch ? 'true' : 'false');
    root.setAttribute('data-orientation', state.orientation);

    var scale = uiScale(mode);
    root.style.setProperty('--ui-scale', String(scale));
    // Touch minimum target size (WCAG 2.1 AA / platform NFR-12).
    root.style.setProperty('--touch-min', state.touch ? '44px' : '40px');

    // Meta viewport refinement: disable user zoom on touch-primary
    // devices only when the platform is the interaction surface (chart
    // pinch zoom is implemented in-app).
    var vp = document.querySelector('meta[name="viewport"]');
    if (vp && state.touch) {
      vp.setAttribute('content', 'width=device-width, initial-scale=1.0, viewport-fit=cover');
    }

    if (changed || listeners.length) {
      document.dispatchEvent(new CustomEvent('oalp:layoutchange', {
        detail: { mode: mode, width: state.width, height: state.height, dpr: state.dpr }
      }));
    }
    if (changed) {
      // Panel tab activation when switching to/from mobile.
      activateDefaultPanel(mode);
    }
    return mode;
  }

  function activateDefaultPanel(mode) {
    if (mode !== 'mobile') return;
    var tabs = document.querySelectorAll('.mobile-tabs .tab');
    var panels = document.querySelectorAll('.terminal-grid .panel');
    var anyActive = false;
    panels.forEach(function (p) { if (p.classList.contains('active')) anyActive = true; });
    if (!anyActive && tabs.length) {
      var target = tabs[0].getAttribute('data-panel');
      panels.forEach(function (p) {
        p.classList.toggle('active', p.classList.contains(target));
      });
      tabs[0].classList.add('active');
    }
  }

  var resizeTimer = null;
  function onResize() {
    if (resizeTimer) clearTimeout(resizeTimer);
    resizeTimer = setTimeout(function () {
      resizeTimer = null;
      apply();
    }, 120);
  }

  function init() {
    apply();
    window.addEventListener('resize', onResize, { passive: true });
    window.addEventListener('orientationchange', function () {
      // orientationchange fires before layout settles; re-apply twice.
      apply();
      setTimeout(apply, 250);
    }, { passive: true });
    if (window.visualViewport) {
      window.visualViewport.addEventListener('resize', onResize, { passive: true });
    }
    // React to user preference changes (e.g., contrast, reduced motion).
    try {
      window.matchMedia('(pointer: coarse)').addEventListener('change', onResize);
      window.matchMedia('(orientation: portrait)').addEventListener('change', onResize);
    } catch (e) { /* older browsers: resize covers it */ }

    // Mobile tab wiring.
    document.addEventListener('click', function (ev) {
      var btn = ev.target.closest('.mobile-tabs .tab');
      if (!btn) return;
      var target = btn.getAttribute('data-panel');
      document.querySelectorAll('.terminal-grid .panel').forEach(function (p) {
        p.classList.toggle('active', p.classList.contains(target));
      });
      document.querySelectorAll('.mobile-tabs .tab').forEach(function (t) {
        t.classList.toggle('active', t === btn);
      });
      // Let the chart re-render at the newly visible size.
      document.dispatchEvent(new CustomEvent('oalp:panelshown', { detail: { panel: target } }));
    });
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }

  window.OALPAutofit = {
    mode: function () { return state.mode; },
    metrics: function () {
      return {
        width: state.width,
        height: state.height,
        dpr: state.dpr,
        touch: state.touch,
        orientation: state.orientation,
        compactHeight: state.compactHeight
      };
    },
    refresh: apply,
    onChange: function (cb) {
      if (typeof cb === 'function') {
        listeners.push(cb);
        document.addEventListener('oalp:layoutchange', function (e) { cb(e.detail); });
      }
    }
  };
})();
