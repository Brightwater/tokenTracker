SELECT coalesce(sum(last_committed_sequence), 0)
FROM collectors
