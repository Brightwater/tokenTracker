SELECT
    c.collector_id,
    max(
        coalesce((SELECT max(observed_at_ms) FROM chat_usage_readings r WHERE r.collector_id = c.collector_id), 0),
        coalesce((SELECT max(observed_at_ms) FROM daily_model_usage d WHERE d.collector_id = c.collector_id), 0),
        coalesce((SELECT max(observed_at_ms) FROM quota_readings q WHERE q.collector_id = c.collector_id), 0)
    ) AS last_event_ms,
    (
        SELECT count(*)
        FROM (
            SELECT DISTINCT client, session_id
            FROM chat_usage_readings r
            WHERE r.collector_id = c.collector_id
        )
    ) AS chat_count
FROM collectors c
ORDER BY c.collector_id ASC
