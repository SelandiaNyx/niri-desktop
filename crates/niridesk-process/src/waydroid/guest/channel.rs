//! Bounded, one-way transfer from the authenticated parent to its child.
//! No child writes a response. EOF and exact row count are both mandatory so
//! a broken writer or a truncated transfer can never authorize a partial job.

use super::{DEADLINE_MS, Error, Step};
use crate::{
    priority::{boot_ms, number},
    waydroid::{MAX_TASKS, Mask},
};
use rustix::process::Pid;
use std::{
    collections::BTreeSet,
    io::{ErrorKind, Read, Write},
    os::unix::net::UnixStream,
    time::Duration,
};

// Two independently capped 48 KiB policies plus guest numbers and pidfs keys.
pub(super) const LIMIT: usize = 128 * 1024;

fn transfer(start: u64, mut next: impl FnMut() -> std::io::Result<bool>) -> Result<(), Error> {
    while boot_ms().saturating_sub(start) < DEADLINE_MS {
        match next() {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(1))
            }
            Err(_) => return Err(Error::Denied),
        }
    }
    Err(Error::Denied)
}

pub(super) fn send(mut socket: UnixStream, mut bytes: &[u8], start: u64) -> Result<(), Error> {
    if bytes.is_empty() || bytes.len() > LIMIT {
        return Err(Error::Invalid);
    }
    socket.set_nonblocking(true).map_err(|_| Error::Denied)?;
    // This is the only live writer. Its drop signals EOF, including after a
    // failed transfer. The reader checks both the count and the final newline.
    transfer(start, || {
        let n = socket.write(bytes)?;
        if n == 0 {
            return Err(ErrorKind::WriteZero.into());
        }
        bytes = &bytes[n..];
        Ok(bytes.is_empty())
    })
}

pub(super) fn receive(mut socket: UnixStream, start: u64) -> Result<Vec<u8>, Error> {
    socket.set_nonblocking(true).map_err(|_| Error::Denied)?;
    let mut bytes = Vec::new();
    let mut chunk = [0u8; 4096];
    transfer(start, || {
        let n = socket.read(&mut chunk)?;
        if bytes.len() + n > LIMIT {
            return Err(ErrorKind::InvalidData.into());
        }
        bytes.extend_from_slice(&chunk[..n]);
        Ok(n == 0)
    })?;
    Ok(bytes)
}

fn fields<const N: usize>(line: &str) -> Result<[&str; N], Error> {
    let mut parts = line.split(':');
    let mut result = [""; N];
    for field in &mut result {
        *field = parts.next().ok_or(Error::Invalid)?;
    }
    if parts.next().is_some() {
        return Err(Error::Invalid);
    }
    Ok(result)
}

pub(super) fn decode(bytes: &[u8], uid: u32, now: u64) -> Result<(bool, Vec<Step>), Error> {
    if bytes.len() > LIMIT || bytes.contains(&b'\r') {
        return Err(Error::Invalid);
    }
    let mut lines = std::str::from_utf8(bytes)
        .map_err(|_| Error::Invalid)?
        .strip_suffix('\n')
        .ok_or(Error::Invalid)?
        .split('\n');
    let [owner, started, operation, count] = fields(lines.next().ok_or(Error::Invalid)?)?;
    let start = number::<u64>(started).map_err(|_| Error::Invalid)?;
    let count = number::<usize>(count).map_err(|_| Error::Invalid)?;
    if !(1..=MAX_TASKS).contains(&count)
        || number::<u32>(owner).ok() != Some(uid)
        || now.checked_sub(start).is_none_or(|age| age >= DEADLINE_MS)
    {
        return Err(Error::Invalid);
    }
    let rollback = match operation {
        "0" => false,
        "1" => true,
        _ => return Err(Error::Invalid),
    };
    let mut ids = BTreeSet::new();
    let mut keys = BTreeSet::new();
    let mut steps = Vec::with_capacity(count);
    for line in lines {
        let [guest, key, old, new] = fields(line)?;
        let guest = number::<i32>(guest).map_err(|_| Error::Invalid)?;
        let key = number::<u64>(key).map_err(|_| Error::Invalid)?;
        if steps.len() >= count || guest <= 1 || key == 0 || !ids.insert(guest) || !keys.insert(key)
        {
            return Err(Error::Invalid);
        }
        steps.push(Step {
            id: Pid::from_raw(guest).ok_or(Error::Invalid)?,
            key,
            old: Mask::parse(old)?.set(),
            new: Mask::parse(new)?.set(),
        });
    }
    if steps.len() != count {
        return Err(Error::Invalid);
    }
    Ok((rollback, steps))
}

#[cfg(test)]
mod tests {
    use super::*;
    const JOB: &[u8] = b"10001:33:1:2\n4:90:1-3:1,3\n7:22:0:0-2\n";

    #[test]
    fn the_complete_transfer_is_required() {
        let (a, b) = UnixStream::pair().unwrap();
        send(a, JOB, boot_ms()).unwrap();
        let input = receive(b, boot_ms()).unwrap();
        let (rollback, steps) = decode(&input, 10_001, 44).unwrap();
        assert!(rollback);
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[1].key, 22);
        assert_eq!(steps[0].old.count(), 3);
        assert!(!steps[0].new.is_set(2));
        for cut in 0..JOB.len() {
            assert!(decode(&JOB[..cut], 10_001, 44).is_err());
        }
    }

    #[test]
    fn wrong_uid_stale_extra_duplicate_or_foreign_thread_refused() {
        assert!(decode(JOB, 10_002, 44).is_err());
        assert!(decode(JOB, 10_001, 32).is_err());
        assert!(decode(JOB, 10_001, 33 + DEADLINE_MS).is_err());
        let job = std::str::from_utf8(JOB).unwrap();
        for input in [
            job.replace(":1:2", ":2:2"),
            job.replace(":1:2", ":1:1"),
            job.replace("7:22", "4:22"),
            job.replace("7:22", "7:90"),
            job.replace("7:22", "7:0"),
            job.replace("7:22", "1:22"),
            job.replace("0-2", "2-0"),
            job.replace("0-2", "0-2:1"),
            format!("{job}\n"),
        ] {
            assert!(decode(input.as_bytes(), 10_001, 44).is_err());
        }
    }
}
