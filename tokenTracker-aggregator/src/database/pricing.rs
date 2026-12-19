use sqlx::{Row, SqliteConnection, SqlitePool, sqlite::SqliteRow};
use token_tracker_protocol::dashboard::ModelPrice;

use super::BEGIN_IMMEDIATE_SQL;

/// Loads a SQL file from `aggregator/sql/pricing/` at compile time.
macro_rules! pricing_sql {
    ($file:literal) => {
        include_str!(concat!("../../sql/pricing/", $file))
    };
}

/// Upserts a full batch of model pricing rows inside one SQLite write transaction.
pub async fn upsert_prices(pool: &SqlitePool, prices: &[ModelPrice]) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin_with(BEGIN_IMMEDIATE_SQL).await?;
    for price in prices {
        sqlx::query(pricing_sql!("upsert-price.sql"))
            .bind(&price.model)
            .bind(&price.provider)
            .bind(price.input_per_million)
            .bind(price.output_per_million)
            .bind(price.cache_read_per_million)
            .bind(price.cache_write_per_million)
            .bind(price.updated_at_ms)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

/// Returns all cached model prices ordered by model name from the pool.
pub async fn list_prices(pool: &SqlitePool) -> Result<Vec<ModelPrice>, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    list_prices_on(&mut conn).await
}

/// Returns all cached model prices using an existing database connection or transaction.
pub(crate) async fn list_prices_on(
    db: &mut SqliteConnection,
) -> Result<Vec<ModelPrice>, sqlx::Error> {
    sqlx::query(pricing_sql!("list-prices.sql"))
        .map(|row: SqliteRow| ModelPrice {
            model: row.get("model"),
            provider: row.get("provider"),
            input_per_million: row.get("input_per_million"),
            output_per_million: row.get("output_per_million"),
            cache_read_per_million: row.get("cache_read_per_million"),
            cache_write_per_million: row.get("cache_write_per_million"),
            updated_at_ms: row.get("updated_at_ms"),
        })
        .fetch_all(&mut *db)
        .await
}
