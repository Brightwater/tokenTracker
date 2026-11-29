mod observe;
mod service;
mod tokscale;
mod watcher;

use std::{env, error::Error, io};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const USAGE: &str = "usage: collector-probe run | sync | chats | daily | quota";

/// Runs the requested probe and writes its JSON output to stdout.
fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let report = match args.as_slice() {
        [cmd] if cmd == "run" => return service::run(true),
        [cmd] if cmd == "sync" => return service::run(false),
        [cmd] if cmd == "chats" => tokscale::chats()?,
        [cmd] if cmd == "daily" => tokscale::daily()?,
        [cmd] if cmd == "quota" => tokscale::quota()?,
        _ => return Err(USAGE.into()),
    };
    serde_json::to_writer_pretty(io::stdout().lock(), &report)?;
    println!();
    Ok(())
}
