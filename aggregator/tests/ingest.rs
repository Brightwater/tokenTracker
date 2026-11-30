use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
};
use token_tracker_aggregator::{database, ingest, routes::AppState};
use token_tracker_protocol::{AccountRef, Batch, Event, ModelUsage, QuotaReading, Tokens, Window};

/// Builds a quota sample with an explicit account for testing database constraints and identity.
fn sample(percent: f64) -> Event {
    Event::Quota(QuotaReading {
        observed_at_ms: 1000,
        source_at_ms: 900,
        provider: "openai".into(),
        provider_account_id: Some("test-account".into()),
        client: None,
        session_id: None,
        limit_id: None,
        windows: vec![Window {
            name: "primary".into(),
            minutes: Some(300),
            resets_at_ms: None,
            used_percent: percent,
        }],
    })
}

/// Exercises gap rejection, concurrent contention, independent collectors, and rollback after a bad event.
#[tokio::test]
async fn ingestion_commits_only_next_contiguous_batch() {
    let temp = tempfile::tempdir().unwrap();
    let db = database::connect(&temp.path().join("server.sqlite3"))
        .await
        .unwrap();
    let app_state = AppState::new(db.clone());
    let send = |id: &str, first_sequence, events| {
        ingest::append(
            State(app_state.clone()),
            Path(id.to_owned()),
            Json(Batch {
                first_sequence,
                events,
            }),
        )
    };
    let result = send("vm", 2, vec![sample(2.)]).await;
    assert_eq!(result.err().unwrap().0, StatusCode::CONFLICT);

    let (first, second, other) = tokio::join!(
        send("vm", 1, vec![sample(2.)]),
        send("vm", 1, vec![sample(2.)]),
        send("laptop", 1, vec![sample(5.)])
    );
    let vm_results = [first, second];
    assert_eq!(
        vm_results
            .iter()
            .filter(|res| matches!(res, Ok(ack) if ack.last_committed_sequence == 1))
            .count(),
        1
    );
    assert_eq!(
        vm_results
            .iter()
            .filter(|res| matches!(res, Err((StatusCode::CONFLICT, _))))
            .count(),
        1
    );
    assert_eq!(other.unwrap().last_committed_sequence, 1);

    let result = send("vm", 2, vec![sample(3.), sample(101.)]).await;
    assert_eq!(result.err().unwrap().0, StatusCode::UNPROCESSABLE_ENTITY);
    let checkpoint = ingest::checkpoint(State(app_state.clone()), Path("vm".into()))
        .await
        .unwrap();
    assert_eq!(checkpoint.last_committed_sequence, 1);
    assert_eq!(
        send("vm", 2, vec![sample(3.)])
            .await
            .unwrap()
            .last_committed_sequence,
        2
    );
    let counts: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM quota_readings), (SELECT COUNT(*) FROM accounts)",
    )
    .fetch_one(&db)
    .await
    .unwrap();
    assert_eq!(counts, (3, 1));
}

/// Verifies that only committed Tokscale totals and dates appear in the resume response.
#[tokio::test]
async fn resume_tracks_reported_usage() {
    let temp = tempfile::tempdir().unwrap();
    let db = database::connect(&temp.path().join("server.db"))
        .await
        .unwrap();
    let app_state = AppState::new(db);
    let id = || Path("vm".to_owned());
    let usage = |input| ModelUsage {
        client: "example-client".into(),
        model: "example-model".into(),
        provider: None,
        tokens: Tokens {
            input,
            output: 0,
            cache_read: 0,
            cache_write: 0,
            reasoning: 0,
        },
        message_count: 1,
        estimated_cost_usd: None,
    };
    let chat = |input| Event::Chat {
        observed_at_ms: 1000,
        source_at_ms: Some(900),
        activity: Some("Editing overview.slint".into()),
        session_id: Some("session".into()),
        account: None,
        usage: usage(input),
    };
    let append = |first_sequence, events| {
        ingest::append(
            State(app_state.clone()),
            id(),
            Json(Batch {
                first_sequence,
                events,
            }),
        )
    };
    let day = Event::Day {
        observed_at_ms: 1000,
        date: "2026-11-25".into(),
        cost_is_complete: None,
        rows: vec![usage(5)],
    };
    assert_eq!(
        append(1, vec![chat(5), day, chat(10)])
            .await
            .unwrap()
            .last_committed_sequence,
        3
    );
    assert_eq!(
        append(3, vec![chat(20)]).await.err().unwrap().0,
        StatusCode::CONFLICT
    );
    assert!(append(4, vec![chat(20), sample(101.)]).await.is_err());
    let remote = ingest::resume(State(app_state), id()).await.unwrap();
    assert_eq!(remote.last_committed_sequence, 3);
    assert_eq!(remote.chats.len(), 1);
    let resumed_chat = remote.chats.iter().next().unwrap();
    assert_eq!(resumed_chat.tokens.input, 10);
    assert_eq!(resumed_chat.source_at_ms, Some(900));
    assert_eq!(
        resumed_chat.activity.as_deref(),
        Some("Editing overview.slint")
    );
    assert!(remote.completed_days.contains("2026-11-25"));
}

/// Rejects older incompatible schema versions instead of silently stamping them as current.
#[tokio::test]
async fn database_rejects_unsupported_schema_version() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("legacy.sqlite3");
    let db = database::connect(&path).await.unwrap();
    sqlx::query("PRAGMA user_version = 2")
        .execute(&db)
        .await
        .unwrap();
    db.close().await;

    let error = database::connect(&path).await.unwrap_err();
    assert!(error.to_string().contains("unsupported schema version 2"));
}

/// Verifies that an explicit chat account reference resolves to the same account row as quota readings.
#[tokio::test]
async fn chat_event_resolves_explicit_account_reference() {
    let temp = tempfile::tempdir().unwrap();
    let db = database::connect(&temp.path().join("accounts.db"))
        .await
        .unwrap();
    let chat = Event::Chat {
        observed_at_ms: 1000,
        source_at_ms: None,
        activity: None,
        session_id: Some("session-1".into()),
        account: Some(AccountRef {
            provider: "openai".into(),
            provider_account_id: "test-account".into(),
        }),
        usage: ModelUsage {
            client: "codex".into(),
            model: "gpt-5".into(),
            provider: Some("openai".into()),
            tokens: Tokens {
                input: 100,
                output: 50,
                cache_read: 0,
                cache_write: 0,
                reasoning: 0,
            },
            message_count: 1,
            estimated_cost_usd: Some(0.5),
        },
    };

    let ack = ingest::append(
        State(AppState::new(db.clone())),
        Path("vm".into()),
        Json(Batch {
            first_sequence: 1,
            events: vec![sample(10.0), chat],
        }),
    )
    .await
    .unwrap();
    assert_eq!(ack.last_committed_sequence, 2);

    let (chat_account, quota_account, account_count): (Option<i64>, Option<i64>, i64) =
        sqlx::query_as(
            "SELECT
                (SELECT account_id FROM chat_usage_readings WHERE sequence_number = 2),
                (SELECT account_id FROM quota_readings WHERE sequence_number = 1),
                (SELECT COUNT(*) FROM accounts)",
        )
        .fetch_one(&db)
        .await
        .unwrap();

    assert!(chat_account.is_some());
    assert_eq!(chat_account, quota_account);
    assert_eq!(account_count, 1);
}
