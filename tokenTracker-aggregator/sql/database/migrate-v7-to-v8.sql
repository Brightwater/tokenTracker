CREATE INDEX IF NOT EXISTS chat_usage_partition
    ON chat_usage_readings (collector_id, client, session_id, model, model_provider, sequence_number);

PRAGMA user_version = 8;
