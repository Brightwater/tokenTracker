# Aggregator data model

Every usage row belongs to one collector. Chat and quota readings can also link to a provider account shared across machines. Daily totals come from a report that identifies the collector, client, and model but omits the account.

```mermaid
erDiagram
    collectors ||--o{ daily_model_usage : reports
    collectors ||--o{ chat_usage_readings : reports
    collectors ||--o{ quota_readings : observes
    accounts |o..o{ chat_usage_readings : funds
    accounts |o..o{ quota_readings : uses

    collectors {
        text collector_id PK
        integer last_committed_sequence
    }
    accounts {
        integer account_id PK
        text provider
        text provider_account_id
    }
    daily_model_usage {
        text collector_id PK,FK
        text usage_date PK
        integer sequence_number
        text client PK
        text model PK
        text model_provider PK
        integer observed_at_ms
        text source_price_coverage
    }
    chat_usage_readings {
        text collector_id PK,FK
        integer sequence_number PK
        integer account_id FK
        text session_id
        integer observed_at_ms
        integer source_at_ms
        text source_price_coverage
    }
    quota_readings {
        text collector_id PK,FK
        integer sequence_number PK
        text window_name PK
        integer account_id FK
        real used_percent
        integer observed_at_ms
        integer source_at_ms
    }
```

Fields marked `PK` together form a table’s primary key. The diagram shows selected columns. The service installs the [SQL schema](sql/schema.sql) on first start.

For a backfill, the source timestamp places an event on the historical graph and the observation timestamp records when the collector saw it. Daily summaries supply a calendar date. A cumulative reading with no source time establishes a baseline at observation time.

Pricing coverage describes Tokscale’s cost estimate. A missing status means the source did not establish coverage. Daily reports can flag an incomplete day even when individual model rows have unknown coverage. The dashboard can use the recorded Tokscale estimates to calculate totals and projections on demand.

The aggregator derives each collector’s checkpoint from its latest chat totals, completed days, and sequence number. If the current sequence is 42, the next batch must start at 43. A competing sender with a stale checkpoint polls again. One SQLite transaction commits the usage and sequence.
