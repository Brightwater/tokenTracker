INSERT INTO model_prices (
    model,
    provider,
    input_per_million,
    output_per_million,
    cache_read_per_million,
    cache_write_per_million,
    updated_at_ms
)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
ON CONFLICT(model) DO UPDATE SET
    provider = excluded.provider,
    input_per_million = excluded.input_per_million,
    output_per_million = excluded.output_per_million,
    cache_read_per_million = excluded.cache_read_per_million,
    cache_write_per_million = excluded.cache_write_per_million,
    updated_at_ms = excluded.updated_at_ms;
