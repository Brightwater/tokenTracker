use axum::{
    body::to_bytes,
    extract::State,
    http::{HeaderMap, StatusCode, header},
};
use token_tracker_aggregator::{dashboard, database, routes::AppState};
use token_tracker_protocol::dashboard::Dashboard;

/// Checks that concurrent chats split a measured increase by interval cost and missing prices leave it unassigned.
#[tokio::test]
async fn apportions_overlapping_quota_by_cost_growth() {
    let temp = tempfile::tempdir().unwrap();
    let db = database::connect(&temp.path().join("quota.db"))
        .await
        .unwrap();
    sqlx::raw_sql("INSERT INTO collectors VALUES ('vm',12);
        INSERT INTO accounts VALUES (1,'Demo','test');
        WITH samples(seq,seconds,pct) AS (VALUES (1,-60,40),(7,-30,50),(12,0,55))
        INSERT INTO quota_readings(collector_id,sequence_number,observed_at_ms,provider,account_id,window_name,resets_at_ms,used_percent)
        SELECT 'vm',seq,(unixepoch()+seconds)*1000,'Demo',1,'5h',(unixepoch()+3600)*1000,pct FROM samples;
        WITH readings(seq,seconds,chat,model,n,cost) AS (VALUES
            (2,-65,'a','x',100,50),(3,-65,'a','y',10,1),(4,-65,'b','x',200,90),
            (5,-50,'a','x',101,51),(6,-48,'a','y',16,3),(8,-40,'b','x',205,91),
            (9,-20,'a','x',110,NULL),(10,-15,'b','x',206,92))
        INSERT INTO chat_usage_readings(collector_id,sequence_number,observed_at_ms,client,session_id,model,
            input_tokens,output_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,message_count,estimated_cost_usd)
        SELECT 'vm',seq,(unixepoch()+seconds)*1000,'demo',chat,model,n,0,0,0,0,1,cost FROM readings;")
        .execute(&db).await.unwrap();
    let response = dashboard::get(State(AppState::new(db)), HeaderMap::new())
        .await
        .unwrap();
    let bytes = to_bytes(response.into_body(), 100_000).await.unwrap();
    let data: Dashboard = serde_json::from_slice(&bytes).unwrap();
    for (id, expected) in [(Some("a"), 7.5), (Some("b"), 2.5), (None, 5.0)] {
        let actual: f64 = data
            .estimates
            .iter()
            .filter(|e| e.chat.as_ref().and_then(|c| c.session.as_deref()) == id)
            .map(|e| e.points)
            .sum();
        assert!((actual - expected).abs() < 1e-9);
    }
}

/// Verifies latest-model totals, baseline exclusion, collector isolation, and conditional polling.
#[tokio::test]
async fn overview_counts_latest_totals_and_only_observed_growth() {
    let temp = tempfile::tempdir().unwrap();
    let db = database::connect(&temp.path().join("dashboard.db"))
        .await
        .unwrap();
    sqlx::raw_sql(
        "INSERT INTO collectors VALUES ('vm',3),('laptop',1);
        INSERT INTO chat_usage_readings
          (collector_id,sequence_number,observed_at_ms,client,session_id,model,input_tokens,
           output_tokens,cache_read_tokens,cache_write_tokens,reasoning_tokens,message_count)
        VALUES ('vm',1,unixepoch()*1000,'client','chat','first',20,0,0,0,0,1),
               ('vm',2,unixepoch()*1000,'client','chat','first',35,0,0,0,0,2),
               ('vm',3,unixepoch()*1000,'client','chat','second',70,0,0,0,0,1),
               ('laptop',1,unixepoch()*1000,'client','chat','first',80,0,0,0,0,1);",
    )
    .execute(&db)
    .await
    .unwrap();
    let app_state = AppState::new(db);
    let response = dashboard::get(State(app_state.clone()), HeaderMap::new())
        .await
        .unwrap();
    let mut next = HeaderMap::new();
    next.insert(
        header::IF_NONE_MATCH,
        response.headers()[header::ETAG].clone(),
    );
    let bytes = to_bytes(response.into_body(), 100_000).await.unwrap();
    let snapshot: Dashboard = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(snapshot.chats.len(), 3);
    assert_eq!(
        snapshot.chats.iter().map(|r| r.tokens.input).sum::<i64>(),
        185
    );
    assert_eq!(snapshot.activity.len(), 1);
    assert_eq!(snapshot.activity[0].tokens.input, 15);
    assert_eq!(
        dashboard::get(State(app_state), next)
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_MODIFIED
    );
}

/// Checks that idle gaps beyond 10 minutes and minor reset-time jitter still attribute quota increases.
#[tokio::test]
async fn attributes_increase_after_idle_gap_and_reset_jitter() {
    let temp = tempfile::tempdir().unwrap();
    let db = database::connect(&temp.path().join("idle.db"))
        .await
        .unwrap();
    sqlx::raw_sql(
        "INSERT INTO collectors VALUES ('vm', 4);
        INSERT INTO accounts VALUES (1, 'Codex', 'account-1');
        INSERT INTO quota_readings
            (collector_id, sequence_number, observed_at_ms, provider, account_id, window_name, resets_at_ms, used_percent)
        VALUES
            ('vm', 1, (unixepoch() - 1800) * 1000, 'Codex', 1, '5h', (unixepoch() + 3600) * 1000, 10.0),
            ('vm', 4, unixepoch() * 1000, 'Codex', 1, '5h', (unixepoch() + 3602) * 1000, 15.0);
        INSERT INTO chat_usage_readings
            (collector_id, sequence_number, observed_at_ms, client, session_id, model, model_provider,
             input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens, message_count, estimated_cost_usd)
        VALUES
            ('vm', 2, (unixepoch() - 1810) * 1000, 'codex', 'idle-chat', 'gpt-6-astra', 'openai', 100, 0, 0, 0, 0, 1, 1.0),
            ('vm', 3, (unixepoch() - 5) * 1000, 'codex', 'idle-chat', 'gpt-6-astra', 'openai', 200, 0, 0, 0, 0, 2, 2.0);",
    )
    .execute(&db)
    .await
    .unwrap();

    let response = dashboard::get(State(AppState::new(db)), HeaderMap::new())
        .await
        .unwrap();
    let bytes = to_bytes(response.into_body(), 100_000).await.unwrap();
    let data: Dashboard = serde_json::from_slice(&bytes).unwrap();
    let points: f64 = data
        .estimates
        .iter()
        .filter(|e| e.chat.as_ref().and_then(|c| c.session.as_deref()) == Some("idle-chat"))
        .map(|e| e.points)
        .sum();
    assert!((points - 5.0).abs() < 1e-9);
}

/// Checks Antigravity model-group attribution, fresh-window starts, and isolation from other clients.
#[tokio::test]
async fn maps_antigravity_models_to_separate_quota_groups() {
    let temp = tempfile::tempdir().unwrap();
    let db = database::connect(&temp.path().join("antigravity.db"))
        .await
        .unwrap();
    sqlx::raw_sql(
        "INSERT INTO collectors VALUES ('vm', 20);
        INSERT INTO accounts VALUES
            (1, 'Antigravity', 'gemini-models'),
            (2, 'Antigravity', 'claude-and-gpt-models'),
            (3, 'Anthropic', 'claude-pro');

        -- Gemini group grows 10 -> 14 within an active window; Claude/GPT group starts from 0 (NULL reset) -> 6.
        -- Separate Anthropic account also grows 20 -> 25 to verify antigravity-cli Claude rows do not contaminate it.
        INSERT INTO quota_readings
            (collector_id, sequence_number, observed_at_ms, provider, account_id, window_name, resets_at_ms, used_percent)
        VALUES
            ('vm', 1, (unixepoch() - 60) * 1000, 'Antigravity', 1, '5h', (unixepoch() + 3600) * 1000, 10.0),
            ('vm', 2, (unixepoch() - 60) * 1000, 'Antigravity', 2, '5h', NULL, 0.0),
            ('vm', 3, (unixepoch() - 60) * 1000, 'Anthropic', 3, '5h', (unixepoch() + 3600) * 1000, 20.0),
            ('vm', 10, (unixepoch() - 30) * 1000, 'Antigravity', 1, '5h', (unixepoch() + 3600) * 1000, 14.0),
            ('vm', 11, (unixepoch() - 30) * 1000, 'Antigravity', 2, '5h', (unixepoch() + 3600) * 1000, 6.0),
            ('vm', 12, (unixepoch() - 30) * 1000, 'Anthropic', 3, '5h', (unixepoch() + 3600) * 1000, 25.0),
            -- Second interval with an unmapped Antigravity model must stay unassigned.
            ('vm', 15, unixepoch() * 1000, 'Antigravity', 1, '5h', (unixepoch() + 3600) * 1000, 17.0);

        INSERT INTO chat_usage_readings
            (collector_id, sequence_number, observed_at_ms, client, session_id, model, model_provider,
             input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens, message_count, estimated_cost_usd)
        VALUES
            -- Baselines before -60s
            ('vm', 4, (unixepoch() - 65) * 1000, 'antigravity-cli', 'mixed', 'gemini-4-neon', 'google', 100, 0, 0, 0, 0, 1, 1.0),
            ('vm', 5, (unixepoch() - 65) * 1000, 'antigravity-cli', 'mixed', 'claude-opus-4-6', 'anthropic', 100, 0, 0, 0, 0, 1, 2.0),
            ('vm', 6, (unixepoch() - 65) * 1000, 'antigravity-cli', 'gpt-chat', 'gpt-oss-120b-medium', 'openai', 100, 0, 0, 0, 0, 1, 1.0),
            ('vm', 7, (unixepoch() - 65) * 1000, 'gemini', 'standalone-gemini', 'gemini-3.1-pro', 'google', 100, 0, 0, 0, 0, 1, 10.0),
            ('vm', 8, (unixepoch() - 65) * 1000, 'claude', 'claude-code', 'claude-opus-4-6', 'anthropic', 100, 0, 0, 0, 0, 1, 1.0),
            ('vm', 9, (unixepoch() - 65) * 1000, 'antigravity-cli', 'mystery', 'unknown', 'antigravity', 100, 0, 0, 0, 0, 1, 1.0),

            -- Growth in [-60s, -30s]:
            -- - 'mixed' grows on Gemini (+$3) and Claude (+$4)
            -- - 'gpt-chat' grows on GPT (+$2), sharing Claude/GPT group with 'mixed' in 2:1 ratio (4.0 pp vs 2.0 pp)
            -- - 'standalone-gemini' grows on Gemini CLI (+$10), must not affect Antigravity Gemini group
            -- - 'claude-code' grows on Anthropic (+$5), must get all 5.0 pp of Anthropic without 'mixed' interfering
            ('vm', 13, (unixepoch() - 45) * 1000, 'antigravity-cli', 'mixed', 'gemini-4-neon', 'google', 200, 0, 0, 0, 0, 2, 4.0),
            ('vm', 14, (unixepoch() - 44) * 1000, 'antigravity-cli', 'mixed', 'claude-opus-4-6', 'anthropic', 200, 0, 0, 0, 0, 2, 6.0),
            ('vm', 16, (unixepoch() - 43) * 1000, 'antigravity-cli', 'gpt-chat', 'gpt-oss-120b-medium', 'openai', 200, 0, 0, 0, 0, 2, 3.0),
            ('vm', 17, (unixepoch() - 42) * 1000, 'gemini', 'standalone-gemini', 'gemini-3.1-pro', 'google', 200, 0, 0, 0, 0, 2, 20.0),
            ('vm', 18, (unixepoch() - 41) * 1000, 'claude', 'claude-code', 'claude-opus-4-6', 'anthropic', 200, 0, 0, 0, 0, 2, 6.0),

            -- Growth in [-30s, 0s]: both 'mixed' (Gemini) and 'mystery' (unmapped Antigravity model) grow -> must be unassigned.
            ('vm', 19, (unixepoch() - 10) * 1000, 'antigravity-cli', 'mixed', 'gemini-4-neon', 'google', 250, 0, 0, 0, 0, 3, 5.0),
            ('vm', 20, (unixepoch() - 9) * 1000, 'antigravity-cli', 'mystery', 'unknown', 'antigravity', 150, 0, 0, 0, 0, 2, 2.0);",
    )
    .execute(&db)
    .await
    .unwrap();

    let response = dashboard::get(State(AppState::new(db)), HeaderMap::new())
        .await
        .unwrap();
    let bytes = to_bytes(response.into_body(), 100_000).await.unwrap();
    let data: Dashboard = serde_json::from_slice(&bytes).unwrap();

    // Quota cards and estimates must use the same readable Antigravity group names.
    assert!(
        data.quota
            .iter()
            .any(|q| q.provider == "Antigravity" && q.account == "Gemini Models")
    );
    assert!(
        data.quota
            .iter()
            .any(|q| q.provider == "Antigravity" && q.account == "Claude and GPT models")
    );

    let sum_points = |provider: &str, account: &str, session: Option<&str>| -> f64 {
        data.estimates
            .iter()
            .filter(|e| {
                e.provider == provider
                    && e.account == account
                    && e.chat.as_ref().and_then(|c| c.session.as_deref()) == session
            })
            .map(|e| e.points)
            .sum()
    };

    assert!((sum_points("Antigravity", "Gemini Models", Some("mixed")) - 4.0).abs() < 1e-9);
    assert!((sum_points("Antigravity", "Gemini Models", None) - 3.0).abs() < 1e-9);
    assert!((sum_points("Antigravity", "Claude and GPT models", Some("mixed")) - 4.0).abs() < 1e-9);
    assert!(
        (sum_points("Antigravity", "Claude and GPT models", Some("gpt-chat")) - 2.0).abs() < 1e-9
    );
    assert!((sum_points("Anthropic", "Account 3", Some("claude-code")) - 5.0).abs() < 1e-9);
}

/// Verifies that centralized `model_prices` power `GET /v1/prices`, chat USD totals, and subscription values when collectors omit cost.
#[tokio::test]
async fn centralized_model_prices_drive_dashboard_costs_and_subscription_values() {
    use token_tracker_aggregator::pricing;
    use token_tracker_protocol::dashboard::ModelPrice;

    let dir = tempfile::tempdir().unwrap();
    let db = database::connect(&dir.path().join("usage.sqlite3"))
        .await
        .unwrap();

    database::pricing::upsert_prices(
        &db,
        &[ModelPrice {
            model: "claude-sonnet-4".into(),
            provider: Some("anthropic".into()),
            input_per_million: 3.0,
            output_per_million: 15.0,
            cache_read_per_million: Some(0.3),
            cache_write_per_million: Some(3.75),
            updated_at_ms: 1_700_000_000_000,
        }],
    )
    .await
    .unwrap();

    let listed = pricing::get(State(db.clone())).await.unwrap().0;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].model, "claude-sonnet-4");
    assert!((listed[0].input_per_million - 3.0).abs() < 1e-9);

    sqlx::raw_sql(
        "INSERT INTO collectors (collector_id, last_committed_sequence) VALUES ('vm', 4);
         INSERT INTO accounts (account_id, provider, provider_account_id) VALUES (1, 'anthropic', 'acct-1');
         INSERT INTO quota_readings (
             collector_id, sequence_number, observed_at_ms, source_at_ms, provider,
             account_id, window_name, window_minutes, resets_at_ms, used_percent
         ) VALUES
             ('vm', 1, (unixepoch() - 60) * 1000, (unixepoch() - 60) * 1000, 'anthropic', 1, 'weekly', 10080, (unixepoch() + 86400) * 1000, 10.0),
             ('vm', 2, unixepoch() * 1000, unixepoch() * 1000, 'anthropic', 1, 'weekly', 10080, (unixepoch() + 86400) * 1000, 12.0);
         INSERT INTO chat_usage_readings (
             collector_id, sequence_number, observed_at_ms, client, session_id, model,
             model_provider, input_tokens, output_tokens, cache_read_tokens,
             cache_write_tokens, reasoning_tokens, message_count, estimated_cost_usd
         ) VALUES
             ('vm', 3, (unixepoch() - 90) * 1000, 'claude-code', 's1', 'claude-sonnet-4', 'anthropic', 1000000, 0, 0, 0, 0, 1, NULL),
             ('vm', 4, (unixepoch() - 30) * 1000, 'claude-code', 's1', 'claude-sonnet-4', 'anthropic', 2000000, 200000, 0, 0, 0, 2, NULL);",
    )
    .execute(&db)
    .await
    .unwrap();

    let response = dashboard::get(State(AppState::new(db)), HeaderMap::new())
        .await
        .unwrap();
    let bytes = to_bytes(response.into_body(), 100_000).await.unwrap();
    let data: Dashboard = serde_json::from_slice(&bytes).unwrap();

    // Total chat tokens: 2M input ($6) + 0.2M output ($3) = $9.00.
    assert_eq!(data.chats.len(), 1);
    assert!((data.chats[0].usd.unwrap() - 9.0).abs() < 1e-9);

    // Hourly activity delta: 1M input ($3) + 0.2M output ($3) = $6.00.
    assert_eq!(data.activity.len(), 1);
    assert!((data.activity[0].usd.unwrap() - 6.0).abs() < 1e-9);

    // Interval delta: 1M input ($3) + 0.2M output ($3) = $6.00 for +2% weekly -> $300/week.
    assert_eq!(data.subscription_values.len(), 1);
    let value = &data.subscription_values[0];
    assert_eq!(value.window, "weekly");
    assert!((value.observed_usd - 6.0).abs() < 1e-9);
    assert!((value.full_window_usd - 300.0).abs() < 1e-9);
    assert!((value.monthly_usd.unwrap() - (300.0 * 30.0 / 7.0)).abs() < 1e-9);
}

