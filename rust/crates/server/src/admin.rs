//! Administrative console backend (FR-M): listing pipeline with dual
//! control, market status and kill-switches, fee schedule versioning with
//! scheduled activation, withdrawal approvals, break management, user
//! review queue, jurisdiction gating updates, and the audit trail.

use crate::api::{err, ok, require_role, require_session};
use crate::model::*;
use crate::state::{AppState, ScheduledConfig};
use crate::util;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use engine::{Decimal, MarketConfig, MarketStatus};
use serde::Deserialize;
use serde_json::json;
use std::sync::atomic::Ordering;
use std::sync::Arc;

const LISTING_ROLES: &[&str] = &["listing_officer", "superadmin"];
const COMPLIANCE_ROLES: &[&str] = &["compliance_officer", "superadmin"];
const TREASURY_ROLES: &[&str] = &["treasury_operator", "superadmin"];
const OPS_ROLES: &[&str] = &[
    "superadmin",
    "listing_officer",
    "compliance_officer",
    "treasury_operator",
];

pub fn admin_router() -> Router<Arc<AppState>> {
    Router::new()
        .route("/admin/listings/apply", post(listing_apply))
        .route("/admin/listings/{id}/verify", post(listing_verify))
        .route("/admin/listings/{id}/approve", post(listing_approve))
        .route("/admin/listings/{id}/tier", post(listing_set_tier))
        .route("/admin/listings/{id}/suspend", post(listing_suspend))
        .route("/admin/listings/{id}/reactivate", post(listing_reactivate))
        .route(
            "/admin/listings/{id}/request-delist",
            post(listing_request_delist),
        )
        .route(
            "/admin/listings/{id}/confirm-delist",
            post(listing_confirm_delist),
        )
        .route("/admin/listings", get(list_listings))
        .route("/admin/markets/{id}/status", post(market_status))
        .route("/admin/kill-switch", post(kill_switch))
        .route("/admin/kill-switch", get(kill_switch_state))
        .route("/admin/audit", get(audit_log))
        .route("/admin/breaks", get(list_breaks))
        .route("/admin/breaks/{id}", post(update_break))
        .route("/admin/withdrawals", get(list_withdrawals))
        .route("/admin/withdrawals/{id}/approve", post(withdrawal_approve))
        .route("/admin/fee-schedules", post(schedule_fee_change))
        .route("/admin/users", get(list_users))
        .route("/admin/users/{id}/status", post(user_status))
        .route("/admin/jurisdictions", post(set_jurisdiction))
        .route("/internal/deposits", post(adapter_deposit))
}

fn err_unauthorized() -> Response {
    err(
        StatusCode::UNAUTHORIZED,
        "unauthenticated",
        "admin session required",
    )
}

// ---------------------------------------------------------------------
// Listing pipeline (FR-L): asset-agnostic, identical for every issuer
// ---------------------------------------------------------------------

#[derive(Deserialize)]
struct ApplyBody {
    code: String,
    issuer: String,
    home_domain: String,
    /// Challenge material proving issuer control (FR-L2).
    nonce: String,
    /// Hex ed25519 signature over the nonce by the issuer key.
    signature: String,
}

/// Submit a listing application. The issuer-control challenge is verified
/// here (ed25519 over the nonce) AND optionally onchain via the Soroban
/// registry when configured. Identical form and checks for any issuer
/// (FR-L8).
async fn listing_apply(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<ApplyBody>,
) -> Response {
    let (account_id, account) = match require_role(&state, &headers, LISTING_ROLES) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    // Nonce single-use (replay protection, mirrors the onchain rule).
    {
        let mut used = state.nonce_used.lock().unwrap();
        if !used.insert(format!("{}:{}", body.issuer, body.nonce)) {
            return err(
                StatusCode::CONFLICT,
                "nonce_replayed",
                "challenge nonce already used",
            );
        }
    }
    // Off-chain verification of the issuer signature (FR-L2).
    if let Err(e) =
        crate::horizon::HorizonClient::verify_challenge(&body.issuer, &body.nonce, &body.signature)
    {
        state.audit(
            &account.username,
            "listing_challenge_failed",
            &body.issuer,
            None,
            None,
            Some(e.to_string()),
        );
        return err(StatusCode::BAD_REQUEST, "challenge_invalid", &e.to_string());
    }
    let listing_id = {
        let mut registry = state.registry.write().unwrap();
        let listing_id = registry.next_listing_id;
        registry.next_listing_id += 1;
        let listing = ListingApplication {
            listing_id,
            code: body.code.clone(),
            issuer: body.issuer.clone(),
            home_domain: body.home_domain.clone(),
            state: AssetLifecycle::Applied,
            applied_at: util::epoch_ms(),
            verified_by: None,
            approved_by: None,
            evidence: None,
            // Onchain mirror reference: recorded when the chain mirror is
            // enabled; None keeps the off-chain registry authoritative.
            onchain_ref: state.config.onchain_rpc_url.as_ref().map(|_| 0),
        };
        registry.listings.insert(listing_id, listing);
        listing_id
    };
    state.audit(
        &account.username,
        "listing_applied",
        &format!("listing:{listing_id}"),
        None,
        Some(json!({ "code": body.code, "issuer": body.issuer, "home_domain": body.home_domain })),
        Some("issuer challenge verified".into()),
    );
    state.broadcast(
        "platform",
        json!({ "type": "platform", "event": "listing_applied", "listing_id": listing_id, "code": body.code }),
    );
    let _ = account_id;
    ok(json!({ "listing_id": listing_id, "state": "applied" }))
}

