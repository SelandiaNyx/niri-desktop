//! Synthetic container manager replies only. Never touch real D-Bus, launch
//! an Android session or invoke any program to obtain test data.

use super::{
    WaydroidMode as Mode,
    session::{Caller, classify, consistent_session, local_socket},
};
use std::collections::HashMap;

fn fixture() -> (Caller, HashMap<String, String>) {
    let caller = Caller {
        uid: 4201,
        runtime: "/runtime/a".into(),
        data: "/data/a".into(),
        display: "/runtime/a/screen".into(),
        home: "/home/fixture".into(),
        bus: "unix:path=/runtime/a/bus".parse().unwrap(),
        pulse: None,
    };
    let map = [
        ("user_id", "4201"),
        ("xdg_runtime_dir", "/runtime/a"),
        ("xdg_data_home", "/data/a"),
        ("wayland_display", "screen"),
        ("state", "RUNNING"),
        ("pid", "49"),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value.to_string()))
    .collect();
    (caller, map)
}

#[test]
fn idle_running_and_frozen_are_distinct_read_only_observations() {
    let (caller, mut map) = fixture();
    assert_eq!(classify(&caller, &HashMap::new()), Ok((Mode::Idle, None)));
    assert_eq!(classify(&caller, &map), Ok((Mode::Running, Some(49))));
    map.insert("state".into(), "FROZEN".into());
    assert_eq!(classify(&caller, &map), Ok((Mode::Frozen, Some(49))));
    map.insert("wayland_display".into(), "/runtime/a/screen".into());
    assert_eq!(classify(&caller, &map), Ok((Mode::Frozen, Some(49))));
    map.insert("state".into(), "STARTING".into());
    assert_eq!(classify(&caller, &map), Err(Mode::Unavailable));
}

#[test]
fn missing_or_foreign_session_fields_do_not_imply_stopped_or_ownership() {
    let (caller, base) = fixture();
    for (key, replacement) in [
        ("user_id", "4202"),
        ("xdg_runtime_dir", "/runtime/b"),
        ("xdg_data_home", "/data/b"),
        ("wayland_display", "other"),
    ] {
        let mut map = base.clone();
        map.remove(key);
        assert_eq!(classify(&caller, &map), Err(Mode::Unavailable));
        map.insert(key.into(), replacement.into());
        assert_eq!(classify(&caller, &map), Err(Mode::OtherSession));
    }
    for pid in ["", "-1", "0", "not-a-number"] {
        let mut map = base.clone();
        map.insert("pid".into(), pid.into());
        assert_eq!(classify(&caller, &map), Err(Mode::Unavailable));
    }
}

#[test]
fn system_and_user_bus_must_agree_on_the_exact_owner_and_process() {
    let uid = 4201;
    assert_eq!(consistent_session(uid, None, None), Ok(()));
    assert_eq!(consistent_session(uid, Some(49), Some((uid, 49))), Ok(()));
    assert_eq!(
        consistent_session(uid, Some(49), Some((4202, 49))),
        Err(Mode::OtherSession)
    );
    for (pid, owner) in [
        (None, Some((uid, 49))),
        (Some(49), None),
        (Some(49), Some((uid, 50))),
    ] {
        assert_eq!(consistent_session(uid, pid, owner), Err(Mode::Unavailable));
    }
}

#[test]
fn remote_or_abstract_or_relative_session_buses_cannot_be_probed() {
    for address in [
        "tcp:host=example.invalid,port=123",
        "unix:abstract=server",
        "unix:path=relative",
        "unix:path=/runtime/a/../b",
    ] {
        assert_eq!(
            local_socket(&address.parse().unwrap()),
            Err(Mode::Unavailable),
            "{address}"
        );
    }
    let caller = fixture().0;
    assert_eq!(
        local_socket(&caller.bus).unwrap(),
        std::path::Path::new("/runtime/a/bus")
    );
}
