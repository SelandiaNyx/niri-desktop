//! Fixed numeric request for the separately installed Polkit priority helper. The
//! request conveys which process was selected before authorization, never authority.
//! After authentication the helper derives ownership from PKEXEC_UID and checks the
//! actual kernel state again. No flags for paths, commands, signals or other users.

use crate::{
    ProcessTarget, TargetError, ThreadChange,
    identity::{active_uid, positive_pid},
};
use rustix::time::{ClockId, clock_gettime};

const VERSION: &str = "nice-v1";
pub const AUTH_TIMEOUT_MS: u64 = 30_000;

pub(crate) fn boot_ms() -> u64 {
    // BOOTTIME includes suspend. A pending prompt must not become valid again on wake.
    let now = clock_gettime(ClockId::Boottime);
    (now.tv_sec as u64)
        .saturating_mul(1000)
        .saturating_add(now.tv_nsec as u64 / 1_000_000)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PriorityRequest {
    target: ProcessTarget,
    nice: i32,
}

impl PriorityRequest {
    pub fn new(target: ProcessTarget, nice: i32) -> Result<Self, TargetError> {
        positive_pid(target.pid)?;
        if !(-20..=19).contains(&nice) {
            return Err(TargetError::Invalid);
        }
        Ok(Self { target, nice })
    }

    pub fn try_unprivileged(self) -> Result<ThreadChange, TargetError> {
        self.target.change_priority(active_uid()?, self.nice, false)
    }

    pub fn helper_args(self) -> Result<Vec<String>, TargetError> {
        self.target.verify()?;
        Ok(self.encode(boot_ms()))
    }

    fn encode(self, now: u64) -> Vec<String> {
        let t = self.target;
        vec![
            VERSION.into(),
            t.pid.to_string(),
            t.start_ticks.to_string(),
            t.exe_device.to_string(),
            t.exe_inode.to_string(),
            t.pidfs_id.to_string(),
            self.nice.to_string(),
            now.to_string(),
        ]
    }

    fn decode(args: &[String], uid: u32, now: u64) -> Result<Self, TargetError> {
        let [v, pid, start, dev, ino, key, nice, issued] = args else {
            return Err(TargetError::Invalid);
        };
        if v != VERSION || uid == 0 || uid == u32::MAX {
            return Err(TargetError::Invalid);
        }
        let at = number::<u64>(issued)?;
        if now.checked_sub(at).is_none_or(|age| age >= AUTH_TIMEOUT_MS) {
            return Err(TargetError::Changed);
        }
        Self::new(
            ProcessTarget {
                pid: number(pid)?,
                uid,
                start_ticks: number(start)?,
                exe_device: number(dev)?,
                exe_inode: number(ino)?,
                pidfs_id: number(key)?,
            },
            number(nice)?,
        )
    }
}

pub(crate) fn number<T: std::str::FromStr + ToString>(s: &str) -> Result<T, TargetError> {
    if s.len() > 20 {
        return Err(TargetError::Invalid);
    }
    let n = s.parse::<T>().map_err(|_| TargetError::Invalid)?;
    if n.to_string() != s {
        return Err(TargetError::Invalid);
    }
    Ok(n)
}

/// Both scheduler operations must identify the caller from the Polkit environment,
/// never from an argument, the guest or a desktop entry.
pub(crate) fn authorized_caller() -> Result<u32, TargetError> {
    if active_uid()? != 0 {
        return Err(TargetError::Protected);
    }
    let caller = std::env::var("PKEXEC_UID").map_err(|_| TargetError::Protected)?;
    let uid = number::<u32>(&caller)?;
    if uid == 0 || uid == u32::MAX {
        return Err(TargetError::Protected);
    }
    Ok(uid)
}

/// Invoked **only** by the root-owned installed helper. Do not grant any file
/// capabilities, setuid bit, or implicit authorization to this executable.
pub fn run_authorized_priority(args: &[String]) -> Result<ThreadChange, TargetError> {
    let uid = authorized_caller()?;
    let request = PriorityRequest::decode(args, uid, boot_ms())?;
    request.target.change_priority(uid, request.nice, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevation_wire_is_owner_bound_short_lived_and_numeric() {
        let uid = 1475;
        let req = PriorityRequest::new(
            ProcessTarget {
                pid: i32::MAX,
                uid,
                start_ticks: 999,
                exe_device: 17,
                exe_inode: u64::MAX,
                pidfs_id: 456,
            },
            -8,
        )
        .unwrap();
        let args = req.encode(50);
        assert_eq!(PriorityRequest::decode(&args, uid, 51).unwrap(), req);
        assert_ne!(PriorityRequest::decode(&args, uid + 1, 51).unwrap(), req);
        for invalid_uid in [0, u32::MAX] {
            assert!(PriorityRequest::decode(&args, invalid_uid, 50).is_err());
        }
        for invalid_time in [49, 50 + AUTH_TIMEOUT_MS, u64::MAX] {
            assert!(PriorityRequest::decode(&args, uid, invalid_time).is_err());
        }
        assert!(PriorityRequest::decode(&args[..7], uid, 50).is_err());
        for (i, bad) in [
            (0, "nice-v2"),
            (1, "1"),
            (1, "-12"),
            (2, "+2"),
            (3, "4 "),
            (4, "01"),
            (5, "$USER"),
            (6, "-21"),
            (6, "20"),
            (6, "0;id"),
            (7, "not-a-time"),
        ] {
            let mut tampered = args.clone();
            tampered[i] = bad.into();
            assert!(
                PriorityRequest::decode(&tampered, uid, 50).is_err(),
                "{bad}"
            );
        }
    }
}
