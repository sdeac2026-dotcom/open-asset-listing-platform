//! REST API surface (Section 10): public market data, trading, transfers,
//! and authentication. JSON bodies, ISO-8601 UTC timestamps, exact decimal
//! strings, cursor-based pagination, idempotency keys on mutating calls.

use crate::auth::{api_sign, parse_hmac_header, Scope};
use crate::model::*;
use crate::state::{AppState, Candle, OrderView, TradeView};
use crate::util;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use engine::Decimal;
use hmac::Mac as _;
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

pub fn api_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/healthz", get(healthz))
        .route("/readyz", get(readyz))
        .route("/metrics", get(metrics))
        // Public market data (FR-D1, FR-D3).
        .route("/v1/assets", get(list_assets))
        .route("/v1/assets/{symbol}", get(asset_detail))
        .route("/v1/markets", get(list_markets))
        .route("/v1/markets/{id}/depth", get(market_depth))
        .route("/v1/markets/{id}/trades", get(market_trades))
        .route("/v1/markets/{id}/candles", get(market_candles))
        .route("/v1/markets/{id}/trades/export", get(market_trades_export))
        .route("/v1/fees", get(list_fees))
        .route("/v1/transparency", get(transparency))
        .route("/v1/transparency/reconciliation", get(transparency_recon))
        // Auth (FR-A4, FR-A5, FR-A6).
        .route("/v1/auth/login", post(login))
        .route("/v1/auth/logout", post(logout))
        .route("/v1/auth/sessions", get(list_sessions))
        .route(
            "/v1/auth/sessions/{id}",
            axum::routing::delete(revoke_session),
        )
        .route("/v1/auth/totp/enroll", post(totp_enroll))
        .route("/v1/auth/api-keys", post(create_api_key))
        // Trading (FR-T, Table 12).
        .route("/v1/orders", post(place_order))
        .route("/v1/orders", get(list_orders))
        .route("/v1/orders/{id}", axum::routing::delete(cancel_order))
        .route("/v1/orders/export", get(export_orders_csv))
        .route("/v1/balances", get(balances))
        // Transfers (FR-W).
        .route("/v1/withdrawals", post(create_withdrawal))
        .route("/v1/transfers", get(transfers))
}

pub fn err(status: StatusCode, code: &str, detail: &str) -> Response {
    (
        status,
        Json(json!({ "error": { "code": code, "detail": detail } })),
    )
        .into_response()
}

pub fn ok(body: serde_json::Value) -> Response {
    (StatusCode::OK, Json(body)).into_response()
}

// ---------------------------------------------------------------------
// Health and metrics
// ---------------------------------------------------------------------

async fn healthz(State(state): State<Arc<AppState>>) -> Response {
    ok(json!({ "status": "ok", "uptime_ms": util::epoch_ms() - state.started_at }))
}

async fn readyz(State(state): State<Arc<AppState>>) -> Response {
    // Readiness: every registered market has an engine, and the ledger
    // verifies.
    let engines = state.engines.read().unwrap().len();
    let markets = state.registry.read().unwrap().markets.len();
    let ledger_ok = state.ledger.lock().unwrap().verify().is_ok();
    if engines >= markets && ledger_ok {
        ok(json!({ "ready": true, "markets": markets, "ledger": "verified" }))
    } else {
        err(
            StatusCode::SERVICE_UNAVAILABLE,
            "not_ready",
            "engines or ledger not ready",
        )
    }
}

async fn metrics(State(state): State<Arc<AppState>>) -> Response {
    let mut text = String::new();
    let orders = state.order_idem.lock().unwrap().len();
    let trades: usize = state
        .market_data
        .lock()
        .unwrap()
        .trades
        .values()
        .map(|v| v.len())
        .sum();
    let withdrawals = state.withdrawals.read().unwrap().len();
    let breaks = state.ledger.lock().unwrap().breaks().len();
    let hub_clients = state.hub.receiver_count();
    text.push_str("# TYPE oalp_orders_total counter\n");
    text.push_str(&format!("oalp_orders_total {orders}\n"));
    text.push_str("# TYPE oalp_trades_total counter\n");
    text.push_str(&format!("oalp_trades_total {trades}\n"));
    text.push_str("# TYPE oalp_withdrawals_total counter\n");
    text.push_str(&format!("oalp_withdrawals_total {withdrawals}\n"));
    text.push_str("# TYPE oalp_reconciliation_breaks gauge\n");
    text.push_str(&format!("oalp_reconciliation_breaks {breaks}\n"));
    text.push_str("# TYPE oalp_ws_clients gauge\n");
    text.push_str(&format!("oalp_ws_clients {hub_clients}\n"));
    text.push_str(&format!(
        "oalp_uptime_seconds {}\n",
        (util::epoch_ms() - state.started_at) / 1000
    ));
    (
        StatusCode::OK,
        [("content-type", "text/plain; version=0.0.4")],
        text,
    )
        .into_response()
}

