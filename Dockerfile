# syntax=docker/dockerfile:1

FROM rust:1-bookworm AS builder
WORKDIR /src

# Copy workspace manifests and sources (only tokenTracker-aggregator is built).
COPY Cargo.toml Cargo.lock ./
COPY ingest-protocol ./ingest-protocol
COPY tokenTracker-aggregator ./tokenTracker-aggregator
COPY tokenTracker-collector ./tokenTracker-collector
COPY tokenTracker-app ./tokenTracker-app

RUN cargo build --release --locked -p tokenTracker-aggregator

FROM debian:bookworm-slim AS runtime

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --create-home --uid 1000 --shell /usr/sbin/nologin tokentracker \
    && mkdir -p /data \
    && chown tokentracker:tokentracker /data

COPY --from=builder /src/target/release/tokenTracker-aggregator /usr/local/bin/tokenTracker-aggregator

USER tokentracker
WORKDIR /data

EXPOSE 8787
VOLUME ["/data"]

HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD curl -fsS http://127.0.0.1:8787/health || exit 1

ENTRYPOINT ["/usr/local/bin/tokenTracker-aggregator"]
