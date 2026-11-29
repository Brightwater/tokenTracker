# Proposed architecture

```mermaid
flowchart TB
    Q["Tokscale CLI quota report"] --> C
    T["Tokscale core library"] --> C["Rust collector"]
    C -->|Poll and send changes| A["Aggregator API"]
    A --> D[("SQLite")]
    A -->|Serve charts| U["Slint desktop app"]
```

Each coding machine polls the aggregator before requesting Tokscale reports. SQLite on the server holds the checkpoint for each collector.

The aggregator runs on your server, stores snapshots in SQLite, and answers queries from the Windows or Linux desktop app.
