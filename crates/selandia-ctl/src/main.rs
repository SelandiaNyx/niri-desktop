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
