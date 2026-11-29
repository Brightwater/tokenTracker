INSERT INTO daily_model_usage (
    collector_id,
    sequence_number,
    observed_at_ms,
    usage_date,
    client,
    model,
    model_provider,
    input_tokens,
    output_tokens,
    cache_read_tokens,
    cache_write_tokens,
    reasoning_tokens,
    message_count,
    estimated_cost_usd,
    day_cost_is_complete
)
VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
