SELECT coalesce((SELECT sum(last_committed_sequence) FROM collectors), 0)
     + coalesce((SELECT max(updated_at_ms) FROM model_prices), 0)
