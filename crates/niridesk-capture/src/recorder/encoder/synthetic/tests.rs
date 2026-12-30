//! Exercise small synthetic MP4 records and explicitly selected mock encoders.
//! Tests never query the desktop, GPU, sound server or an installed FFmpeg.

use super::*;
use rustix::process::{Resource, getrlimit};
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;

fn atom(tag: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let size = (8 + data.len()) as u32;
    [&size.to_be_bytes()[..], tag, data].concat()
}

fn probe_clip(sizes: &[u32]) -> Vec<u8> {
    let ftyp = atom(b"ftyp", b"isom\0\0\0\0");
    let mut desc = 1_u64.to_be_bytes().to_vec();
    let mut video = [0; 28];
    video[24..].copy_from_slice(&[0, 64, 0, 64]);
    desc.extend(atom(b"avc1", &video));
    let mut table = atom(b"stsd", &desc);
    let words = sizes
        .iter()
        .flat_map(|n| n.to_be_bytes())
        .collect::<Vec<_>>();
    table.extend(atom(b"stsz", &words));
    for name in [b"stbl", b"minf", b"mdia", b"trak", b"moov"] {
        table = atom(name, &table);
    }
    [ftyp, table, atom(b"mdat", b"12345678")].concat()
}

#[test]
fn accepts_two_described_samples_and_rejects_wrong_counts_sizes_and_truncation() {
    let valid = probe_clip(&[0, 0, 2, 3, 5]);
    assert!(sample::two_frames(&valid));
    assert!(sample::two_frames(&probe_clip(&[0, 4, 2])));
    for n in 0..valid.len() {
        assert!(!sample::two_frames(&valid[..n]));
    }
    for words in [
        &[0, 0, 1, 8][..],
        &[0, 0, 2, 0, 8],
        &[0, 0, 2, 3, 7],
        &[0, 1, 2],
    ] {
        assert!(!sample::two_frames(&probe_clip(words)));
    }
    let (index, payload) = valid.split_at(valid.len() - 16);
    assert!(!sample::two_frames(&[payload, index].concat()));
    assert!(!sample::two_frames(&[index, payload, payload].concat()));
    for bytes in [
        &[][..],
        b"bogus",
        b"\0\0\0\x07ftyp",
        b"\0\0\0\0ftyp",
        b"\xff\xff\xff\xffftyp",
    ] {
        assert!(!sample::two_frames(bytes));
    }
}

fn shell(body: &str) -> Command {
    let mut child = Command::new("/bin/sh");
    child.args(["-c", body, "synthetic-child"]);
    child
}

#[test]
fn failed_or_spoofed_encoder_does_not_pass_or_change_the_callers_limits() {
    let before = getrlimit(Resource::Fsize);
    let error = encode(shell("printf bogus"), Duration::from_secs(3)).unwrap_err();
    assert!(error.to_string().contains("invalid two-frame"));
    let error = encode(
        shell("printf '\\033wrong\\n' >&2; exit 7"),
        Duration::from_secs(3),
    )
    .unwrap_err();
    let msg = error.to_string();
    assert!(msg.contains("wrong") && !msg.chars().any(char::is_control));
    assert_eq!(before, getrlimit(Resource::Fsize));
}

#[test]
fn no_stdin_reader_still_times_out() {
    let error = encode(shell("exec sleep 5"), Duration::from_millis(120)).unwrap_err();
    assert!(error.to_string().contains("timed out"));
}

#[test]
fn exiting_group_leader_cannot_leave_an_inherited_stream_open() {
    let (mut receiver, writer) = UnixStream::pair().unwrap();
    receiver
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut cmd = shell("sleep 5 >&2 & printf started >&2; exit 0");
    cmd.env_clear()
        .env("PATH", SANITIZED_PATH)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::from(OwnedFd::from(writer)));
    let probe = ChildGroup::spawn(&mut cmd).unwrap();
    drop(cmd);
    assert!(
        probe
            .finish(Duration::from_secs(3), "mock encoder")
            .unwrap()
            .success()
    );
    let mut text = String::new();
    receiver.read_to_string(&mut text).unwrap();
    assert_eq!(text, "started");
}
