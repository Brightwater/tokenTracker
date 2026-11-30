use crate::{Result, config, observe, tokscale, watcher};
use reqwest::blocking::Client;
use std::{
    env, mem,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use token_tracker_protocol::{Batch, Checkpoint, Event, MAX_BATCH, Resume};
use tokio::runtime::Runtime;
use tokscale_core::BucketTimezone;
use tracing::{info, warn};

const RETRY: Duration = Duration::from_secs(10);
const IDLE_POLL: Duration = Duration::from_secs(60);
const QUOTA_INTERVAL: Duration = Duration::from_secs(60);
const MAX_BATCH_BYTES: usize = 1024 * 1024;

/// Identifies the machine without creating a file and polls until a sync can begin.
pub fn run(continuous: bool) -> Result<()> {
    let id = match env::var("TOKEN_TRACKER_COLLECTOR_ID") {
        Ok(id) => id,
        Err(env::VarError::NotPresent) => hostname::get()?
            .into_string()
            .map_err(|_| "hostname is not UTF-8")?,
        Err(err) => return Err(err.into()),
    };
    if id.trim().is_empty() || id == "." || id == ".." {
        return Err("invalid collector ID".into());
    }

    let client = Client::builder().timeout(Duration::from_secs(30)).build()?;
    let runtime = Runtime::new()?;
    let mut active_endpoint = None;
    loop {
        let result = match collector_endpoint(&id) {
            Ok(endpoint) => {
                if active_endpoint.as_deref() != Some(endpoint.as_str()) {
                    info!(collector_id = %id, endpoint = %endpoint, continuous, "collector starting");
                    active_endpoint = Some(endpoint.clone());
                }
                connected(&runtime, &client, &id, &endpoint, continuous)
            }
            Err(err) => Err(err),
        };
        if !continuous {
            return result;
        }
        match result {
            Ok(()) => continue,
            Err(err) => {
                warn!(
                    collector_id = %id,
                    error = %err,
                    retry_seconds = RETRY.as_secs(),
                    "collector sync failed, retrying"
                );
            }
        }
        thread::sleep(RETRY);
    }
}

/// Builds the collector's base API endpoint from the currently configured aggregator URL.
fn collector_endpoint(id: &str) -> Result<String> {
    let mut url = config::load_aggregator_url()?.url;
    url.path_segments_mut()
        .map_err(|()| "invalid aggregator URL")?
        .pop_if_empty()
        .extend(["v2", "collectors", id]);
    Ok(url.into())
}

/// Checks whether the configured aggregator URL changed since this connection started.
fn endpoint_changed(id: &str, current: &str) -> bool {
    match collector_endpoint(id) {
        Ok(next) if next != current => {
            info!(
                previous = current,
                next = %next,
                "aggregator URL changed, reconnecting"
            );
            true
        }
        Ok(_) => false,
        Err(err) => {
            warn!(error = %err, "ignoring invalid updated aggregator URL");
            false
        }
    }
}

/// Starts source discovery only after the server responds and drops all watches on a failed poll or upload.
fn connected(
    runtime: &Runtime,
    client: &Client,
    id: &str,
    endpoint: &str,
    continuous: bool,
) -> Result<()> {
    let mut remote = poll(client, endpoint)?;
    if !continuous {
        let sequence = sync(runtime, client, endpoint, &remote)?;
        sample_quota(client, endpoint, sequence)?;
        return Ok(());
    }

    let scanner_settings = tokscale::load_scanner_settings()?;
    let sources = watcher::sources(&scanner_settings)?;
    let timezone = BucketTimezone::from_scanner_settings(&scanner_settings);
    let (wake, events) = mpsc::sync_channel(1);
    let refresh = Arc::new(AtomicBool::new(false));
    let mut _watcher = watcher::subscribe(&sources, wake.clone(), refresh.clone())?;
    let mut quota_due = Instant::now();
    let mut quota_pending = true;

    loop {
        let day = timezone.today();
        let mut sequence = sync(runtime, client, endpoint, &remote)?;
        quota_pending |= sequence != remote.last_committed_sequence;

        loop {
            if quota_pending && Instant::now() >= quota_due {
                sequence = sample_quota(client, endpoint, sequence)?;
                quota_due = Instant::now() + QUOTA_INTERVAL;
                quota_pending = false;
            }
            let wait = if quota_pending {
                IDLE_POLL.min(quota_due.saturating_duration_since(Instant::now()))
            } else {
                IDLE_POLL
            };
            if events.recv_timeout(wait).is_ok() {
                thread::sleep(Duration::from_secs(2));
                let _ = events.try_recv();
                if endpoint_changed(id, endpoint) {
                    return Ok(());
                }
                break;
            }
            if endpoint_changed(id, endpoint) {
                return Ok(());
            }
            let checkpoint = client
                .get(format!("{endpoint}/checkpoint"))
                .send()?
                .error_for_status()?
                .json::<Checkpoint>()?;
            if checkpoint.last_committed_sequence != sequence || timezone.today() != day {
                break;
            }
        }

        remote = poll(client, endpoint)?;
        if refresh.swap(false, Ordering::Relaxed) {
            _watcher = watcher::subscribe(&sources, wake.clone(), refresh.clone())?;
        }
    }
}

/// Uploads current account samples in batches while allowing token sync to continue if Tokscale quota is unavailable.
fn sample_quota(client: &Client, endpoint: &str, mut sequence: i64) -> Result<i64> {
    let readings = match tokscale::quota_readings() {
        Ok(readings) => readings,
        Err(err) => {
            warn!(error = %err, "skipping quota sample");
            return Ok(sequence);
        }
    };
    let mut events = Vec::new();
    for reading in readings {
        events.push(Event::Quota(reading));
        if events.len() == MAX_BATCH {
            sequence = post(client, endpoint, sequence, mem::take(&mut events))?;
        }
    }
    if !events.is_empty() {
        sequence = post(client, endpoint, sequence, events)?;
    }
    Ok(sequence)
}

/// Fetches the aggregator's committed chat totals and completed days.
fn poll(client: &Client, endpoint: &str) -> Result<Resume> {
    Ok(client
        .get(format!("{endpoint}/resume"))
        .send()?
        .error_for_status()?
        .json()?)
}

/// Streams differences in bounded HTTP batches and discards unsent data on failure.
fn sync(runtime: &Runtime, client: &Client, endpoint: &str, remote: &Resume) -> Result<i64> {
    let mut sequence = remote.last_committed_sequence;
    let mut events = Vec::new();
    let mut bytes = 0;

    observe::scan(runtime, remote, &mut |event| {
        let size = serde_json::to_vec(&event)?.len();
        if !events.is_empty() && (events.len() == MAX_BATCH || bytes + size > MAX_BATCH_BYTES) {
            sequence = post(client, endpoint, sequence, mem::take(&mut events))?;
            bytes = 0;
        }
        events.push(event);
        bytes += size;
        Ok(())
    })?;

    if !events.is_empty() {
        sequence = post(client, endpoint, sequence, events)?;
    }
    Ok(sequence)
}

/// Appends against the last confirmed server checkpoint and checks the acknowledgement.
fn post(client: &Client, endpoint: &str, sequence: i64, events: Vec<Event>) -> Result<i64> {
    let expected = sequence
        .checked_add(events.len() as i64)
        .ok_or("sequence overflow")?;
    let batch = Batch {
        first_sequence: sequence + 1,
        events,
    };
    let ack = client
        .post(format!("{endpoint}/events"))
        .json(&batch)
        .send()?
        .error_for_status()?
        .json::<Checkpoint>()?;
    if ack.last_committed_sequence != expected {
        return Err("unexpected server checkpoint".into());
    }
    Ok(expected)
}
