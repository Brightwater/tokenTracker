mod activity;
mod config;
mod observe;
mod quota;
mod service;
mod titles;
mod tokscale;
mod watcher;

use std::{env, error::Error, io};
use tracing_subscriber::EnvFilter;

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const USAGE: &str = "usage: collector-probe run | sync | config [<host> <port> | <url>] | agy-statusline | chats | daily | quota";

/// Runs the requested probe and writes its JSON output to stdout.
fn main() -> Result<()> {
    init_logging();
    let args: Vec<_> = env::args_os().skip(1).collect();
    let report = match args.as_slice() {
        [cmd] if cmd == "run" => return service::run(true),
        [cmd] if cmd == "sync" => return service::run(false),
        [cmd, rest @ ..] if cmd == "config" => {
            let rest: Vec<String> = rest
                .iter()
                .map(|arg| {
                    arg.to_str()
                        .map(str::to_owned)
                        .ok_or("config arguments must be UTF-8")
                })
                .collect::<std::result::Result<_, _>>()?;
            return config::run_command(&rest);
        }
        [cmd] if cmd == "agy-statusline" => return quota::run_agy_statusline(),
        [cmd, flag] if cmd == "scan-worker" && flag == "--days" => {
            return observe::run_scan_worker(true);
        }
        [cmd, flag] if cmd == "scan-worker" && flag == "--chats" => {
            return observe::run_scan_worker(false);
        }
        [cmd] if cmd == "chats" => tokscale::chats()?,
        [cmd] if cmd == "daily" => tokscale::daily()?,
        [cmd] if cmd == "quota" => serde_json::to_value(quota::fetch_all_standalone()?)?,
        _ => return Err(USAGE.into()),
    };
    serde_json::to_writer_pretty(io::stdout().lock(), &report)?;
    println!();
    Ok(())
}

/// Initializes stderr logging with `RUST_LOG` overrides so JSON stdout commands stay clean.
fn init_logging() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("collector_probe=info,warn"));
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_env_filter(filter)
        .init();
}
