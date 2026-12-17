pub mod dashboard;
pub mod ingest;
pub mod pricing;

use std::{path::Path, time::Duration};

use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
};

/// Loads a SQL file from `aggregator/sql/database/` at compile time.
macro_rules! database_sql {
    ($file:literal) => {
        include_str!(concat!("../../sql/database/", $file))
    };
}

pub(crate) const BEGIN_IMMEDIATE_SQL: &str = database_sql!("begin-immediate.sql");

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
    let mut migration = pool.begin_with(BEGIN_IMMEDIATE_SQL).await?;
    let version: i64 = sqlx::query_scalar(database_sql!("schema-version.sql"))
        .fetch_one(&mut *migration)
        .await?;
    match version {
        0 => {
            sqlx::raw_sql(include_str!("../../sql/schema.sql"))
                .execute(&mut *migration)
                .await?;
        }
        3 => {
            sqlx::raw_sql(database_sql!("migrate-v3-to-v4.sql"))
                .execute(&mut *migration)
                .await?;
            sqlx::raw_sql(database_sql!("migrate-v4-to-v5.sql"))
                .execute(&mut *migration)
                .await?;
            sqlx::raw_sql(database_sql!("migrate-v5-to-v6.sql"))
                .execute(&mut *migration)
                .await?;
            sqlx::raw_sql(database_sql!("migrate-v6-to-v7.sql"))
                .execute(&mut *migration)
                .await?;
        }
        4 => {
            sqlx::raw_sql(database_sql!("migrate-v4-to-v5.sql"))
                .execute(&mut *migration)
                .await?;
            sqlx::raw_sql(database_sql!("migrate-v5-to-v6.sql"))
                .execute(&mut *migration)
                .await?;
            sqlx::raw_sql(database_sql!("migrate-v6-to-v7.sql"))
                .execute(&mut *migration)
                .await?;
        }
        5 => {
            sqlx::raw_sql(database_sql!("migrate-v5-to-v6.sql"))
                .execute(&mut *migration)
                .await?;
            sqlx::raw_sql(database_sql!("migrate-v6-to-v7.sql"))
                .execute(&mut *migration)
                .await?;
        }
        6 => {
            sqlx::raw_sql(database_sql!("migrate-v6-to-v7.sql"))
                .execute(&mut *migration)
                .await?;
        }
        7 => {}
        _ => {
            return Err(sqlx::Error::Protocol(format!(
                "unsupported schema version {version}; expected 0, 3, 4, 5, 6, or 7"
            )));
        }
    }
    migration.commit().await?;
    Ok(pool)
}

/// Runs a lightweight query to verify that the database pool can serve requests.
pub async fn health_check(pool: &SqlitePool) -> Result<(), sqlx::Error> {
    sqlx::query(database_sql!("health-check.sql"))
        .execute(pool)
        .await?;
    Ok(())
}
