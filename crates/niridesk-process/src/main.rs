//! Root-owned /usr/{local/,}bin/niridesk-scheduler. pkexec runs this for a single
//! priority request after explicit authorization. No persistent daemon or policy.
//! Only machine-readable exit codes cross the boundary. Studio translates them.
//! Never consume stdin, user config, shell fragments or a user-supplied path.

use niridesk_process::{TargetError, run_authorized_priority};
use std::process::ExitCode;

fn main() -> ExitCode {
    let args = std::env::args_os()
        .skip(1)
        .take(9)
        .map(|s| s.into_string().ok())
        .collect::<Option<Vec<_>>>();
    let Some(args) = args else {
        return ExitCode::from(2);
    };
    let result = if args.as_slice() == ["--self-test"] {
        // Exercise refusal only, including when invoked by a package builder as root.
        return if run_authorized_priority(&[]).is_err() {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        };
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
