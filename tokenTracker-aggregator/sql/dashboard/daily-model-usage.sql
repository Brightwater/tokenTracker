SELECT
    usage_date,
    client,
    model,
    max(NULLIF(model_provider, '')) AS model_provider,
    sum(input_tokens) AS input_tokens,
    sum(cache_read_tokens) AS cache_read_tokens,
    sum(cache_write_tokens) AS cache_write_tokens,
    sum(output_tokens) AS output_tokens,
    sum(reasoning_tokens) AS reasoning_tokens
FROM daily_model_usage
WHERE usage_date >= date('now', '-366 days')
GROUP BY usage_date, client, model