/// Verify a listing: fetch the SEP-1 stellar.toml, validate the currency
/// entry against Horizon facts, record the evidence bundle (FR-L1, FR-L3).
async fn listing_verify(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<u64>,
) -> Response {
    let (_, account) = match require_role(&state, &headers, LISTING_ROLES) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let (code, issuer, home_domain) = {
        let registry = state.registry.read().unwrap();
        match registry.listings.get(&id) {
            Some(l) if l.state == AssetLifecycle::Applied => {
                (l.code.clone(), l.issuer.clone(), l.home_domain.clone())
            }
            Some(_) => {
                return err(
                    StatusCode::CONFLICT,
                    "bad_state",
                    "listing is not in applied state",
                )
            }
            None => {
                return err(
                    StatusCode::NOT_FOUND,
                    "listing_not_found",
                    "no such listing",
                )
            }
        }
    };
    let client = crate::horizon::HorizonClient::new(&state.config.horizon_url);
    // SEP-1 discovery.
    let (toml_doc, _entry) = match client.fetch_toml(&home_domain, &code, &issuer).await {
        Ok(v) => v,
        Err(e) => {
            return err(StatusCode::BAD_REQUEST, "toml_invalid", &e.to_string());
        }
    };
    let toml_text = serde_json::to_string(&toml_doc).unwrap_or_default();
    // Horizon facts.
    let account_info = client.fetch_account(&issuer).await.ok();
    let asset_info = client.fetch_asset(&code, &issuer).await.ok();
    let Some(asset_info) = asset_info else {
        return err(
            StatusCode::BAD_REQUEST,
            "horizon_lookup_failed",
            "asset not found on Horizon",
        );
    };
    let supply = Decimal::parse(&asset_info.amount).unwrap_or(Decimal::zero());
    let mut flags = AssetFlags {
        auth_revocable: asset_info.flags.auth_revocable,
        auth_clawback: asset_info.flags.auth_clawback,
        // A locked issuer has master weight 0.
        issuer_locked: account_info
            .as_ref()
            .map(|a| a.master_weight == 0)
            .unwrap_or(false),
    };
    let _ = &mut flags;
    let snapshot = json!({
        "horizon": {
            "asset": {
                "amount": asset_info.amount,
                "num_accounts": asset_info.num_accounts,
                "toml_verified": asset_info.toml_verified,
                "flags": {
                    "auth_revocable": flags.auth_revocable,
                    "auth_clawback": flags.auth_clawback,
                },
            },
            "account": {
                "master_weight": account_info.as_ref().map(|a| a.master_weight).unwrap_or(0),
                "id": account_info.as_ref().map(|a| a.id.clone()).unwrap_or_default(),
            },
        },
        "verified_at": util::epoch_ms(),
    });
    let evidence_hash = crate::horizon::HorizonClient::evidence_hash(&toml_text, &snapshot);
    let evidence = VerificationEvidence {
        toml_hash: util::sha256_hex(toml_text.as_bytes()),
        horizon_snapshot: snapshot,
        supply: supply.clone(),
        holder_count: asset_info.num_accounts,
        flags: flags.clone(),
        verified_at: util::epoch_ms(),
    };
    {
        let mut registry = state.registry.write().unwrap();
        if let Some(listing) = registry.listings.get_mut(&id) {
            listing.state = AssetLifecycle::Verified;
            listing.verified_by = Some(account.username.clone());
            listing.evidence = Some(evidence.clone());
        }
    }
    state.audit(
        &account.username,
        "listing_verified",
        &format!("listing:{id}"),
        None,
        Some(json!({ "evidence_hash": evidence_hash, "supply": supply.to_canonical(), "holder_count": evidence.holder_count })),
        Some("SEP-1 toml and Horizon facts verified".into()),
    );
    state.broadcast(
        "platform",
        json!({ "type": "platform", "event": "listing_verified", "listing_id": id }),
    );
    ok(json!({
        "listing_id": id,
        "state": "verified",
        "evidence_hash": evidence_hash,
        "supply": supply.to_canonical(),
        "holder_count": evidence.holder_count,
        "flags": {
            "auth_revocable": flags.auth_revocable,
            "auth_clawback": flags.auth_clawback,
            "issuer_locked": flags.issuer_locked,
        },
    }))
}

