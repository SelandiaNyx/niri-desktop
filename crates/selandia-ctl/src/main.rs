use std::process::ExitCode;

use selandia_ctl::parse_cli_request;
use selandia_ipc::{IpcClient, default_socket_path};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let request = match parse_cli_request(&args) {
        Ok(req) => req,
        Err(err) => {
            eprintln!("selandia-ctl: {err}");
            return ExitCode::from(2);
        }
    };

    let sock = default_socket_path();
    match IpcClient::send_oneshot(&sock, request).await {
        Ok(response) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&response)
                    .unwrap_or_else(|_| format!("{response:?}"))
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("selandia-ctl ({}): {err}", sock.display());
            ExitCode::FAILURE
        }
    }
}
