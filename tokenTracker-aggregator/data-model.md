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
    }
    chat_usage_readings {
        text collector_id PK,FK
        integer sequence_number PK
        integer account_id FK
        text session_id
        integer observed_at_ms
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

Daily summaries supply a calendar date, while quota readings can include a source timestamp alongside observation time. Daily reports can flag an incomplete day (`day_cost_is_complete = 0`). The dashboard uses recorded Tokscale estimates to calculate totals and quota attribution on demand.

The aggregator derives each collector’s checkpoint from its latest chat totals, completed days, and sequence number. If the current sequence is 42, the next batch must start at 43. A competing sender with a stale checkpoint polls again. One SQLite transaction commits the usage and sequence.

## Quota attribution and account identity

Quota readings are reported at the subscription/account level rather than per chat. To attribute a quota increase across overlapping chats without cross-provider ambiguity:

- **Explicit account links first:** `Event::Chat` accepts an optional `account` (`provider` + `provider_account_id`) which ingestion resolves into `chat_usage_readings.account_id`. When present, a chat is attributed only to that account.
- **Single-account collector fallback:** When `chat_usage_readings.account_id` is `NULL`, the aggregator infers the account only if that collector has reported a single distinct `account_id` (with no `NULL` rows) for that provider and quota pool. If a collector reports multiple accounts for the same pool, unlinked chats are left unassigned rather than guessed.
- **Client-based subscription matching:** Chats match a quota provider by their harness `client` (and model pool where a provider splits quota by model family, such as Antigravity's `gemini-models` vs `claude-and-gpt-models`), not by `model_provider` alone, so multiple subscriptions offering the same model do not contaminate each other.
