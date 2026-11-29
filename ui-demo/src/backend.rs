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
    changes: mpsc::Receiver<String>,
    mut on_update: impl FnMut(String, Update) -> bool,
) {
    let Ok(client) = Client::builder().timeout(Duration::from_secs(8)).build() else {
        let _ = on_update(base, Update::Offline("HTTP client unavailable".into()));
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

        if !on_update(base.clone(), update) {
            return;
        }

        match changes.recv_timeout(Duration::from_secs(5)) {
            Ok(next) => {
                base = changes.try_iter().last().unwrap_or(next);
                etag.clear();
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}
