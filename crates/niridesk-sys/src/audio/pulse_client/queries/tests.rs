//! Native-shaped in-memory callbacks. No Pulse context or proplist, device,
//! D-Bus connection or audio service is used by these tests.

use super::*;
use std::ptr::null;

fn profile(name: &'static CStr) -> PaCardProfileInfo2 {
    PaCardProfileInfo2 {
        name: name.as_ptr(),
        description: name.as_ptr(),
        n_sinks: 0,
        n_sources: 0,
        priority: 0,
        available: 1,
    }
}

fn fixture(test: impl FnOnce(&mut PaCardInfo)) {
    let off = profile(c"off");
    let mut codec = profile(c"a2dp-sink-ldac");
    codec.n_sinks = 1;
    codec.priority = 30;
    codec.available = 0;
    let list = [&off as *const _, &codec as *const _, null()];
    let mut native = PaCardInfo {
        index: 19,
        name: c"bluez_card.synthetic".as_ptr(),
        owner_module: 4,
        driver: c"fixture".as_ptr(),
        n_profiles: 2,
        profiles: null(),
        active_profile: null(),
        proplist: null(),
        n_ports: 0,
        ports: null(),
        profiles2: list.as_ptr(),
        active_profile2: &off,
    };
    test(&mut native);
}

const SERVER: [(u64, u64); 3] = [(2, 3); 3];

#[test]
fn off_is_real_and_unavailable_codec_is_not_accepted() {
    fixture(|card| {
        let mut batch = Batch::default();
        // SAFETY: All native fields point at live fixture data.
        unsafe {
            batch.receive(card, 0);
            batch.receive(null(), 1);
        }
        let catalog = batch.finish(SERVER).expect("complete");
        let card = &catalog.probe.cards[0];
        assert_eq!(card.active_profile.as_deref(), Some("off"));
        assert_eq!(card.profiles.len(), 2);
        assert!(card.profiles[1].active);
        assert!(!card.profiles[0].available);
        assert_eq!(
            card.profiles[0].bluetooth_codec,
            Some(BluetoothCodecKind::Ldac)
        );
    });
}

#[test]
fn negative_eol_missing_eol_or_duplicate_termination_is_never_a_snapshot() {
    for end in [&[][..], &[-1], &[0], &[1, 1]] {
        fixture(|card| {
            let mut batch = Batch::default();
            // SAFETY: Owned card and trailing null callbacks are live.
            unsafe {
                batch.receive(card, 0);
                for eol in end {
                    batch.receive(null(), *eol);
                }
            }
            assert!(matches!(
                batch.finish(SERVER),
                Err(ProfileIssue::Incomplete)
            ));
        });
    }
}

#[test]
fn invalid_counts_names_and_inventory_budgets_fail_closed() {
    for case in 0..7 {
        fixture(|card| {
            let mut batch = Batch::default();
            let bad = c"bad\xff";
            match case {
                0 => card.n_profiles = 1,
                1 => card.n_profiles = 3,
                2 => card.n_profiles = u32::MAX,
                3 => card.profiles2 = null(),
                4 => card.name = bad.as_ptr(),
                5 => batch.profiles = MAX_PROFILES - 1,
                _ => card.index = u32::MAX,
            }
            // SAFETY: The sentinel at slot two stops oversized declarations.
            // No test pointer references outside fixture storage.
            unsafe {
                batch.receive(card, 0);
                batch.receive(null(), 1);
            }
            assert!(matches!(
                batch.finish(SERVER),
                Err(ProfileIssue::Incomplete)
            ));
        });
    }
    fixture(|card| {
        let mut batch = Batch::default();
        for n in 0..=MAX_CARDS {
            card.index = n as u32;
            // SAFETY: All caller-owned fields outlive the callbacks.
            unsafe {
                batch.receive(card, 0);
            }
        }
        assert_eq!(batch.rows.len(), MAX_CARDS);
        assert!(batch.failed);
    });
}

#[test]
fn no_active_profile_remains_unknown() {
    fixture(|card| {
        card.active_profile2 = null();
        let mut batch = Batch::default();
        // SAFETY: Borrowed native data is valid until fixture() returns.
        unsafe {
            batch.receive(card, 0);
            batch.receive(null(), 1);
        }
        let snapshot = batch.finish(SERVER).expect("valid unknown");
        let observed = &snapshot.probe.cards[0];
        assert_eq!(observed.active_profile, None);
        assert!(!observed.profiles.iter().any(|p| p.active));
    });
}
