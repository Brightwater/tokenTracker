use reqwest::{StatusCode, blocking::Client, header};
use std::{sync::mpsc, time::Duration};
use token_tracker_protocol::dashboard::Dashboard;

pub enum Update {
    Data(Dashboard),
    Connected,
    Offline(String),
}

/// Polls the aggregator on a worker thread, skipping unchanged snapshots and notifying the UI on arrival.
pub fn poll(
    mut base: String,
    mut generation: u64,
    changes: mpsc::Receiver<(String, u64)>,
    mut on_update: impl FnMut(String, u64, Update) -> bool,
) {
    // Use `ring` over `aws-lc-rs` so Linux Docker and Windows `cargo-xwin` builds do not need CMake/NASM.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let Ok(client) = Client::builder().timeout(Duration::from_secs(8)).build() else {
        let _ = on_update(
            base,
            generation,
            Update::Offline("HTTP client unavailable".into()),
        );
        return;
    };
    let mut etag = String::new();

    loop {
        let url = format!("{}/v1/dashboard", base.trim_end_matches('/'));
        let mut request = client.get(&url);
        if !etag.is_empty() {
            request = request.header(header::IF_NONE_MATCH, &etag);
        }

        let result = request
            .send()
            .and_then(|response| response.error_for_status())
            .and_then(|response| {
                if response.status() == StatusCode::NOT_MODIFIED {
                    return Ok(Update::Connected);
                }
                let next_etag = response
                    .headers()
                    .get(header::ETAG)
                    .and_then(|value| value.to_str().ok())
                    .unwrap_or("")
                    .to_owned();
                let data = response.json()?;
                etag = next_etag;
                Ok(Update::Data(data))
            });

        let update = result.unwrap_or_else(|error| {
            Update::Offline(error.status().map_or_else(
                || "Aggregator unavailable".into(),
                |status| format!("Aggregator · {status}"),
            ))
        });

        if !on_update(base.clone(), generation, update) {
            return;
        }

        match changes.recv_timeout(Duration::from_secs(2)) {
            Ok(next) => {
                let (next_base, next_gen) = changes.try_iter().last().unwrap_or(next);
                base = next_base;
                generation = next_gen;
                etag.clear();
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}
