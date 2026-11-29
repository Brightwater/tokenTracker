-- Collapse the same account sample seen on multiple machines before taking differences.
-- Antigravity reports each model group (for example, gemini-models or claude-and-gpt-models)
-- in accounts.provider_account_id, so map Antigravity chat models to their matching group.
WITH samples AS (
    SELECT
        q.provider,
        q.account_id,
        a.provider_account_id,
        CASE
            WHEN q.account_id IS NULL THEN q.collector_id
        END AS quota_collector_id,
        CASE
            WHEN q.account_id IS NOT NULL THEN 'account:' || q.account_id
            ELSE 'collector:' || q.collector_id
        END AS account_key,
        CASE
            WHEN lower(q.provider) = 'antigravity' THEN lower(coalesce(a.provider_account_id, ''))
            ELSE ''
        END AS quota_scope,
        coalesce(q.limit_id, '') AS limiter,
        q.window_name,
        coalesce(q.source_at_ms, q.observed_at_ms) AS t,
        min(q.used_percent) AS used,
        max(q.used_percent) AS highest,
        min(q.resets_at_ms) AS reset
    FROM quota_readings q
    LEFT JOIN accounts a ON a.account_id = q.account_id
    WHERE coalesce(q.source_at_ms, q.observed_at_ms) >= unixepoch('now', '-37 days') * 1000
    GROUP BY
        q.provider,
        q.account_id,
        a.provider_account_id,
        quota_collector_id,
        account_key,
        quota_scope,
        limiter,
        q.window_name,
        t
),
intervals AS (
    SELECT
        *,
        lag(t) OVER w AS start,
        lag(used) OVER w AS previous,
        lag(highest) OVER w AS prior_highest,
        lag(reset) OVER w AS prior_reset
    FROM samples
    WINDOW w AS (PARTITION BY provider, account_key, limiter, window_name ORDER BY t)
),
increases AS (
    SELECT *
    FROM intervals
    WHERE used > previous
      AND highest = used
      AND prior_highest = previous
      AND reset IS NOT NULL
      AND reset > t
      AND (abs(reset - prior_reset) <= 60000 OR (previous = 0 AND prior_reset IS NULL))
      AND t >= unixepoch('now', '-30 days') * 1000
),
readings AS (
    SELECT
        collector_id,
        client,
        model,
        model_provider,
        session_id,
        account_id,
        observed_at_ms,
        lower(client) IN ('antigravity', 'antigravity-cli', 'antigravity-extension') AS is_antigravity,
        CASE
            WHEN lower(client) NOT IN ('antigravity', 'antigravity-cli', 'antigravity-extension') THEN NULL
            WHEN lower(model) LIKE 'gemini%'
                OR lower(coalesce(model_provider, '')) = 'google' THEN 'gemini-models'
            WHEN lower(model) LIKE 'claude%'
                OR lower(model) LIKE 'gpt%'
                OR lower(coalesce(model_provider, '')) IN ('anthropic', 'openai') THEN 'claude-and-gpt-models'
            ELSE NULL
        END AS antigravity_group,
        input_tokens + output_tokens + cache_read_tokens + cache_write_tokens + reasoning_tokens AS total,
        lag(input_tokens + output_tokens + cache_read_tokens + cache_write_tokens + reasoning_tokens) OVER series AS prior,
        estimated_cost_usd - lag(estimated_cost_usd) OVER series AS cost_delta,
        coalesce(source_price_coverage, '') IN ('partial', 'none')
            OR coalesce(lag(source_price_coverage) OVER series, '') IN ('partial', 'none') AS incomplete
    FROM chat_usage_readings
    WINDOW series AS (PARTITION BY collector_id, client, session_id, model, model_provider ORDER BY sequence_number)
),
identities AS (
    SELECT
        q.collector_id,
        lower(q.provider) AS provider,
        CASE
            WHEN lower(q.provider) = 'antigravity' THEN lower(coalesce(a.provider_account_id, ''))
            ELSE ''
        END AS quota_scope,
        CASE
            WHEN count(DISTINCT q.account_id) = 1 AND count(*) = count(q.account_id) THEN min(q.account_id)
        END AS inferred
    FROM quota_readings q
    LEFT JOIN accounts a ON a.account_id = q.account_id
    GROUP BY
        q.collector_id,
        lower(q.provider),
        CASE
            WHEN lower(q.provider) = 'antigravity' THEN lower(coalesce(a.provider_account_id, ''))
            ELSE ''
        END
),
candidates AS (
    SELECT
        i.provider,
        i.account_key,
        i.limiter,
        i.window_name,
        i.t,
        r.collector_id,
        r.client,
        r.session_id,
        min(
            CASE
                WHEN r.total > r.prior
                    AND r.session_id IS NOT NULL
                    AND coalesce(r.account_id, d.inferred) = i.account_id
                THEN 1
                ELSE 0
            END
        ) AS eligible,
        CASE
            WHEN min(CASE WHEN r.cost_delta > 0 AND NOT r.incomplete THEN 1 ELSE 0 END) = 1
            THEN sum(r.cost_delta)
        END AS cost
    FROM increases i
    JOIN readings r
        ON r.observed_at_ms > i.start
        AND r.observed_at_ms <= i.t
        AND (r.prior IS NULL OR r.total != r.prior)
        AND (
            r.account_id = i.account_id
            OR (
                r.account_id IS NULL
                AND (
                    (
                        lower(i.provider) = 'antigravity'
                        AND r.is_antigravity = 1
                        AND (r.antigravity_group = i.quota_scope OR r.antigravity_group IS NULL)
                    )
                    OR (
                        lower(i.provider) != 'antigravity'
                        AND r.is_antigravity = 0
                        AND lower(i.provider) IN (lower(r.client), lower(r.model_provider))
                    )
                )
            )
        )
    LEFT JOIN identities d
        ON d.collector_id = r.collector_id
        AND d.provider = lower(i.provider)
        AND d.quota_scope = CASE
            WHEN lower(i.provider) = 'antigravity' THEN r.antigravity_group
            ELSE ''
        END
    WHERE coalesce(r.account_id, d.inferred) = i.account_id
       OR coalesce(r.account_id, d.inferred) IS NULL
    GROUP BY
        i.provider,
        i.account_key,
        i.limiter,
        i.window_name,
        i.t,
        r.collector_id,
        r.client,
        r.session_id
)
SELECT
    i.provider,
    i.account_id,
    i.provider_account_id,
    i.quota_collector_id,
    i.account_key,
    i.limiter,
    i.window_name,
    i.t,
    i.used - i.previous AS points,
    c.collector_id,
    c.client,
    c.session_id,
    coalesce(c.eligible, 0) AS eligible,
    c.cost
FROM increases i
LEFT JOIN candidates c USING (provider, account_key, limiter, window_name, t)
ORDER BY i.provider, i.account_key, i.limiter, i.window_name, i.t
