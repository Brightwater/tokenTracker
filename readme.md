# Token Tracker

I want to see which coding chats use the most tokens and how much of my subscription I’ve used. I often run coding tools over SSH, so I’d like one place to see usage across my desktop and development VM.

> **A note for agents working on this project:** I won’t read every update to this file. Please keep it short and update it as you learn things. An idea written here may still be something I haven’t reviewed or agreed to. I may change my mind or correct it as we build. When that happens, follow my latest direction and update these notes.

## What I’d like to see

- A list of chats I can recognize and sort by token usage for a day or week. If I switch models mid-chat, keep it as one chat and let me see what each model used, including cached input.
- My subscription percentage and reset times alongside that list. Those percentages apply to the account, which may be shared across chats and machines. A chat’s token count alone can’t tell me its exact share of quota.
- Use Tokscale as the collector’s sole source of usage and quota data. Tokscale owns client-specific parsing. Include every client and model provider it reports, without a per-client setup step. Show chat, pricing, account, and quota details wherever the source supplies them. Live session status could come later.
- Refresh within seconds of new usage reaching the local logs. Let me switch a graph from the whole subscription to one chat and see usage over time by model or by token type (uncached input, cache reads, cache writes where available, and output). [Token Monitor](https://github.com/Javis603/token-monitor) is a visual reference.
- Show what my recorded usage would cost at API rates, broken down by model, alongside what I pay for the subscription. A separate full-capacity estimate could use observed value per percentage point of quota to project a 5-hour window, week, or billing month. Show which quota window and workload the projection assumes.

## What works today

- The [collector](tokenTracker-collector/src/main.rs) prints JSON on demand. `chats` and `daily` use the Tokscale Rust library directly. We saw sessions from Codex, Antigravity CLI (`agy`), OpenCode, and Gemini on the VM. A Codex chat kept the same session ID across a model switch. Tokscale flags incomplete pricing, so some API-equivalent cost totals are estimates.
- The manual `quota` probe asks the optional native Tokscale CLI for current account limits using `tokscale usage --json`.
- The collector also runs as a [background process](tokenTracker-collector/src/service.rs). It uploads changed chat/model totals and completed daily summaries from Tokscale. It sends usage metadata and keeps prompts and transcripts on the source machine.
- The [aggregator](tokenTracker-aggregator/src/main.rs) stores uploads under `/v2/collectors/{id}` and serves desktop snapshots at `GET /v1/dashboard`. A conditional request can check for changes without rebuilding the snapshot.
- The [Slint desktop dashboard](tokenTracker-app/README.md) shows live chat and model totals, API value, historical token growth, and account quota windows. Set the aggregator address and port under **Connection**. The priority platforms are CachyOS on Wayland and Windows 11 on ARM64.

## Run the aggregator

From the repository root, run `cd tokenTracker-aggregator`, copy [.env.example](tokenTracker-aggregator/.env.example) to `.env` (`cp .env.example .env`), and run `cargo run --locked`. In another terminal on the same machine, run `curl http://127.0.0.1:8787/health`. On Linux, Ctrl+C or SIGTERM starts a graceful shutdown.

For an always-on Docker deployment, run `docker compose up -d --build` from the repository root (see [Dockerfile](Dockerfile) and [docker-compose.yml](docker-compose.yml)). Persistent SQLite data is stored in `./data/token-tracker.sqlite3`. To migrate an existing database, stop the old aggregator, copy your `*.sqlite3*` files into `./data/token-tracker.sqlite3` (matching `TOKEN_TRACKER_DATABASE_PATH`), and start the container. To update later, run `git pull && docker compose up -d --build`.

The service reads `.env` from its working directory and requires `TOKEN_TRACKER_BIND_ADDRESS`, `TOKEN_TRACKER_PORT` (or combined `TOKEN_TRACKER_LISTEN`), and `TOKEN_TRACKER_DATABASE_PATH`. A relative database path resolves from that same directory. Exported environment variables override their matching file entries.

HTTP handlers await a shared SQLx pool. Each ingestion batch acquires a SQLite write transaction before reading its checkpoint. Other writers wait and WAL readers can continue. The API currently accepts unauthenticated writes. Use a trusted network or bind to loopback and forward the port over SSH.

## Run a collector

From the repository root, start the collector in a second terminal. The default aggregator URL is `http://127.0.0.1:8787`. Set `TOKEN_TRACKER_AGGREGATOR_URL` when the service lives on another machine.

```sh
cargo run --locked --manifest-path tokenTracker-collector/Cargo.toml -- run
```

Use `sync` for one poll and upload. The collector uses the OS hostname as its ID. Set `TOKEN_TRACKER_COLLECTOR_ID` for machines with duplicate names, separate user profiles, or to keep an existing identity after renaming a machine.

Upgrade the aggregator and collectors together when moving from the experimental Codex log reader. Existing usage and quota history stay in the aggregator database.

When upgrading from a collector with a local queue, let the old collector finish any pending uploads if you want to preserve intermediate samples held only in its queue. Set `TOKEN_TRACKER_COLLECTOR_ID` to that installation's ID from the aggregator's `collectors` table to continue its history. A new ID starts a separate history.

The collector polls the aggregator before discovering or scanning sources. While disconnected, `run` waits ten seconds between attempts. While connected, file changes wake it within about two seconds. Once a minute it checks the server revision and the calendar. On a scan it compares Tokscale totals to the server checkpoint and uploads the differences. Tokscale can use its own parser caches during report generation.

At startup and after usage changes, the collector samples current subscription windows with `tokscale usage --json`. During continuous operation it coalesces activity into at most one quota lookup per minute. Once pending activity has been sampled, quota lookups stop until usage changes again. A one-shot `sync` samples once. Missing or stale reports and downtime leave gaps in quota history. Token collection still works without the Tokscale CLI.

## Estimating quota per chat

I usually run one chat at a time. With Tokscale’s account quota readings, we could estimate what a chat used when it was the only activity on the account. Show the change in percentage points and track the 5-hour and weekly windows separately, restarting the measurement when each window resets.

For overlapping chats, split the observed account increase in proportion to each chat’s increase in estimated API cost during that interval. Tokscale’s pricing weights the model and token categories used. Leave the increase unassigned when the account, token growth, or relative pricing is ambiguous.

## Planned data flow

[View the proposed architecture diagram](architecture.md)

[View the aggregator data model](tokenTracker-aggregator/data-model.md)

Each coding machine should push usage metadata to the aggregator. The desktop app should query stored history even when collectors are offline. Prompts, transcripts, code, and provider credentials should stay on the machine where the CLI runs.

Keep a collector ID for the source machine and use provider plus account ID to group subscription usage across machines when known. Account attribution should follow the usage reading when available, since someone could switch accounts during a chat. Unknown usage can stay unassigned until linked.

SQLite on the aggregator holds all sync state. On startup or reconnect, the collector sends what is recoverable from current source files. A lost acknowledgement is resolved by polling again. Usage accumulated offline can appear as one jump in a cumulative chat report.

For cumulative chat totals, a change from 10,000 to 12,000 adds 2,000 tokens to the graph. Historical readings retain Tokscale’s cost and coverage from collection time. Manually copied logs stay separate across machines.

## Rust development

The aggregator keeps startup in `main.rs` with flat sibling modules for [configuration](tokenTracker-aggregator/src/config.rs), [database setup](tokenTracker-aggregator/src/database/mod.rs), and [routing](tokenTracker-aggregator/src/routes.rs). Integration tests live in [tokenTracker-aggregator/tests](tokenTracker-aggregator/tests/). Follow [AGENTS.md](AGENTS.md) for readability and review conventions.

The collector follows Tokscale’s default Git branch. Its lockfile records the revision used in a build. To pick up parser updates manually, run `cargo update -p tokscale-core`, run the Rust checks, and rebuild the collector.

Run `bash scripts/check-rust.sh` from the repository root to check formatting, Clippy lints across all targets (warnings as errors), and workspace tests using the committed `Cargo.lock`. On Ubuntu the UI build needs `libfontconfig-dev`.

## Platform notes & backlog

### Provider data sources
- **Token counts & daily rollups:** `tokscale-core` parses per-chat totals, completed daily rollups, and client scan roots across all supported clients.
- **Chat titles (`tokenTracker-collector/src/titles/`):**
  - **Antigravity (CLI & IDE):** reads sibling `annotations/<session_id>.pbtxt` (`title:"..."`, covering both auto-generated and renamed sidebar titles), falling back to the first `USER_INPUT` in `transcript.jsonl`.
  - **Codex CLI:** reads `~/.codex/session_index.jsonl` (`thread_name` from `/rename`), falling back to the first `user_message` in `rollout-*.jsonl`.
  - **Claude Code:** reads the tail of `<session_id>.jsonl` for `custom-title` (`/rename`) or `summary`, falling back to the first non-command `user` prompt.
- **Quota polling (`tokenTracker-collector/src/quota.rs`):** Codex and Claude poll their OAuth usage endpoints directly (keyed by OAuth `account_id`, so multiple subscriptions stay separate); Antigravity reads the cache written by `tokenTracker-collector agy-statusline` (`agy-quota.json`). Antigravity IDE tokens and titles work automatically, but IDE-only usage without an open CLI session does not refresh Antigravity quota percentages.
- **Antigravity multi-account trade-off:** Because `agy`'s `statusLine` payload does not include a subscription/family ID, Antigravity quota readings are keyed by model pool (`gemini-models`, `claude-and-gpt-models`) without the Google email. This lets Google Family members sharing one Pro quota pool merge cleanly under the same aggregator, at the cost of colliding if two *separate* paid Google subscriptions report to the same aggregator.

### Cross-platform notes
- **Linux:** `tokenTracker-collector` spawns `scan-worker` via `/proc/self/exe` so replacing the binary on disk does not break scans before restarting the daemon.
- **Windows:** All crates compile cross-platform, and `scan-worker` uses `CREATE_NO_WINDOW` (`0x08000000`) to avoid flashing a console window. Background services register under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` (no admin/UAC required).
- **macOS (deferred):** Compiles cross-platform (untested; build from source), but Claude Code OAuth credentials on macOS live in Keychain rather than `~/.claude/.credentials.json`, and `launchd` templates are not included yet.

### Deployment & bundled components
- **`tokenTracker-app` (desktop UI):** Bundles both the local collector and an optional local aggregator (`127.0.0.1:8787`, SQLite in the user's local app data directory). Both are independently toggleable in **Settings**, and both can optionally be installed as user-level OS background services (Linux systemd with `loginctl enable-linger` so they start at boot without login and survive SSH logout; Windows per-user `HKCU\...\Run` startup entries without admin privileges).
- **Upgrade safety for remote/Docker users:** The bundled local aggregator defaults to **Off** (`local_aggregator=false` when absent from `ui-settings`) and never overwrites a saved remote `server-url`. Upgrading `tokenTracker-app` will not start a local aggregator or disrupt existing remote/Docker aggregator configurations.
- **`tokenTracker-collector` (standalone CLI):** Lightweight headless binary for VMs, servers, or CLI-only machines. Run `tokenTracker-collector setup` for an interactive wizard that explains every file/command before configuring the aggregator URL, background service, and Antigravity CLI `statusLine` hook.
- **`tokenTracker-aggregator` (standalone server):** Always-on server binary for multi-machine setups (and planned Docker container deployment).

### Backlog
- Chats page search box and client filter (`All / Antigravity / Codex / Claude`).
- Optional monthly plan cost per subscription to display `Est. Value / Plan Cost` ROI.
- Hourly rollup option for Pearson `r` on subscription value estimates to smooth sub-minute poll jitter.
- Surface models missing from `model_prices` in Settings.
