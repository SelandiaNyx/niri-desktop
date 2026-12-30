//! Synthetic XDG trees only. Simulate entry replacement, mask removal, stale dialogs,
//! symlink selection, and external writers without launching a desktop or service.

use std::{fs, os::unix::fs::symlink, path::PathBuf};

use super::super::{
    AutostartEntry, manager,
    transaction::{Expected, Target},
};
use super::{DesktopAppEntry, TempDir};

const ID: &str = "demo.desktop";
const APP: &str = "[Desktop Entry]\nType=Application\nName=Demo\nExec=demo --go %U\n";
const OTHER: &str = "[Desktop Entry]\nType=Application\nName=Demo\nExec=other\n";

struct Files {
    _tmp: TempDir,
    system: [PathBuf; 2],
    user: PathBuf,
    app: DesktopAppEntry,
}

impl Files {
    fn new() -> Self {
        let tmp = TempDir::new("sources");
        let system = [tmp.root.join("higher"), tmp.root.join("lower")];
        let user = tmp.root.join("user");
        for dir in system.iter().chain([&user]) {
            fs::create_dir_all(dir).unwrap();
        }
        let path = tmp.root.join(ID);
        fs::write(&path, APP).unwrap();
        let app = crate::apps_and_store::parse_desktop_entry_str(ID, &path, APP).unwrap();
        Self {
            _tmp: tmp,
            system,
            user,
            app,
        }
    }

    fn entry(&self) -> AutostartEntry {
        let mut entries = manager::scan(&self.system, &self.user, "en_US");
        assert_eq!(entries.len(), 1);
        entries.remove(0)
    }

    fn target<'a>(&'a self, row: Option<&'a AutostartEntry>, from_app: bool) -> Target<'a> {
        Target {
            id: ID,
            dirs: &self.system,
            user: &self.user,
            launchers: std::slice::from_ref(&self._tmp.root),
            app: from_app.then_some(&self.app),
            expected: row.map_or(Expected::Absent, |r| {
                Expected::Seen(r.review.as_ref().unwrap())
            }),
        }
    }

    fn record(&self) -> PathBuf {
        self.user.join(".niridesk-undo/demo.json")
    }
}

#[test]
fn same_id_is_not_launcher_identity_but_the_list_keeps_custom_commands() {
    let f = Files::new();
    let file = f.user.join(ID);
    for content in [
        OTHER.to_string(),
        APP.replace("--go", "--other"),
        APP.replace("%U", "%u"),
        format!("{APP}Path=/opt/different\n"),
        format!("{APP}Terminal=true\n"),
        format!("{APP}DBusActivatable=true\n"),
    ] {
        let raw = format!("{content}Hidden=true\n# retained\n");
        fs::write(&file, &raw).unwrap();
        let row = f.entry();
        assert!(!row.matches_launcher(&f.app));
        assert!(f.target(Some(&row), true).set(true).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), raw);
        f.target(Some(&row), false).set(true).unwrap();
        let enabled = f.entry();
        assert!(enabled.enabled && enabled.can_undo);
        assert!(f.target(Some(&enabled), true).undo().is_err());
        f.target(Some(&enabled), false).undo().unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), raw);
    }
}

#[test]
fn malformed_or_context_dependent_commands_cannot_attach_via_sanitized_exec() {
    let f = Files::new();
    for suffix in ["%k", "%c", "%i", "%Z", "%"] {
        let raw = APP.replace("%U", suffix);
        fs::write(f.user.join(ID), &raw).unwrap();
        let mut app = f.app.clone();
        app.exec_raw = app.exec_raw.replace("%U", suffix);
        assert!(!f.entry().matches_launcher(&app));
    }
    for raw in [
        APP.replace("demo", "dem\u{202e}o"),
        format!("{APP}Exec=demo --go %U\n"),
    ] {
        fs::write(f.user.join(ID), raw).unwrap();
        let row = f.entry();
        assert_eq!(row.exec, f.app.exec_raw);
        assert!(row.review.is_none());
        assert!(!row.matches_launcher(&f.app));
    }
}

