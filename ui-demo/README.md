# Token Tracker desktop

The native Slint dashboard reads the aggregator every five seconds. The overview shows lifetime Tokscale totals, estimated API value, cached input, and stacked model or token-category history over 7 or 30 completed days. Click a chart column for its value, then use the arrow keys to move between buckets.

Select a chat to see its models, cost, token categories, and 24-hour or 30-day observed growth. The first reading establishes the lifetime baseline. Only subsequent increases appear on the growth chart and in the 24-hour and 7-day rankings. Ranking windows use hour buckets. Sessions without identifiers share an unidentified group within each client and collector.

Select a subscription window to see its latest usage, reset time, and recent observations. Below the chat table, estimated quota shows measured increases over the last 30 days, grouped by UTC hour, day, or total. A selected chat shows its assigned share. Account and overview views also show unassigned increases. Each increase is booked when the later sample arrives. Totals across successive resets can exceed 100 percentage points.

A pair of samples must have the same known reset, be at most ten minutes apart, and show an increase before reset. A single identifiable active chat receives the increase. When chats overlap, their shares are proportional to the growth in Tokscale’s API-cost estimates across their active models. Missing baselines, ambiguous identities, or unusable overlap pricing leave the interval unassigned. For chat readings without an account ID, it infers the account only when the collector has reported a single identified account for the matching provider or client. Unobserved activity elsewhere on the subscription can affect the estimate.

## Connect

Open **Connection**, enter the aggregator host or IP and port, then choose **Save & connect**. HTTP and HTTPS addresses are supported. The app remembers the endpoint in the user's config directory at `token-tracker/server-url`. On first launch it uses `TOKEN_TRACKER_AGGREGATOR_URL` when set, otherwise `http://127.0.0.1:8787`. If the connection drops, the last loaded dashboard remains visible with an offline status.

For the VM's loopback service, forward its port from the laptop with `ssh -N -L 8787:127.0.0.1:8787 user@vm` and leave the app on its default address. For a service already listening on a trusted LAN, enter that server's address directly.

## Build

On the development VM, run `bash scripts/run-rust.sh cargo build --locked --manifest-path ui-demo/Cargo.toml` from the repository root. Start `ui-demo/target/debug/token-tracker-demo`. On Ubuntu the UI build uses `libfontconfig-dev`.

For Windows 11 on ARM, use an ARM64 executable. With LLVM, cargo-xwin, and the Rust `aarch64-pc-windows-msvc` target installed, run `bash scripts/run-rust.sh cargo xwin build --locked --manifest-path ui-demo/Cargo.toml --target aarch64-pc-windows-msvc` on the VM. The executable is at `ui-demo/target/aarch64-pc-windows-msvc/debug/token-tracker-demo.exe`.
