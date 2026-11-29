INSERT INTO accounts (provider, provider_account_id)
VALUES (?, ?)
ON CONFLICT (provider, provider_account_id)
DO UPDATE SET provider = excluded.provider
RETURNING account_id
