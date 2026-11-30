SELECT DISTINCT
    q.collector_id,
    q.provider,
    q.account_id,
    a.provider_account_id
FROM quota_readings q
LEFT JOIN accounts a ON a.account_id = q.account_id
