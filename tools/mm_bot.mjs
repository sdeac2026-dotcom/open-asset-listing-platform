#!/usr/bin/env node
/**
 * Reference market maker (dev/staging liquidity).
 *
 * IMPORTANT: this is a THIRD-PARTY client that uses only the public API,
 * exactly like any external market-making bot would (RFP §3.2: market
 * making is explicitly out of platform scope; the platform only
 * accommodates it through the public interface). It is a development
 * convenience for seeding order books — it is NOT part of the platform.
 *
 * Usage: node tools/mm_bot.mjs [--market PESA/XLM] [--spread 0.002]
 *        [--size 5] [--interval 5000] [--url http://127.0.0.1:8080]
 *        [--username makerbot] [--password maker-dev-pass]
 */

const args = process.argv.slice(2);
function opt(name, dflt) {
  const i = args.indexOf('--' + name);
  return i >= 0 && args[i + 1] ? args[i + 1] : dflt;
}

const URL = opt('url', 'http://127.0.0.1:8080');
const MARKET = opt('market', 'PESA/XLM');
const SPREAD = Number(opt('spread', '0.002'));   // 0.2% around mid
const SIZE = opt('size', '5.0000000');
const INTERVAL = Number(opt('interval', '5000'));
const USERNAME = opt('username', 'makerbot');
const PASSWORD = opt('password', 'maker-dev-pass');

let idemSeq = Date.now();
function idem() { return `mm-${++idemSeq}`; }

async function j(method, path, body, token) {
  const r = await fetch(URL + path, {
    method,
    headers: {
      'content-type': 'application/json',
      ...(token ? { authorization: 'Bearer ' + token } : {}),
    },
    body: body ? JSON.stringify(body) : undefined,
  });
  const data = await r.json().catch(() => null);
  if (!r.ok) throw new Error(`${method} ${path} -> ${r.status}: ${JSON.stringify(data)}`);
  return data;
}

async function main() {
  console.log(`[mm] login ${USERNAME} @ ${URL}`);
  const login = await j('POST', '/v1/auth/login', { username: USERNAME, password: PASSWORD });
  const token = login.session_token;
  console.log(`[mm] quoting ${MARKET}, spread ${(SPREAD * 100).toFixed(2)}%, size ${SIZE}`);

  // Establish the initial reference price from the last trade or a default.
  let mid = 0.095;

  for (;;) {
    try {
      const depth = await j('GET', `/v1/markets/${encodeURIComponent(MARKET)}/depth?level=5`);
      const bestBid = depth.bids[0] ? Number(depth.bids[0].price) : null;
      const bestAsk = depth.asks[0] ? Number(depth.asks[0].price) : null;
      const trades = await j('GET', `/v1/markets/${encodeURIComponent(MARKET)}/trades?limit=1`);
      if (trades.trades && trades.trades.length) {
        mid = Number(trades.trades[trades.trades.length - 1].price);
      } else if (bestBid && bestAsk) {
        mid = (bestBid + bestAsk) / 2;
      }

      // Cancel all previous quotes, then quote both sides.
      const orders = await j('GET', '/v1/orders?limit=500', null, token);
      for (const o of orders.orders || []) {
        if (o.status === 'open' || o.status === 'partially_filled') {
          await j('DELETE', `/v1/orders/${encodeURIComponent(o.market + '-' + o.order_id)}`, null, token);
        }
      }

      const bid = (mid * (1 - SPREAD / 2)).toFixed(7);
      const ask = (mid * (1 + SPREAD / 2)).toFixed(7);
      const t = 7; // tick alignment: round to 7 then to tick grid
      await j('POST', '/v1/orders', {
        market: MARKET, side: 'buy', type: 'limit', tif: 'gtc',
        price: bid, qty: SIZE, idem: idem(),
      }, token);
      await j('POST', '/v1/orders', {
        market: MARKET, side: 'sell', type: 'limit', tif: 'gtc',
        price: ask, qty: SIZE, idem: idem(),
      }, token);
      console.log(`[mm] quoted bid ${bid} / ask ${ask} (mid ${mid})`);
    } catch (e) {
      console.error(`[mm] ${e.message}`);
    }
    await new Promise(r => setTimeout(r, INTERVAL));
  }
}

main().catch(e => { console.error(e); process.exit(1); });
