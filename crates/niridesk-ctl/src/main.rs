//! Binary entrypoint for `niridesk-ctl`, the async CLI control client for `niridesk-shell`.
//!
//! Owns process argument collection, single-threaded Tokio dispatch into `niridesk_ctl`,
//! and exit-code mapping (`2` on CLI parse error, `1` on RPC/execution failure).
//! Does NOT own IPC framing/schema (`niridesk-ipc`), subcommand definitions (`niridesk_ctl`),
//! or live shell state (`niridesk-shell`).

use std::process::ExitCode;

use niridesk_ctl::{execute_invocation, parse_cli};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let invocation = match parse_cli(&args) {
        Ok(inv) => inv,
        Err(err) => {
            eprintln!("niridesk-ctl: {err}");
            return ExitCode::from(2);
        }
    };

    match execute_invocation(invocation).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("niridesk-ctl: {err}");
            ExitCode::FAILURE
        }
    }
}