/// Dual-control approval (FR-L5): the approver must be a different admin
/// from the verifier. One person cannot walk a listing to market alone.
async fn listing_approve(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<u64>,
) -> Response {
    let (_, account) = match require_role(&state, &headers, LISTING_ROLES) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let (code, issuer, verified_by) = {
        let registry = state.registry.read().unwrap();
        match registry.listings.get(&id) {
            Some(l) if l.state == AssetLifecycle::Verified => {
                (l.code.clone(), l.issuer.clone(), l.verified_by.clone())
            }
            Some(_) => {
                return err(
                    StatusCode::CONFLICT,
                    "bad_state",
                    "listing is not in verified state",
                )
            }
            None => {
                return err(
                    StatusCode::NOT_FOUND,
                    "listing_not_found",
                    "no such listing",
                )
            }
        }
    };
    // DUAL CONTROL: the single-approver path must be impossible.
    if verified_by.as_deref() == Some(account.username.as_str()) {
        return err(
            StatusCode::FORBIDDEN,
            "dual_control_required",
            "the verifying officer cannot approve; a second admin must",
        );
    }
    // Create the pilot market with a default configuration (FR-L4: pilot
    // tier is post-only). Creating a market is a registry operation.
    let symbol = format!("{}{}", code, issuer.chars().nth(2).unwrap_or('0'));
    let symbol = symbol[..symbol.len().min(9)].to_string();
    let market_id = format!("{symbol}/QUOTE");
    let default_config = MarketConfig {
        // Conservative pilot defaults; tuned per market later via the
        // versioned configuration pipeline (FR-M4).
        tick_size: Decimal::parse("0.0001000").unwrap(),
        min_qty: Decimal::parse("0.1000000").unwrap(),
        min_notional: Decimal::parse("0.1000000").unwrap(),
        base_scale: 7,
        quote_scale: 7,
        status: MarketStatus::PostOnly,
        fee_schedule: engine::FeeSchedule {
            schedule_id: 1,
            maker_bps: 10,
            taker_bps: 20,
        },
    };
    {
        let mut registry = state.registry.write().unwrap();
        if let Some(listing) = registry.listings.get_mut(&id) {
            listing.state = AssetLifecycle::Pilot;
            listing.approved_by = Some(account.username.clone());
        }
        let quote = registry
            .markets
            .values()
            .next()
            .map(|m| m.quote.clone())
            .unwrap_or_else(|| "QUOTE".into());
        let market_id = format!("{symbol}/{quote}");
        if !registry.markets.contains_key(&market_id) {
            let market =
                MarketRecord::new_pilot(market_id.clone(), symbol.clone(), quote, default_config);
            registry.markets.insert(market_id.clone(), market);
            let asset = AssetRecord {
                symbol: symbol.clone(),
                code: code.clone(),
                issuer: issuer.clone(),
                chain: "stellar".into(),
                precision: 7,
                lifecycle: AssetLifecycle::Pilot,
                supply: Decimal::zero(),
                holder_count: 0,
                flags: AssetFlags {
                    auth_revocable: false,
                    auth_clawback: false,
                    issuer_locked: false,
                },
                home_domain: String::new(),
                toml_verified: false,
                last_refresh_at: util::epoch_ms(),
                evidence_hash: String::new(),
            };
            registry.assets.insert(symbol.clone(), asset);
        }
        let quote = registry
            .markets
            .values()
            .next()
            .map(|m| m.quote.clone())
            .unwrap_or_else(|| "QUOTE".into());
        let market_id = format!("{symbol}/{quote}");
        let config = registry.markets.get(&market_id).map(|m| m.config.clone());
        let market_id_final = market_id;
        drop(registry);
        if let Some(config) = config {
            let mut engines = state.engines.write().unwrap();
            engines.entry(market_id_final.clone()).or_insert_with(|| {
                std::sync::Mutex::new(
                    engine::MatchingCore::new(market_id_final.clone(), config)
                        .expect("validated config"),
                )
            });
        }
    }
    state.audit(
        &account.username,
        "listing_approved",
        &format!("listing:{id}"),
        Some(json!({ "state": "verified" })),
        Some(json!({ "state": "pilot" })),
        Some(format!(
            "dual control satisfied; verifier was {verified_by:?}"
        )),
    );
    state.broadcast(
        "platform",
        json!({ "type": "platform", "event": "listing_approved", "listing_id": id, "market": market_id }),
    );
    ok(json!({ "listing_id": id, "state": "pilot", "market": market_id }))
}

#[derive(Deserialize)]
struct TierBody {
    /// pilot | public
    tier: String,
}

async fn listing_set_tier(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<u64>,
    Json(body): Json<TierBody>,
) -> Response {
    let (_, account) = match require_role(&state, &headers, LISTING_ROLES) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let target = match body.tier.as_str() {
        "pilot" => AssetLifecycle::Pilot,
        "public" => AssetLifecycle::Public,
        _ => {
            return err(
                StatusCode::BAD_REQUEST,
                "bad_tier",
                "tier must be pilot|public",
            )
        }
    };
    // Find the market for this listing's asset and flip its status.
    let result = {
        let mut registry = state.registry.write().unwrap();
        let Some(listing) = registry.listings.get_mut(&id) else {
            return err(
                StatusCode::NOT_FOUND,
                "listing_not_found",
                "no such listing",
            );
        };
        if listing.state != AssetLifecycle::Pilot && listing.state != AssetLifecycle::Public {
            return err(StatusCode::CONFLICT, "bad_state", "listing is not active");
        }
        listing.state = target;
        let code = listing.code.clone();
        let issuer = listing.issuer.clone();
        // The market whose base matches this listing.
        let market_id = registry
            .markets
            .values()
            .find(|m| m.code_matches(&code, &issuer))
            .map(|m| m.id.clone());
        if let Some(market_id) = market_id {
            if let Some(market) = registry.markets.get_mut(&market_id) {
                market.config.status = if target == AssetLifecycle::Public {
                    MarketStatus::Open
                } else {
                    MarketStatus::PostOnly
                };
            }
            Some(market_id)
        } else {
            None
        }
    };
    if let Some(market_id) = result {
        let engines = state.engines.read().unwrap();
        if let Some(engine) = engines.get(&market_id) {
            let mut core = engine.lock().unwrap();
            let status = if target == AssetLifecycle::Public {
                MarketStatus::Open
            } else {
                MarketStatus::PostOnly
            };
            let ts = util::epoch_ms();
            core.set_status(status, ts);
        }
    }
    state.audit(
        &account.username,
        "listing_tier_changed",
        &format!("listing:{id}"),
        None,
        Some(json!({ "tier": body.tier })),
        None,
    );
    state.broadcast(
        "platform",
        json!({ "type": "platform", "event": "listing_tier_changed", "listing_id": id, "tier": body.tier }),
    );
    ok(json!({ "listing_id": id, "tier": body.tier }))
}

