WITH ranked AS (
    SELECT
        *,
        row_number() OVER (
            PARTITION BY collector_id, client, session_id, model, model_provider
            ORDER BY sequence_number DESC
        ) AS rank
    FROM chat_usage_readings
)
SELECT *
FROM ranked
WHERE rank = 1
