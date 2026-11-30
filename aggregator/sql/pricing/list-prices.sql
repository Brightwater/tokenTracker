SELECT
    model,
    provider,
    input_per_million,
    output_per_million,
    cache_read_per_million,
    cache_write_per_million,
    updated_at_ms
FROM model_prices
ORDER BY model ASC;
