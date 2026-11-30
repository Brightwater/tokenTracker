SELECT
    q.collector_id,
    q.provider,
    q.account_id,
    a.provider_account_id,
    coalesce(q.limit_id, '') AS limiter,
    q.window_name,
    q.window_minutes,
    coalesce(q.source_at_ms, q.observed_at_ms) AS time_ms,
    q.resets_at_ms,
    q.used_percent
FROM quota_readings q
LEFT JOIN accounts a ON a.account_id = q.account_id
WHERE coalesce(q.source_at_ms, q.observed_at_ms) >= unixepoch('now', '-37 days') * 1000
