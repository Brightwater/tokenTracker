-- The first observation establishes a baseline. Only subsequent growth has an observed time.
WITH changes AS (
    SELECT collector_id, client, session_id, model, observed_at_ms,
        max(0, input_tokens - lag(input_tokens) OVER series) AS input_tokens,
        max(0, output_tokens - lag(output_tokens) OVER series) AS output_tokens,
        max(0, cache_read_tokens - lag(cache_read_tokens) OVER series) AS cache_read_tokens,
        max(0, cache_write_tokens - lag(cache_write_tokens) OVER series) AS cache_write_tokens,
        max(0, reasoning_tokens - lag(reasoning_tokens) OVER series) AS reasoning_tokens
    FROM chat_usage_readings
    WINDOW series AS (PARTITION BY collector_id, client, session_id, model, model_provider ORDER BY sequence_number)
)
SELECT collector_id, client, session_id, model, observed_at_ms / 3600000 * 3600000 AS hour_ms,
    sum(input_tokens) AS input_tokens, sum(output_tokens) AS output_tokens,
    sum(cache_read_tokens) AS cache_read_tokens, sum(cache_write_tokens) AS cache_write_tokens,
    sum(reasoning_tokens) AS reasoning_tokens
FROM changes
WHERE input_tokens IS NOT NULL AND observed_at_ms >= unixepoch('now', '-32 days') * 1000
GROUP BY collector_id, client, session_id, model, hour_ms
