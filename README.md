# Token Tracker

Token Tracker is a native application focused on low resource usage tracking of local or remote AI subscription usage.
The tracking focuses on token usage over time, quota % usage, estimated API value from your subscription, and per-chat usage.

This app is a personal project created with the idea of having a useful app for my AI assisted development projects in common
CLI coding tools (current Antigravity CLI, Chatgpt Codex, and Claude Code). The second goal of the project for me was to learn
about rust and also learn about creating a native ui which can run on any system while maintaining a light on resources footprint.
Since I am a distributed system developer and use many development vms for my homelab the project grew into allowing multiple 
systems all being tracked from one centralized aggregator. Each system can run the ui and/or collector while only one needs to run
the aggregator app (which is the sole source of state tracking).

Overall I am happy with the outcome and have created a useful app for myself to use. Forks/Contributions are always welcome.

## Contents

- [Components](#components)
- [Testing Status](#testing-status)
- [UI Overview](#ui-overview)
- [Quick Start](#quick-start)
- [Supported Clients and Data Sources](#supported-clients-and-data-sources)
- [Configuration Reference](#configuration-reference)
- [How Quota Attribution and Value Estimates Work](#how-quota-attribution-and-value-estimates-work)
- [Architecture and Data Flow](#architecture-and-data-flow)
- [Key Decisions and Trade-offs](#key-decisions-and-trade-offs)
- [Building from Source and Development](#building-from-source-and-development)
- [License](#license)

---

## Components

Token Tracker is split into three binaries plus a shared protocol crate:

| Binary / Crate | Purpose | When to use it |
| --- | --- | --- |
| `tokenTracker-app` | Native desktop UI (Slint). Also bundles the collector, an optional local SQLite aggregator, and the `agy-statusline` helper. | Desktop machines (single-PC setup or client connected to a remote aggregator). |
| `tokenTracker-collector` | Headless CLI collector (`setup`, `run`, `sync`, `config`, `agy-statusline`, `chats`, `daily`, `quota`). | Headless Linux VMs, servers, or CLI-only machines. |
| `tokenTracker-aggregator` | HTTP + SQLite server that ingests collector batches, syncs model pricing, computes quota estimates, and serves `/v1/dashboard`. | Always-on server or Docker container for multi-machine tracking. |
| `ingest-protocol` | Shared Rust library (`token-tracker-protocol`) for wire types, provider matching, and dashboard payloads. | Workspace dependency only. |

Prebuilt binaries are published on GitHub Releases for every push to `master`:

- Linux `x86_64`
- Windows `x86_64`
- Windows `arm64`
- Aggregator Docker image: `ghcr.io/brightwater/tokentracker-aggregator:latest` (`linux/amd64`, based on `debian:trixie-slim`)

---

## Testing Status

| Platform / Client | Status | Notes |
| --- | --- | --- |
| Linux / Wayland | Fully tested | Primary environment (desktop UI, collector, aggregator, Docker, and user `systemd` services). |
| Windows | Tested | Desktop UI, bundled collector and local aggregator, and per-user `HKCU\...\Run` startup entries. |
| macOS | Not tested | No macOS hardware or CI runner. Compiles from source, but Claude Code OAuth credentials live in macOS Keychain rather than `~/.claude/.credentials.json`, and `launchd` service templates are not implemented. |
| Antigravity CLI (`agy`) | Fully tested | Token counts, titles, live status, and `agy-statusline` quota tracking. |
| Codex | Lightly tested | Token counts, titles, and direct OAuth quota polling. |
| Claude Code | Not tested | Implemented from local log and OAuth usage formats, but not verified against a live account yet. |

---

## UI Overview

`tokenTracker-app` polls the configured aggregator every 5 seconds using HTTP ETags so idle polls skip rebuilding the snapshot. The sidebar provides navigation, live connection and collector counts, and a quick `Light` / `Dark` / `OLED` theme switcher.

### Overview

![Overview page](docs/screenshots/overview.png)

- **Time range selector (`24H`, `7D`, `30D`, `All`):** Controls the KPI cards, Usage Trend chart, and Top Models breakdown.
- **KPI cards:** Current live chat status (clicking jumps straight to that chat), total tokens with input/output/cached breakdown and mini sparkline, top active subscription utilization and projected monthly API value, and overall cache hit rate.
- **Usage Trend:** Interactive hover chart switching between `Tokens` and `API $` (calculated from cached LiteLLM rates).
- **Top Models:** Ranked model usage with token counts and API-equivalent cost.
- **30-Day Activity Pulse:** Daily intensity heatmap across the last 30 days with hover details.
- **Recently Active Chats:** Latest conversations showing live status pills, relative last-active time, 30-day per-chat quota burn (`5hr/week`), total tokens, and API value. Clicking any row opens it in the Chats page.

### Subscriptions

![Subscriptions page](docs/screenshots/subscriptions.png)

- **Subscription switcher:** Tabs for each tracked provider and account or model pool (for example, `antigravity · Gemini Models` and `codex · Account 1`).
- **Value and token KPIs:** Projected monthly API value at full capacity (with sample count, observed percentage, Pearson `r`, and a reliability indicator), observed API value across matched intervals, total matched tokens, and cache hit rate.
- **Active quota windows:** Progress bars for each window (`5h` and `weekly`), countdown to next reset, and estimated full-window API value.
- **Quota Burn and Quota % History (`24h`, `7d`, `30d`):** Dual-line charts plotting both `5h` and `weekly` windows together. Idle gaps drop to `0%` on Quota Burn; Quota % History stays flat during idle periods and drops to `0%` after a window reset.
- **Subscription Token Usage and Models Used:** Daily token or `API $` trend plus the models attributed to that subscription.

### Chats

![Chats page](docs/screenshots/chats.png)

- **Top chart (`Token Burn` / `Usage Burn` across `24h`, `7d`, `30d`):**
  - **Token Burn:** Compares hourly/bucketed token burn across the top 6 active conversations. Clicking a legend item or list row highlights that chat.
  - **Usage Burn:** Shows the selected chat's attributed `5h` and `weekly` quota burn over time.
- **Conversation list:** Virtualized list sortable by `Most Recent`, `Most Tokens`, or `Highest Value`. Each row shows collector, client, models used, live status badge (when active), 30-day `5hr/week` quota burn, total tokens, and API value.
- **Chat detail pane:** Displays total tokens, API value, message count, cache hit rate, and a per-model breakdown bar list (chats that switch models mid-session stay grouped as one conversation).

### Settings & System

![Settings page](docs/screenshots/settings.png)

- **Aggregator Server:** Configure host/IP and port (`http` or `https`). Saved to `server-url` and shared with the local collector.
- **Collectors:** Lists every collector registered on the aggregator, its chat count, last contact time, and online/offline state.
- **This Machine (Local Collector & Setup):**
  - Toggle the built-in collector (runs while the app is open; automatically defers if a background collector service is already running).
  - Install or remove the collector background service.
  - Toggle the optional built-in local aggregator (`127.0.0.1:8787`, off by default so remote/Docker setups are never overwritten on upgrade) and install or remove its background service.
  - Configure or remove the Antigravity CLI (`agy`) `statusLine` hook in `~/.gemini/antigravity-cli/settings.json`.
  - Every install/configure action displays the exact file path or system command and asks for confirmation before applying changes.
- **Appearance & Display:** Switch between `Light`, `Dark`, and `OLED` themes, scale the UI from `85%` to `150%`, and pick the default Overview time range loaded at startup.

---

## Quick Start

### Option 1: Single PC (Desktop App Only)

1. Download `tokenTracker-app` from GitHub Releases (or build it locally) and launch it.
2. Open **Settings**.
3. Under **This Machine**, turn on **Built-in Local Aggregator** (or click **Install Service...** to keep it running when the app is closed).
4. Turn on **Built-in Collector** (or click **Install Service...** to track usage when the app is closed).
5. If you use Antigravity CLI (`agy`), click **Configure...** on **Antigravity CLI (agy) Quota Statusline** so quota percentages are recorded.
6. Leave **Aggregator Server** set to `http://127.0.0.1` and port `8787`.

### Option 2: Multi-Machine Setup (Dedicated Aggregator + Remote Collectors)

The aggregator (`tokenTracker-aggregator`) can run either as a standalone binary on Linux/Windows or in Docker.

#### 1. Run the aggregator

**Standalone binary:**

Download `tokenTracker-aggregator` (or build it from source), create a `.env` file in its working directory (or export the variables directly), and start it:

```sh
cat <<'EOF' > .env
TOKEN_TRACKER_BIND_ADDRESS=0.0.0.0
TOKEN_TRACKER_PORT=8787
TOKEN_TRACKER_DATABASE_PATH=token-tracker.sqlite3
EOF

./tokenTracker-aggregator
```

Verify it is up with `curl http://127.0.0.1:8787/health`.

**Docker (Compose):**

Create a `docker-compose.yml` on your server using the published GHCR image (or use the repo's [docker-compose.yml](docker-compose.yml) to build from source):

```yaml
services:
  aggregator:
    image: ghcr.io/brightwater/tokentracker-aggregator:latest
    container_name: token-tracker-aggregator
    restart: unless-stopped
    ports:
      # Use "127.0.0.1:8787:8787" if exposing only over SSH tunnel or reverse proxy.
      - "8787:8787"
    environment:
      TOKEN_TRACKER_BIND_ADDRESS: "0.0.0.0"
      TOKEN_TRACKER_PORT: "8787"
      TOKEN_TRACKER_DATABASE_PATH: "/data/token-tracker.sqlite3"
      RUST_LOG: "tokenTracker_aggregator=info,token_tracker_aggregator=info,warn"
      MALLOC_ARENA_MAX: "2"
    volumes:
      - ./data:/data
```

Start it and verify `/health`:

```sh
docker compose up -d
curl http://127.0.0.1:8787/health
```

To migrate an existing standalone SQLite database into Docker, stop the old aggregator, copy the `*.sqlite3*` files (including `-wal` and `-shm` if present) into `./data/token-tracker.sqlite3`, and start the container.

> Note: `MALLOC_ARENA_MAX: "2"` is optional, but it prevents `glibc` from keeping extra per-thread memory arenas across Tokio workers and roughly halves resident memory in the container.

#### 2. Set up headless Linux VMs or servers

Download `tokenTracker-collector` on each machine and run the interactive wizard:

```sh
tokenTracker-collector setup
```

The wizard previews each change before applying it: saving the aggregator URL, installing the user-level `systemd` service (with `loginctl enable-linger` so it starts at boot and survives SSH logout), and optionally wiring the `agy` `statusLine` hook.

You can also configure and run it non-interactively:

```sh
tokenTracker-collector config 192.168.1.3 8787
tokenTracker-collector run
```

#### 3. Connect the desktop app

Open `tokenTracker-app` on your workstation, go to **Settings**, enter the aggregator host and port, and click **Save & Connect**. If you also code on that workstation, enable the built-in collector or install its background service in **Settings** (keep **Built-in Local Aggregator** off).

If the aggregator only listens on loopback on a remote server, forward the port over SSH and leave the app pointed at `http://127.0.0.1:8787`:

```sh
ssh -N -L 8787:127.0.0.1:8787 user@server
```

---

## Supported Clients and Data Sources

| Data | Source | Notes |
| --- | --- | --- |
| Token counts & daily rollups | `tokscale-core` | Parses local logs for Antigravity CLI (`agy`), Codex CLI, Claude Code, Gemini CLI, OpenCode, and other clients supported by Tokscale. |
| Chat titles | `tokenTracker-collector/src/titles/` | **Antigravity:** `annotations/<session_id>.pbtxt` (`title`), falling back to first `USER_INPUT` in `transcript.jsonl`. **Codex:** `~/.codex/session_index.jsonl` (`thread_name`), falling back to first `user_message` in `rollout-*.jsonl`. **Claude Code:** tail of `<session_id>.jsonl` (`custom-title` / `summary`), falling back to first non-command user prompt. |
| Live session activity | `tokenTracker-collector/src/activity/` | Detects recently modified transcripts (5-minute window) and reports ephemeral status (`Thinking`, `Waiting`, etc.) to `/v2/collectors/{id}/activity`. |
| Quota percentages | `tokenTracker-collector/src/quota.rs` | **Codex:** direct OAuth request to `chatgpt.com/backend-api/wham/usage` using local Codex credentials (keyed by OAuth `account_id`). **Claude Code:** direct OAuth request to `api.anthropic.com/api/oauth/usage` using `~/.claude/.credentials.json` (keyed by account ID). **Antigravity:** reads `<config_dir>/token-tracker/agy-quota.json` written by the `agy-statusline` hook. |
| Model API pricing | `tokenTracker-aggregator/src/pricing.rs` | Fetched on startup and hourly from LiteLLM's `model_prices_and_context_window.json` (including `alias_of` entries) and cached in SQLite `model_prices`. |

Background service registration by OS:

- **Linux:** Per-user `systemd` units (`~/.config/systemd/user/token-tracker-collector.service` and `token-tracker-aggregator.service`) plus `loginctl enable-linger`.
- **Windows:** Per-user `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` registry entries. No administrator rights or UAC prompt required.

---

## Configuration Reference

### Aggregator environment variables

The aggregator loads `.env` from its working directory if present; exported environment variables override `.env`.

| Variable | Required | Description |
| --- | --- | --- |
| `TOKEN_TRACKER_BIND_ADDRESS` | Yes (unless `TOKEN_TRACKER_LISTEN` is set) | IP to bind (for example, `0.0.0.0` or `127.0.0.1`). |
| `TOKEN_TRACKER_PORT` | Yes (unless `TOKEN_TRACKER_LISTEN` is set) | TCP port to bind (for example, `8787`). |
| `TOKEN_TRACKER_LISTEN` | No | Combined `host:port` alternative to `BIND_ADDRESS` and `PORT`. |
| `TOKEN_TRACKER_DATABASE_PATH` | Yes | Path to the SQLite database file (relative paths resolve from the working directory). |
| `TOKEN_TRACKER_PRICING_URL` | No | Override URL for the LiteLLM pricing JSON catalog. |
| `RUST_LOG` | No | Tracing filter (default: `tokenTracker_aggregator=info,token_tracker_aggregator=info,warn`). |

### Collector and desktop app environment variables

| Variable | Applies to | Description |
| --- | --- | --- |
| `TOKEN_TRACKER_AGGREGATOR_URL` | Collector, App | Aggregator base URL. In `tokenTracker-collector`, overrides the saved `server-url` file. In `tokenTracker-app`, used as the initial default when `server-url` does not exist yet. |
| `TOKEN_TRACKER_COLLECTOR_ID` | Collector, App (built-in collector) | Overrides the default OS hostname collector ID. Use when two machines share a hostname or when you want to keep an existing history after renaming a machine. |
| `RUST_LOG` | Collector | Tracing filter written to `stderr` so JSON stdout commands stay clean. |

### Config and data files

Platform config directory (`~/.config/token-tracker/` on Linux, `%APPDATA%\token-tracker\` on Windows):

- `server-url`: Saved aggregator URL shared between `tokenTracker-app` and `tokenTracker-collector`.
- `ui-settings`: Saved theme, UI scale, default Overview range, and bundled local collector/aggregator toggles.
- `agy-quota.json`: Latest Antigravity quota snapshot written by `agy-statusline`.
- `collector.lock` / `aggregator.lock`: Exclusive lockfiles containing the active process PID so duplicate instances do not collide.

Bundled local aggregator SQLite database (when enabled in `tokenTracker-app`):

- Linux: `~/.local/share/token-tracker/usage.sqlite3`
- Windows: `%LOCALAPPDATA%\token-tracker\usage.sqlite3`

### CLI commands

`tokenTracker-collector`:

| Command | Action |
| --- | --- |
| `setup` | Interactive setup wizard (aggregator URL, background service, `agy` statusline). |
| `run` | Continuous file-watching collector daemon. |
| `sync` | One-shot poll, token upload, and quota sample, then exit. |
| `config [<host> <port> \| <url>]` | Print or update the saved aggregator URL. |
| `agy-statusline` | Read Antigravity statusline JSON from stdin, cache quota to `agy-quota.json`, and print a short statusline. |
| `chats` | Print raw Tokscale chat usage as JSON. |
| `daily` | Print raw Tokscale daily rollups as JSON. |
| `quota` | Run a standalone quota probe and print JSON. |

`tokenTracker-app` (when invoked with arguments instead of opening the GUI):

- `run`: Run the bundled collector daemon (used by the installed collector background service).
- `aggregator`: Run the bundled local SQLite aggregator in the foreground on `127.0.0.1:8787` (used by the installed local aggregator background service).
- `agy-statusline`: Same statusline helper as the standalone collector.
- `--render-previews <dir>`: Render headless software screenshots (`.ppm`) of the UI views into `<dir>`.

### HTTP API endpoints

| Method | Path | Purpose |
| --- | --- | --- |
| `GET` | `/health` | Runs a lightweight SQLite check; returns `200 ok`. |
| `GET` | `/v1/dashboard` | Returns the full dashboard snapshot with ETag (`If-None-Match` returns `304 Not Modified`). |
| `GET` | `/v1/prices` | Returns all cached rows from `model_prices`. |
| `GET` | `/v2/collectors/{id}/resume` | Returns last committed sequence, latest chat totals, and completed days for a collector. |
| `GET` | `/v2/collectors/{id}/checkpoint` | Returns only `last_committed_sequence` for lightweight idle checks. |
| `POST` | `/v2/collectors/{id}/events` | Atomically appends a sequence-numbered batch of chat, daily, and quota events. |
| `POST` | `/v2/collectors/{id}/activity` | Updates in-memory live chat activity and collector heartbeat timestamp. |

---

## How Quota Attribution and Value Estimates Work

Providers report subscription quota at the account or model-pool level, not per chat. The aggregator estimates per-chat burn and subscription dollar value on demand from the last 30 days of readings ([tokenTracker-aggregator/src/quota.rs](tokenTracker-aggregator/src/quota.rs)):

1. **Detecting quota jumps:** Consecutive quota samples for the same `(provider, account, limiter, window)` must belong to the same reset window (within 60s reset jitter), be within 1 hour when starting from a fresh window, and show a positive increase.
2. **Matching chats to accounts:**
   - Explicit account links on chat events match first.
   - If a chat row has no account ID, the aggregator infers it only when that collector has reported a single distinct account for that provider/pool.
   - Matching uses the chat harness `client` (plus model family for Antigravity's `gemini-models` and `claude-and-gpt-models` pools) so separate subscriptions using the same underlying model do not mix.
3. **Splitting increases across chats:**
   - If one identifiable chat had token growth during the interval, it receives the full percentage increase.
   - If multiple chats overlapped during the interval, the increase is split proportionally by each chat's API-cost delta during that window.
   - If active chats lack baselines or usable pricing, the interval stays unassigned rather than guessed.
   - Per-chat 30-day totals (`x%/y%`) sum attributed increases across resets, so a heavy multi-day chat can exceed `100%` on the 5-hour window.
4. **Extrapolating full-window and monthly value:**
   - Paired `(quota_points, api_cost_usd)` observations estimate what `100%` of a window is worth (`observed_usd / observed_points * 100`).
   - Weekly windows extrapolate to a 30-day month using `30 / 7`.
   - The UI marks an estimate as reliable only when it has at least 3 samples, at least 5 percentage points observed, Pearson correlation `r >= 0.7`, and rate coefficient of variation `<= 0.5`.

---

## Architecture and Data Flow

```mermaid
flowchart TB
    L["Local CLI logs (tokscale-core)"] --> C
    T["Title & live activity scanners"] --> C
    Q["Quota sources (Codex/Claude OAuth + agy-statusline)"] --> C["tokenTracker-collector"]
    C -->|"HTTP /v2/collectors/{id}/*"| A["tokenTracker-aggregator"]
    P["LiteLLM pricing JSON (hourly)"] --> A
    A --> D[("SQLite WAL")]
    A -->|"GET /v1/dashboard (ETag)"| U["tokenTracker-app (Slint)"]
```

- **Privacy boundary:** Prompts, full transcripts, source code, and OAuth credentials stay on the machine where the CLI runs. The collector only uploads token counts, model/client metadata, chat titles, live status labels, and quota percentages.
- **Sync loop:** While disconnected, the collector retries every 10 seconds without watching files. Once connected, it subscribes to OS filesystem notifications (`inotify` on Linux, `ReadDirectoryChangesW` on Windows). Writes trigger a fast live-activity update (~250 ms) followed by a debounced token scan (~2 seconds total). When no files change, it checks `/checkpoint` every 15 seconds while a chat is active and every 60 seconds when idle. Quota polling runs at startup and after usage changes, throttled to at most once per minute until new usage happens.
- **Database schema:** See [tokenTracker-aggregator/data-model.md](tokenTracker-aggregator/data-model.md) for the ER diagram and table keys.

---

## Key Decisions and Trade-offs

- **No authentication on the aggregator API:** The HTTP API accepts unauthenticated reads and writes. This keeps LAN, Tailscale/WireGuard, and SSH-tunnel setups simple, but the aggregator should not be exposed directly to the public internet without a reverse proxy enforcing auth.
- **Antigravity quota pools omit Google email:** `agy`'s `statusLine` payload does not include a subscription or family ID, so Antigravity quota readings are keyed by model pool (`gemini-models`, `claude-and-gpt-models`) instead of email. Google Family accounts sharing one Pro quota pool merge into one subscription automatically, at the cost of colliding if two separate paid Google subscriptions report to the same aggregator.
- **Stateless collectors (no local queue):** SQLite on the aggregator stores all sync state and checkpoints. Collectors stay simple and recover from local logs after downtime, with the trade-off that offline usage collapses into one jump on reconnect and missed quota polls leave gaps in history.
- **Hostname as default collector ID:** Machines need zero manual registration, but two VMs or user profiles with identical hostnames will share and overwrite the same checkpoint unless `TOKEN_TRACKER_COLLECTOR_ID` is set or the host is renamed.
- **Centralized LiteLLM pricing:** Costs are computed on the aggregator from LiteLLM's catalog rather than billed directly by providers. New or renamed models show no dollar value until LiteLLM publishes an entry or alias for them, and all calculations represent API-equivalent estimates rather than exact subscription billing.
- **Out-of-process `scan-worker`:** Heavy Tokscale log scans execute in a short-lived child process (`/proc/self/exe` on Linux, `CREATE_NO_WINDOW` on Windows). This returns scan memory to the OS immediately and prevents replacing the binary on disk from breaking a running daemon.
- **Slint software renderer:** `tokenTracker-app` uses Slint's CPU software renderer (`tiny-skia` for charts) instead of WebView/Electron or GPU backends. This avoids Wayland/GPU driver issues across Linux and Windows ARM64 and ships as a single native binary, at the cost of manual 1:1 HiDPI chart rendering.

---

## Building from Source and Development

### Prerequisites

- Rust stable toolchain (`rustfmt` and `clippy` components for checks)
- On Debian/Ubuntu Linux (for `tokenTracker-app`):

```sh
sudo apt-get install -y libfontconfig1-dev pkg-config
```

### Build commands

```sh
# Build the whole workspace
cargo build --release --locked --workspace

# Build individual binaries
cargo build --release --locked -p tokenTracker-app
cargo build --release --locked -p tokenTracker-collector
cargo build --release --locked -p tokenTracker-aggregator
```

Install the desktop app into `~/.local/bin` on Linux:

```sh
cargo build --release -p tokenTracker-app && install -Dm755 target/release/tokenTracker-app ~/.local/bin/tokenTracker-app
```

Cross-compile Windows x64 from Linux with `cargo-xwin`:

```sh
cargo xwin build --release --locked --workspace --target x86_64-pc-windows-msvc
```

### Checks and dependency updates

Run the workspace verification script (formatting, Clippy with `-D warnings` across all targets, and all tests):

```sh
bash scripts/check-rust.sh
```

`tokenTracker-collector` tracks Tokscale's default Git branch via `Cargo.lock`. To pull newer parser support:

```sh
cargo update -p tokscale-core
bash scripts/check-rust.sh
```

### Workspace layout

```text
tokenTracker/
├── tokenTracker-app/         # Slint desktop UI + bundled collector & local aggregator
├── tokenTracker-collector/   # Standalone CLI collector, watchers, title/activity/quota modules
├── tokenTracker-aggregator/  # Axum + SQLx SQLite server, LiteLLM pricing sync, quota estimator
├── ingest-protocol/          # Shared wire protocol and dashboard types
├── scripts/check-rust.sh     # Format, Clippy, and test runner
├── Dockerfile                # Multi-stage Docker build for tokenTracker-aggregator
└── docker-compose.yml        # Local/server Compose deployment for the aggregator
```

Aggregator schema details live in [tokenTracker-aggregator/data-model.md](tokenTracker-aggregator/data-model.md).

---

## License

Token Tracker is licensed under the [PolyForm Noncommercial License 1.0.0](LICENSE.md) (free to use, copy, modify, and distribute for non-commercial purposes).

The desktop UI is built with [Slint](https://slint.dev) under the Slint Royalty-free Desktop, Mobile, and Web Applications License 2.0:

<a href="https://slint.dev">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-light.svg">
    <img alt="Made with Slint" src="https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png" width="200">
  </picture>
</a>
