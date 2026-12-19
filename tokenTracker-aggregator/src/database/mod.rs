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

const MIN_MIGRATABLE_SCHEMA_VERSION: i64 = 3;
const CURRENT_SCHEMA_VERSION: i64 = 8;

/// Ordered forward migrations applied sequentially when opening an older database.
const MIGRATIONS: &[(i64, &str)] = &[
    (3, database_sql!("migrate-v3-to-v4.sql")),
    (4, database_sql!("migrate-v4-to-v5.sql")),
    (5, database_sql!("migrate-v5-to-v6.sql")),
    (6, database_sql!("migrate-v6-to-v7.sql")),
    (7, database_sql!("migrate-v7-to-v8.sql")),
];

/// Opens the usage database with concurrent reads and a bounded wait for competing writers.
pub async fn connect(path: &Path) -> Result<SqlitePool, sqlx::Error> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Wal)
        .foreign_keys(true)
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
        v if (MIN_MIGRATABLE_SCHEMA_VERSION..=CURRENT_SCHEMA_VERSION).contains(&v) => {
            for &(from_version, sql) in MIGRATIONS {
                if v <= from_version {
                    sqlx::raw_sql(sql).execute(&mut *migration).await?;
                }
            }
        }
        _ => {
            return Err(sqlx::Error::Protocol(format!(
                "unsupported schema version {version}; expected 0 or {MIN_MIGRATABLE_SCHEMA_VERSION}..={CURRENT_SCHEMA_VERSION}"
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
