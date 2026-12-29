//! Synthetic sysfs snapshots. No system manager, host hardware or shell.

use super::{ScxRuntimeStatus::*, probe_scx_runtime_in};
use crate::system_ops::create_unique_stage_dir;
use std::{fs, os::unix::fs::symlink};

#[test]
fn unsupported_missing_transition_and_malformed_are_distinct() {
    let dir = create_unique_stage_dir("scx-state").unwrap();
    let root = &dir.0;
    let status = || probe_scx_runtime_in(root);
    assert_eq!(status(), NoInterface);
    for (raw, state) in [
        ("disabled\n", Disabled),
        ("enabling", Transition),
        ("disabling", Transition),
        ("", Unknown),
        ("disabled\nenabled", Unknown),
        ("enabled\u{202e}", Unknown),
        ("future", Unknown),
    ] {
        fs::write(root.join("state"), raw).unwrap();
        assert_eq!(status(), state);
    }
    fs::write(root.join("state"), "enabled\n").unwrap();
    assert_eq!(
        status(),
        Attached {
            ops: None,
            sequence: None
        }
    );
    fs::write(root.join("enable_seq"), "not a counter").unwrap();
    assert_eq!(status(), Unknown);
}

#[test]
fn ops_is_uninterpreted_and_malformed_names_never_imply_detachment() {
    let dir = create_unique_stage_dir("scx-ops").unwrap();
    let root = &dir.0;
    fs::create_dir(root.join("root")).unwrap();
    fs::write(root.join("state"), "enabled").unwrap();
    fs::write(root.join("enable_seq"), "7\n").unwrap();
    for name in [
        "scx_eevdf",
        "custom_0.3_x86_64",
        "lavd_1.1.5",
        "scx_lavd_mimic",
    ] {
        fs::write(root.join("root/ops"), format!("{name}\n")).unwrap();
        assert_eq!(
            probe_scx_runtime_in(root),
            Attached {
                ops: Some(name.to_owned()),
                sequence: Some(7)
            }
        );
    }
    for name in ["", "bad\nname", "bad\u{202e}", "&".repeat(5000).as_str()] {
        fs::write(root.join("root/ops"), name).unwrap();
        assert_eq!(
            probe_scx_runtime_in(root),
            Attached {
                ops: None,
                sequence: Some(7)
            }
        );
    }
    fs::remove_file(root.join("root/ops")).unwrap();
    symlink(root.join("state"), root.join("root/ops")).unwrap();
    assert_eq!(
        probe_scx_runtime_in(root),
        Attached {
            ops: None,
            sequence: Some(7)
        }
    );
    fs::write(root.join("state"), "disabled\n").unwrap();
    assert_eq!(probe_scx_runtime_in(root), Disabled);
}
