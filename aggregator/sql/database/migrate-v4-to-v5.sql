ALTER TABLE chat_usage_readings
    ADD COLUMN source_at_ms INTEGER;

PRAGMA user_version = 5;
