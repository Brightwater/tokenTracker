WITH baseline AS (
    SELECT collector_id, min(observed_at_ms) AS first_observed_at_ms
    FROM chat_usage_readings
    GROUP BY collector_id
),
ranked AS (
    SELECT
        r.*,
        b.first_observed_at_ms,
        row_number() OVER (
            PARTITION BY r.collector_id, r.client, r.session_id, r.model, r.model_provider
            ORDER BY r.sequence_number DESC
        ) AS rank
    FROM chat_usage_readings r
    JOIN baseline b ON b.collector_id = r.collector_id
)
SELECT *
FROM ranked
WHERE rank = 1
