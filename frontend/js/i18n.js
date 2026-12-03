/** Externalized UI strings (NFR-11). English complete at launch; the table
 * is a plain object so additional locales drop in without code changes. */
(function () {
  'use strict';
  var strings = {
    en: {
      'nav.terminal': 'Terminal',
      'nav.transparency': 'Transparency',
      'nav.admin': 'Admin',
      'status.offline': 'offline',
      'status.connecting': 'connecting…',
      'status.live': 'live',
      'action.login': 'Sign in',
      'action.logout': 'Sign out',
      'action.cancel': 'Cancel',
      'action.cancelAll': 'Cancel all',
      'order.buy': 'Place buy order',
      'order.sell': 'Place sell order',
      'order.price': 'Price',
      'order.qty': 'Quantity',
      'order.est': 'Est. value',
      'order.placed': 'Order placed.',
      'order.rejected': 'Rejected: ',
      'book.spread': 'Spread',
      'chart.title': 'Price',
      'empty.orders': 'Sign in to trade.',
      'empty.balances': '—',
      'msg.loginRequired': 'Sign in to place orders.',
      'msg.networkError': 'Network error: ',
      'view.listings': 'Listings & lifecycle',
      'view.volume': '24h volume (quote)',
      'view.fees': 'Fee schedules',
      'view.recon': 'Reconciliation status',
      'view.custody': 'Custody structure'
    }
    // Additional locales (e.g. sw: { 'nav.terminal': 'Kituo', ... }) are
    // additive: keys fall back to English when absent (NFR-11 structure).
  };

  var locale = (navigator.language || 'en').slice(0, 2).toLowerCase();
  if (!strings[locale]) locale = 'en';

  window.OALPStrings = {
    locale: locale,
    t: function (key) {
      var table = strings[locale] || strings.en;
      return table[key] || strings.en[key] || key;
    }
  };
})();
