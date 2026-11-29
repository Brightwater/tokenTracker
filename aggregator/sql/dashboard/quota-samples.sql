WITH samples AS (
    SELECT
        q.provider,
        q.account_id,
        a.provider_account_id,
        CASE
            WHEN q.account_id IS NULL THEN q.collector_id
        END AS quota_collector_id,
        CASE
            WHEN q.account_id IS NOT NULL THEN 'account:' || q.account_id
            ELSE 'collector:' || q.collector_id
        END AS account_key,
        q.window_name,
        coalesce(q.limit_id, '') AS limiter,
        coalesce(q.source_at_ms, q.observed_at_ms) AS time_ms,
        q.resets_at_ms,
        q.used_percent,
        q.observed_at_ms,
        q.sequence_number
    FROM quota_readings q
    LEFT JOIN accounts a ON a.account_id = q.account_id
),
ranked AS (
    SELECT
        *,
        row_number() OVER (
            PARTITION BY provider, account_key, window_name, limiter
            ORDER BY time_ms DESC, observed_at_ms DESC, sequence_number DESC
        ) AS rank
    FROM samples
)
SELECT *
FROM ranked
WHERE rank <= 32
ORDER BY provider, account_key, limiter, window_name, time_ms, rank DESC
