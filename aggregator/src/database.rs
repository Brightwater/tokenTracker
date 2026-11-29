use std::{path::Path, time::Duration};

use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
};

/// Opens the usage database with concurrent reads and a bounded wait for competing writers.
pub async fn connect(path: &Path) -> Result<SqlitePool, sqlx::Error> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .busy_timeout(Duration::from_secs(5));

    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await?;
    let mut migration = pool
        .begin_with(include_str!("../sql/database/begin-immediate.sql"))
        .await?;
    let version: i64 = sqlx::query_scalar(include_str!("../sql/database/schema-version.sql"))
        .fetch_one(&mut *migration)
        .await?;
    match version {
        0 => {
            sqlx::raw_sql(include_str!("../sql/schema.sql"))
                .execute(&mut *migration)
                .await?;
        }
        3 => {}
        _ => {
            return Err(sqlx::Error::Protocol(format!(
                "unsupported schema version {version}; expected 0 or 3"
            )));
        }
    }
    migration.commit().await?;
    Ok(pool)
}