/// Verifies that a brand-new 1-message chat created after a collector's initial backfill appears in activity immediately.
#[tokio::test]
async fn new_single_message_chat_after_backfill_appears_in_activity() {
    let dir = tempfile::tempdir().unwrap();
    let db = database::connect(&dir.path().join("activity.sqlite3"))
        .await
        .unwrap();

    sqlx::raw_sql(
        "INSERT INTO collectors (collector_id, last_committed_sequence) VALUES ('server', 2);
         INSERT INTO chat_usage_readings (
             collector_id, sequence_number, observed_at_ms, client, session_id, model,
             model_provider, input_tokens, output_tokens, cache_read_tokens,
             cache_write_tokens, reasoning_tokens, message_count, estimated_cost_usd
         ) VALUES
             ('server', 1, (unixepoch() - 600) * 1000, 'antigravity-cli', 'old-chat', 'gemini-3.8-flash-n', 'google', 5000, 100, 0, 0, 0, 10, NULL),
             ('server', 2, (unixepoch() - 30) * 1000, 'antigravity-cli', 'brand-new-chat', 'gemini-3.8-flash-n', 'google', 10436, 20, 0, 0, 142, 1, NULL);",
    )
    .execute(&db)
    .await
    .unwrap();

    let response = dashboard::get(State(AppState::new(db)), HeaderMap::new())
        .await
        .unwrap();
    let bytes = to_bytes(response.into_body(), 100_000).await.unwrap();
    let data: Dashboard = serde_json::from_slice(&bytes).unwrap();

    assert_eq!(data.activity.len(), 1);
    assert_eq!(data.activity[0].chat.collector, "server");
    assert_eq!(
        data.activity[0].chat.session.as_deref(),
        Some("brand-new-chat")
    );
    assert_eq!(data.activity[0].tokens.input, 10_436);
}

