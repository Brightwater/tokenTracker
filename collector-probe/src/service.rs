use crate::{Result, activity, config, quota, tokscale, watcher};
use chrono::Utc;
use reqwest::blocking::Client;
use std::{
    env,
    io::{BufRead, BufReader},
    mem,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use token_tracker_protocol::{Batch, Checkpoint, Event, LiveActivity, MAX_BATCH, Resume};
use tokscale_core::BucketTimezone;
use tracing::{info, warn};

const RETRY: Duration = Duration::from_secs(10);
const IDLE_POLL: Duration = Duration::from_secs(60);
const ACTIVE_POLL: Duration = Duration::from_secs(15);
const ACTIVITY_COALESCE: Duration = Duration::from_millis(250);
const SYNC_DEBOUNCE_REMAINDER: Duration = Duration::from_millis(1750);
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
    let mut active_endpoint = None;
    loop {
        let result = match collector_endpoint(&id) {
            Ok(endpoint) => {
                if active_endpoint.as_deref() != Some(endpoint.as_str()) {
                    info!(collector_id = %id, endpoint = %endpoint, continuous, "collector starting");
                    active_endpoint = Some(endpoint.clone());
                }
                connected(&client, &id, &endpoint, continuous)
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
fn connected(client: &Client, id: &str, endpoint: &str, continuous: bool) -> Result<()> {
    let mut remote = poll(client, endpoint)?;
    if !continuous {
        let sequence = sync(client, endpoint, &remote, true)?;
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
    let mut sync_completed_days = true;
    let mut last_activities: Vec<LiveActivity> = Vec::new();

    loop {
        let day = timezone.today();
        push_live_activity(client, endpoint, &sources, &mut last_activities);
        let mut sequence = sync(client, endpoint, &remote, sync_completed_days)?;
        sync_completed_days = false;
        quota_pending |= sequence != remote.last_committed_sequence;

        loop {
            if quota_pending && Instant::now() >= quota_due {
                sequence = sample_quota(client, endpoint, sequence)?;
                quota_due = Instant::now() + QUOTA_INTERVAL;
                quota_pending = false;
            }
            let base_wait = if last_activities.is_empty() {
                IDLE_POLL
            } else {
                ACTIVE_POLL
            };
            let wait = if quota_pending {
                base_wait.min(quota_due.saturating_duration_since(Instant::now()))
            } else {
                base_wait
            };
            if events.recv_timeout(wait).is_ok() {
                // Push ephemeral live status quickly (~250ms) before waiting for the heavier token scan.
                thread::sleep(ACTIVITY_COALESCE);
                push_live_activity(client, endpoint, &sources, &mut last_activities);
                thread::sleep(SYNC_DEBOUNCE_REMAINDER);
                let _ = events.try_recv();
                push_live_activity(client, endpoint, &sources, &mut last_activities);
                if endpoint_changed(id, endpoint) {
                    return Ok(());
                }
                break;
            }
            push_live_activity(client, endpoint, &sources, &mut last_activities);
            if endpoint_changed(id, endpoint) {
                return Ok(());
            }
            let checkpoint = client
                .get(format!("{endpoint}/checkpoint"))
                .send()?
                .error_for_status()?
                .json::<Checkpoint>()?;
            if timezone.today() != day {
                sync_completed_days = true;
                break;
            }
            if checkpoint.last_committed_sequence != sequence {
                break;
            }
        }

        remote = poll(client, endpoint)?;
        if refresh.swap(false, Ordering::Relaxed) {
            _watcher = watcher::subscribe(&sources, wake.clone(), refresh.clone())?;
        }
    }
}

/// Pushes ephemeral live chat statuses in-process whenever active transcripts change.
fn push_live_activity(
    client: &Client,
    endpoint: &str,
    sources: &watcher::Sources,
    last_sent: &mut Vec<LiveActivity>,
) {
    let now_ms = Utc::now().timestamp_millis();
    let next = activity::scan_active_sessions(sources.client_roots(), now_ms);
    if next == *last_sent {
        return;
    }
    match client
        .post(format!("{endpoint}/activity"))
        .json(&next)
        .send()
        .and_then(|response| response.error_for_status())
    {
        Ok(_) => *last_sent = next,
        Err(error) => {
            warn!(error = %error, "live activity update failed");
        }
    }
}

/// Uploads live provider quota samples in batches without requiring any external CLI.
fn sample_quota(client: &Client, endpoint: &str, mut sequence: i64) -> Result<i64> {
    let readings = quota::fetch_all(client);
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

/// Builds the `scan-worker` command, using `/proc/self/exe` on Linux and hiding console flashes on Windows.
fn scan_worker_command(include_completed_days: bool) -> Result<Command> {
    let flag = if include_completed_days {
        "--days"
    } else {
        "--chats"
    };
    #[cfg(target_os = "linux")]
    let mut cmd = Command::new("/proc/self/exe");
    #[cfg(not(target_os = "linux"))]
    let mut cmd = Command::new(env::current_exe()?);

    cmd.args(["scan-worker", flag])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    if env::var_os("RAYON_NUM_THREADS").is_none() {
        cmd.env("RAYON_NUM_THREADS", "2");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    Ok(cmd)
}

/// Runs the Tokscale scan in a short-lived child process so the OS reclaims all scan memory on exit.
fn sync(
    client: &Client,
    endpoint: &str,
    remote: &Resume,
    include_completed_days: bool,
) -> Result<i64> {
    let mut cmd = scan_worker_command(include_completed_days)?;

    let mut child = cmd.spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        serde_json::to_writer(&mut stdin, remote)?;
    }

    let stdout = child
        .stdout
        .take()
        .ok_or("scan-worker stdout unavailable")?;
    let mut sequence = remote.last_committed_sequence;
    let mut events = Vec::new();
    let mut bytes = 0;

    let stream_result: Result<()> = (|| {
        for line in BufReader::new(stdout).lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let size = line.len();
            let event: Event = serde_json::from_str(&line)?;
            if !events.is_empty() && (events.len() == MAX_BATCH || bytes + size > MAX_BATCH_BYTES) {
                sequence = post(client, endpoint, sequence, mem::take(&mut events))?;
                bytes = 0;
            }
            events.push(event);
            bytes += size;
        }
        Ok(())
    })();

    if let Err(err) = stream_result {
        let _ = child.kill();
        let _ = child.wait();
        return Err(err);
    }

    let status = child.wait()?;
    if !status.success() {
        return Err(format!("scan-worker exited with {status}").into());
    }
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
