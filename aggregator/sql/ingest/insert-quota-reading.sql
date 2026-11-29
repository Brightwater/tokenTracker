INSERT INTO quota_readings (
    collector_id,
    sequence_number,
    observed_at_ms,
    source_at_ms,
    provider,
    account_id,
    client,
    session_id,
    limit_id,
    window_name,
    window_minutes,
    resets_at_ms,
    used_percent
)
VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
