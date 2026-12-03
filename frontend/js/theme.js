/** OALP theme controller — light, dark, and system-following themes.
 *
 *  Design contract:
 *   - The *resolved* theme lives on <html data-theme="light|dark">; the
 *     user's *preference* lives on <html data-theme-mode="system|light|dark">.
 *   - CSS keys every color off custom properties (css/app.css) so both
 *     themes are first-class; `color-scheme` is set so native controls
 *     (select menus, dialogs, scrollbars) match.
 *   - The preference persists in localStorage ("oalp_theme"). New visitors
 *     default to "system": light (white) surfaces unless the OS asks for
 *     dark, and dark remains one click away.
 *   - index.html sets data-theme inline before the stylesheet loads, so
 *     there is no flash of the wrong theme; this module owns the toggle
 *     button, the OS-preference listener, and the oalp:themechange event
 *     (chart + canvas re-render off it).
 *
 * Public API: window.OALPTheme = { mode(), theme(), set(mode), cycle() }
 */
(function () {
  'use strict';

  var KEY = 'oalp_theme';
  // Cycle order: from a fresh visit (system, resolving light for most
  // visitors) the first click switches to dark — a visible change — then
  // explicit light, then back to system.
  var ORDER = ['system', 'dark', 'light'];

  function storedMode() {
    try {
      var v = localStorage.getItem(KEY);
      return ORDER.indexOf(v) >= 0 ? v : null;
    } catch (e) { return null; }
  }

  function systemDark() {
    try { return window.matchMedia('(prefers-color-scheme: dark)').matches; }
    catch (e) { return false; }
  }

  function resolve(mode) {
    if (mode === 'dark') return 'dark';
    if (mode === 'light') return 'light';
    return systemDark() ? 'dark' : 'light';
  }

  function mode() { return storedMode() || 'system'; }
  function theme() { return resolve(mode()); }

  function apply() {
    var m = mode();
    var resolved = resolve(m);
    var root = document.documentElement;
    root.setAttribute('data-theme', resolved);
    root.setAttribute('data-theme-mode', m);
    document.dispatchEvent(new CustomEvent('oalp:themechange', {
      detail: { mode: m, theme: resolved }
    }));
    updateButton();
  }

  function set(m) {
    try {
      if (m === 'system') localStorage.removeItem(KEY);
      else localStorage.setItem(KEY, m);
    } catch (e) { /* storage unavailable: session-only */ }
    apply();
  }

  function cycle() {
    var next = ORDER[(ORDER.indexOf(mode()) + 1) % ORDER.length];
    set(next);
    return next;
  }

  // ---- toggle button (injected into the top bar) --------------------
  function iconSvg(kind) {
    // Zero-dependency icons: sun, moon, half-circle (auto/system).
    var sun = '<circle cx="12" cy="12" r="4.2"/><path d="M12 2.5v2.4M12 19.1v2.4M2.5 12h2.4M19.1 12h2.4M5 5l1.7 1.7M17.3 17.3L19 19M19 5l-1.7 1.7M6.7 17.3L5 19"/>';
    var moon = '<path d="M20.6 14.2A8.6 8.6 0 0 1 9.8 3.4a8.6 8.6 0 1 0 10.8 10.8z"/>';
    var auto = '<circle cx="12" cy="12" r="8.6"/><path d="M12 3.4a8.6 8.6 0 0 1 0 17.2z" fill="currentColor" stroke="none"/>';
    return '<svg viewBox="0 0 24 24" width="15" height="15" fill="none" ' +
      'stroke="currentColor" stroke-width="1.8" stroke-linecap="round" ' +
      'stroke-linejoin="round" aria-hidden="true">' + (kind === 'light' ? sun : kind === 'dark' ? moon : auto) + '</svg>';
  }

  function label(m, resolved) {
    var base = { system: 'Theme: system', light: 'Theme: light', dark: 'Theme: dark' }[m];
    if (m === 'system') base += ' (' + resolved + ')';
    return base;
  }

  function updateButton() {
    var btn = document.getElementById('theme-btn');
    if (!btn) return;
    var m = mode();
    var resolved = resolve(m);
    btn.innerHTML = iconSvg(m === 'system' ? 'system' : m);
    btn.setAttribute('title', label(m, resolved));
    btn.setAttribute('aria-label', label(m, resolved) + ' — click to change');
  }

  function mountButton() {
    var btn = document.createElement('button');
    btn.id = 'theme-btn';
    btn.type = 'button';
    btn.className = 'btn btn-ghost btn-sm theme-btn';
    btn.addEventListener('click', function () { cycle(); });
    var anchor = document.getElementById('api-btn');
    if (anchor && anchor.parentNode) {
      anchor.parentNode.insertBefore(btn, anchor);
    } else {
      var right = document.querySelector('.topbar-right');
      if (right) right.appendChild(btn);
    }
    updateButton();
  }

  // ---- OS preference tracking while in "system" mode ------------------
  function watchSystem() {
    try {
      var mq = window.matchMedia('(prefers-color-scheme: dark)');
      var onChange = function () { if (mode() === 'system') apply(); };
      if (mq.addEventListener) mq.addEventListener('change', onChange);
      else if (mq.addListener) mq.addListener(onChange); // very old engines
    } catch (e) { /* no media query support: static light */ }
  }

  function init() {
    mountButton();
    watchSystem();
    apply(); // normalize attributes + button state after the head bootstrap
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }

  window.OALPTheme = {
    mode: mode,
    theme: theme,
    set: set,
    cycle: cycle,
    onChange: function (cb) {
      if (typeof cb === 'function') {
        document.addEventListener('oalp:themechange', function (e) { cb(e.detail); });
      }
    }
  };
})();
