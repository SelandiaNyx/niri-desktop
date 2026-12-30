//! Strict scheduler request parsing. No authorization is requested in tests.
use super::*;

#[test]
fn elevation_wire_is_owner_bound_short_lived_and_canonical() {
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
    let wire = Wire {
        request: req,
        issued: 50,
        version: [0xab; 32],
    };
    let args = wire.encode();
    assert_eq!(Wire::decode(&args, uid, 51).unwrap(), wire);
    assert_ne!(Wire::decode(&args, uid + 1, 51).unwrap(), wire);
    for invalid_uid in [0, u32::MAX] {
        assert!(Wire::decode(&args, invalid_uid, 50).is_err());
    }
    for invalid_time in [49, 50 + AUTH_TIMEOUT_MS, u64::MAX] {
        assert!(Wire::decode(&args, uid, invalid_time).is_err());
    }
    assert!(Wire::decode(&args[..8], uid, 50).is_err());
    let mut extra = args.clone();
    extra.push("0".to_owned());
    assert!(Wire::decode(&extra, uid, 50).is_err());
    assert!(wire::verify_installation().is_err());
    for (i, bad) in [
        (0, "nice-v1"),
        (8, "AA"),
        (8, "0"),
        (8, "XYZ"),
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
        assert!(Wire::decode(&tampered, uid, 50).is_err(), "{bad}");
    }
}

#[test]
fn approval_follows_actual_per_thread_changes_including_positive_presets() {
    // A positive preset still raises the priority of a +19 worker.
    assert!(authorization_needed(10, 2, 1));
    assert!(authorization_needed(0, 1, 1));
    assert!(authorization_needed(-5, 1, 0));
    assert!(!authorization_needed(-5, 0, 0));
    assert!(!authorization_needed(10, 1, 0));
    assert!(!authorization_needed(19, 2, 0));
}
