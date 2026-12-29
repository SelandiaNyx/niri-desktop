//! Read state and enable_seq on both sides of root/ops. Inconsistent or
//! unknown observations are never labelled as the kernel default. This
//! code neither probes a service manager nor inspects the executable PATH.

use std::{
    io::{self, ErrorKind},
    path::Path,
};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum ScxRuntimeStatus {
    #[default]
    Unknown,
    NoInterface,
    Transition,
    Disabled,
    Attached {
        ops: Option<String>,
        sequence: Option<u64>,
    },
}

pub fn probe_scx_runtime() -> ScxRuntimeStatus {
    probe_scx_runtime_in(Path::new("/sys/kernel/sched_ext"))
}

pub fn probe_scx_runtime_in(root: &Path) -> ScxRuntimeStatus {
    observe(|name| crate::fs_safe::read_string_bounded_strict(&root.join(name), 4096, true))
}

fn field(value: &str) -> &str {
    value.strip_suffix('\n').unwrap_or(value)
}

fn sequence(raw: io::Result<String>) -> io::Result<Option<u64>> {
    match raw {
        Ok(text) => {
            let value = field(&text);
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(ErrorKind::InvalidData.into());
            }
            value
                .parse()
                .map(Some)
                .map_err(|_| ErrorKind::InvalidData.into())
        }
        // Early sched_ext kernels may not export this counter.
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn observe(mut read: impl FnMut(&str) -> io::Result<String>) -> ScxRuntimeStatus {
    use ScxRuntimeStatus::*;
    let state = match read("state") {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return NoInterface,
        Err(_) => return Unknown,
    };
    let active = match field(&state) {
        "enabled" => true,
        "disabled" => false,
        "enabling" | "disabling" => return Transition,
        _ => return Unknown,
    };
    let Ok(before) = sequence(read("enable_seq")) else {
        return Unknown;
    };
    let ops = if active {
        read("root/ops")
            .ok()
            .map(|s| field(&s).to_owned())
            .filter(|name| {
                !name.is_empty()
                    && name.len() <= 128
                    && name.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-' | b'+')
                    })
            })
    } else {
        None
    };
    let Ok(after) = sequence(read("enable_seq")) else {
        return Unknown;
    };
    let Ok(second) = read("state") else {
        return Unknown;
    };
    if before != after || state != second {
        return Transition;
    }
    if active {
        Attached {
            ops,
            sequence: after,
        }
    } else {
        Disabled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_replacement_even_when_final_state_matches() {
        let mut seq = 0;
        assert_eq!(
            observe(|name| Ok(match name {
                "state" => "enabled".into(),
                "enable_seq" => {
                    seq += 1;
                    seq.to_string()
                }
                _ => "scx_eevdf".into(),
            })),
            ScxRuntimeStatus::Transition
        );
    }

    #[test]
    fn permissions_and_disappearing_state_are_not_disabled() {
        assert_eq!(
            observe(|_| Err(ErrorKind::PermissionDenied.into())),
            ScxRuntimeStatus::Unknown
        );
        let mut count = 0;
        assert_eq!(
            observe(|_| {
                count += 1;
                if count == 1 {
                    Ok("disabled".into())
                } else {
                    Err(ErrorKind::NotFound.into())
                }
            }),
            ScxRuntimeStatus::Unknown
        );
    }
}