/// Verifies chat recency timestamps, centralized daily USD pricing, and live collector online status.
#[tokio::test]
async fn dashboard_reports_chat_recency_daily_usd_and_collector_statuses() {
    use axum::extract::Path;
    use token_tracker_aggregator::ingest;
    use token_tracker_protocol::dashboard::ModelPrice;

    let dir = tempfile::tempdir().unwrap();
    let db = database::connect(&dir.path().join("status.sqlite3"))
        .await
        .unwrap();

    database::pricing::upsert_prices(
        &db,
        &[ModelPrice {
            model: "gemini/gemini-4-neon".into(),
            provider: Some("gemini".into()),
            input_per_million: 2.0,
            output_per_million: 12.0,
            cache_read_per_million: Some(0.2),
            cache_write_per_million: None,
            updated_at_ms: 1_700_000_000_000,
        }],
    )
    .await
    .unwrap();

    sqlx::raw_sql(
        "INSERT INTO collectors (collector_id, last_committed_sequence) VALUES ('online-box', 4), ('offline-box', 2);
         INSERT INTO chat_usage_readings (
             collector_id, sequence_number, observed_at_ms, source_at_ms, client, session_id, model,
             model_provider, input_tokens, output_tokens, cache_read_tokens,
             cache_write_tokens, reasoning_tokens, message_count, estimated_cost_usd
         ) VALUES
             ('online-box', 1, (unixepoch() - 7200) * 1000, (unixepoch() - 600) * 1000, 'antigravity-cli', 'recent-chat', 'gemini-4-neon', 'google', 1000, 100, 0, 0, 0, 1, NULL),
             ('online-box', 2, (unixepoch() - 7200) * 1000, NULL, 'codex', 'rollout-2026-11-04T21-55-15-abc', 'gemini-4-neon', 'google', 500, 50, 0, 0, 0, 1, NULL),
             ('online-box', 3, (unixepoch() - 7200) * 1000, NULL, 'antigravity-cli', 'backfilled-uuid', 'gemini-4-neon', 'google', 200, 20, 0, 0, 0, 1, NULL),
             ('offline-box', 1, (unixepoch() - 3600) * 1000, (unixepoch() - 3600) * 1000, 'antigravity-cli', 'stale-chat', 'gemini-4-neon', 'google', 1000, 100, 0, 0, 0, 1, NULL);
         INSERT INTO daily_model_usage (
             collector_id, sequence_number, usage_date, observed_at_ms, client, model,
             model_provider, input_tokens, output_tokens, cache_read_tokens,
             cache_write_tokens, reasoning_tokens, message_count
         ) VALUES
             ('online-box', 4, date('now'), (unixepoch() - 600) * 1000, 'antigravity-cli', 'gemini-4-neon', 'google', 1000000, 500000, 0, 0, 0, 5);",
    )
    .execute(&db)
    .await
    .unwrap();

    let app_state = AppState::new(db);
    let _ = ingest::checkpoint(State(app_state.clone()), Path("online-box".into()))
        .await
        .unwrap();

    let response = dashboard::get(State(app_state), HeaderMap::new())
        .await
        .unwrap();
    let bytes = to_bytes(response.into_body(), 100_000).await.unwrap();
    let data: Dashboard = serde_json::from_slice(&bytes).unwrap();

    let recent = data
        .chats
        .iter()
        .find(|c| c.chat.session.as_deref() == Some("recent-chat"))
        .unwrap();
    let stale = data
        .chats
        .iter()
        .find(|c| c.chat.session.as_deref() == Some("stale-chat"))
        .unwrap();
    let rollout = data
        .chats
        .iter()
        .find(|c| c.chat.session.as_deref() == Some("rollout-2026-11-04T21-55-15-abc"))
        .unwrap();
    let backfilled = data
        .chats
        .iter()
        .find(|c| c.chat.session.as_deref() == Some("backfilled-uuid"))
        .unwrap();
    assert!(recent.last_active_at_ms > stale.last_active_at_ms);
    // 2026-11-04T21:55:15Z = 1793829315000 ms
    assert_eq!(rollout.last_active_at_ms, 1_793_829_315_000);
    assert_eq!(backfilled.last_active_at_ms, 0);

    // 1M input ($2) + 0.5M output ($6) = $8.00.
    assert_eq!(data.days.len(), 1);
    assert!((data.days[0].usd.unwrap() - 8.0).abs() < 1e-9);

    assert_eq!(data.collector_statuses.len(), 2);
    let online = data
        .collector_statuses
        .iter()
        .find(|c| c.collector_id == "online-box")
        .unwrap();
    let offline = data
        .collector_statuses
        .iter()
        .find(|c| c.collector_id == "offline-box")
        .unwrap();
    assert!(online.online);
    assert!(!offline.online);
    assert_eq!(online.chats, 3);
    assert_eq!(offline.chats, 1);
}

