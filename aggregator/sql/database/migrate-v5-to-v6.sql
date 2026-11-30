ALTER TABLE chat_usage_readings
    ADD COLUMN activity TEXT;

PRAGMA user_version = 6;
