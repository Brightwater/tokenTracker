-- Initial schema. Timestamps are Unix milliseconds in UTC. observed_at_ms is the
-- collector's scan time. Keep Tokscale's estimated USD cost alongside its source
-- reading so the aggregator can calculate dashboard totals.

-- Each collector assigns consecutive event numbers starting at 1 across all event types.
-- Ingestion reads the checkpoint inside a write transaction, skips committed numbers,
-- and accepts only the next consecutive events. Commit their rows and checkpoint together.
CREATE TABLE IF NOT EXISTS collectors (
    collector_id TEXT PRIMARY KEY NOT NULL,
    last_committed_sequence INTEGER NOT NULL DEFAULT 0 CHECK (last_committed_sequence >= 0)
);

-- Two machines reporting the same provider account share this identity.
CREATE TABLE IF NOT EXISTS accounts (
    account_id INTEGER PRIMARY KEY,
    provider TEXT NOT NULL,
    provider_account_id TEXT NOT NULL,
    UNIQUE (provider, provider_account_id)
);

-- One cumulative chat/model observation. Session IDs may be unavailable.
-- Attribute changes between readings only when the paying account is known.
CREATE TABLE IF NOT EXISTS chat_usage_readings (
    collector_id TEXT NOT NULL REFERENCES collectors,
    sequence_number INTEGER NOT NULL CHECK (sequence_number >= 1),
    observed_at_ms INTEGER NOT NULL,
    source_at_ms INTEGER,
    activity TEXT,
    title TEXT,
    client TEXT NOT NULL,
    session_id TEXT,
    model TEXT NOT NULL,
    model_provider TEXT,
    account_id INTEGER REFERENCES accounts,
    input_tokens INTEGER NOT NULL CHECK (input_tokens >= 0),
    output_tokens INTEGER NOT NULL CHECK (output_tokens >= 0),
    cache_read_tokens INTEGER NOT NULL CHECK (cache_read_tokens >= 0),
    cache_write_tokens INTEGER NOT NULL CHECK (cache_write_tokens >= 0),
    reasoning_tokens INTEGER NOT NULL CHECK (reasoning_tokens >= 0),
    message_count INTEGER NOT NULL CHECK (message_count >= 0),
    estimated_cost_usd REAL,
    PRIMARY KEY (collector_id, sequence_number)
);

CREATE INDEX IF NOT EXISTS chat_usage_history
    ON chat_usage_readings (collector_id, client, session_id, model, observed_at_ms);

CREATE INDEX IF NOT EXISTS chat_usage_partition
    ON chat_usage_readings (collector_id, client, session_id, model, model_provider, sequence_number);

-- Tokscale also reports history by calendar day without session or account identity.
-- A completed day arrives once. Its model rows share one event sequence number.
-- These rows and the chat readings are alternative views of the same usage.
CREATE TABLE IF NOT EXISTS daily_model_usage (
    collector_id TEXT NOT NULL REFERENCES collectors,
    sequence_number INTEGER NOT NULL CHECK (sequence_number >= 1),
    usage_date TEXT NOT NULL, -- YYYY-MM-DD as reported by Tokscale
    observed_at_ms INTEGER NOT NULL,
    client TEXT NOT NULL,
    model TEXT NOT NULL,
    model_provider TEXT NOT NULL DEFAULT '', -- empty when the source omits the provider
    input_tokens INTEGER NOT NULL CHECK (input_tokens >= 0),
    output_tokens INTEGER NOT NULL CHECK (output_tokens >= 0),
    cache_read_tokens INTEGER NOT NULL CHECK (cache_read_tokens >= 0),
    cache_write_tokens INTEGER NOT NULL CHECK (cache_write_tokens >= 0),
    reasoning_tokens INTEGER NOT NULL CHECK (reasoning_tokens >= 0),
    message_count INTEGER NOT NULL CHECK (message_count >= 0),
    day_cost_is_complete INTEGER CHECK (day_cost_is_complete IN (0, 1)), -- whole source day
    estimated_cost_usd REAL,
    PRIMARY KEY (collector_id, usage_date, client, model, model_provider)
);

-- One observation of one quota window. The session identifies where we saw the
-- reading. The percentage describes the account's window and is never additive.
CREATE TABLE IF NOT EXISTS quota_readings (
    collector_id TEXT NOT NULL REFERENCES collectors,
    sequence_number INTEGER NOT NULL CHECK (sequence_number >= 1),
    observed_at_ms INTEGER NOT NULL,
    source_at_ms INTEGER,
    provider TEXT NOT NULL,
    account_id INTEGER REFERENCES accounts,
    client TEXT,
    session_id TEXT,
    limit_id TEXT,
    window_name TEXT NOT NULL,
    window_minutes INTEGER CHECK (window_minutes > 0),
    resets_at_ms INTEGER,
    used_percent REAL NOT NULL CHECK (used_percent BETWEEN 0 AND 100),
    PRIMARY KEY (collector_id, sequence_number, window_name)
);

CREATE INDEX IF NOT EXISTS account_quota_history
    ON quota_readings (account_id, limit_id, window_name, observed_at_ms);

CREATE TABLE IF NOT EXISTS model_prices (
    model TEXT PRIMARY KEY,
    provider TEXT,
    input_per_million REAL NOT NULL,
    output_per_million REAL NOT NULL,
    cache_read_per_million REAL,
    cache_write_per_million REAL,
    updated_at_ms INTEGER NOT NULL
);

PRAGMA user_version = 8;