/// Checks that ephemeral live activity updates merge into dashboard chats and bust ETags without writing to SQLite.
#[tokio::test]
async fn in_memory_live_activity_merges_and_busts_etag() {
    let temp = tempfile::tempdir().unwrap();
    let db = database::connect(&temp.path().join("live.db"))
        .await
        .unwrap();
    sqlx::raw_sql(
        "INSERT INTO collectors VALUES ('desktop', 1);
        INSERT INTO chat_usage_readings
            (collector_id, sequence_number, observed_at_ms, source_at_ms, client, session_id, model,
             input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens, message_count)
        VALUES
            ('desktop', 1, (unixepoch() - 60) * 1000, (unixepoch() - 60) * 1000, 'antigravity-cli', 'sess-1', 'claude-sonnet-4-6',
             100, 20, 0, 0, 0, 1);",
    )
    .execute(&db)
    .await
    .unwrap();

    let app_state = AppState::new(db.clone());
    let first = dashboard::get(State(app_state.clone()), HeaderMap::new())
        .await
        .unwrap();
    let first_etag = first.headers()[header::ETAG].clone();

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    app_state.update_collector_activities(
        "desktop",
        vec![token_tracker_protocol::LiveActivity {
            client: "antigravity-cli".into(),
            session_id: "sess-1".into(),
            status: "Editing overview.slint".into(),
            updated_at_ms: now_ms,
        }],
    );

    let mut headers = HeaderMap::new();
    headers.insert(header::IF_NONE_MATCH, first_etag);
    let second = dashboard::get(State(app_state.clone()), headers)
        .await
        .unwrap();
    assert_eq!(second.status(), StatusCode::OK);
    let second_etag = second.headers()[header::ETAG].clone();
    let bytes = to_bytes(second.into_body(), 100_000).await.unwrap();
    let data: Dashboard = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(data.chats.len(), 1);
    assert_eq!(
        data.chats[0].activity.as_deref(),
        Some("Editing overview.slint")
    );
    assert!(data.chats[0].last_active_at_ms >= now_ms);

    // Repeating the request with the updated ETag returns 304 Not Modified.
    let mut cached = HeaderMap::new();
    cached.insert(header::IF_NONE_MATCH, second_etag);
    let third = dashboard::get(State(app_state), cached).await.unwrap();
    assert_eq!(third.status(), StatusCode::NOT_MODIFIED);

    // Confirm zero extra rows were written to SQLite.
    let row_count: i64 = sqlx::query_scalar("SELECT count(*) FROM chat_usage_readings")
        .fetch_one(&db)
        .await
        .unwrap();
    assert_eq!(row_count, 1);
}