#[test]
fn creation_requires_real_absence_and_an_unchanged_launcher() {
    let f = Files::new();
    let target = f.target(None, true);
    let path = f.user.join(ID);
    fs::write(&f.app.desktop_path, OTHER).unwrap();
    assert!(target.set(true).is_err());
    assert!(!path.exists());
    fs::write(&f.app.desktop_path, APP).unwrap();
    fs::write(&path, APP).unwrap();
    assert!(target.set(true).is_err());
    fs::remove_file(&path).unwrap();
    fs::write(f.system[0].join(ID), OTHER).unwrap();
    assert!(target.set(true).is_err());
    fs::remove_file(f.system[0].join(ID)).unwrap();
    let published = target.set(true).unwrap();
    let seen = f.entry();
    assert!(published.confirms(std::slice::from_ref(&seen)));
    assert!(!published.confirms(&[]));
    assert!(seen.matches_launcher(&f.app));
    assert!(seen.can_undo);
    fs::write(f.system[1].join(ID), OTHER).unwrap();
    assert!(!f.entry().can_undo);
    assert!(f.target(Some(&seen), true).undo().is_err());
    assert!(path.exists());
    fs::remove_file(f.system[1].join(ID)).unwrap();
    let deleted = f.target(Some(&seen), true).undo().unwrap();
    assert!(deleted.confirms(&[]));
    assert!(!deleted.confirms(&[seen]));
    assert!(!path.exists());
}

#[test]
fn mask_undo_pins_selected_provider_even_when_higher_priority_bytes_match() {
    let f = Files::new();
    let low = f.system[1].join(ID);
    let high = f.system[0].join(ID);
    fs::write(&low, APP).unwrap();
    f.target(Some(&f.entry()), true).set(false).unwrap();
    let seen = f.entry();
    assert!(!seen.enabled && seen.can_undo);
    let mask = fs::read(f.user.join(ID)).unwrap();
    for content in [APP, OTHER] {
        fs::write(&high, content).unwrap();
        assert!(f.target(Some(&seen), false).set(true).is_err());
        assert!(f.target(Some(&seen), false).undo().is_err());
        assert!(!f.entry().can_undo);
        assert_eq!(fs::read(f.user.join(ID)).unwrap(), mask);
    }
    fs::remove_file(high).unwrap();
    assert!(f.entry().can_undo);
    fs::write(low, OTHER).unwrap();
    assert!(!f.entry().can_undo);
    assert!(f.target(Some(&seen), false).undo().is_err());
    assert_eq!(fs::read(f.user.join(ID)).unwrap(), mask);
}

#[test]
fn a_broken_higher_priority_link_never_exposes_a_lower_command() {
    let f = Files::new();
    let low = f.system[1].join(ID);
    let high = f.system[0].join(ID);
    fs::write(&low, APP).unwrap();
    let prior = f.entry();
    symlink(f.system[0].join("missing"), &high).unwrap();
    assert!(manager::scan(&f.system, &f.user, "en_US").is_empty());
    assert!(f.target(Some(&prior), true).set(false).is_err());
    assert!(f.target(None, true).set(true).is_err());
    fs::remove_file(&high).unwrap();
    symlink(&low, high).unwrap();
    let linked = f.entry();
    assert!(linked.matches_launcher(&f.app));
    f.target(Some(&linked), true).set(false).unwrap();
    f.target(Some(&f.entry()), true).undo().unwrap();
    assert_eq!(fs::read_to_string(low).unwrap(), APP);
}

#[test]
fn custom_override_ignores_lower_changes_but_detects_edits_to_its_own_comments() {
    let f = Files::new();
    let file = f.user.join(ID);
    fs::write(&file, APP).unwrap();
    let seen = f.entry();
    let edited = format!("{APP}# mine\n");
    fs::write(&file, &edited).unwrap();
    assert!(f.target(Some(&seen), true).set(false).is_err());
    f.target(Some(&f.entry()), true).set(false).unwrap();
    let off = f.entry();
    fs::write(f.system[1].join(ID), OTHER).unwrap();
    assert!(f.entry().can_undo);
    f.target(Some(&off), true).undo().unwrap();
    assert_eq!(fs::read_to_string(file).unwrap(), edited);
}