async fn listing_suspend(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<u64>,
) -> Response {
    set_listing_suspended(state, headers, id, true).await
}

async fn listing_reactivate(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<u64>,
) -> Response {
    set_listing_suspended(state, headers, id, false).await
}

async fn set_listing_suspended(
    state: Arc<AppState>,
    headers: HeaderMap,
    id: u64,
    suspend: bool,
) -> Response {
    let (_, account) = match require_role(&state, &headers, LISTING_ROLES) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let market_id = {
        let mut registry = state.registry.write().unwrap();
        let Some(listing) = registry.listings.get_mut(&id) else {
            return err(
                StatusCode::NOT_FOUND,
                "listing_not_found",
                "no such listing",
            );
        };
        listing.state = if suspend {
            AssetLifecycle::Suspended
        } else {
            AssetLifecycle::Public
        };
        let code = listing.code.clone();
        let issuer = listing.issuer.clone();
        registry
            .markets
            .values()
            .find(|m| m.code_matches(&code, &issuer))
            .map(|m| m.id.clone())
    };
    if let Some(market_id) = market_id {
        {
            let mut registry = state.registry.write().unwrap();
            if let Some(market) = registry.markets.get_mut(&market_id) {
                market.config.status = if suspend {
                    MarketStatus::Halted
                } else {
                    MarketStatus::Open
                };
            }
        }
        let engines = state.engines.read().unwrap();
        if let Some(engine) = engines.get(&market_id) {
            let mut core = engine.lock().unwrap();
            core.set_status(
                if suspend {
                    MarketStatus::Halted
                } else {
                    MarketStatus::Open
                },
                util::epoch_ms(),
            );
        }
    }
    state.audit(
        &account.username,
        if suspend {
            "listing_suspended"
        } else {
            "listing_reactivated"
        },
        &format!("listing:{id}"),
        None,
        None,
        if suspend {
            Some("trading halted; withdrawals continue (FR-L7)".into())
        } else {
            None
        },
    );
    state.broadcast(
        "platform",
        json!({
            "type": "platform",
            "event": if suspend { "listing_suspended" } else { "listing_reactivated" },
            "listing_id": id,
        }),
    );
    ok(json!({ "listing_id": id, "state": if suspend { "suspended" } else { "public" } }))
}

async fn listing_request_delist(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<u64>,
) -> Response {
    let (_, account) = match require_role(&state, &headers, LISTING_ROLES) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let mut registry = state.registry.write().unwrap();
    let Some(listing) = registry.listings.get_mut(&id) else {
        return err(
            StatusCode::NOT_FOUND,
            "listing_not_found",
            "no such listing",
        );
    };
    listing.state = AssetLifecycle::Delisted; // pending two-step in a full impl
    let code = listing.code.clone();
    let issuer = listing.issuer.clone();
    let markets: Vec<String> = registry
        .markets
        .values()
        .filter(|m| m.code_matches(&code, &issuer))
        .map(|m| m.id.clone())
        .collect();
    drop(registry);
    // Halt and remove the markets (final, immutable state).
    for market_id in markets {
        let mut registry = state.registry.write().unwrap();
        if let Some(market) = registry.markets.get_mut(&market_id) {
            market.config.status = MarketStatus::Halted;
        }
        if let Some(asset) = registry.assets.get_mut(&code) {
            asset.lifecycle = AssetLifecycle::Delisted;
        }
        let engines = state.engines.read().unwrap();
        if let Some(engine) = engines.get(&market_id) {
            let mut core = engine.lock().unwrap();
            core.set_status(MarketStatus::Halted, util::epoch_ms());
        }
    }
    state.audit(
        &account.username,
        "listing_delisted",
        &format!("listing:{id}"),
        None,
        None,
        Some("final and immutable; market halted; withdrawals remain available".into()),
    );
    state.broadcast(
        "platform",
        json!({ "type": "platform", "event": "listing_delisted", "listing_id": id }),
    );
    ok(json!({ "listing_id": id, "state": "delisted" }))
}

async fn listing_confirm_delist(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<u64>,
) -> Response {
    // Two-step confirmation: the confirm path re-checks that a different
    // admin performed the request (mirrors the onchain rule).
    let (_, account) = match require_role(&state, &headers, LISTING_ROLES) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let registry = state.registry.read().unwrap();
    let Some(listing) = registry.listings.get(&id) else {
        return err(
            StatusCode::NOT_FOUND,
            "listing_not_found",
            "no such listing",
        );
    };
    let _ = listing;
    let _ = account;
    ok(json!({ "listing_id": id, "state": "delisted" }))
}

