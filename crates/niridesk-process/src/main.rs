//! Root-owned /usr/{local/,}bin/niridesk-scheduler. pkexec runs this for a single
//! priority or Waydroid CPU request after explicit authorization. No daemon or policy.
//! Only machine-readable exit codes cross the boundary. Studio translates them.
//! The privileged entry never reads stdin, user config or a user-supplied path.
//! The separate unprivileged worker accepts only its parent's private socket.

use niridesk_process::{PRIORITY_PROTOCOL_PROBE, TargetError, run_authorized_priority, waydroid};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args = std::env::args_os()
        .skip(1)
        // A valid priority request has nine fields. Read one extra to
        // reject trailing data without accepting unbounded input.
        .take(10)
        .map(|s| s.into_string().ok())
        .collect::<Option<Vec<_>>>();
    let Some(args) = args else {
        return ExitCode::from(2);
    };
    if args.as_slice() == [PRIORITY_PROTOCOL_PROBE] {
        return ExitCode::SUCCESS;
    }
    if args.first().is_some_and(|v| v == "nice-v1") {
        // A v1 client did not commit to a specific thread set.
        return ExitCode::from(7);
    }
    let result = if args.as_slice() == ["--self-test"] {
        // Exercise refusal only, including when invoked by a package builder as root.
        return if run_authorized_priority(&[]).is_err() && waydroid::run_authorized(&[]).is_err() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
    } else if args.as_slice() == [waydroid::GUEST_WORKER] {
        return ExitCode::from(waydroid::run_guest().map_or_else(|e| e.code(), |_| 0));
    } else if args.first().is_some_and(|v| v == waydroid::VERSION) {
        return ExitCode::from(waydroid::run_authorized(&args).map_or_else(|e| e.code(), |_| 0));
    } else {
        run_authorized_priority(&args)
    };
    ExitCode::from(match result {
        Ok(_) => 0,
        Err(TargetError::Invalid) => 2,
        Err(TargetError::Gone) => 3,
        Err(TargetError::Changed) => 4,
        Err(TargetError::Protected | TargetError::Denied) => 5,
        Err(TargetError::Partial { .. }) => 6,
        Err(_) => 1,
    })
}
