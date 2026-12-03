//! Server configuration: twelve-factor externalized settings plus the
//! seed data files (assets, markets, users, admins, jurisdictions) that
//! turn the platform's asset-agnostic core into a running venue.
//!
//! Everything asset-specific lives in these DATA files (ADR-001); the
//! repository's engine, ledger, and server source contain no asset names
//! (enforced by tools/audit_asset_agnostic.sh).

use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ServerConfig {
    #[serde(default = "default_bind")]
    pub bind: String,
    /// Directory of static frontend assets.
    #[serde(default = "default_frontend_dir")]
    pub frontend_dir: String,
    /// Directory with seed data files.
    #[serde(default = "default_config_dir")]
    pub config_dir: String,
    /// Horizon base URL (testnet by default; pubnet in production).
    #[serde(default = "default_horizon")]
    pub horizon_url: String,
    /// Mirror listing governance onchain when a Soroban RPC is configured.
    #[serde(default)]
    pub onchain_rpc_url: Option<String>,
    /// Reconciliation cadence, seconds.
    #[serde(default = "default_recon_interval_secs")]
    pub recon_interval_secs: u64,
    /// Rejection: hot wallet may hold at most this fraction of platform
    /// tracked value per asset (FR-W4).
    #[serde(default = "default_hot_ratio")]
    pub hot_wallet_max_ratio: f64,
}

fn default_bind() -> String {
    "0.0.0.0:8080".into()
}
fn default_frontend_dir() -> String {
    "frontend".into()
}
fn default_config_dir() -> String {
    "config".into()
}
fn default_horizon() -> String {
    "https://horizon-testnet.stellar.org".into()
}
fn default_recon_interval_secs() -> u64 {
    60
}
fn default_hot_ratio() -> f64 {
    0.15
}

impl Default for ServerConfig {
    fn default() -> Self {
        serde_json::from_str("{}").unwrap()
    }
}

// ---------------------------------------------------------------------
// Seed data files
// ---------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SeedAsset {
    pub symbol: String,
    pub code: String,
    pub issuer: String,
    pub chain: String,
    pub precision: u8,
    pub lifecycle: String,
    pub supply: String,
    pub holder_count: u64,
    pub home_domain: String,
    #[serde(default)]
    pub auth_revocable: bool,
    #[serde(default)]
    pub auth_clawback: bool,
    #[serde(default)]
    pub issuer_locked: bool,
    #[serde(default)]
    pub toml_verified: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SeedMarket {
    pub id: String,
    pub base: String,
    pub quote: String,
    pub tick_size: String,
    pub min_qty: String,
    pub min_notional: String,
    /// open | post_only | halted
    pub status: String,
    pub fee_schedule_id: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SeedFeeSchedule {
    pub schedule_id: u64,
    pub maker_bps: u32,
    pub taker_bps: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SeedUser {
    pub username: String,
    pub password: String,
    /// unverified | individual | institutional
    pub tier: String,
    #[serde(default)]
    pub jurisdiction: String,
    /// Starting balances: asset -> amount (dev/staging convenience; in
    /// production funds arrive through the deposit pipeline only).
    #[serde(default)]
    pub balances: std::collections::HashMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SeedAdmin {
    pub username: String,
    /// Role: listing_officer | compliance_officer | treasury_operator |
    /// superadmin (viewer is read-only and does not seed actions).
    pub role: String,
    pub password: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SeedFile {
    #[serde(default)]
    pub assets: Vec<SeedAsset>,
    #[serde(default)]
    pub markets: Vec<SeedMarket>,
    #[serde(default)]
    pub fee_schedules: Vec<SeedFeeSchedule>,
    #[serde(default)]
    pub users: Vec<SeedUser>,
    #[serde(default)]
    pub admins: Vec<SeedAdmin>,
    #[serde(default)]
    pub jurisdictions: std::collections::HashMap<String, String>,
}

pub fn load_seed(config_dir: &str) -> Result<SeedFile, String> {
    let path = Path::new(config_dir).join("seed.json");
    let text = std::fs::read_to_string(&path)
        .map_err(|e| format!("cannot read seed file {}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("invalid seed JSON: {e}"))
}

pub fn load_server_config(config_dir: &str) -> Result<ServerConfig, String> {
    let path = Path::new(config_dir).join("server.json");
    if !path.exists() {
        return Ok(ServerConfig::default());
    }
    let text =
        std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("invalid server.json: {e}"))?;
    // Accept both full JSON and a flat file; flat keys map directly.
    let config: ServerConfig =
        serde_json::from_value(value).map_err(|e| format!("invalid server config: {e}"))?;
    Ok(config)
}

/// Twelve-factor environment layer. PaaS platforms (Railway, Coolify,
/// Fly.io, Cloud Run) inject a generic `PORT`; compose files and bare-metal
/// units set the app-specific `OALP_*` vars. Precedence, lowest to highest:
/// server.json file -> environment -> `--bind` and
/// `--config-dir`/`--frontend-dir` CLI flags (applied in main.rs).
/// `OALP_BIND` outranks `PORT` so an explicit app setting always wins over
/// the platform default.
pub fn apply_env_overrides(config: &mut ServerConfig, getenv: &dyn Fn(&str) -> Option<String>) {
    if let Some(bind) = getenv("OALP_BIND") {
        config.bind = bind;
    } else if let Some(port) = getenv("PORT") {
        if let Ok(port) = port.trim().parse::<u16>() {
            config.bind = format!("0.0.0.0:{port}");
        }
    }
    if let Some(v) = getenv("OALP_FRONTEND_DIR") {
        config.frontend_dir = v;
    }
    if let Some(v) = getenv("OALP_CONFIG_DIR") {
        config.config_dir = v;
    }
    if let Some(v) = getenv("OALP_HORIZON_URL") {
        config.horizon_url = v;
    }
    if let Some(v) = getenv("OALP_ONCHAIN_RPC_URL") {
        config.onchain_rpc_url = Some(v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_overrides_bind_port_and_dirs() {
        let env = |k: &str| -> Option<String> {
            match k {
                "PORT" => Some("9999".into()),
                "OALP_FRONTEND_DIR" => Some("/srv/ui".into()),
                _ => None,
            }
        };
        let mut c = ServerConfig::default();
        apply_env_overrides(&mut c, &env);
        assert_eq!(c.bind, "0.0.0.0:9999");
        assert_eq!(c.frontend_dir, "/srv/ui");
        assert_eq!(c.config_dir, "config");
    }

    #[test]
    fn oalp_bind_outranks_paas_port() {
        let env = |k: &str| -> Option<String> {
            match k {
                "PORT" => Some("9999".into()),
                "OALP_BIND" => Some("127.0.0.1:7357".into()),
                _ => None,
            }
        };
        let mut c = ServerConfig::default();
        apply_env_overrides(&mut c, &env);
        assert_eq!(c.bind, "127.0.0.1:7357");
    }

    #[test]
    fn invalid_paas_port_is_ignored() {
        let env = |k: &str| -> Option<String> {
            if k == "PORT" {
                Some("not-a-port".into())
            } else {
                None
            }
        };
        let mut c = ServerConfig::default();
        apply_env_overrides(&mut c, &env);
        assert_eq!(c.bind, "0.0.0.0:8080");
    }

    #[test]
    fn defaults_are_sane() {
        let c = ServerConfig::default();
        assert_eq!(c.bind, "0.0.0.0:8080");
        assert_eq!(c.horizon_url, "https://horizon-testnet.stellar.org");
        assert_eq!(c.recon_interval_secs, 60);
        assert!((c.hot_wallet_max_ratio - 0.15).abs() < 1e-9);
    }
}
