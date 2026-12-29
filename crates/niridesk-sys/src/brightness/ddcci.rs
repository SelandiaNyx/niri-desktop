//! On-demand MCCS brightness over an already identified DRM adapter.
//! Only the optional system CLI touches an I²C device. In ddcutil 3,
//! --bus alone selects the single-adapter path. A second selector (even
//! --edid) can trigger global detection. Keep EDID checks in discovery.
//! No shell, global detection, monitor index, save-settings or cached max.

use super::types::{BrightnessError::*, Level, Result};
use crate::polkit;
use std::{path::Path, time::Duration};
use tokio::process::Command;

const PROGRAM: &str = "/usr/bin/ddcutil";
const LIMIT: usize = 4096;

pub(super) fn available() -> bool {
    polkit::trusted_executable(Path::new(PROGRAM))
}

fn command(bus: u8, target: Option<u16>) -> Command {
    let mut cmd = Command::new(PROGRAM);
    cmd.env_clear()
        .env("PATH", "/usr/bin")
        .env("LC_ALL", "C")
        .current_dir("/")
        .args([
            "--noconfig",
            "--disable-usb",
            "--disable-udf",
            "--disable-dynamic-sleep",
            "--disable-capabilities-cache",
            "--enable-cross-instance-locks",
            "--terse",
            "--bus",
        ])
        .arg(bus.to_string());
    match target {
        None => {
            cmd.args(["getvcp", "10"]);
        }
        Some(raw) => {
            // Do not let the CLI replay the write for verification. We
            // re-check the endpoint before issuing a separate getvcp.
            cmd.args(["--maxtries", "1,1,1", "--noverify", "setvcp", "10"])
                .arg(raw.to_string());
        }
    }
    cmd
}

pub(super) fn parse(bytes: &[u8]) -> Result<Level> {
    let text = std::str::from_utf8(bytes).map_err(|_| Unreadable)?.trim();
    if !text.is_ascii() || text.len() > 96 || text.contains(['\n', '\r']) {
        return Err(Unreadable);
    }
    let mut fields = text.split_ascii_whitespace();
    // Only a continuous VCP 10 record has a current and a maximum.
    if fields.next() != Some("VCP") || fields.next() != Some("10") || fields.next() != Some("C") {
        return Err(Unreadable);
    }
    let mut number = || {
        fields
            .next()
            .filter(|s| s.bytes().all(|c| c.is_ascii_digit()))
            .and_then(|s| s.parse::<u16>().ok())
            .map(u64::from)
            .ok_or(Unreadable)
    };
    let level = Level::checked(number()?, number()?)?;
    if fields.next().is_some() {
        return Err(Unreadable);
    }
    Ok(level)
}

fn execute(bus: u8, target: Option<u16>) -> Result<Vec<u8>> {
    if !available() {
        return Err(MissingTool);
    }
    // Called only on a blocking worker. Tokio owns the child and caps
    // both pipes. A timeout is never permission to retry another bus.
    let handle = tokio::runtime::Handle::try_current().map_err(|_| Unavailable)?;
    let output = handle
        .block_on(polkit::run_command_output_bounded_async(
            command(bus, target),
            Duration::from_millis(1800),
            LIMIT,
            "ddcutil",
        ))
        .map_err(|_| Unreadable)?;
    if !output.status.success() || output.stdout.len() >= LIMIT || output.stderr.len() >= LIMIT {
        return Err(Unreadable);
    }
    Ok(output.stdout)
}

pub(super) fn read(bus: u8) -> Result<Level> {
    parse(&execute(bus, None)?)
}

pub(super) fn set(bus: u8, raw: u64) -> Result<()> {
    let value = u16::try_from(raw).map_err(|_| Unverified)?;
    execute(bus, Some(value)).map_err(|_| Unconfirmed)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terse_format_accepts_only_one_continuous_luminance_value() {
        for (raw, max) in [(0, 1), (50, 100), (127, 255), (65535, 65535)] {
            assert_eq!(
                parse(format!("VCP 10 C {raw} {max}\n").as_bytes()),
                Ok(Level { raw, max })
            );
        }
        for bad in [
            "VCP 10 C 1 0",
            "VCP 10 C 110 100",
            "VCP 10 C 5 65536",
            "VCP 12 C 5 30",
            "VCP 10 NC 1 20",
            "VCP 10 C -1 50",
            "VCP 10 C +7 50",
            "VCP 10 C 80 100 trailing",
            "VCP 10 C 55 100\nVCP 10 C 55 100",
            "VCP 10 C 30\n100",
            "VCP 10 ERR",
            "",
        ] {
            assert_eq!(parse(bad.as_bytes()), Err(Unreadable), "{bad:?}");
        }
        assert_eq!(parse(&[0xff]), Err(Unreadable));
    }

    #[test]
    fn one_bus_and_one_feature_without_detection_preferences_or_shell() {
        for bus in [0, 3, 71, 255] {
            for set in [None, Some(4321)] {
                let cmd = command(bus, set);
                let raw = cmd.as_std();
                assert_eq!(raw.get_program(), PROGRAM);
                let args = raw
                    .get_args()
                    .map(|x| x.to_str().unwrap())
                    .collect::<Vec<_>>();
                let i = args.iter().position(|a| *a == "--bus").unwrap();
                assert_eq!(args[i + 1], bus.to_string());
                assert_eq!(args.iter().filter(|a| **a == "--bus").count(), 1);
                assert!(args.contains(&"--noconfig"));
                assert!(!args.iter().any(|a| matches!(
                    *a,
                    "detect" | "--edid" | "--display" | "--usb" | "--force-slave-address"
                )));
                if set.is_some() {
                    assert!(args.ends_with(&["setvcp", "10", "4321"]));
                } else {
                    assert!(args.ends_with(&["getvcp", "10"]));
                }
            }
        }
    }
}
