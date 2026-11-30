CREATE TABLE IF NOT EXISTS model_prices (
    model TEXT PRIMARY KEY,
    provider TEXT,
    input_per_million REAL NOT NULL,
    output_per_million REAL NOT NULL,
    cache_read_per_million REAL,
    cache_write_per_million REAL,
    updated_at_ms INTEGER NOT NULL
);

PRAGMA user_version = 4;
