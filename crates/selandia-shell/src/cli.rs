//! Command-line flag parser for `selandia-shell`.

use std::path::PathBuf;

use selandia_ipc::default_socket_path;
use thiserror::Error;

/// Execution mode selected via CLI flags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShellRunMode {
    /// Normal long-running Wayland + GTK4 spatial desktop daemon.
    Daemon,
    /// Deterministic headless/offscreen verification check (exits `0`).
    SelfTest,
    /// Render spatial surface showcase PNGs to `<dir>` and exit `0`.
    RenderShowcase(PathBuf),
    /// Print CLI help and exit `0`.
    Help,
    /// Print binary & toolkit versions and exit `0`.
    Version,
}

/// Parsed startup configuration from command-line arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellCliArgs {
    pub mode: ShellRunMode,
    pub socket_path: PathBuf,
    pub custom_socket: bool,
    /// Isolated test mode: uses an in-memory/temp SQLite DB and never mutates host `~/.config`
    /// or hardware/power buses during Wave 3 Chaos Monkey runs.
    pub ephemeral: bool,
}

impl Default for ShellCliArgs {
    fn default() -> Self {
        Self {
            mode: ShellRunMode::Daemon,
            socket_path: default_socket_path(),
            custom_socket: false,
            ephemeral: false,
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ShellCliError {
    #[error("missing value for flag '{0}'")]
    MissingValue(String),

    #[error("unknown option '{0}' (try --help)")]
    UnknownFlag(String),
}

pub const SHELL_HELP: &str = "\
selandia-shell — Native GTK4 + Layer-Shell Spatial Desktop Daemon (Selandia Nyx)

USAGE:
    selandia-shell [OPTIONS]

OPTIONS:
    -s, --socket <PATH>           Override IPC Unix socket path (enables NON_UNIQUE app mode)
        --ephemeral               Isolated ephemeral mode (in-memory DB, zero host config/bus writes)
        --self-test               Run deterministic subsystem & CSS verification and exit 0
        --render-showcase <DIR>   Render offscreen showcase PNGs of spatial surfaces into <DIR>
    -h, --help                    Print this help message
    -V, --version                 Print version and linked GTK4 / Layer-Shell versions
";

/// Parse `std::env::args().skip(1)` into a strongly typed [`ShellCliArgs`].
pub fn parse_shell_cli<I, S>(args: I) -> Result<ShellCliArgs, ShellCliError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = ShellCliArgs::default();
    let mut iter = args.into_iter();

    while let Some(raw) = iter.next() {
        let arg = raw.as_ref();
        match arg {
            "-h" | "--help" => {
                out.mode = ShellRunMode::Help;
                return Ok(out);
            }
            "-V" | "--version" => {
                out.mode = ShellRunMode::Version;
                return Ok(out);
            }
            "--ephemeral" | "--ephemeral-test" => {
                out.ephemeral = true;
            }
            "--self-test" => {
                out.mode = ShellRunMode::SelfTest;
                out.ephemeral = true;
            }
            "-s" | "--socket" => {
                let val = iter
                    .next()
                    .ok_or_else(|| ShellCliError::MissingValue(arg.to_string()))?;
                let trimmed = val.as_ref().trim();
                if trimmed.is_empty() {
                    return Err(ShellCliError::MissingValue(arg.to_string()));
                }
                out.socket_path = PathBuf::from(trimmed);
                out.custom_socket = true;
            }
            _ if arg.starts_with("--socket=") => {
                let val = arg.trim_start_matches("--socket=").trim();
                if val.is_empty() {
                    return Err(ShellCliError::MissingValue("--socket".to_string()));
                }
                out.socket_path = PathBuf::from(val);
                out.custom_socket = true;
            }
            "--render-showcase" => {
                let val = iter
                    .next()
                    .ok_or_else(|| ShellCliError::MissingValue(arg.to_string()))?;
                let trimmed = val.as_ref().trim();
                if trimmed.is_empty() {
                    return Err(ShellCliError::MissingValue(arg.to_string()));
                }
                out.mode = ShellRunMode::RenderShowcase(PathBuf::from(trimmed));
                out.ephemeral = true;
            }
            _ if arg.starts_with("--render-showcase=") => {
                let val = arg.trim_start_matches("--render-showcase=").trim();
                if val.is_empty() {
                    return Err(ShellCliError::MissingValue("--render-showcase".to_string()));
                }
                out.mode = ShellRunMode::RenderShowcase(PathBuf::from(val));
                out.ephemeral = true;
            }
            other => {
                return Err(ShellCliError::UnknownFlag(other.to_string()));
            }
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn parses_socket_ephemeral_and_self_test_flags() {
        let def = parse_shell_cli(Vec::<&str>::new()).unwrap();
        assert_eq!(def.mode, ShellRunMode::Daemon);
        assert!(!def.custom_socket);
        assert!(!def.ephemeral);

        let custom = parse_shell_cli(["--socket", "/tmp/nested.sock", "--ephemeral"]).unwrap();
        assert_eq!(custom.socket_path, Path::new("/tmp/nested.sock"));
        assert!(custom.custom_socket);
        assert!(custom.ephemeral);

        let inline = parse_shell_cli(["--socket=/tmp/inline.sock", "--self-test"]).unwrap();
        assert_eq!(inline.socket_path, Path::new("/tmp/inline.sock"));
        assert!(inline.custom_socket);
        assert!(inline.ephemeral);
        assert_eq!(inline.mode, ShellRunMode::SelfTest);

        assert!(parse_shell_cli(["--socket"]).is_err());
        assert!(parse_shell_cli(["--bogus"]).is_err());
    }
}
