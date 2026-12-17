-- Readings from a collector's initial backfill establish a baseline.
-- Brand-new chats observed after that initial sync count their first message immediately.
WITH collector_baseline AS (
    SELECT collector_id, min(observed_at_ms) AS first_observed_at_ms
    FROM chat_usage_readings
    GROUP BY collector_id
),
series AS (
    SELECT
        r.collector_id,
        r.client,
        r.session_id,
        r.model,
        r.model_provider,
        r.observed_at_ms,
        coalesce(NULLIF(r.source_at_ms, 0), r.observed_at_ms) AS activity_at_ms,
        b.first_observed_at_ms,
        r.input_tokens,
        r.output_tokens,
        r.cache_read_tokens,
        r.cache_write_tokens,
        r.reasoning_tokens,
        lag(r.input_tokens) OVER w AS prev_input,
        lag(r.output_tokens) OVER w AS prev_output,
        lag(r.cache_read_tokens) OVER w AS prev_cache_read,
        lag(r.cache_write_tokens) OVER w AS prev_cache_write,
        lag(r.reasoning_tokens) OVER w AS prev_reasoning
    FROM chat_usage_readings r
    JOIN collector_baseline b ON b.collector_id = r.collector_id
    WINDOW w AS (
        PARTITION BY r.collector_id, r.client, r.session_id, r.model, r.model_provider
        ORDER BY r.sequence_number
    )
),
changes AS (
    SELECT
        collector_id,
        client,
        session_id,
        model,
        model_provider,
        activity_at_ms,
        CASE
            WHEN prev_input IS NOT NULL THEN max(0, input_tokens - prev_input)
            WHEN observed_at_ms > first_observed_at_ms THEN max(0, input_tokens)
            ELSE NULL
        END AS input_tokens,
        CASE
            WHEN prev_output IS NOT NULL THEN max(0, output_tokens - prev_output)
            WHEN observed_at_ms > first_observed_at_ms THEN max(0, output_tokens)
            ELSE NULL
        END AS output_tokens,
        CASE
            WHEN prev_cache_read IS NOT NULL THEN max(0, cache_read_tokens - prev_cache_read)
            WHEN observed_at_ms > first_observed_at_ms THEN max(0, cache_read_tokens)
            ELSE NULL
        END AS cache_read_tokens,
        CASE
            WHEN prev_cache_write IS NOT NULL THEN max(0, cache_write_tokens - prev_cache_write)
            WHEN observed_at_ms > first_observed_at_ms THEN max(0, cache_write_tokens)
            ELSE NULL
        END AS cache_write_tokens,
        CASE
            WHEN prev_reasoning IS NOT NULL THEN max(0, reasoning_tokens - prev_reasoning)
            WHEN observed_at_ms > first_observed_at_ms THEN max(0, reasoning_tokens)
            ELSE NULL
        END AS reasoning_tokens
    FROM series
)
SELECT
    collector_id,
    client,
    session_id,
    model,
    model_provider,
    activity_at_ms / 3600000 * 3600000 AS hour_ms,
    sum(input_tokens) AS input_tokens,
    sum(output_tokens) AS output_tokens,
    sum(cache_read_tokens) AS cache_read_tokens,
    sum(cache_write_tokens) AS cache_write_tokens,
    sum(reasoning_tokens) AS reasoning_tokens
FROM changes
WHERE input_tokens IS NOT NULL
  AND (input_tokens + output_tokens + cache_read_tokens + cache_write_tokens + reasoning_tokens) > 0
  AND activity_at_ms >= unixepoch('now', '-32 days') * 1000
GROUP BY collector_id, client, session_id, model, model_provider, hour_ms;