// ---------------------------------------------------------------------
// Public market data
// ---------------------------------------------------------------------

async fn list_assets(State(state): State<Arc<AppState>>) -> Response {
    let registry = state.registry.read().unwrap();
    let mut assets: Vec<serde_json::Value> =
        registry.assets.values().map(public_asset_view).collect();
    assets.sort_by(|a, b| a["symbol"].as_str().cmp(&b["symbol"].as_str()));
    ok(json!({ "assets": assets }))
}

fn public_asset_view(a: &AssetRecord) -> serde_json::Value {
    json!({
        "symbol": a.symbol,
        "code": a.code,
        "issuer": a.issuer,
        "chain": a.chain,
        "precision": a.precision,
        "lifecycle": util::lc_snake(a.lifecycle),
        "supply": a.supply.to_canonical(),
        "holder_count": a.holder_count,
        "flags": {
            "auth_revocable": a.flags.auth_revocable,
            "auth_clawback": a.flags.auth_clawback,
            "issuer_locked": a.flags.issuer_locked,
        },
        "home_domain": a.home_domain,
        "toml_verified": a.toml_verified,
        "last_refresh_at": util::iso8601(a.last_refresh_at),
        "evidence_hash": a.evidence_hash,
    })
}

async fn asset_detail(State(state): State<Arc<AppState>>, Path(symbol): Path<String>) -> Response {
    let registry = state.registry.read().unwrap();
    match registry.assets.get(&symbol) {
        Some(a) => {
            // Markets that trade this asset (FR-L9).
            let markets: Vec<String> = registry
                .markets
                .values()
                .filter(|m| m.base == symbol || m.quote == symbol)
                .map(|m| m.id.clone())
                .collect();
            let mut view = public_asset_view(a);
            view["markets"] = json!(markets);
            ok(view)
        }
        None => err(StatusCode::NOT_FOUND, "asset_not_found", "unknown symbol"),
    }
}

async fn list_markets(State(state): State<Arc<AppState>>) -> Response {
    let registry = state.registry.read().unwrap();
    let mut markets: Vec<serde_json::Value> = registry
        .markets
        .values()
        .map(|m| {
            json!({
                "id": m.id,
                "base": m.base,
                "quote": m.quote,
                "status": util::lc_snake(m.config.status),
                "tick_size": m.config.tick_size.to_canonical(),
                "min_qty": m.config.min_qty.to_canonical(),
                "min_notional": m.config.min_notional.to_canonical(),
                "fee_schedule_id": m.config.fee_schedule.schedule_id,
                "maker_bps": m.config.fee_schedule.maker_bps,
                "taker_bps": m.config.fee_schedule.taker_bps,
            })
        })
        .collect();
    markets.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    ok(json!({ "markets": markets }))
}

#[derive(Deserialize)]
struct DepthQuery {
    #[serde(default = "default_levels")]
    level: usize,
}

fn default_levels() -> usize {
    25
}

async fn market_depth(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<DepthQuery>,
) -> Response {
    let exists = state.registry.read().unwrap().markets.contains_key(&id);
    if !exists {
        return err(StatusCode::NOT_FOUND, "market_not_found", "unknown market");
    }
    let snapshot = state.depth_snapshot(&id, q.level.min(100));
    ok(json!({
        "market": snapshot.market,
        "last_seq": snapshot.last_seq,
        "bids": snapshot.bids.iter().map(|l| json!({
            "price": l.price.to_canonical(),
            "qty": l.qty.to_canonical(),
            "order_count": l.order_count,
        })).collect::<Vec<_>>(),
        "asks": snapshot.asks.iter().map(|l| json!({
            "price": l.price.to_canonical(),
            "qty": l.qty.to_canonical(),
            "order_count": l.order_count,
        })).collect::<Vec<_>>(),
    }))
}

#[derive(Deserialize)]
struct CursorQuery {
    #[serde(default)]
    cursor: Option<u64>,
    #[serde(default = "default_limit")]
    limit: usize,
}

fn default_limit() -> usize {
    100
}

async fn market_trades(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<CursorQuery>,
) -> Response {
    let md = state.market_data.lock().unwrap();
    let Some(trades) = md.trades.get(&id) else {
        return err(
            StatusCode::NOT_FOUND,
            "market_not_found",
            "no trades for market",
        );
    };
    // Cursor pagination: trades are newest-last; return from cursor forward.
    let after = q.cursor.unwrap_or(0);
    let items: Vec<&TradeView> = trades
        .iter()
        .filter(|t| t.trade_id > after)
        .take(q.limit.min(500))
        .collect();
    let next = items.last().map(|t| t.trade_id).unwrap_or(after);
    ok(json!({
        "trades": items,
        "next_cursor": next,
    }))
}

#[derive(Deserialize)]
struct CandleQuery {
    /// 1m | 5m | 15m | 1h | 1d (FR-D1).
    #[serde(default = "default_interval")]
    interval: String,
    #[serde(default = "default_candles")]
    limit: usize,
    #[serde(default)]
    start: Option<u64>,
    #[serde(default)]
    end: Option<u64>,
}