#[test]
fn changed_launcher_mid_commit_preserves_the_previous_undo_and_user_rule() {
    let f = Files::new();
    let file = f.user.join(ID);
    fs::write(&file, APP).unwrap();
    f.target(Some(&f.entry()), true).set(false).unwrap();
    let off = f.entry();
    let before = fs::read(&file).unwrap();
    let record = fs::read(f.record()).unwrap();
    let result = f.target(Some(&off), true).apply(Some(true), || {
        fs::write(&f.app.desktop_path, OTHER).unwrap();
    });
    assert!(result.is_err());
    assert_eq!(fs::read(&file).unwrap(), before);
    assert_eq!(fs::read(f.record()).unwrap(), record);
    assert!(f.entry().can_undo);
    f.target(Some(&off), false).undo().unwrap();
    assert_eq!(fs::read_to_string(file).unwrap(), APP);
}

#[test]
fn external_writer_after_backup_wins_and_never_gets_a_stale_undo() {
    let f = Files::new();
    let file = f.user.join(ID);
    fs::write(&file, APP).unwrap();
    let row = f.entry();
    assert!(
        f.target(Some(&row), true)
            .apply(Some(false), || fs::write(&file, OTHER).unwrap())
            .is_err()
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), OTHER);
    assert!(!f.entry().can_undo);
}

#[test]
fn mask_removal_rechecks_priority_after_backup() {
    let f = Files::new();
    fs::write(f.system[1].join(ID), APP).unwrap();
    f.target(Some(&f.entry()), true).set(false).unwrap();
    let row = f.entry();
    let mask = fs::read(f.user.join(ID)).unwrap();
    let before = fs::read(f.record()).unwrap();
    assert!(
        f.target(Some(&row), true)
            .apply(Some(true), || {
                fs::write(f.system[0].join(ID), OTHER).unwrap();
            })
            .is_err()
    );
    assert_eq!(fs::read(f.user.join(ID)).unwrap(), mask);
    assert_eq!(fs::read(f.record()).unwrap(), before);
    assert!(!f.entry().can_undo);
}

#[test]
fn replaced_backup_is_not_permission_to_install_a_new_command() {
    let f = Files::new();
    let file = f.user.join(ID);
    fs::write(&file, APP).unwrap();
    f.target(Some(&f.entry()), false).set(false).unwrap();
    let seen = f.entry();
    let old = fs::read(&file).unwrap();
    let mut record: serde_json::Value =
        serde_json::from_slice(&fs::read(f.record()).unwrap()).unwrap();
    record["before"]["text"] = OTHER.into();
    fs::write(f.record(), serde_json::to_vec(&record).unwrap()).unwrap();
    assert!(!f.entry().can_undo);
    assert!(f.target(Some(&seen), false).undo().is_err());
    assert_eq!(fs::read(&file).unwrap(), old);
}

#[test]
fn legacy_records_restore_self_contained_files_but_not_unproven_providers() {
    for system in [false, true] {
        let f = Files::new();
        let dir = if system { &f.system[0] } else { &f.user };
        fs::write(dir.join(ID), APP).unwrap();
        f.target(Some(&f.entry()), false).set(false).unwrap();
        let seen = f.entry();
        let mut record: serde_json::Value =
            serde_json::from_slice(&fs::read(f.record()).unwrap()).unwrap();
        record.as_object_mut().unwrap().remove("provider");
        fs::write(f.record(), serde_json::to_vec(&record).unwrap()).unwrap();
        let now = f.entry();
        assert_eq!(now.can_undo, !system);
        assert!(f.target(Some(&seen), false).undo().is_err());
        if !system {
            f.target(Some(&now), false).undo().unwrap();
            assert!(f.entry().enabled);
        }
    }
}

