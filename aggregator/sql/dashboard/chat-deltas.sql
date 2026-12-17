WITH collector_baseline AS (
    SELECT collector_id, min(observed_at_ms) AS first_observed_at_ms
    FROM chat_usage_readings
    GROUP BY collector_id
),
raw_series AS (
    SELECT
        r.collector_id,
        r.client,
        r.session_id,
        r.model,
        r.model_provider,
        r.account_id,
        r.observed_at_ms,
        coalesce(NULLIF(r.source_at_ms, 0), r.observed_at_ms) AS activity_at_ms,
        b.first_observed_at_ms,
        r.input_tokens,
        r.output_tokens,
        r.cache_read_tokens,
        r.cache_write_tokens,
        r.reasoning_tokens,
        r.estimated_cost_usd,
        r.input_tokens + r.output_tokens + r.cache_read_tokens + r.cache_write_tokens + r.reasoning_tokens AS total_tokens,
        lag(r.input_tokens + r.output_tokens + r.cache_read_tokens + r.cache_write_tokens + r.reasoning_tokens) OVER w AS lag_total,
        lag(r.input_tokens) OVER w AS lag_input,
        lag(r.output_tokens) OVER w AS lag_output,
        lag(r.cache_read_tokens) OVER w AS lag_cache_read,
        lag(r.cache_write_tokens) OVER w AS lag_cache_write,
        lag(r.reasoning_tokens) OVER w AS lag_reasoning,
        lag(r.estimated_cost_usd) OVER w AS lag_cost
    FROM chat_usage_readings r
    JOIN collector_baseline b ON b.collector_id = r.collector_id
    WINDOW w AS (
        PARTITION BY r.collector_id, r.client, r.session_id, r.model, r.model_provider
        ORDER BY r.sequence_number
    )
),
series AS (
    SELECT
        collector_id,
        client,
        session_id,
        model,
        model_provider,
        account_id,
        activity_at_ms,
        total_tokens,
        CASE
            WHEN lag_total IS NOT NULL THEN lag_total
            WHEN observed_at_ms > first_observed_at_ms THEN 0
            ELSE NULL
        END AS prior_tokens,
        CASE
            WHEN lag_input IS NOT NULL THEN input_tokens - lag_input
            WHEN observed_at_ms > first_observed_at_ms THEN input_tokens
            ELSE NULL
        END AS input_delta,
        CASE
            WHEN lag_output IS NOT NULL THEN output_tokens - lag_output
            WHEN observed_at_ms > first_observed_at_ms THEN output_tokens
            ELSE NULL
        END AS output_delta,
        CASE
            WHEN lag_cache_read IS NOT NULL THEN cache_read_tokens - lag_cache_read
            WHEN observed_at_ms > first_observed_at_ms THEN cache_read_tokens
            ELSE NULL
        END AS cache_read_delta,
        CASE
            WHEN lag_cache_write IS NOT NULL THEN cache_write_tokens - lag_cache_write
            WHEN observed_at_ms > first_observed_at_ms THEN cache_write_tokens
            ELSE NULL
        END AS cache_write_delta,
        CASE
            WHEN lag_reasoning IS NOT NULL THEN reasoning_tokens - lag_reasoning
            WHEN observed_at_ms > first_observed_at_ms THEN reasoning_tokens
            ELSE NULL
        END AS reasoning_delta,
        CASE
            WHEN lag_total IS NOT NULL THEN estimated_cost_usd - lag_cost
            WHEN observed_at_ms > first_observed_at_ms THEN estimated_cost_usd
            ELSE NULL
        END AS cost_delta
    FROM raw_series
)
SELECT
    collector_id,
    client,
    session_id,
    model,
    model_provider,
    account_id,
    activity_at_ms AS observed_at_ms,
    total_tokens,
    prior_tokens,
    input_delta,
    output_delta,
    cache_read_delta,
    cache_write_delta,
    reasoning_delta,
    cost_delta
FROM series
WHERE activity_at_ms >= unixepoch('now', '-37 days') * 1000
  AND (prior_tokens IS NULL OR total_tokens != prior_tokens);