/// Verifies that chats ingested after an offline gap bucket into their `source_at_ms` hour and do not pollute today's activity or quota attribution.
#[tokio::test]
async fn offline_catchup_uses_source_mtime_instead_of_today() {
    let dir = tempfile::tempdir().unwrap();
    let db = database::connect(&dir.path().join("offline-catchup.sqlite3"))
        .await
        .unwrap();

    sqlx::raw_sql(
        "INSERT INTO collectors (collector_id, last_committed_sequence) VALUES ('desktop', 5);
         INSERT INTO accounts (account_id, provider, provider_account_id) VALUES (1, 'Codex', 'acct-1');
         INSERT INTO quota_readings (
             collector_id, sequence_number, observed_at_ms, source_at_ms, provider,
             account_id, window_name, window_minutes, resets_at_ms, used_percent
         ) VALUES
             ('desktop', 1, (unixepoch() - 120) * 1000, (unixepoch() - 120) * 1000, 'Codex', 1, '5h', 300, (unixepoch() + 3600) * 1000, 10.0),
             ('desktop', 5, unixepoch() * 1000, unixepoch() * 1000, 'Codex', 1, '5h', 300, (unixepoch() + 3600) * 1000, 14.0);
         INSERT INTO chat_usage_readings (
             collector_id, sequence_number, observed_at_ms, source_at_ms, client, session_id, model,
             model_provider, input_tokens, output_tokens, cache_read_tokens,
             cache_write_tokens, reasoning_tokens, message_count, estimated_cost_usd
         ) VALUES
             -- Initial collector baseline 20 days ago.
             ('desktop', 2, (unixepoch() - 20 * 86400) * 1000, (unixepoch() - 20 * 86400) * 1000, 'codex', 'baseline', 'gpt-6-astra', 'openai', 100, 0, 0, 0, 0, 1, 1.0),
             -- Chat created 10 days ago while collector was offline, discovered today.
             ('desktop', 3, (unixepoch() - 30) * 1000, (unixepoch() - 10 * 86400) * 1000, 'codex', 'offline-chat', 'gpt-6-astra', 'openai', 500000, 0, 0, 0, 0, 5, 50.0),
             -- Chat actually used today inside the active quota interval.
             ('desktop', 4, (unixepoch() - 30) * 1000, (unixepoch() - 60) * 1000, 'codex', 'today-chat', 'gpt-6-astra', 'openai', 10000, 0, 0, 0, 0, 1, 2.0);",
    )
    .execute(&db)
    .await
    .unwrap();

    let response = dashboard::get(State(AppState::new(db)), HeaderMap::new())
        .await
        .unwrap();
    let bytes = to_bytes(response.into_body(), 100_000).await.unwrap();
    let data: Dashboard = serde_json::from_slice(&bytes).unwrap();

    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    let one_day_ago_ms = now_ms - 86_400_000;

    let offline_act = data
        .activity
        .iter()
        .find(|a| a.chat.session.as_deref() == Some("offline-chat"))
        .expect("offline-chat activity row");
    assert!(
        offline_act.hour_ms < one_day_ago_ms,
        "offline-chat should bucket at its source_at_ms (~10 days ago), got {}",
        offline_act.hour_ms
    );

    let today_act = data
        .activity
        .iter()
        .find(|a| a.chat.session.as_deref() == Some("today-chat"))
        .expect("today-chat activity row");
    assert!(
        today_act.hour_ms >= one_day_ago_ms,
        "today-chat should bucket within the last 24h, got {}",
        today_act.hour_ms
    );

    // Only today-chat should receive today's +4.0 pp quota increase.
    let today_points: f64 = data
        .estimates
        .iter()
        .filter(|e| e.chat.as_ref().and_then(|c| c.session.as_deref()) == Some("today-chat"))
        .map(|e| e.points)
        .sum();
    let offline_points: f64 = data
        .estimates
        .iter()
        .filter(|e| e.chat.as_ref().and_then(|c| c.session.as_deref()) == Some("offline-chat"))
        .map(|e| e.points)
        .sum();
    assert!((today_points - 4.0).abs() < 1e-9);
    assert!(offline_points.abs() < 1e-9);
}