#[test]
fn launcher_shadow_added_after_review_blocks_management_at_the_old_path() {
    let f = Files::new();
    let first = f._tmp.root.join("higher-priority");
    fs::create_dir(&first).unwrap();
    let roots = [first.clone(), f._tmp.root.clone()];
    let target = Target {
        launchers: &roots,
        ..f.target(None, true)
    };
    assert!(
        target
            .apply(Some(true), || fs::write(first.join(ID), OTHER).unwrap())
            .is_err()
    );
    assert!(!f.user.join(ID).exists());
    assert!(!f.record().exists());
}

#[test]
fn never_replace_an_app_launchers_own_symlink_target() {
    let f = Files::new();
    let file = f.user.join(ID);
    fs::write(&file, APP).unwrap();
    fs::remove_file(&f.app.desktop_path).unwrap();
    symlink(&file, &f.app.desktop_path).unwrap();
    let row = f.entry();
    assert!(f.target(Some(&row), true).set(false).is_err());
    assert_eq!(fs::read_to_string(file).unwrap(), APP);
}

#[test]
fn linked_system_directory_alias_cannot_be_used_as_the_user_tree() {
    let f = Files::new();
    let alias = f._tmp.root.join("linked-system");
    symlink(&f.user, &alias).unwrap();
    let dirs = [alias];
    let target = Target {
        dirs: &dirs,
        ..f.target(None, true)
    };
    assert!(target.set(true).is_err());
    assert!(!f.user.join(ID).exists());
    assert!(!f.record().exists());
}

#[test]
fn changing_the_backups_after_sync_keeps_the_external_journal_and_returns_a_warning() {
    let f = Files::new();
    let file = f.user.join(ID);
    fs::write(&file, APP).unwrap();
    let result = f.target(Some(&f.entry()), true).apply(Some(false), || {
        fs::write(f.record(), "external").unwrap();
    });
    assert!(
        matches!(result, Err(crate::system_ops::SystemOpsError::CommandFailed(ref code))
        if code == "autostart-history-changed")
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), APP);
    assert_eq!(fs::read_to_string(f.record()).unwrap(), "external");
    assert!(!f.entry().can_undo);
}

#[test]
fn new_rule_retains_main_activation_checks_without_importing_actions() {
    use super::super::evidence::confirm_launcher;
    let f = Files::new();
    let user = f.user.join(ID);
    let dirs = std::slice::from_ref(&f._tmp.root);
    for checks in [
        "OnlyShowIn=niri;GNOME;\nTryExec=/proc/self/exe\n",
        "NotShowIn=KDE;\nX-systemd-skip=true\n",
        "AutostartCondition=if-exists settings\nX-KDE-autostart-condition=app:group:key:true\nX-GNOME-Autostart-Phase=Applications\n",
    ] {
        let raw =
            format!("{APP}{checks}X-Unrelated=outside\n[Desktop Action Demo]\nExec=alternate\n");
        fs::write(&f.app.desktop_path, &raw).unwrap();
        let preview = confirm_launcher(ID, &user, &f.app, dirs)
            .unwrap()
            .preview()
            .unwrap();
        assert!(preview.conditional);
        let mut target = f.target(None, true);
        target.expected = Expected::Creation(&preview);
        let published = target.set(true).unwrap();
        let entry = f.entry();
        assert!(published.confirms(std::slice::from_ref(&entry)));
        let written = fs::read_to_string(&user).unwrap();
        assert!(written.contains(checks));
        assert!(!written.contains("X-Unrelated"));
        assert!(!written.contains("alternate"));
        assert_eq!(entry.restriction, preview.restriction);
        assert_eq!(entry.program_name(), Some("demo"));
        assert!(!entry.uses_system_command());
        assert!(f.target(Some(&entry), true).undo().unwrap().confirms(&[]));
        assert_eq!(fs::read_to_string(&f.app.desktop_path).unwrap(), raw);
        assert!(!user.exists());
    }
}

