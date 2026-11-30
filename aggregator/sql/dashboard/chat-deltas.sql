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
        input_tokens - lag(input_tokens) OVER w AS input_delta,
        output_tokens - lag(output_tokens) OVER w AS output_delta,
        cache_read_tokens - lag(cache_read_tokens) OVER w AS cache_read_delta,
        cache_write_tokens - lag(cache_write_tokens) OVER w AS cache_write_delta,
        reasoning_tokens - lag(reasoning_tokens) OVER w AS reasoning_delta,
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