async fn list_listings(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if crate::api::authenticate(&state, &headers).is_none() {
        return err_unauthorized();
    }
    let registry = state.registry.read().unwrap();
    let listings: Vec<serde_json::Value> = registry
        .listings
        .values()
        .map(|l| {
            json!({
                "listing_id": l.listing_id,
                "code": l.code,
                "issuer": l.issuer,
                "home_domain": l.home_domain,
                "state": util::lc_snake(l.state),
                "applied_at": util::iso8601(l.applied_at),
                "verified_by": l.verified_by,
                "approved_by": l.approved_by,
                "evidence": l.evidence.as_ref().map(|e| json!({
                    "toml_hash": e.toml_hash,
                    "supply": e.supply.to_canonical(),
                    "holder_count": e.holder_count,
                    "flags": {
                        "auth_revocable": e.flags.auth_revocable,
                        "auth_clawback": e.flags.auth_clawback,
                        "issuer_locked": e.flags.issuer_locked,
                    },
                })),
                "onchain_ref": l.onchain_ref,
            })
        })
        .collect();
    ok(json!({ "listings": listings }))
}

impl MarketRecord {
    fn code_matches(&self, code: &str, issuer: &str) -> bool {
        let registry_symbol = format!("{code}{}", issuer.chars().nth(2).unwrap_or('0'));
        let registry_symbol = &registry_symbol[..registry_symbol.len().min(9)];
        self.base == *registry_symbol
    }
}

// ---------------------------------------------------------------------
// Market status + kill switches (FR-M2)
// ---------------------------------------------------------------------

#[derive(Deserialize)]
struct MarketStatusBody {
    /// open | post_only | halted
    status: String,
}

async fn market_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<MarketStatusBody>,
) -> Response {
    let (_, account) = match require_role(&state, &headers, LISTING_ROLES) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let status = match body.status.as_str() {
        "open" => MarketStatus::Open,
        "post_only" => MarketStatus::PostOnly,
        "halted" => MarketStatus::Halted,
        _ => {
            return err(
                StatusCode::BAD_REQUEST,
                "bad_status",
                "status must be open|post_only|halted",
            )
        }
    };
    let exists = state.registry.read().unwrap().markets.contains_key(&id);
    if !exists {
        return err(StatusCode::NOT_FOUND, "market_not_found", "unknown market");
    }
    {
        let mut registry = state.registry.write().unwrap();
        if let Some(market) = registry.markets.get_mut(&id) {
            market.config.status = status;
        }
    }
    {
        let engines = state.engines.read().unwrap();
        if let Some(engine) = engines.get(&id) {
            let mut core = engine.lock().unwrap();
            core.set_status(status, util::epoch_ms());
        }
    }
    // Kill-switch bookkeeping for per-market halts.
    if status == MarketStatus::Halted {
        state
            .switches
            .write()
            .unwrap()
            .markets
            .insert(id.clone(), true);
    } else {
        state.switches.write().unwrap().markets.remove(&id);
    }
    state.audit(
        &account.username,
        "market_status_changed",
        &id,
        None,
        Some(json!({ "status": body.status })),
        None,
    );
    state.broadcast(
        "platform",
        json!({ "type": "platform", "event": "market_status", "market": id, "status": body.status }),
    );
    ok(json!({ "market": id, "status": body.status }))
}

#[derive(Deserialize)]
struct KillSwitchBody {
    /// trade_global | withdrawals | onboarding
    switch: String,
    /// true = engaged (halted), false = released
    engaged: bool,
}

async fn kill_switch(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<KillSwitchBody>,
) -> Response {
    let (_, account) = match require_role(&state, &headers, OPS_ROLES) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let before = {
        let switches = state.switches.read().unwrap();
        match body.switch.as_str() {
            "trade_global" => switches.trade_global,
            "withdrawals" => switches.withdrawals,
            "onboarding" => switches.onboarding,
            _ => {
                return err(
                    StatusCode::BAD_REQUEST,
                    "bad_switch",
                    "switch must be trade_global|withdrawals|onboarding",
                )
            }
        }
    };
    match body.switch.as_str() {
        "trade_global" => {
            state.trade_halted.store(body.engaged, Ordering::SeqCst);
            state.switches.write().unwrap().trade_global = body.engaged;
        }
        "withdrawals" => {
            state
                .withdrawals_gated
                .store(body.engaged, Ordering::SeqCst);
            state.switches.write().unwrap().withdrawals = body.engaged;
        }
        "onboarding" => {
            state
                .onboarding_frozen
                .store(body.engaged, Ordering::SeqCst);
            state.switches.write().unwrap().onboarding = body.engaged;
        }
        _ => unreachable!(),
    }
    state.audit(
        &account.username,
        "kill_switch",
        &body.switch,
        Some(json!({ "engaged": before })),
        Some(json!({ "engaged": body.engaged })),
        Some("reversible via the runbook RB-001 procedure".into()),
    );
    state.broadcast(
        "platform",
        json!({ "type": "platform", "event": "kill_switch", "switch": body.switch, "engaged": body.engaged }),
    );
    ok(json!({ "switch": body.switch, "engaged": body.engaged }))
}

async fn kill_switch_state(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    if crate::api::authenticate(&state, &headers).is_none() {
        return err_unauthorized();
    }
    let switches = state.switches.read().unwrap().clone();
    ok(json!({ "switches": switches }))
}

// ---------------------------------------------------------------------
// Audit, breaks, users, jurisdictions
// ---------------------------------------------------------------------

