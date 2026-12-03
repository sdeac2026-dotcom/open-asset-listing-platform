//! Bootstrap: load configuration and seed data, construct the platform,
//! serve the API and the static frontend. The seed data files are the ONLY
//! place asset facts live (ADR-001); the compiled code is asset-agnostic.

mod admin;
mod api;
mod auth;
mod config;
mod horizon;
mod model;
mod policy;
mod state;
mod util;
mod ws;

use model::*;
use state::AppState;
use std::path::PathBuf;
use std::sync::Arc;
use tower_http::cors::CorsLayer;
use tower_http::services::ServeDir;

fn main() {
    // CLI: --config-dir, --frontend-dir, --bind. Each is optional; unset
    // flags fall through to the environment layer, then to file defaults.
    let mut config_dir: Option<String> = None;
    let mut frontend_dir: Option<String> = None;
    let mut bind_override: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--config-dir" => {
                if let Some(v) = args.next() {
                    config_dir = Some(v);
                }
            }
            "--frontend-dir" => {
                if let Some(v) = args.next() {
                    frontend_dir = Some(v);
                }
            }
            "--bind" => {
                if let Some(v) = args.next() {
                    bind_override = Some(v);
                }
            }
            _ => {}
        }
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let mut server_config = config::load_server_config(config_dir.as_deref().unwrap_or("config"))
        .expect("server configuration is required to start");
    config::apply_env_overrides(&mut server_config, &|k| std::env::var(k).ok());
    if let Some(dir) = config_dir {
        server_config.config_dir = dir;
    }
    if let Some(dir) = frontend_dir {
        server_config.frontend_dir = dir;
    }
    if let Some(bind) = bind_override {
        server_config.bind = bind;
    }

    let seed =
        config::load_seed(&server_config.config_dir).expect("seed data is required to start");
    let state = build_state(server_config, seed);

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    runtime.block_on(run(state));
}

