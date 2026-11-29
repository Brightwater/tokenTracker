# Developing and reviewing Rust

The user directs development and reviews every code change. Assume a senior software engineer who is unfamiliar with Rust. Keep each change focused on the agreed behavior so it can be reviewed independently.

In the handoff, link to the best place to start reading. Trace the main data flow and call out decisions a reviewer should verify, including error handling or assumptions about the data. Explain unfamiliar Rust syntax, ownership, or lifetimes briefly where they affect the change. Assume familiarity with general programming concepts.

Write for readability. Use descriptive names and whitespace to group related operations. Prefer straightforward control flow and small, purposeful functions.

Place one concise doc comment directly above every Rust function, including private helpers and entry points. Summarize its purpose and any behavior the caller needs to know. Keep comments at function level and put explanations of Rust syntax in the review handoff. Omit emojis from code, comments, documentation, and handoffs.

## Rust checks

This shared VM has 24 CPUs and about 7 GiB of RAM. Use `bash scripts/run-rust.sh cargo ...` for local Cargo builds and tests. The full check script already uses this runner. It serializes Rust jobs, checks available RAM, and puts the process tree under a kernel memory and swap cap. If a check is still running, wait for that process. If the runner declines a job or the cap stops a build, report it and keep the limits in place.

After changing Rust code, manifests, dependencies, build inputs, or the Rust checks themselves, run `bash scripts/check-rust.sh` from the repository root before handing the work back to the user. Fix failures introduced by the change and rerun the checks. Report the result and identify any check that could not run.
