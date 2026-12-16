//! Binary entrypoint for `selandia-ctl`, the async CLI control client for `selandia-shell`.
//!
//! Owns process argument collection, single-threaded Tokio dispatch into `selandia_ctl`,
//! and exit-code mapping (`2` on CLI parse error, `1` on RPC/execution failure).
//! Does NOT own IPC framing/schema (`selandia-ipc`), subcommand definitions (`selandia_ctl`),
//! or live shell state (`selandia-shell`).

use std::process::ExitCode;

use selandia_ctl::{execute_invocation, parse_cli};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let invocation = match parse_cli(&args) {
        Ok(inv) => inv,
        Err(err) => {
            eprintln!("selandia-ctl: {err}");
            return ExitCode::from(2);
        }
    };

    match execute_invocation(invocation).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("selandia-ctl: {err}");
            ExitCode::FAILURE
        }
    }
}