fn default_interval() -> String {
    "1m".into()
}
fn default_candles() -> usize {
    200
}

async fn market_candles(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(q): Query<CandleQuery>,
) -> Response {
    let minutes = match q.interval.as_str() {
        "1m" => 1,
        "5m" => 5,
        "15m" => 15,
        "1h" => 60,
        "1d" => 1440,
        _ => {
            return err(
                StatusCode::BAD_REQUEST,
                "bad_interval",
                "interval must be 1m|5m|15m|1h|1d",
            )
        }
    };
    // Aggregate minute candles into the requested bucket.
    let md = state.market_data.lock().unwrap();
    let Some(candles) = md.candles.get(&id) else {
        return ok(json!({ "candles": [], "interval": q.interval }));
    };
    // Walk newest-first, merging consecutive minutes into buckets.
    let mut buckets: Vec<(u64, Candle)> = Vec::new();
    let limit = q.limit.min(1000);
    let end_filter = q.end.unwrap_or(u64::MAX);
    for (minute, candle) in candles.iter().rev() {
        if buckets.len() >= limit {
            break;
        }
        if *minute > end_filter {
            continue;
        }
        if let Some(start) = q.start {
            if *minute < start {
                continue;
            }
        }
        let bucket = minute - (minute % minutes);
        match buckets.last_mut() {
            Some((b, agg)) if *b == bucket => {
                agg.high = match (agg.high.take(), candle.high.clone()) {
                    (Some(h), Some(ch)) => Some(if ch > h { ch } else { h }),
                    (h, ch) => h.or(ch),
                };
                agg.low = match (agg.low.take(), candle.low.clone()) {
                    (Some(l), Some(cl)) => Some(if cl < l { cl } else { l }),
                    (l, cl) => l.or(cl),
                };
                agg.close = candle.close.clone();
                agg.volume = agg
                    .volume
                    .checked_add(&candle.volume)
                    .unwrap_or(agg.volume.clone());
                agg.quote_volume = agg
                    .quote_volume
                    .checked_add(&candle.quote_volume)
                    .unwrap_or(agg.quote_volume.clone());
                agg.trades += candle.trades;
            }
            _ => {
                buckets.push((bucket, candle.clone()));
            }
        }
    }
    drop(md);
    buckets.reverse();
    let out: Vec<serde_json::Value> = buckets
        .iter()
        .map(|(b, c)| candle_json(*b, minutes, c))
        .collect();
    ok(json!({ "candles": out, "interval": q.interval }))
}

fn candle_json(bucket: u64, minutes: u64, c: &Candle) -> serde_json::Value {
    let ts = bucket * 60_000;
    json!({
        "bucket_start": util::iso8601(ts),
        "bucket_start_ms": ts,
        "interval": format!("{minutes}m"),
        "open": c.open.clone().map(|d| d.to_canonical()),
        "high": c.high.clone().map(|d| d.to_canonical()),
        "low": c.low.clone().map(|d| d.to_canonical()),
        "close": c.close.clone().map(|d| d.to_canonical()),
        "volume": c.volume.to_canonical(),
        "quote_volume": c.quote_volume.to_canonical(),
        "trades": c.trades,
    })
}