fn build_state(server_config: config::ServerConfig, seed: config::SeedFile) -> Arc<AppState> {
    let state = AppState::new(server_config);

    // ---- Fee schedules are registry data (FR-T6). ----
    let mut fee_schedules = std::collections::HashMap::new();
    for fee in &seed.fee_schedules {
        fee_schedules.insert(
            fee.schedule_id,
            engine::FeeSchedule {
                schedule_id: fee.schedule_id,
                maker_bps: fee.maker_bps,
                taker_bps: fee.taker_bps,
            },
        );
    }
    let default_fee = fee_schedules
        .get(&1)
        .cloned()
        .unwrap_or(engine::FeeSchedule {
            schedule_id: 1,
            maker_bps: 10,
            taker_bps: 20,
        });

    // ---- Assets (registry records, FR-L3). ----
    let mut quote_asset = None;
    {
        let mut registry = state.registry.write().unwrap();
        for a in &seed.assets {
            if quote_asset.is_none() {
                quote_asset = Some(a.symbol.clone());
            }
            let lifecycle = match a.lifecycle.as_str() {
                "applied" => AssetLifecycle::Applied,
                "verified" => AssetLifecycle::Verified,
                "pilot" => AssetLifecycle::Pilot,
                "public" => AssetLifecycle::Public,
                "suspended" => AssetLifecycle::Suspended,
                "delisted" => AssetLifecycle::Delisted,
                _ => AssetLifecycle::Public,
            };
            let record = AssetRecord {
                symbol: a.symbol.clone(),
                code: a.code.clone(),
                issuer: a.issuer.clone(),
                chain: a.chain.clone(),
                precision: a.precision,
                lifecycle,
                supply: engine::Decimal::parse(&a.supply).unwrap_or(engine::Decimal::zero()),
                holder_count: a.holder_count,
                flags: AssetFlags {
                    auth_revocable: a.auth_revocable,
                    auth_clawback: a.auth_clawback,
                    issuer_locked: a.issuer_locked,
                },
                home_domain: a.home_domain.clone(),
                toml_verified: a.toml_verified,
                last_refresh_at: util::epoch_ms(),
                evidence_hash: String::new(),
            };
            registry.assets.insert(a.symbol.clone(), record);
        }
    }

    // ---- Markets and engines. ----
    {
        let mut registry = state.registry.write().unwrap();
        let mut engines = state.engines.write().unwrap();
        for m in &seed.markets {
            let (base_precision, quote_precision) = {
                let base = registry
                    .assets
                    .get(&m.base)
                    .map(|a| a.precision)
                    .unwrap_or(7);
                let quote = registry
                    .assets
                    .get(&m.quote)
                    .map(|a| a.precision)
                    .unwrap_or(7);
                (base, quote)
            };
            let fee = fee_schedules
                .get(&m.fee_schedule_id)
                .cloned()
                .unwrap_or(default_fee.clone());
            let status = match m.status.as_str() {
                "open" => engine::MarketStatus::Open,
                "post_only" => engine::MarketStatus::PostOnly,
                "halted" => engine::MarketStatus::Halted,
                _ => engine::MarketStatus::Open,
            };
            let config = engine::MarketConfig {
                tick_size: engine::Decimal::parse(&m.tick_size)
                    .unwrap_or(engine::Decimal::parse("0.0000001").unwrap()),
                min_qty: engine::Decimal::parse(&m.min_qty).unwrap_or(engine::Decimal::zero()),
                min_notional: engine::Decimal::parse(&m.min_notional)
                    .unwrap_or(engine::Decimal::zero()),
                base_scale: base_precision,
                quote_scale: quote_precision,
                status,
                fee_schedule: fee,
            };
            let market = MarketRecord {
                id: m.id.clone(),
                base: m.base.clone(),
                quote: m.quote.clone(),
                config: config.clone(),
            };
            engines.insert(
                m.id.clone(),
                std::sync::Mutex::new(
                    engine::MatchingCore::new(m.id.clone(), config)
                        .expect("seed market config must validate"),
                ),
            );
            registry.markets.insert(m.id.clone(), market);
        }
    }

    // ---- Accounts, admins, and dev balances. ----
    {
        let mut accounts = state.accounts.write().unwrap();
        let mut by_name = state.accounts_by_name.write().unwrap();
        let mut next_id = 1u64;
        for u in &seed.users {
            let tier = match u.tier.as_str() {
                "unverified" => AccountTier::Unverified,
                "individual" => AccountTier::Individual,
                "institutional" => AccountTier::Institutional,
                _ => AccountTier::Individual,
            };
            let id = next_id;
            next_id += 1;
            let salt = util::random_token(4);
            let account = Account {
                id,
                username: u.username.clone(),
                password_hash: auth::hash_password(&u.password, &salt),
                tier,
                totp_secret: String::new(),
                jurisdiction: u.jurisdiction.clone(),
                status: AccountStatus::Active,
                role: None,
            };
            accounts.insert(id, account.clone());
            by_name.insert(u.username.clone(), id);
            // Dev/staging balances post directly through the ledger so the
            // books stay balanced (custody liability pairs with credits).
            for (asset, amount) in &u.balances {
                let amount = engine::Decimal::parse(amount).unwrap_or(engine::Decimal::zero());
                if amount.is_positive() {
                    let event = ledger::deposit_event(
                        format!("seed:{id}:{asset}"),
                        util::epoch_ms(),
                        id,
                        state::CUSTODY_HOT_ACCOUNT,
                        asset,
                        amount,
                    );
                    let _ = state.ledger.lock().unwrap().post(event);
                }
            }
        }
        for a in &seed.admins {
            let id = next_id;
            next_id += 1;
            let salt = util::random_token(4);
            let account = Account {
                id,
                username: a.username.clone(),
                password_hash: auth::hash_password(&a.password, &salt),
                tier: AccountTier::Institutional,
                totp_secret: String::new(),
                jurisdiction: String::new(),
                status: AccountStatus::Active,
                role: Some(a.role.clone()),
            };
            accounts.insert(id, account);
            by_name.insert(a.username.clone(), id);
        }
    }

    // ---- Jurisdiction table (FR-A7: data, not code). ----
    {
        let mut table = state.jurisdictions.write().unwrap();
        for (country, level) in &seed.jurisdictions {
            table.rules.push(JurisdictionRule {
                country: country.clone(),
                level: level.clone(),
            });
        }
    }

    // ---- Withdrawal policy from seed. ----
    if let Ok(text) = std::fs::read_to_string(
        PathBuf::from(&state.config.config_dir).join("withdrawal_policy.json"),
    ) {
        if let Ok(policy) = serde_json::from_str::<crate::policy::WithdrawalPolicy>(&text) {
            *state.withdrawal_policy.write().unwrap() = policy;
        }
    }

    state
}

async fn run(state: Arc<AppState>) {
    let bind = state.config.bind.clone();
    // Background tasks (production-first: every loop is observable).
    tokio::spawn(ws::ticker_task(state.clone()));
    tokio::spawn(ws::config_activation_task(state.clone()));
    tokio::spawn(ws::reconciliation_task(state.clone()));
    tokio::spawn(ws::hot_wallet_monitor(state.clone()));

    let frontend_dir = state.config.frontend_dir.clone();
    let app = api::api_router()
        .merge(admin::admin_router())
        .route("/v1/stream", axum::routing::get(ws::ws_handler))
        .with_state(state.clone())
        .layer(CorsLayer::permissive())
        .layer(tower_http::trace::TraceLayer::new_for_http())
        // The trading terminal is served by the same binary: one process,
        // zero build step (ADR-006).
        .fallback_service(tower_http::services::ServeDir::new(&frontend_dir));

    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .unwrap_or_else(|e| panic!("cannot bind {bind}: {e}"));
    tracing::info!("Open Asset Listing Platform listening on http://{bind}");
    tracing::info!(
        "serving frontend from {}",
        std::path::Path::new(&frontend_dir).display()
    );
    axum::serve(listener, app).await.expect("server run");
}