#[test]
fn no_fallback_activation_or_lost_unknown_or_ambiguous_conditions() {
    let f = Files::new();
    for condition in [
        "DBusActivatable=true",
        "X-GNOME-Autostart-enabled=false",
        "X-Desktop-Autostart-Check=custom",
        "AutostartCondition=if-exists test\\",
        "OnlyShowIn=GNOME;\nNotShowIn=niri;",
        "OnlyShowIn=GNOME;;niri;",
        "TryExec=../helper",
        "TryExec=",
        "X-systemd-skip=unknown",
        "Hidden=true",
    ] {
        fs::write(&f.app.desktop_path, format!("{APP}{condition}\n")).unwrap();
        assert!(f.target(None, true).set(true).is_err(), "{condition}");
        assert!(!f.user.join(ID).exists());
        assert!(!f.record().exists());
    }
    let mut f = Files::new();
    let raw = format!("{APP}Terminal=true\n");
    fs::write(&f.app.desktop_path, &raw).unwrap();
    f.app = crate::apps_and_store::parse_desktop_entry_str(ID, &f.app.desktop_path, &raw).unwrap();
    assert!(f.target(None, true).set(true).is_err());
    assert!(!f.user.join(ID).exists());
}

#[test]
fn creation_rechecks_conditions_that_the_app_catalog_does_not_capture() {
    use super::super::evidence::confirm_launcher;
    let f = Files::new();
    let user = f.user.join(ID);
    let raw = format!("{APP}OnlyShowIn=niri;\n");
    let changed = format!("{APP}OnlyShowIn=niri;GNOME;\n");
    let roots = std::slice::from_ref(&f._tmp.root);
    for race in [false, true] {
        fs::write(&f.app.desktop_path, &raw).unwrap();
        let preview = confirm_launcher(ID, &user, &f.app, roots)
            .unwrap()
            .preview()
            .unwrap();
        let mut target = f.target(None, true);
        target.expected = Expected::Creation(&preview);
        if race {
            assert!(
                target
                    .apply(Some(true), || fs::write(&f.app.desktop_path, &changed)
                        .unwrap())
                    .is_err()
            );
        } else {
            fs::write(&f.app.desktop_path, &changed).unwrap();
            assert_eq!(
                crate::apps_and_store::parse_desktop_entry_str(ID, &f.app.desktop_path, &changed)
                    .as_ref(),
                Some(&f.app)
            );
            assert!(target.set(true).is_err());
        }
        assert!(!user.exists());
        assert!(!f.record().exists());
    }
}

#[test]
fn disabled_mask_and_same_name_override_refer_to_different_programs() {
    let f = Files::new();
    let vendor = f.system[0].join(ID);
    fs::write(&vendor, APP).unwrap();
    let file = f.user.join(ID);
    fs::write(&file, "[Desktop Entry]\nHidden=true\n").unwrap();
    let masked = f.entry();
    assert!(masked.uses_system_command());
    assert_eq!(masked.program_name(), Some("demo"));
    let custom = format!("{OTHER}Hidden=true\n# handwritten\n");
    fs::write(&file, &custom).unwrap();
    let personal = f.entry();
    assert!(!personal.uses_system_command());
    assert_eq!(personal.program_name(), Some("other"));
    assert!(f.target(Some(&masked), false).set(true).is_err());
    assert_eq!(fs::read_to_string(file).unwrap(), custom);
    assert_eq!(fs::read_to_string(vendor).unwrap(), APP);
}

#[test]
fn unknown_desktops_and_ambiguous_user_filters_do_not_claim_exclusion() {
    use super::super::{
        AutostartRestriction::{Conditional, OtherDesktop},
        conditions,
    };
    let mut fields = std::collections::HashMap::from([
        ("Type".into(), "Application".into()),
        ("OnlyShowIn".into(), "niri;".into()),
    ]);
    assert_eq!(
        conditions::login_restriction(&fields, ""),
        Some(Conditional)
    );
    assert_eq!(
        conditions::login_restriction(&fields, "Niri"),
        Some(OtherDesktop)
    );
    assert_eq!(conditions::login_restriction(&fields, "GNOME:niri"), None);
    fields.insert("NotShowIn".into(), "GNOME;".into());
    for desktops in ["niri:GNOME", "GNOME:niri"] {
        assert_eq!(
            conditions::login_restriction(&fields, desktops),
            Some(Conditional)
        );
    }
    assert!(conditions::copy_checks(&fields).is_err());
}
