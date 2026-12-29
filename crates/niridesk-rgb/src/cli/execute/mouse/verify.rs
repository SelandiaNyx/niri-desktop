//! Verify an explicitly requested CLI change on the already-bound HID
//! descriptor. Retain only this setting in memory and never restore over a
//! new value from another program, hotplug replacement or physical button.

use crate::error::RgbError;
use niridesk_design::{UiLocale, tr};

pub(super) fn verified_change<I, V: Eq>(
    io: &mut I,
    requested: V,
    read: impl Fn(&mut I) -> Result<V, RgbError>,
    write: impl Fn(&mut I, &V) -> Result<(), RgbError>,
) -> Result<(), RgbError> {
    let before = read(io)?;
    if before == requested {
        return Ok(());
    }
    let locale = UiLocale::from_env();
    let acknowledged = write(io, &requested).is_ok();
    let observed = read(io);
    if acknowledged && observed.as_ref().ok() == Some(&requested) {
        return Ok(());
    }
    // A failed acknowledgement does not prove that a write was refused.
    // Only compensate if the last reading still belongs to this request.
    // If readback failed, one additional read can establish that ownership.
    let current = observed.or_else(|_| read(io));
    let restored = match current {
        Ok(value) if value == before => true,
        Ok(value) if value == requested => {
            let _ = write(io, &before);
            read(io).ok().as_ref() == Some(&before)
        }
        _ => false,
    };
    Err(RgbError::MouseReview(if restored {
        tr(
            locale,
            "鼠标设置未应用，已核实原值。",
            "Mouse change failed. The original value was verified.",
        )
    } else {
        tr(
            locale,
            "无法确认鼠标状态。请重新读取，避免覆盖其他更改。",
            "Mouse state is uncertain. Read it again before changing it.",
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    struct Script {
        reads: VecDeque<Option<u16>>,
        writes: Vec<u16>,
        lost_ack: bool,
    }

    fn run(values: &[Option<u16>], lost_ack: bool) -> (bool, Vec<u16>) {
        let mut script = Script {
            reads: values.iter().copied().collect(),
            writes: vec![],
            lost_ack,
        };
        let result = verified_change(
            &mut script,
            300,
            |io| {
                io.reads
                    .pop_front()
                    .expect("scripted read")
                    .ok_or(RgbError::Timeout { timeout_ms: 0 })
            },
            |io, value| {
                io.writes.push(*value);
                if io.lost_ack {
                    Err(RgbError::Timeout { timeout_ms: 0 })
                } else {
                    Ok(())
                }
            },
        );
        assert!(script.reads.is_empty());
        (result.is_ok(), script.writes)
    }

    #[test]
    fn only_exact_acknowledged_readbacks_succeed_and_ambiguous_values_stay_untouched() {
        assert_eq!(run(&[None], false), (false, vec![]));
        assert_eq!(run(&[Some(300)], false), (true, vec![]));
        assert_eq!(run(&[Some(120), Some(300)], false), (true, vec![300]));
        assert_eq!(run(&[Some(120), Some(120)], false), (false, vec![300]));
        assert_eq!(
            run(&[Some(120), Some(300), Some(120)], true),
            (false, vec![300, 120])
        );
        assert_eq!(
            run(&[Some(120), None, Some(300), Some(120)], false),
            (false, vec![300, 120])
        );
        assert_eq!(run(&[Some(120), Some(600)], true), (false, vec![300]));
        assert_eq!(run(&[Some(120), None, None], false), (false, vec![300]));
    }
}