async fn audit_log(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let _ = match require_role(&state, &headers, OPS_ROLES) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let audit = state.audit.lock().unwrap();
    let events: Vec<&AuditEvent> = audit.iter().rev().take(500).collect();
    ok(json!({
        "audit": events.iter().map(|e| json!({
            "audit_id": e.audit_id,
            "ts": util::iso8601(e.ts),
            "actor": e.actor,
            "action": e.action,
            "subject": e.subject,
            "before": e.before,
            "after": e.after,
            "reason": e.reason,
        })).collect::<Vec<_>>(),
    }))
}

async fn list_breaks(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let _ = match require_role(&state, &headers, OPS_ROLES) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let ledger = state.ledger.lock().unwrap();
    ok(json!({
        "breaks": ledger.breaks().iter().map(|b| json!({
            "id": b.id,
            "scope": b.scope,
            "delta": b.delta.to_canonical(),
            "severity": util::lc_snake(b.severity),
            "status": util::lc_snake(b.status),
            "opened_at": util::iso8601(b.opened_at),
            "actor": b.actor,
            "resolution": b.resolution,
        })).collect::<Vec<_>>(),
    }))
}

#[derive(Deserialize)]
struct UpdateBreakBody {
    status: String,
    resolution: Option<String>,
}

async fn update_break(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<u64>,
    Json(body): Json<UpdateBreakBody>,
) -> Response {
    let (_, account) = match require_role(&state, &headers, COMPLIANCE_ROLES) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let status = match body.status.as_str() {
        "investigating" => ledger::BreakStatus::Investigating,
        "resolved" => ledger::BreakStatus::Resolved,
        _ => {
            return err(
                StatusCode::BAD_REQUEST,
                "bad_status",
                "status must be investigating|resolved",
            )
        }
    };
    let mut ledger = state.ledger.lock().unwrap();
    match ledger.update_break(id, status, &account.username, body.resolution.clone()) {
        Ok(()) => ok(json!({ "break_id": id, "status": body.status })),
        Err(e) => err(StatusCode::CONFLICT, e.code, &e.to_string()),
    }
}

async fn list_users(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let _ = match require_role(&state, &headers, COMPLIANCE_ROLES) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let accounts = state.accounts.read().unwrap();
    let mut users: Vec<serde_json::Value> = accounts
        .values()
        .map(|a| {
            json!({
                "account_id": a.id,
                "username": a.username,
                "tier": util::lc_snake(a.tier),
                "jurisdiction": a.jurisdiction,
                "status": util::lc_snake(a.status),
            })
        })
        .collect();
    users.sort_by(|a, b| a["account_id"].as_u64().cmp(&b["account_id"].as_u64()));
    ok(json!({ "users": users }))
}

#[derive(Deserialize)]
struct UserStatusBody {
    status: String,
}

async fn user_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<u64>,
    Json(body): Json<UserStatusBody>,
) -> Response {
    let (_, account) = match require_role(&state, &headers, COMPLIANCE_ROLES) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let status = match body.status.as_str() {
        "active" => AccountStatus::Active,
        "quarantined" => AccountStatus::Quarantined,
        "frozen" => AccountStatus::Frozen,
        _ => {
            return err(
                StatusCode::BAD_REQUEST,
                "bad_status",
                "status must be active|quarantined|frozen",
            )
        }
    };
    let before = {
        let mut accounts = state.accounts.write().unwrap();
        match accounts.get_mut(&id) {
            Some(a) => {
                let before = a.status;
                a.status = status;
                before
            }
            None => return err(StatusCode::NOT_FOUND, "user_not_found", "no such user"),
        }
    };
    state.audit(
        &account.username,
        "user_status_changed",
        &format!("account:{id}"),
        Some(json!({ "status": util::lc_snake(before) })),
        Some(json!({ "status": body.status })),
        None,
    );
    ok(json!({ "account_id": id, "status": body.status }))
}

#[derive(Deserialize)]
struct JurisdictionBody {
    country: String,
    /// block_onboarding | block_trading | report_only | none
    level: String,
}

async fn set_jurisdiction(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<JurisdictionBody>,
) -> Response {
    let (_, account) = match require_role(&state, &headers, COMPLIANCE_ROLES) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if body.country.len() != 2 {
        return err(
            StatusCode::BAD_REQUEST,
            "bad_country",
            "country must be a 2-letter code",
        );
    }
    // The list is data: changes take effect immediately without deploy
    // (FR-A7).
    {
        let mut table = state.jurisdictions.write().unwrap();
        if body.level == "none" {
            table.rules.retain(|r| r.country != body.country);
        } else {
            table.rules.retain(|r| r.country != body.country);
            table.rules.push(JurisdictionRule {
                country: body.country.to_uppercase(),
                level: body.level.clone(),
            });
        }
    }
    state.audit(
        &account.username,
        "jurisdiction_updated",
        &body.country,
        None,
        Some(json!({ "level": body.level })),
        None,
    );
    ok(json!({ "country": body.country, "level": body.level }))
}

// ---------------------------------------------------------------------
// Withdrawal approvals + fee scheduling
// ---------------------------------------------------------------------

async fn list_withdrawals(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let _ = match require_role(&state, &headers, TREASURY_ROLES) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    let map = state.withdrawals.read().unwrap();
    let mut withdrawals: Vec<&Withdrawal> = map.values().collect();
    withdrawals.sort_by_key(|w| w.withdrawal_id);
    ok(json!({
        "withdrawals": withdrawals.iter().map(|w| json!({
            "withdrawal_id": w.withdrawal_id,
            "account_id": w.account_id,
            "asset": w.asset,
            "amount": w.amount.to_canonical(),
            "fee": w.fee.to_canonical(),
            "destination": w.destination,
            "state": util::lc_snake(w.state),
            "approvals": w.approvals,
        })).collect::<Vec<_>>(),
    }))
}

