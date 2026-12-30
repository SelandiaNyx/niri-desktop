//! Synthetic atom envelopes for the seekable recording verifier. Sparse
//! headers exercise >4GiB bounds without allocating a long video.

use super::*;
use crate::child_group::anonymous_file;

fn root(length: u64) -> Atom {
    Atom {
        tag: *b"root",
        start: 0,
        end: length,
    }
}

#[test]
fn rejects_open_ended_truncated_oversized_and_duplicate_headers() {
    let file = anonymous_file("record-test").unwrap();
    for header in [
        b"".as_slice(),
        b"\x00\x00\x00\x00mdat",
        b"\x00\x00\x00\x07mdat",
        b"\x00\x00\x00\x09mdat",
        b"\x00\x00\x00\x01mdat\x00",
        b"\x00\x00\x00\x01mdat\xff\xff\xff\xff\xff\xff\xff\xff",
    ] {
        file.set_len(0).unwrap();
        file.write_all_at(header, 0).unwrap();
        if !header.is_empty() {
            assert!(root(header.len() as u64).children(&file).is_err());
        }
        assert!(verify(&file, 1, 100, 100).is_err());
    }
    let duplicates = b"\x00\x00\x00\x08moov".repeat(MAX_BOXES + 1);
    file.write_all_at(&duplicates, 0).unwrap();
    let first = root(16).children(&file).unwrap();
    assert!(one(&first, b"moov").is_err());
    assert!(root(duplicates.len() as u64).children(&file).is_err());
}

#[test]
fn supports_large_boxes_and_checks_nested_offsets() {
    let file = anonymous_file("record-large").unwrap();
    let size = u64::from(u32::MAX) + 1024;
    file.write_all_at(b"\x00\x00\x00\x01mdat", 0).unwrap();
    file.write_all_at(&size.to_be_bytes(), 8).unwrap();
    // Supply only the header. Avoid ftruncate on hosts with a low RLIMIT_FSIZE.
    let large = one(&root(size).children(&file).unwrap(), b"mdat").unwrap();
    assert_eq!((large.start, large.end), (16, size));
    assert_eq!(root(16).read::<8>(&file, 8).unwrap(), size.to_be_bytes());
    assert!(large.read::<4>(&file, size - 19).is_err());
    assert!(large.read::<4>(&file, u64::MAX).is_err());
    assert!(root(size - 1).children(&file).is_err());
}