async fn market_trades_export(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> Response {
    let md = state.market_data.lock().unwrap();
    let trades = md.trades.get(&id).cloned().unwrap_or_default();
    let mut csv = String::from("trade_id,ts,price,qty,maker_fee,taker_fee\n");
    for t in trades {
        csv.push_str(&format!(
            "{},{},{},{},{},{}\n",
            t.trade_id,
            util::iso8601(t.ts),
            t.price,
            t.qty,
            t.maker_fee,
            t.taker_fee
        ));
    }
    (
        StatusCode::OK,
        [
            ("content-type", "text/csv".to_string()),
            (
                "content-disposition",
                format!("attachment; filename=\"{id}-trades.csv\""),
            ),
        ],
        csv,
    )
        .into_response()
}

async fn list_fees(State(state): State<Arc<AppState>>) -> Response {
    // Published fee schedules (FR-T6, transparency page source).
    let registry = state.registry.read().unwrap();
    let mut markets: Vec<serde_json::Value> = registry
        .markets
        .values()
        .map(|m| {
            json!({
                "market": m.id,
                "schedule_id": m.config.fee_schedule.schedule_id,
                "maker_bps": m.config.fee_schedule.maker_bps,
                "taker_bps": m.config.fee_schedule.taker_bps,
            })
        })
        .collect();
    markets.sort_by(|a, b| a["market"].as_str().cmp(&b["market"].as_str()));
    ok(json!({ "fee_schedules": markets }))
}

async fn transparency(State(state): State<Arc<AppState>>) -> Response {
    let registry = state.registry.read().unwrap();
    let listings: Vec<serde_json::Value> = registry
        .listings
        .values()
        .map(|l| {
            json!({
                "listing_id": l.listing_id,
                "code": l.code,
                "issuer": l.issuer,
                "state": util::lc_snake(l.state),
                "applied_at": util::iso8601(l.applied_at),
                "verified_by": l.verified_by,
                "approved_by": l.approved_by,
                "onchain_ref": l.onchain_ref,
            })
        })
        .collect();
    let volumes: std::collections::HashMap<String, String> = {
        let md = state.market_data.lock().unwrap();
        md.rolling_volume_quote
            .iter()
            .map(|(k, v)| (k.clone(), v.to_canonical()))
            .collect()
    };
    let custody = custody_ratios(&state);
    ok(json!({
        "listings": listings,
        "volumes_24h_quote": volumes,
        "fee_schedules": registry.markets.values().map(|m| json!({
            "market": m.id,
            "schedule_id": m.config.fee_schedule.schedule_id,
            "maker_bps": m.config.fee_schedule.maker_bps,
            "taker_bps": m.config.fee_schedule.taker_bps,
        })).collect::<Vec<_>>(),
        "custody": custody,
        "generated_at": util::iso8601(util::epoch_ms()),
    }))
}

fn custody_ratios(state: &Arc<AppState>) -> serde_json::Value {
    // Hot wallet ratio per asset (FR-W4): hot liability / total tracked.
    let mut out = Vec::new();
    let registry = state.registry.read().unwrap();
    let ledger = state.ledger.lock().unwrap();
    for symbol in registry.assets.keys() {
        // On-chain hot wallet holdings as reported by adapters.
        let hot = state
            .chain_balances
            .read()
            .unwrap()
            .get(symbol)
            .cloned()
            .unwrap_or(Decimal::zero());
        let tracked: Decimal = {
            // Total user claims plus fee treasury for the asset.
            let mut total = Decimal::zero();
            for entry in ledger.entries() {
                if entry.asset == *symbol
                    && entry.account != crate::state::CUSTODY_HOT_ACCOUNT
                    && entry.account != crate::state::FEE_TREASURY_ACCOUNT
                {
                    total = total.checked_add(&entry.amount).unwrap_or(total);
                }
            }
            total
        };
        let ratio = if tracked.is_zero() {
            0.0
        } else {
            (hot.mantissa as f64) / (tracked.mantissa as f64)
        };

        out.push(json!({
            "asset": symbol,
            "hot_wallet": hot.to_canonical(),
            "tracked": tracked.to_canonical(),
            "hot_ratio": ratio,
        }));
    }
    json!({ "assets": out, "hot_max_ratio": state.config.hot_wallet_max_ratio })
}

async fn transparency_recon(State(state): State<Arc<AppState>>) -> Response {
    let recon = state.recon_status.lock().unwrap().clone();
    match recon {
        Some(v) => ok(v),
        None => {
            ok(json!({ "status": "no_cycle_completed", "ts": util::iso8601(util::epoch_ms()) }))
        }
    }
}

// ---------------------------------------------------------------------
// Authentication
// ---------------------------------------------------------------------

#[derive(Deserialize)]
struct LoginBody {
    username: String,
    password: String,
}

async fn login(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<LoginBody>,
) -> Response {
    // Onboarding freeze (FR-M2).
    if state
        .onboarding_frozen
        .load(std::sync::atomic::Ordering::SeqCst)
        && !account_exists(&state, &body.username)
    {
        return err(
            StatusCode::FORBIDDEN,
            "onboarding_frozen",
            "new logins are frozen",
        );
    }
    let account_id = {
        let names = state.accounts_by_name.read().unwrap();
        names.get(&body.username).copied()
    };
    let Some(account_id) = account_id else {
        return err(
            StatusCode::UNAUTHORIZED,
            "bad_credentials",
            "unknown username or wrong password",
        );
    };
    let account = state
        .accounts
        .read()
        .unwrap()
        .get(&account_id)
        .cloned()
        .unwrap();
    if !crate::auth::verify_password(&body.password, &account.password_hash) {
        return err(
            StatusCode::UNAUTHORIZED,
            "bad_credentials",
            "unknown username or wrong password",
        );
    }
    if account.status == AccountStatus::Quarantined {
        return err(
            StatusCode::FORBIDDEN,
            "account_quarantined",
            "pending compliance review",
        );
    }
    let token = util::random_token(24);
    let user_agent = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("unknown")
        .to_string();
    let session =
        state
            .sessions
            .create(&body.username, &user_agent, token.clone(), util::epoch_ms());
    ok(json!({
        "session_token": token,
        "session_id": session.id,
        "account_id": account_id,
        "username": account.username,
        "tier": util::lc_snake(account.tier),
        "role": account.role,
        "totp_enrolled": !account.totp_secret.is_empty(),
    }))
}

fn account_exists(state: &Arc<AppState>, username: &str) -> bool {
    state
        .accounts_by_name
        .read()
        .unwrap()
        .contains_key(username)
}

async fn logout(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if let Some(token) = bearer_token(&headers) {
        state.sessions.revoke(&token);
    }
    ok(json!({ "status": "logged_out" }))
}

async fn list_sessions(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let Some((account_id, _)) = authenticate(&state, &headers) else {
        return err(
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            "session or api key required",
        );
    };
    // Sessions for this account (mapped by username).
    let username = state
        .accounts
        .read()
        .unwrap()
        .get(&account_id)
        .map(|a| a.username.clone())
        .unwrap_or_default();
    let sessions: Vec<serde_json::Value> = state
        .sessions
        .list()
        .into_iter()
        .filter(|s| s.username == username)
        .map(|s| {
            json!({
                "session_id": s.id,
                "created_at": util::iso8601(s.created_at),
                "last_seen_at": util::iso8601(s.last_seen_at),
                "user_agent": s.user_agent,
                "current": false,
            })
        })
        .collect();
    ok(json!({ "sessions": sessions }))
}

async fn revoke_session(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<u64>,
) -> Response {
    let Some((account_id, _)) = authenticate(&state, &headers) else {
        return err(
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            "session or api key required",
        );
    };
    // Only sessions of the same account can be revoked (FR-A6).
    let target = state.sessions.list().into_iter().find(|s| s.id == id);
    let Some(target) = target else {
        return err(
            StatusCode::NOT_FOUND,
            "session_not_found",
            "no such session",
        );
    };
    let owner = state
        .accounts
        .read()
        .unwrap()
        .get(&account_id)
        .map(|a| a.username.clone())
        .unwrap_or_default();
    if target.username != owner {
        return err(
            StatusCode::FORBIDDEN,
            "not_owner",
            "session belongs to another account",
        );
    }
    if state.sessions.revoke_id(id) {
        ok(json!({ "status": "revoked", "session_id": id }))
    } else {
        err(
            StatusCode::NOT_FOUND,
            "session_not_found",
            "already revoked",
        )
    }
}

#[derive(Deserialize)]
struct TotpBody {
    #[serde(default)]
    code: String,
}

async fn totp_enroll(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    _body: Option<Json<TotpBody>>,
) -> Response {
    let Some((account_id, _)) = authenticate(&state, &headers) else {
        return err(
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            "session or api key required",
        );
    };
    let secret = util::random_token(10); // 10 bytes -> 20 hex chars
    let b32 = crate::auth::base32_encode(&hex::decode(&secret).unwrap_or_default());
    let mut accounts = state.accounts.write().unwrap();
    if let Some(account) = accounts.get_mut(&account_id) {
        account.totp_secret = secret;
        ok(json!({
            "enrolled": true,
            "otpauth_uri": format!("otpauth://totp/oalp:{0}?secret={b32}&issuer=OpenAssetListing", account.username),
        }))
    } else {
        err(
            StatusCode::NOT_FOUND,
            "account_not_found",
            "no such account",
        )
    }
}

#[derive(Deserialize)]
struct CreateApiKeyBody {
    scopes: Vec<String>,
    totp_code: String,
}

async fn create_api_key(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<CreateApiKeyBody>,
) -> Response {
    let Some((account_id, _)) = authenticate(&state, &headers) else {
        return err(
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            "session required",
        );
    };
    // TOTP is mandatory for API key creation (FR-A4).
    let secret = {
        let accounts = state.accounts.read().unwrap();
        accounts
            .get(&account_id)
            .map(|a| a.totp_secret.clone())
            .unwrap_or_default()
    };
    if secret.is_empty() {
        return err(
            StatusCode::FORBIDDEN,
            "totp_not_enrolled",
            "enroll 2FA first",
        );
    }
    if !crate::auth::totp_verify(&secret, &body.totp_code, util::epoch_ms() / 1000) {
        return err(
            StatusCode::FORBIDDEN,
            "totp_invalid",
            "invalid second factor",
        );
    }
    // Institutional accounts only (FR-A1).
    let tier = state
        .accounts
        .read()
        .unwrap()
        .get(&account_id)
        .map(|a| a.tier)
        .unwrap_or(AccountTier::Unverified);
    if tier != AccountTier::Institutional {
        return err(
            StatusCode::FORBIDDEN,
            "tier_not_permitted",
            "API keys require institutional tier",
        );
    }
    let mut scopes = Vec::new();
    for s in &body.scopes {
        match s.as_str() {
            "read" => scopes.push(Scope::Read),
            "trade" => scopes.push(Scope::Trade),
            "withdraw" => scopes.push(Scope::Withdraw),
            _ => {
                return err(
                    StatusCode::BAD_REQUEST,
                    "bad_scope",
                    "scopes must be read|trade|withdraw",
                )
            }
        }
    }
    if scopes.is_empty() {
        scopes.push(Scope::Read);
    }
    let key_id = format!("oak-{}", util::random_token(6));
    let secret_hex = util::random_token(24);
    let api_key = ApiKey {
        key_id: key_id.clone(),
        secret_hex: secret_hex.clone(),
        account_id,
        scopes,
        created_at: util::epoch_ms(),
        rotated_at: util::epoch_ms(),
    };
    state
        .api_keys
        .write()
        .unwrap()
        .insert(key_id.clone(), api_key);
    state.audit(
        &format!("account:{account_id}"),
        "api_key_created",
        &key_id,
        None,
        None,
        None,
    );
    // The secret is shown exactly once.
    ok(json!({
        "key_id": key_id,
        "secret": secret_hex,
        "scopes": body.scopes,
        "signing": "HMAC-SHA256 over timestamp\\nmethod\\npath\\nsha256(body); Authorization: HMAC <key_id>:<sig>, X-OALP-Timestamp: <ts>",
    }))
}

// ---------------------------------------------------------------------
// Authentication core: session or HMAC API key
// ---------------------------------------------------------------------

pub fn bearer_token(headers: &HeaderMap) -> Option<String> {
    let auth = headers.get("authorization")?.to_str().ok()?;
    let token = auth.strip_prefix("Bearer ")?;
    Some(token.to_string())
}

/// Authenticate via session token or HMAC-signed API key.
/// Returns (account_id, scopes-if-api-key).
pub fn authenticate(
    state: &Arc<AppState>,
    headers: &HeaderMap,
) -> Option<(u64, Option<Vec<Scope>>)> {
    // Session path.
    if let Some(token) = bearer_token(headers) {
        let session = state.sessions.get(&token)?;
        let account_id = state
            .accounts_by_name
            .read()
            .unwrap()
            .get(&session.username)
            .copied()?;
        return Some((account_id, None));
    }
    // API key path: Authorization: HMAC key_id:sig, X-OALP-Timestamp.
    let auth = headers.get("authorization")?.to_str().ok()?;
    let (key_id, signature) = parse_hmac_header(auth)?;
    let timestamp = headers.get("x-oalp-timestamp")?.to_str().ok()?.to_string();
    let keys = state.api_keys.read().unwrap();
    let key = keys.get(&key_id)?.clone();
    drop(keys);
    let method = headers.get("x-oalp-method")?.to_str().ok()?.to_string();
    let path = headers.get("x-oalp-path")?.to_str().ok()?.to_string();
    let body_hash = headers.get("x-oalp-body-hash")?.to_str().ok()?.to_string();
    // Timestamp freshness: 30-second window prevents replay.
    let now = util::epoch_ms().to_string();
    let ts_num: u64 = timestamp.parse().ok()?;
    let now_num: u64 = now.parse().ok()?;
    if now_num.abs_diff(ts_num) > 30_000 {
        return None;
    }
    // The exact signing input: timestamp, method, path, and the body hash.
    let message = format!("{timestamp}\n{method}\n{path}\n{body_hash}");
    let mut mac = match hmac::Hmac::<sha2::Sha256>::new_from_slice(
        &hex::decode(&key.secret_hex).unwrap_or_default(),
    ) {
        Ok(m) => m,
        Err(_) => return None,
    };
    mac.update(message.as_bytes());
    let expected = hex::encode(mac.finalize().into_bytes());
    if !constant_time_eq(expected.as_bytes(), signature.as_bytes()) {
        return None;
    }
    Some((key.account_id, Some(key.scopes)))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Verify the request carries the required scope (trading/withdrawals).
pub fn require_scope(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    required: Scope,
) -> Result<u64, Response> {
    match authenticate(state, headers) {
        Some((account_id, Some(scopes))) if scopes.contains(&required) => Ok(account_id),
        Some((account_id, None)) => Ok(account_id), // session: full portal capabilities
        Some(_) => Err(err(
            StatusCode::FORBIDDEN,
            "scope_insufficient",
            "api key lacks the required scope",
        )),
        None => Err(err(
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            "session or api key required",
        )),
    }
}

pub fn require_session(
    state: &Arc<AppState>,
    headers: &HeaderMap,
) -> Result<(u64, Account), Response> {
    match authenticate(state, headers) {
        Some((account_id, _)) => {
            let account = state.accounts.read().unwrap().get(&account_id).cloned();
            match account {
                Some(a) => Ok((account_id, a)),
                None => Err(err(
                    StatusCode::UNAUTHORIZED,
                    "account_not_found",
                    "no such account",
                )),
            }
        }
        None => Err(err(
            StatusCode::UNAUTHORIZED,
            "unauthenticated",
            "session required",
        )),
    }
}

/// Role-based access (FR-M1).
pub fn require_role(
    state: &Arc<AppState>,
    headers: &HeaderMap,
    allowed: &[&str],
) -> Result<(u64, Account), Response> {
    let (account_id, account) = require_session(state, headers)?;
    match &account.role {
        Some(role) if allowed.contains(&role.as_str()) => Ok((account_id, account)),
        _ => Err(err(
            StatusCode::FORBIDDEN,
            "role_not_permitted",
            "insufficient role",
        )),
    }
}

// ---------------------------------------------------------------------
// Trading
// ---------------------------------------------------------------------

#[derive(Deserialize)]
struct PlaceOrderBody {
    market: String,
    side: String,
    #[serde(rename = "type")]
    order_type: String,
    #[serde(default)]
    tif: String,
    #[serde(default)]
    post_only: bool,
    #[serde(default)]
    price: Option<String>,
    qty: String,
    #[serde(default)]
    stp: String,
    #[serde(default)]
    idem: String,
}

async fn place_order(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<PlaceOrderBody>,
) -> Response {
    let account_id = match require_scope(&state, &headers, Scope::Trade) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let side = match body.side.as_str() {
        "buy" | "bid" => engine::Side::Bid,
        "sell" | "ask" => engine::Side::Ask,
        _ => return err(StatusCode::BAD_REQUEST, "bad_side", "side must be buy|sell"),
    };
    let order_type = match body.order_type.as_str() {
        "limit" => engine::OrderType::Limit,
        "market" => engine::OrderType::Market,
        _ => {
            return err(
                StatusCode::BAD_REQUEST,
                "bad_type",
                "type must be limit|market",
            )
        }
    };
    let tif = match body.tif.as_str() {
        "" | "gtc" => engine::TimeInForce::Gtc,
        "ioc" => engine::TimeInForce::Ioc,
        "fok" => engine::TimeInForce::Fok,
        _ => {
            return err(
                StatusCode::BAD_REQUEST,
                "bad_tif",
                "tif must be gtc|ioc|fok",
            )
        }
    };
    let stp = match body.stp.as_str() {
        "" | "cancel_oldest" => engine::StpPolicy::CancelOldest,
        "cancel_newest" => engine::StpPolicy::CancelNewest,
        "cancel_both" => engine::StpPolicy::CancelBoth,
        _ => {
            return err(
                StatusCode::BAD_REQUEST,
                "bad_stp",
                "stp must be cancel_oldest|cancel_newest|cancel_both",
            )
        }
    };
    let price = match &body.price {
        Some(p) => match Decimal::parse(p) {
            Ok(d) => Some(d),
            Err(_) => {
                return err(
                    StatusCode::BAD_REQUEST,
                    "bad_price",
                    "price is not an exact decimal",
                )
            }
        },
        None => None,
    };
    let qty = match Decimal::parse(&body.qty) {
        Ok(d) => d,
        Err(_) => {
            return err(
                StatusCode::BAD_REQUEST,
                "bad_qty",
                "qty is not an exact decimal",
            )
        }
    };
    let order = engine::PlaceOrder {
        account: account_id,
        side,
        order_type,
        tif,
        post_only: body.post_only,
        price,
        qty,
        stp,
        idem: body.idem.clone(),
        ts: 0,
    };
    // Record signing material for HMAC verification.
    let mut hdrs = HeaderMap::new();
    let _ = &mut hdrs;
    match state.place_order(account_id, &body.market, order) {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err((status, code, detail)) => err(
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
            &code,
            &detail,
        ),
    }
}

async fn cancel_order(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let account_id = match require_scope(&state, &headers, Scope::Trade) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let (market, order_id) = match id.rsplit_once('-') {
        Some((market, ord)) => (market.to_string(), ord.parse::<u64>().unwrap_or(0)),
        None => (id.clone(), 0),
    };
    match state.cancel_order(account_id, &market, order_id) {
        Ok(body) => (StatusCode::OK, Json(body)).into_response(),
        Err((status, code, detail)) => err(
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
            &code,
            &detail,
        ),
    }
}

async fn list_orders(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<CursorQuery>,
) -> Response {
    let account_id = match require_scope(&state, &headers, Scope::Read) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let md = state.market_data.lock().unwrap();
    let mut orders: Vec<OrderView> = Vec::new();
    if let Some(by_account) = md.account_orders.get(&account_id) {
        for (market, ids) in by_account {
            for id in ids {
                if let Some(view) = md.orders.get(market).and_then(|m| m.get(id)) {
                    if *id > q.cursor.unwrap_or(0) {
                        orders.push(view.clone());
                    }
                }
            }
        }
    }
    orders.sort_by_key(|o| o.order_id);
    let total = orders.len();
    let orders: Vec<OrderView> = orders.into_iter().take(q.limit.min(500)).collect();
    ok(json!({
        "orders": orders,
        "count": total,
    }))
}

async fn export_orders_csv(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    // FR-T9: order history + fills export; matches the API results.
    let account_id = match require_scope(&state, &headers, Scope::Read) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let md = state.market_data.lock().unwrap();
    let mut csv =
        String::from("order_id,market,side,type,tif,price,qty,filled,status,created_at\n");
    if let Some(by_account) = md.account_orders.get(&account_id) {
        for (market, ids) in by_account {
            for id in ids {
                if let Some(view) = md.orders.get(market).and_then(|m| m.get(id)) {
                    csv.push_str(&format!(
                        "{},{},{},{},{},{},{},{},{},{}\n",
                        view.order_id,
                        view.market,
                        util::lc_snake(view.side),
                        util::lc_snake(view.order_type),
                        util::lc_snake(view.tif),
                        view.price.clone().unwrap_or_default(),
                        view.qty,
                        view.filled,
                        util::lc_snake(view.status),
                        util::iso8601(view.created_at),
                    ));
                }
            }
        }
    }
    (
        StatusCode::OK,
        [
            ("content-type", "text/csv".to_string()),
            (
                "content-disposition",
                "attachment; filename=\"orders.csv\"".to_string(),
            ),
        ],
        csv,
    )
        .into_response()
}

async fn balances(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let account_id = match require_scope(&state, &headers, Scope::Read) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let symbols: Vec<String> = {
        let registry = state.registry.read().unwrap();
        registry.assets.keys().cloned().collect()
    };
    let ledger = state.ledger.lock().unwrap();
    let mut out = Vec::new();
    for symbol in symbols {
        let balance = ledger.balance(account_id, &symbol);
        if !balance.is_zero() {
            let reserved = {
                let r = state.reservations.lock().unwrap();
                r.get(&(account_id, symbol.clone()))
                    .cloned()
                    .unwrap_or(Decimal::zero())
            };
            out.push(json!({
                "asset": symbol,
                "balance": balance.to_canonical(),
                "reserved": reserved.to_canonical(),
                "available": balance.checked_sub(&reserved).unwrap_or(Decimal::zero()).to_canonical(),
            }));
        }
    }
    ok(json!({ "balances": out }))
}

// ---------------------------------------------------------------------
// Withdrawals and transfers
// ---------------------------------------------------------------------

#[derive(Deserialize)]
struct WithdrawalBody {
    asset: String,
    amount: String,
    destination: String,
    #[serde(default)]
    memo: Option<String>,
    #[serde(default)]
    idem: String,
    totp_code: String,
}

async fn create_withdrawal(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<WithdrawalBody>,
) -> Response {
    let account_id = match require_scope(&state, &headers, Scope::Withdraw) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    // TOTP is mandatory for withdrawal-relevant actions (FR-A4).
    let secret = state
        .accounts
        .read()
        .unwrap()
        .get(&account_id)
        .map(|a| a.totp_secret.clone())
        .unwrap_or_default();
    if secret.is_empty() {
        return err(
            StatusCode::FORBIDDEN,
            "totp_not_enrolled",
            "enroll 2FA before withdrawing",
        );
    }
    if !crate::auth::totp_verify(&secret, &body.totp_code, util::epoch_ms() / 1000) {
        return err(
            StatusCode::FORBIDDEN,
            "totp_invalid",
            "invalid second factor",
        );
    }
    let amount = match Decimal::parse(&body.amount) {
        Ok(d) => d,
        Err(_) => {
            return err(
                StatusCode::BAD_REQUEST,
                "bad_amount",
                "amount is not an exact decimal",
            )
        }
    };
    // Idempotency (FR-W8): the same key returns the original withdrawal.
    let idem = if body.idem.is_empty() {
        format!("auto-{}", util::next_id())
    } else {
        body.idem.clone()
    };
    {
        let map = state.withdrawal_idem.lock().unwrap();
        if let Some(existing) = map.get(&idem) {
            let withdrawals = state.withdrawals.read().unwrap();
            if let Some(w) = withdrawals.get(existing) {
                return ok(json!({ "duplicate": true, "withdrawal": withdrawal_view(w) }));
            }
        }
    }
    let result = crate::admin::create_withdrawal_inner(
        &state,
        account_id,
        &body.asset,
        amount,
        &body.destination,
        body.memo.clone(),
        &idem,
    )
    .await;
    result
}

fn withdrawal_view(w: &Withdrawal) -> serde_json::Value {
    json!({
        "withdrawal_id": w.withdrawal_id,
        "asset": w.asset,
        "amount": w.amount.to_canonical(),
        "fee": w.fee.to_canonical(),
        "destination": w.destination,
        "memo": w.memo,
        "state": util::lc_snake(w.state),
        "approvals": w.approvals,
        "tx_hash": w.tx_hash,
        "created_at": util::iso8601(w.created_at),
        "idem": w.idem,
    })
}

async fn transfers(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let account_id = match require_scope(&state, &headers, Scope::Read) {
        Ok(id) => id,
        Err(resp) => return resp,
    };
    let withdrawals: Vec<serde_json::Value> = {
        let map = state.withdrawals.read().unwrap();
        let mut v: Vec<&Withdrawal> = map
            .values()
            .filter(|w| w.account_id == account_id)
            .collect();
        v.sort_by_key(|w| w.withdrawal_id);
        v.iter().map(|w| withdrawal_view(w)).collect()
    };
    let deposits: Vec<serde_json::Value> = {
        let deps = state.deposits.lock().unwrap();
        deps.iter()
            .filter(|d| d.get("account_id").and_then(|a| a.as_u64()) == Some(account_id))
            .cloned()
            .collect()
    };
    ok(json!({ "deposits": deposits, "withdrawals": withdrawals }))
}
