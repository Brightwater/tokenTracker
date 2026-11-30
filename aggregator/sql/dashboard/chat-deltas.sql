WITH series AS (
    SELECT
        collector_id,
        client,
        session_id,
        model,
        model_provider,
        account_id,
        observed_at_ms,
        input_tokens + output_tokens + cache_read_tokens + cache_write_tokens + reasoning_tokens AS total_tokens,
        lag(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens + reasoning_tokens) OVER w AS prior_tokens,
        estimated_cost_usd - lag(estimated_cost_usd) OVER w AS cost_delta
    FROM chat_usage_readings
    WINDOW w AS (
        PARTITION BY collector_id, client, session_id, model, model_provider
        ORDER BY sequence_number
    )
)
SELECT *
FROM series
WHERE observed_at_ms >= unixepoch('now', '-37 days') * 1000
  AND (prior_tokens IS NULL OR total_tokens != prior_tokens)