/// Verifies ETag hashing handles quotes/non-ASCII statuses safely and busts 304 on model price updates.
#[tokio::test]
async fn etag_hashes_special_chars_and_busts_on_price_refresh() {
    use token_tracker_protocol::dashboard::ModelPrice;

    let dir = tempfile::tempdir().unwrap();
    let db = database::connect(&dir.path().join("etag.sqlite3"))
        .await
        .unwrap();
    sqlx::raw_sql(
        "INSERT INTO collectors VALUES ('desktop', 1);
         INSERT INTO chat_usage_readings
             (collector_id, sequence_number, observed_at_ms, source_at_ms, client, session_id, model,
              input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens, message_count)
         VALUES
             ('desktop', 1, unixepoch() * 1000, unixepoch() * 1000, 'codex', 's1', 'gpt-5',
              1000, 100, 0, 0, 0, 1);",
    )
    .execute(&db)
    .await
    .unwrap();

    let app_state = AppState::new(db.clone());
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    app_state.update_collector_activities(
        "desktop",
        vec![token_tracker_protocol::LiveActivity {
            client: "codex".into(),
            session_id: "s1".into(),
            status: "Editing \"foo—bar\".rs".into(),
            updated_at_ms: now_ms,
        }],
    );

    let first = dashboard::get(State(app_state.clone()), HeaderMap::new())
        .await
        .unwrap();
    let etag = first.headers()[header::ETAG].to_str().unwrap().to_owned();
    assert!(etag.is_ascii());

    let mut cached = HeaderMap::new();
    cached.insert(header::IF_NONE_MATCH, etag.parse().unwrap());
    let second = dashboard::get(State(app_state.clone()), cached.clone())
        .await
        .unwrap();
    assert_eq!(second.status(), StatusCode::NOT_MODIFIED);

    // Upserting a new model price must bust the cached 304 response.
    database::pricing::upsert_prices(
        &db,
        &[ModelPrice {
            model: "gpt-5".into(),
            provider: Some("openai".into()),
            input_per_million: 2.0,
            output_per_million: 8.0,
            cache_read_per_million: None,
            cache_write_per_million: None,
            updated_at_ms: now_ms + 1_000,
        }],
    )
    .await
    .unwrap();

    let third = dashboard::get(State(app_state), cached).await.unwrap();
    assert_eq!(third.status(), StatusCode::OK);
}

