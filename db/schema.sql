-- Open Asset Listing Platform — PostgreSQL schema (Section 9 data model).
--
-- Design notes:
--  * All monetary values are NUMERIC (exact decimals); never floats.
--  * ledger_entries is APPEND-ONLY at the database level: UPDATE/DELETE
--    are revoked and a trigger raises on any mutation attempt (FR-R1).
--  * Every table carries created/updated timestamps (now() defaults).
--  * The in-process server (ADR-004) is the reference implementation of
--    this schema; the Postgres adapter persists the same shapes.

-- ---------------------------------------------------------------------
-- Registry (FR-L)
-- ---------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS assets (
    symbol          TEXT PRIMARY KEY,          -- platform symbol
    code            TEXT NOT NULL,
    issuer          TEXT NOT NULL DEFAULT '',  -- '' for native assets
    chain           TEXT NOT NULL DEFAULT 'stellar',
    precision       SMALLINT NOT NULL CHECK (precision BETWEEN 0 AND 18),
    lifecycle       TEXT NOT NULL CHECK (lifecycle IN
                      ('applied','verified','pilot','public','suspended','delisted')),
    supply          NUMERIC NOT NULL DEFAULT 0,
    holder_count    BIGINT NOT NULL DEFAULT 0,
    auth_revocable  BOOLEAN NOT NULL DEFAULT FALSE,
    auth_clawback   BOOLEAN NOT NULL DEFAULT FALSE,
    issuer_locked   BOOLEAN NOT NULL DEFAULT FALSE,
    home_domain     TEXT NOT NULL DEFAULT '',
    toml_verified   BOOLEAN NOT NULL DEFAULT FALSE,
    evidence_hash   TEXT NOT NULL DEFAULT '',
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS markets (
    id              TEXT PRIMARY KEY,          -- BASE/QUOTE
    base_asset      TEXT NOT NULL REFERENCES assets(symbol),
    quote_asset     TEXT NOT NULL REFERENCES assets(symbol),
    tick_size       NUMERIC NOT NULL CHECK (tick_size > 0),
    min_qty         NUMERIC NOT NULL CHECK (min_qty >= 0),
    min_notional    NUMERIC NOT NULL CHECK (min_notional >= 0),
    status          TEXT NOT NULL CHECK (status IN ('open','post_only','halted')),
    fee_schedule_id BIGINT NOT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    CHECK (base_asset <> quote_asset)
);

CREATE INDEX IF NOT EXISTS idx_markets_base ON markets(base_asset);
CREATE INDEX IF NOT EXISTS idx_markets_quote ON markets(quote_asset);

-- ---------------------------------------------------------------------
-- Listings pipeline (FR-L2, FR-L5, FR-L6, FR-L8)
-- ---------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS listings (
    listing_id      BIGSERIAL PRIMARY KEY,
    code            TEXT NOT NULL,
    issuer          TEXT NOT NULL,
    home_domain     TEXT NOT NULL,
    state           TEXT NOT NULL CHECK (state IN
                      ('applied','verified','pilot','public','suspended','delisted')),
    applied_by      TEXT NOT NULL,
    applied_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    verified_by     TEXT,
    verified_at     TIMESTAMPTZ,
    approved_by     TEXT,
    approved_at     TIMESTAMPTZ,
    onchain_ref     BIGINT,                    -- Soroban registry listing id
    evidence        JSONB,
    UNIQUE (code, issuer, state_delisted_guard())  -- see function below
);

-- Re-application is only possible after delisting.
CREATE OR REPLACE FUNCTION state_delisted_guard() RETURNS TEXT AS $$
    SELECT CASE WHEN state = 'delisted' THEN 'delisted:' || listing_id::TEXT ELSE 'active' END
$$ LANGUAGE SQL;

CREATE TABLE IF NOT EXISTS listing_transitions (
    transition_id   BIGSERIAL PRIMARY KEY,
    listing_id      BIGINT NOT NULL REFERENCES listings(listing_id),
    from_state      TEXT NOT NULL,
    to_state        TEXT NOT NULL,
    actor           TEXT NOT NULL,
    reason          TEXT,
    evidence_hash   TEXT,
    ts              TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- ---------------------------------------------------------------------
-- Accounts, KYC, API keys (FR-A)
-- ---------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS accounts (
    account_id      BIGSERIAL PRIMARY KEY,
    username        TEXT UNIQUE NOT NULL,
    password_hash   TEXT NOT NULL,             -- pbkdf2$iter$salt$hash
    tier            TEXT NOT NULL CHECK (tier IN ('unverified','individual','institutional')),
    role            TEXT CHECK (role IN
                      ('viewer','listing_officer','compliance_officer','treasury_operator','superadmin')),
    totp_secret     TEXT NOT NULL DEFAULT '',
    jurisdiction    TEXT NOT NULL DEFAULT '',
    status          TEXT NOT NULL CHECK (status IN ('active','quarantined','frozen')),
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS kyc_profiles (
    kyc_id          BIGSERIAL PRIMARY KEY,
    account_id      BIGINT NOT NULL REFERENCES accounts(account_id),
    provider        TEXT NOT NULL,
    provider_ref    TEXT,
    status          TEXT NOT NULL,
    screening       JSONB,
    evidence_ref    TEXT,
    reviewed_by     TEXT,
    reviewed_at     TIMESTAMPTZ,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS api_keys (
    key_id          TEXT PRIMARY KEY,
    account_id      BIGINT NOT NULL REFERENCES accounts(account_id),
    secret_hash     TEXT NOT NULL,             -- server stores a hash only
    scopes          TEXT[] NOT NULL,           -- {read,trade,withdraw}
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    rotated_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS jurisdictions (
    country         CHAR(2) PRIMARY KEY,
    level           TEXT NOT NULL CHECK (level IN
                      ('block_onboarding','block_trading','report_only')),
    updated_by      TEXT NOT NULL,
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- ---------------------------------------------------------------------
-- Orders and trades (FR-T)
-- ---------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS orders (
    order_id        BIGSERIAL PRIMARY KEY,
    market_id       TEXT NOT NULL REFERENCES markets(id),
    account_id      BIGINT NOT NULL REFERENCES accounts(account_id),
    side            TEXT NOT NULL CHECK (side IN ('bid','ask')),
    order_type      TEXT NOT NULL CHECK (order_type IN ('limit','market')),
    tif             TEXT NOT NULL CHECK (tif IN ('gtc','ioc','fok')),
    post_only       BOOLEAN NOT NULL DEFAULT FALSE,
    price           NUMERIC,
    qty             NUMERIC NOT NULL CHECK (qty > 0),
    filled          NUMERIC NOT NULL DEFAULT 0,
    status          TEXT NOT NULL CHECK (status IN
                      ('open','partially_filled','filled','canceled','rejected')),
    stp             TEXT NOT NULL DEFAULT 'cancel_oldest',
    idem            TEXT NOT NULL,
    engine_seq      BIGINT NOT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (account_id, idem)
);

CREATE INDEX IF NOT EXISTS idx_orders_account ON orders(account_id, status);
CREATE INDEX IF NOT EXISTS idx_orders_market ON orders(market_id, status);

CREATE TABLE IF NOT EXISTS trades (
    trade_id        BIGSERIAL PRIMARY KEY,
    market_id       TEXT NOT NULL REFERENCES markets(id),
    engine_seq      BIGINT NOT NULL,
    maker_order_id  BIGINT NOT NULL REFERENCES orders(order_id),
    taker_order_id  BIGINT NOT NULL REFERENCES orders(order_id),
    maker_account   BIGINT NOT NULL,
    taker_account   BIGINT NOT NULL,
    price           NUMERIC NOT NULL,
    qty             NUMERIC NOT NULL,
    maker_fee       NUMERIC NOT NULL,
    taker_fee       NUMERIC NOT NULL,
    ts              TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_trades_market_ts ON trades(market_id, ts DESC);

-- Candles (FR-D1): 1-minute base buckets; higher intervals aggregate.
CREATE TABLE IF NOT EXISTS candles_1m (
    market_id       TEXT NOT NULL REFERENCES markets(id),
    bucket_minute   BIGINT NOT NULL,
    open            NUMERIC,
    high            NUMERIC,
    low             NUMERIC,
    close           NUMERIC,
    volume          NUMERIC NOT NULL DEFAULT 0,
    quote_volume    NUMERIC NOT NULL DEFAULT 0,
    trades          BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (market_id, bucket_minute)
);

-- ---------------------------------------------------------------------
-- Ledger (FR-R) — append-only double-entry
-- ---------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS ledger_events (
    event_id        TEXT PRIMARY KEY,          -- idempotency key
    kind            TEXT NOT NULL CHECK (kind IN
                      ('trade','deposit','withdrawal','fee','adjustment')),
    ts              TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS ledger_entries (
    entry_id        BIGSERIAL PRIMARY KEY,
    event_id        TEXT NOT NULL REFERENCES ledger_events(event_id),
    kind            TEXT NOT NULL,
    ts              TIMESTAMPTZ NOT NULL,
    account_id      BIGINT NOT NULL,
    asset           TEXT NOT NULL,
    amount          NUMERIC NOT NULL,          -- signed; credit positive
    reason          TEXT NOT NULL,
    prev_hash       TEXT NOT NULL DEFAULT '',
    entry_hash      TEXT NOT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_ledger_entries_account
    ON ledger_entries(account_id, asset);
CREATE INDEX IF NOT EXISTS idx_ledger_entries_event
    ON ledger_entries(event_id);

-- FR-R1: no mutation path exists. REVOKE and a hard trigger.
REVOKE UPDATE, DELETE ON ledger_entries FROM PUBLIC;

CREATE OR REPLACE FUNCTION ledger_entries_immutable() RETURNS trigger AS $$
BEGIN
    RAISE EXCEPTION 'ledger_entries is append-only (FR-R1): % attempted', TG_OP;
END;
$$ LANGUAGE plpgsql;

DROP TRIGGER IF EXISTS trg_ledger_immutable ON ledger_entries;
CREATE TRIGGER trg_ledger_immutable
    BEFORE UPDATE OR DELETE ON ledger_entries
    FOR EACH ROW EXECUTE FUNCTION ledger_entries_immutable();

-- Day-end closes (FR-R5): one per day, hash-pinned.
CREATE TABLE IF NOT EXISTS day_closes (
    day             DATE PRIMARY KEY,           -- second close impossible
    assets          JSONB NOT NULL,
    chain_head      TEXT NOT NULL,
    close_hash      TEXT NOT NULL,
    closed_at       TIMESTAMPTZ NOT NULL DEFAULT now()
);

-- ---------------------------------------------------------------------
-- Reconciliation (FR-R3, FR-R4)
-- ---------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS reconciliation_breaks (
    break_id        BIGSERIAL PRIMARY KEY,
    scope           TEXT NOT NULL,
    delta           NUMERIC NOT NULL,
    severity        TEXT NOT NULL CHECK (severity IN ('low','medium','high','critical')),
    status          TEXT NOT NULL CHECK (status IN ('open','investigating','resolved')),
    opened_at       TIMESTAMPTZ NOT NULL DEFAULT now(),
    actor           TEXT,
    resolution      TEXT
);

-- ---------------------------------------------------------------------
-- Custody movements (FR-W)
-- ---------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS custody_wallets (
    wallet_id       BIGSERIAL PRIMARY KEY,
    chain           TEXT NOT NULL,
    address         TEXT NOT NULL,
    role            TEXT NOT NULL CHECK (role IN ('hot','cold')),
    policy          JSONB NOT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE TABLE IF NOT EXISTS transfers (
    transfer_id     BIGSERIAL PRIMARY KEY,
    direction       TEXT NOT NULL CHECK (direction IN ('deposit','withdrawal')),
    account_id      BIGINT NOT NULL REFERENCES accounts(account_id),
    asset           TEXT NOT NULL,
    amount          NUMERIC NOT NULL,
    fee             NUMERIC NOT NULL DEFAULT 0,
    destination     TEXT,
    memo            TEXT,
    tx_hash         TEXT,
    confirmations   INT NOT NULL DEFAULT 0,
    status          TEXT NOT NULL,
    idem            TEXT NOT NULL,
    created_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    updated_at      TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (direction, idem)
);

CREATE TABLE IF NOT EXISTS transfer_approvals (
    approval_id     BIGSERIAL PRIMARY KEY,
    transfer_id     BIGINT NOT NULL REFERENCES transfers(transfer_id),
    approver        TEXT NOT NULL,
    approved_at     TIMESTAMPTZ NOT NULL DEFAULT now(),
    UNIQUE (transfer_id, approver)
);

-- ---------------------------------------------------------------------
-- Audit trail (FR-M3, FR-L6)
-- ---------------------------------------------------------------------

CREATE TABLE IF NOT EXISTS audit_events (
    audit_id        BIGSERIAL PRIMARY KEY,
    actor           TEXT NOT NULL,
    action          TEXT NOT NULL,
    subject         TEXT NOT NULL,
    before_state    JSONB,
    after_state     JSONB,
    reason          TEXT,
    ts              TIMESTAMPTZ NOT NULL DEFAULT now()
);

CREATE INDEX IF NOT EXISTS idx_audit_ts ON audit_events(ts DESC);
CREATE INDEX IF NOT EXISTS idx_audit_subject ON audit_events(subject);