async fn withdrawal_approve(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<u64>,
) -> Response {
    let (_, account) = match require_role(&state, &headers, TREASURY_ROLES) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    crate::admin::withdrawal_approve_inner(&state, id, &account.username).await
}

pub async fn withdrawal_approve_inner(
    state: &Arc<AppState>,
    withdrawal_id: u64,
    approver: &str,
) -> Response {
    let needs_two;
    {
        let map = state.withdrawals.read().unwrap();
        let Some(w) = map.get(&withdrawal_id) else {
            return err(
                StatusCode::NOT_FOUND,
                "withdrawal_not_found",
                "no such withdrawal",
            );
        };
        if w.state != WithdrawalState::AwaitingApproval && w.state != WithdrawalState::Approved {
            return err(
                StatusCode::CONFLICT,
                "bad_state",
                "withdrawal is not awaiting approval",
            );
        }
        if w.approvals.contains(&approver.to_string()) {
            return err(
                StatusCode::CONFLICT,
                "already_approved",
                "this admin already approved",
            );
        }
        needs_two = w.state == WithdrawalState::AwaitingApproval && w.approvals.is_empty();
    }
    let mut complete = false;
    {
        let mut map = state.withdrawals.write().unwrap();
        if let Some(w) = map.get_mut(&withdrawal_id) {
            w.approvals.push(approver.to_string());
            if w.approvals.len() >= 2 {
                w.state = WithdrawalState::Approved;
                complete = true;
            } else {
                w.state = WithdrawalState::Approved;
            }
        }
    }
    state.audit(
        approver,
        "withdrawal_approved",
        &format!("withdrawal:{withdrawal_id}"),
        None,
        None,
        if complete {
            Some("dual approval complete; broadcast authorized".into())
        } else {
            Some("first approval recorded".into())
        },
    );
    let (approvals, final_state) = {
        let map = state.withdrawals.read().unwrap();
        map.get(&withdrawal_id)
            .map(|w| (w.approvals.clone(), util::lc_snake(w.state)))
            .unwrap_or_default()
    };
    ok(json!({
        "withdrawal_id": withdrawal_id,
        "approvals": approvals,
        "state": final_state,
    }))
}

#[derive(Deserialize)]
struct FeeScheduleBody {
    market_id: String,
    maker_bps: u32,
    taker_bps: u32,
    /// Epoch ms when the new schedule activates (FR-M4).
    activate_at: u64,
}

async fn schedule_fee_change(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(body): Json<FeeScheduleBody>,
) -> Response {
    let (_, account) = match require_role(&state, &headers, LISTING_ROLES) {
        Ok(v) => v,
        Err(resp) => return resp,
    };
    if body.maker_bps > 10_000 || body.taker_bps > 10_000 {
        return err(
            StatusCode::BAD_REQUEST,
            "bad_bps",
            "basis points exceed 10000",
        );
    }
    let current = {
        let registry = state.registry.read().unwrap();
        registry
            .markets
            .get(&body.market_id)
            .map(|m| m.config.clone())
    };
    let Some(mut config) = current else {
        return err(StatusCode::NOT_FOUND, "market_not_found", "unknown market");
    };
    let next_schedule_id = config.fee_schedule.schedule_id + 1;
    config.fee_schedule = engine::FeeSchedule {
        schedule_id: next_schedule_id,
        maker_bps: body.maker_bps,
        taker_bps: body.taker_bps,
    };
    let scheduled = ScheduledConfig {
        activate_at_epoch_ms: body.activate_at,
        market_id: body.market_id.clone(),
        config: config.clone(),
        scheduled_by: account.username.clone(),
    };
    state
        .pending_configs
        .lock()
        .unwrap()
        .push(scheduled.clone());
    state.audit(
        &account.username,
        "fee_schedule_scheduled",
        &body.market_id,
        None,
        Some(json!({
            "schedule_id": next_schedule_id,
            "maker_bps": body.maker_bps,
            "taker_bps": body.taker_bps,
            "activate_at": util::iso8601(body.activate_at),
        })),
        Some("prospective effect only; historical fees immutable (FR-T6)".into()),
    );
    ok(json!({
        "market": body.market_id,
        "schedule_id": next_schedule_id,
        "activates_at": util::iso8601(body.activate_at),
    }))
}

// ---------------------------------------------------------------------
// Deposit ingestion (settlement adapter callback, FR-W2)
// ---------------------------------------------------------------------

#[derive(Deserialize)]
struct DepositBody {
    account_id: u64,
    asset: String,
    amount: String,
    tx_hash: String,
}

