//! A single bounded transfer over anonymous pipes inherited from pkexec.
//! Send a readiness line only after the caller/argv checks. A closed client
//! during authorization cannot leave behind an executable request. No user
//! path or serialized command line is ever opened or interpreted here.

use std::io::{self, ErrorKind};
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use niridesk_config::proof::{COMMIT_PREFIX, Operation, READY, Request, receipt};
use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::fs::{FileType, OFlags, fcntl_getfl, fcntl_setfl, fstat};

fn bad() -> io::Error {
    io::Error::from(ErrorKind::InvalidData)
}

fn configure(fd: &impl AsFd) -> io::Result<()> {
    if FileType::from_raw_mode(fstat(fd)?.st_mode) != FileType::Fifo {
        return Err(bad());
    }
    fcntl_setfl(fd, fcntl_getfl(fd)? | OFlags::NONBLOCK)?;
    Ok(())
}

fn send(out: &impl AsFd, bytes: &[u8]) -> io::Result<()> {
    if rustix::io::write(out, bytes)? != bytes.len() {
        return Err(io::Error::from(ErrorKind::WriteZero));
    }
    Ok(())
}

fn read(input: &impl AsFd, limit: usize, budget: Duration) -> io::Result<Vec<u8>> {
    let start = Instant::now();
    let mut result = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let Some(remaining) = budget.checked_sub(start.elapsed()) else {
            return Err(ErrorKind::TimedOut.into());
        };
        let timeout = Timespec::try_from(remaining).map_err(|_| bad())?;
        let mut ready = [PollFd::new(input, PollFlags::IN)];
        if poll(&mut ready, Some(&timeout))? == 0 {
            return Err(ErrorKind::TimedOut.into());
        }
        let n = rustix::io::read(input, &mut buf[..])?;
        if n == 0 {
            break;
        }
        if result.len() + n > limit {
            return Err(ErrorKind::FileTooLarge.into());
        }
        result.extend_from_slice(&buf[..n]);
    }
    Ok(result)
}

fn unpack(bytes: Vec<u8>, op: Operation) -> io::Result<Option<String>> {
    let body = bytes.strip_prefix(COMMIT_PREFIX).ok_or_else(bad)?;
    match op {
        Operation::Undo if body.is_empty() => Ok(None),
        Operation::Undo => Err(bad()),
        Operation::Save => String::from_utf8(body.to_vec())
            .map(Some)
            .map_err(|_| bad()),
    }
}

pub fn receive(req: &Request) -> io::Result<Option<String>> {
    receive_parts(req.operation, req.target.limit())
}

pub fn receive_parts(operation: Operation, limit: usize) -> io::Result<Option<String>> {
    unpack(receive_frame(operation, limit)?, operation)
}

/// A binary operation gets exactly the same pipe, deadline and explicit
/// commitment as text. Undo never accepts any bytes after the prefix.
pub fn receive_binary(operation: Operation, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = receive_frame(operation, limit)?;
    if !bytes.starts_with(COMMIT_PREFIX) {
        return Err(bad());
    }
    bytes.drain(..COMMIT_PREFIX.len());
    match operation {
        Operation::Save if !bytes.is_empty() => Ok(Some(bytes)),
        Operation::Undo if bytes.is_empty() => Ok(None),
        _ => Err(bad()),
    }
}

fn receive_frame(operation: Operation, limit: usize) -> io::Result<Vec<u8>> {
    let input = io::stdin();
    let out = io::stdout();
    configure(&input)?;
    configure(&out)?;
    send(&out, READY)?;
    let max = if operation == Operation::Save {
        limit
    } else {
        0
    };
    read(&input, COMMIT_PREFIX.len() + max, Duration::from_secs(5))
}

pub fn confirm(version: &str) -> io::Result<()> {
    send(&io::stdout(), receipt(version).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn only_a_complete_frame_allows_submission() {
        assert!(unpack(vec![], Operation::Save).is_err());
        assert!(unpack(b"hello".to_vec(), Operation::Undo).is_err());
        let mut data = COMMIT_PREFIX.to_vec();
        assert_eq!(
            unpack(data.clone(), Operation::Save).unwrap(),
            Some(String::new())
        );
        assert_eq!(unpack(data.clone(), Operation::Undo).unwrap(), None);
        data.extend_from_slice(b"hello");
        assert!(unpack(data.clone(), Operation::Undo).is_err());
        assert_eq!(
            unpack(data.clone(), Operation::Save).unwrap().as_deref(),
            Some("hello")
        );
        data.push(0xff);
        assert!(unpack(data, Operation::Save).is_err());
    }

    #[test]
    fn bounded_pipe_rejects_stalls_oversize_and_non_pipes() {
        let (input, mut output) = std::io::pipe().unwrap();
        configure(&input).unwrap();
        configure(&output).unwrap();
        let d = Duration::from_millis(30);
        assert_eq!(read(&input, 50, d).unwrap_err().kind(), ErrorKind::TimedOut);
        output.write_all(b"12345678").unwrap();
        drop(output);
        assert_eq!(
            read(&input, 4, d).unwrap_err().kind(),
            ErrorKind::FileTooLarge
        );
        assert!(configure(&std::fs::File::open("/dev/null").unwrap()).is_err());
    }
}
