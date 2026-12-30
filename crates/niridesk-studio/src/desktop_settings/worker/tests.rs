//! Synthetic schemas and a memory-only backend. Never obtain a session
//! connection, the default schema source or global settings backend in tests.

use super::*;
use niridesk_sys::{fs_safe::sockets::SocketWorkspace, polkit::run_command_output_bounded_sync};
use std::{cell::Cell, process::Command, time::Duration};

fn fixture() -> (
    SocketWorkspace,
    gio::SettingsSchemaSource,
    gio::SettingsBackend,
) {
    let root = SocketWorkspace::new().unwrap();
    let schema = r#"<schemalist>
        <schema id="org.gnome.desktop.interface" path="/org/gnome/desktop/interface/">
        <key name="cursor-size" type="i"><range min="16" max="72"/><default>24</default></key>
        <key name="cursor-theme" type="s"><default>'Test'</default></key>
        <key name="font-name" type="s"><default>'Mock Font 11'</default></key>
        <key name="monospace-font-name" type="b"><default>false</default></key>
        <key name="enable-animations" type="b"><default>true</default></key>
        <key name="text-scaling-factor" type="d"><default>1.0</default></key>
        </schema>
    </schemalist>"#;
    fs::write(root.join("private.gschema.xml"), schema).unwrap();
    let mut command = Command::new("/usr/bin/glib-compile-schemas");
    command.env_clear().arg("--strict").arg(root.path());
    let out =
        run_command_output_bounded_sync(command, Duration::from_secs(3), 4096, "schema fixture")
            .unwrap();
    assert!(out.status.success());
    let source = gio::SettingsSchemaSource::from_directory(root.path(), None, false).unwrap();
    let backend = gio::memory_settings_backend_new();
    assert_ne!(backend.type_().name(), "DConfSettingsBackend");
    (root, source, backend)
}

#[test]
fn memory_schema_roundtrips_explicit_defaults_resets_and_undo_without_global_sync() {
    let (_root, source, backend) = fixture();
    for (key, target) in [
        (Key::Size, Value::Size(24)),
        (Key::Font, Value::Name("O'Brien Font 12".into())),
        (Key::Cursor, Value::Name("Snow".into())),
        (Key::Animations, Value::Flag(false)),
        (Key::TextScale, Value::Scale(1.15f64.to_bits())),
    ] {
        let property = Property::open(&source, &backend, key).unwrap();
        let observed = property.snapshot("private").unwrap();
        let flushed = Cell::new(false);
        assert_eq!(observed.user, None);
        let saved = property
            .change("private", &observed, Some(target.clone()), || {
                flushed.set(true)
            })
            .unwrap();
        assert!(flushed.get());
        assert_eq!(saved.user.as_ref(), Some(&target));
        assert_eq!(saved.current, target);
        assert_eq!(
            property.change("private", &saved, None, || {}).unwrap(),
            observed
        );
    }
}

#[test]
fn rejects_wrong_types_locks_absent_keys_changed_bus_or_concurrent_edits() {
    let (_root, source, backend) = fixture();
    let open = |key| Property::open(&source, &backend, key);
    assert!(matches!(open(Key::Icons), Err(Issue::Missing)));
    assert!(matches!(open(Key::Contrast), Err(Issue::Missing)));
    assert!(matches!(open(Key::Mono), Err(Issue::Unsupported)));
    let p = open(Key::Size).unwrap();
    let old = p.snapshot("A").unwrap();
    let desired = Some(Value::Size(32));
    let mut locked = old.clone();
    locked.writable = false;
    assert_eq!(
        p.change("A", &locked, desired.clone(), || panic!()),
        Err(Issue::Locked)
    );
    assert_eq!(
        p.change("B", &old, desired.clone(), || panic!()),
        Err(Issue::Changed)
    );
    for value in [Value::Size(96), Value::Flag(true), Value::Name("24".into())] {
        assert_eq!(
            p.change("A", &old, Some(value), || panic!()),
            Err(Issue::Unsupported)
        );
    }
    p.settings.set_int(p.name, 48).unwrap();
    assert_eq!(
        p.change("A", &old, desired.clone(), || panic!()),
        Err(Issue::Changed)
    );
    let new = p.snapshot("A").unwrap();
    assert_eq!(
        p.change("A", &new, desired, || p
            .settings
            .set_int(p.name, 64)
            .unwrap()),
        Err(Issue::Unverified)
    );
    assert_eq!(p.snapshot("A").unwrap().user, Some(Value::Size(64)));
}

#[test]
fn bus_address_is_exact_single_and_local() {
    let runtime = Path::new("/private/space");
    assert!(check_address(runtime, "unix:path=/private/space/bus").is_ok());
    for addr in [
        "autolaunch:",
        "tcp:host=other",
        "unix:abstract=test",
        "unix:path=/wrong/bus",
        "unix:path=/private/space/bus;autolaunch:",
        "unix:path=/private/space/bus,guid=aa",
    ] {
        assert_eq!(check_address(runtime, addr), Err(Issue::Offline));
    }
}
