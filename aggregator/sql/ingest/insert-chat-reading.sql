INSERT INTO chat_usage_readings (
    collector_id,
    sequence_number,
    observed_at_ms,
    source_at_ms,
    activity,
    session_id,
    client,
    model,
    model_provider,
    account_id,
    input_tokens,
    output_tokens,
    cache_read_tokens,
    cache_write_tokens,
    reasoning_tokens,
    message_count,
    estimated_cost_usd
)
VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
