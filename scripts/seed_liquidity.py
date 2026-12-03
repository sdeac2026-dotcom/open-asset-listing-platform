#!/usr/bin/env python3
"""Seed liquidity + trades into a running OALP server via the public API,
then generate trade history so the tape and candles render.

Usage: python3 scripts/seed_liquidity.py [--url http://127.0.0.1:8080]
"""
import json
import sys
import time
import urllib.request

URL = "http://127.0.0.1:8080"
for a in sys.argv[1:]:
    if a == "--url" or a.startswith("--url="):
        URL = a.split("=", 1)[1] if "=" in a else sys.argv[sys.argv.index(a) + 1]

MARKET = "PESA/PUSD"
MID = 0.095


def req(method, path, body=None, token=None, idem=None):
    r = urllib.request.Request(URL + path, method=method)
    r.add_header("content-type", "application/json")
    if token:
        r.add_header("authorization", "Bearer " + token)
    if idem:
        r.add_header("idempotency-key", idem)
    data = json.dumps(body).encode() if body is not None else None
    try:
        with urllib.request.urlopen(r, data) as resp:
            return json.loads(resp.read() or b"{}")
    except urllib.error.HTTPError as e:
        print("HTTP", e.code, e.read().decode()[:200], "->", method, path)
        return None


def main():
    login = req("POST", "/v1/auth/login", {"username": "makerbot", "password": "maker-dev-pass"})
    if not login:
        sys.exit("login failed")
    token = login["session_token"]
    print("login ok:", login.get("username", login.get("account_id")))

    # Five levels each side, 500 PESA per level.
    placed = 0
    for i in range(1, 6):
        bp = f"{MID - i * 0.0005:.7f}"
        ap = f"{MID + i * 0.0005:.7f}"
        for side, price in (("buy", bp), ("sell", ap)):
            r = req("POST", "/v1/orders", {
                "market": MARKET, "side": side, "type": "limit",
                "tif": "gtc", "price": price, "qty": "500.0000000",
            }, token, f"seed-{side}-{i}")
            if r:
                placed += 1
    print("orders placed:", placed)

    # Cross the spread from a DIFFERENT account (trader): makerbot owns
    # every resting level, and self-trade prevention would cancel levels
    # instead of filling (no trades recorded). Crossings by trader create
    # real fills -> trades tape + candles.
    tlogin = req("POST", "/v1/auth/login",
                 {"username": "trader", "password": "trader-dev-pass"})
    ttoken = tlogin["session_token"] if tlogin else None
    fills = 0
    for i in range(1, 7):
        side = "buy" if i % 2 else "sell"
        price = f"{MID + 0.0015:.7f}" if side == "buy" else f"{MID - 0.0015:.7f}"
        r = req("POST", "/v1/orders", {
            "market": MARKET, "side": side, "type": "limit",
            "tif": "gtc", "price": price, "qty": "37.0000000",
        }, ttoken, f"seed-fill-{i}")
        if r:
            fills += 1
    print("marketable orders:", fills)

    # Re-quote the levels the crossings consumed: both sides must rest
    # again so the book, depth bars and spread render with live data.
    requoted = 0
    for i in range(1, 6):
        bp = f"{MID - i * 0.0005:.7f}"
        ap = f"{MID + i * 0.0005:.7f}"
        for side, price in (("buy", bp), ("sell", ap)):
            r = req("POST", "/v1/orders", {
                "market": MARKET, "side": side, "type": "limit",
                "tif": "gtc", "price": price, "qty": "500.0000000",
            }, token, f"seed-requote-{side}-{i}")
            if r:
                requoted += 1
    print("re-quoted levels:", requoted)

    d = req("GET", f"/v1/markets/{MARKET.replace('/', '%2F')}/depth?level=5")
    if d:
        print("depth: bids", len(d.get("bids", [])), "asks", len(d.get("asks", [])))
        print("best bid", d["bids"][0]["price"] if d.get("bids") else None,
              "best ask", d["asks"][0]["price"] if d.get("asks") else None)
    t = req("GET", f"/v1/markets/{MARKET.replace('/', '%2F')}/trades?limit=5")
    if t:
        print("trades recorded:", len(t.get("trades", [])))


if __name__ == "__main__":
    main()