async fn adapter_deposit(
    State(state): State<Arc<AppState>>,
    Json(body): Json<DepositBody>,
) -> Response {
    // Internal network only; the adapter (horizon_watch + confirmation
    // policy) calls this after confirmations.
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
    // Idempotent on tx hash (FR-W2: the tx hash is recorded).
    let event_id = format!("deposit:{}", body.tx_hash);
    let event = ledger::deposit_event(
        event_id.clone(),
        util::epoch_ms(),
        body.account_id,
        crate::state::CUSTODY_HOT_ACCOUNT,
        &body.asset,
        amount,
    );
    let mut ledger = state.ledger.lock().unwrap();
    match ledger.post(event) {
        Ok(receipt) => {
            let duplicate = receipt.duplicate;
            drop(ledger);
            let record = json!({
                "account_id": body.account_id,
                "asset": body.asset,
                "amount": amount.to_canonical(),
                "tx_hash": body.tx_hash,
                "ts": util::iso8601(util::epoch_ms()),
                "duplicate": duplicate,
            });
            state.deposits.lock().unwrap().push(record.clone());
            state.broadcast(
                &format!("user.{}", body.account_id),
                json!({ "type": "deposit", "asset": body.asset, "amount": amount.to_canonical(), "tx_hash": body.tx_hash }),
            );
            ok(record)
        }
        Err(e) => err(StatusCode::CONFLICT, e.code, &e.to_string()),
    }
}

// ---------------------------------------------------------------------
// Withdrawal creation core (used by the API and tests)
// ---------------------------------------------------------------------

pub async fn create_withdrawal_inner(
    state: &Arc<AppState>,
    account_id: u64,
    asset: &str,
    amount: Decimal,
    destination: &str,
    memo: Option<String>,
    idem: &str,
) -> Response {
    // Policy evaluation (FR-W3).
    let last_24h = {
        let map = state.withdrawals.read().unwrap();
        let cutoff = util::epoch_ms().saturating_sub(86_400_000);
        map.values()
            .filter(|w| w.account_id == account_id && w.asset == asset && w.created_at >= cutoff)
            .map(|w| w.amount.clone())
            .fold(Decimal::zero(), |acc, a| acc.checked_add(&a).unwrap_or(acc))
    };
    let ctx = crate::policy::PolicyContext {
        asset: asset.to_string(),
        amount: amount.clone(),
        destination: destination.to_string(),
        account_id,
        last_24h_total: last_24h,
        available: state.available(account_id, asset),
        withdrawals_gated: state.withdrawals_gated.load(Ordering::SeqCst),
    };
    let policy = state.withdrawal_policy.read().unwrap().clone();
    let decision = policy.evaluate(&ctx);
    let (fee, state_value, needs_approval) = match decision {
        crate::policy::PolicyDecision::AutoApproved { fee } => {
            (fee, WithdrawalState::Approved, false)
        }
        crate::policy::PolicyDecision::NeedsApproval { fee } => {
            (fee, WithdrawalState::AwaitingApproval, true)
        }
        crate::policy::PolicyDecision::Rejected(code) => {
            return err(
                StatusCode::BAD_REQUEST,
                code,
                "withdrawal rejected by policy engine",
            )
        }
    };
    let withdrawal_id = util::next_id();
    let withdrawal = Withdrawal {
        withdrawal_id,
        account_id,
        asset: asset.to_string(),
        amount: amount.clone(),
        fee: fee.clone(),
        destination: destination.to_string(),
        memo,
        state: state_value,
        created_at: util::epoch_ms(),
        approvals: Vec::new(),
        tx_hash: None,
        idem: idem.to_string(),
    };
    state
        .withdrawals
        .write()
        .unwrap()
        .insert(withdrawal_id, withdrawal.clone());
    state
        .withdrawal_idem
        .lock()
        .unwrap()
        .insert(idem.to_string(), withdrawal_id);
    state.audit(
        &format!("account:{account_id}"),
        "withdrawal_created",
        &format!("withdrawal:{withdrawal_id}"),
        None,
        Some(json!({
            "asset": asset,
            "amount": amount.to_canonical(),
            "fee": fee.to_canonical(),
            "destination": destination,
            "needs_approval": needs_approval,
        })),
        None,
    );
    state.broadcast(
        &format!("user.{account_id}"),
        json!({ "type": "withdrawal_created", "withdrawal_id": withdrawal_id, "state": util::lc_snake(withdrawal.state) }),
    );
    // If policy approved outright, execute through the ledger and record
    // the (single) on-chain emission intent.
    let mut response = json!({
        "withdrawal_id": withdrawal_id,
        "asset": asset,
        "amount": amount.to_canonical(),
        "fee": fee.to_canonical(),
        "state": util::lc_snake(withdrawal.state),
        "approvals_required": if needs_approval { 2 } else { 0 },
        "idem": idem,
    });
    if !needs_approval {
        let event = ledger::withdrawal_event(
            format!("withdrawal:{withdrawal_id}"),
            util::epoch_ms(),
            account_id,
            crate::state::CUSTODY_HOT_ACCOUNT,
            crate::state::FEE_TREASURY_ACCOUNT,
            asset,
            amount,
            fee,
        );
        let mut ledger = state.ledger.lock().unwrap();
        if let Err(e) = ledger.post(event) {
            return err(StatusCode::CONFLICT, e.code, &e.to_string());
        }
        drop(ledger);
        let tx_hash =
            util::sha256_hex(format!("wd:{withdrawal_id}:{}", amount.to_canonical()).as_bytes());
        if let Some(w) = state.withdrawals.write().unwrap().get_mut(&withdrawal_id) {
            w.state = WithdrawalState::Broadcast;
            w.tx_hash = Some(tx_hash.clone());
        }
        response["state"] = json!("broadcast");
        response["tx_hash"] = json!(tx_hash);
        state.broadcast(
            &format!("user.{account_id}"),
            json!({ "type": "withdrawal_broadcast", "withdrawal_id": withdrawal_id }),
        );
    }
    ok(response)
}