/// Verifies live activity keys separate clients and reject timestamps skewed >60s into the future.
#[tokio::test]
async fn live_activity_separates_clients_and_rejects_forward_clock_skew() {
    let dir = tempfile::tempdir().unwrap();
    let db = database::connect(&dir.path().join("skew.sqlite3"))
        .await
        .unwrap();
    let app_state = AppState::new(db);
    let now_ms = 1_800_000_000_000_i64;

    app_state.update_collector_activities(
        "desktop",
        vec![
            token_tracker_protocol::LiveActivity {
                client: "codex".into(),
                session_id: "shared".into(),
                status: "Running tests".into(),
                updated_at_ms: now_ms - 5_000,
            },
            token_tracker_protocol::LiveActivity {
                client: "claude".into(),
                session_id: "shared".into(),
                status: "Thinking".into(),
                updated_at_ms: now_ms - 5_000,
            },
            token_tracker_protocol::LiveActivity {
                client: "antigravity-cli".into(),
                session_id: "future".into(),
                status: "From the future".into(),
                updated_at_ms: now_ms + 120_000,
            },
        ],
    );

    let snap = app_state.live_activities_snapshot(now_ms);
    assert_eq!(snap.len(), 2);
    assert_eq!(
        snap.get(&("desktop".into(), "codex".into(), "shared".into()))
            .map(|(s, _)| s.as_str()),
        Some("Running tests")
    );
    assert_eq!(
        snap.get(&("desktop".into(), "claude".into(), "shared".into()))
            .map(|(s, _)| s.as_str()),
        Some("Thinking")
    );
    assert!(!snap.contains_key(&("desktop".into(), "antigravity-cli".into(), "future".into())));
}

/// Verifies SQLite foreign-key enforcement and the v8 `chat_usage_partition` index.
#[tokio::test]
async fn enforces_foreign_keys_and_creates_v8_partition_index() {
    let dir = tempfile::tempdir().unwrap();
    let db = database::connect(&dir.path().join("fk.sqlite3"))
        .await
        .unwrap();

    // Inserting a reading for a nonexistent collector must fail under PRAGMA foreign_keys = ON.
    let orphan = sqlx::query(
        "INSERT INTO chat_usage_readings
            (collector_id, sequence_number, observed_at_ms, client, session_id, model,
             input_tokens, output_tokens, cache_read_tokens, cache_write_tokens, reasoning_tokens, message_count)
         VALUES ('missing-collector', 1, 1000, 'codex', 's1', 'gpt-5', 10, 0, 0, 0, 0, 1)",
    )
    .execute(&db)
    .await;
    assert!(orphan.is_err());

    let idx_exists: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM sqlite_master WHERE type = 'index' AND name = 'chat_usage_partition'",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(idx_exists, 1);
}
