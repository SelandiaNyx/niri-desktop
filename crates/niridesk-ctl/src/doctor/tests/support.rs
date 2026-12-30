//! Synthetic reports and private scratch directories exercise support-only
//! redaction, competing destinations, stable receipts and CLI opt-in.
//! No host IPC, journal, config or physical system is involved.

use super::*;
use crate::cli::{CliCommand, parse_cli};
use crate::doctor::destination::{Issue, Target};
use crate::doctor::summary::{Journal, Summary};
use flate2::read::GzDecoder;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use tar::Archive;

#[test]
fn no_free_text_or_pid_in_any_export_even_for_library_reports() {
    let dir = temp_dir("free-text");
    let path = dir.join("报告 'a' & 1 % $ \\.tar.gz");
    let mut report = sample_report();
    let marker = "FixturePrivateTitle";
    report.version = marker.into();
    report.journal_digest = format!("title={marker}\nwarn /srv/docs/{marker}.txt");
    report.niri_validate.config_path = format!("/data/{marker}/config.kdl");
    report.niri_validate.output = format!("error\n spawn \"{marker}\"");
    report.niri_validate.status = marker.into();
    report.shell.error = Some(marker.into());
    report.shell.open_surfaces.push(marker.into());
    report.shell.active_theme_preset = Some(marker.into());
    report.stage.error = Some(marker.into());
    report.stage.outputs[0].connector = Some(marker.into());
    report.stage.bound_render_node = Some(marker.into());
    report
        .env_audit
        .vars
        .insert("WAYLAND_DISPLAY".into(), marker.into());
    report.env_audit.binaries.insert(marker.into(), true);
    report.topology.os_pretty_name = marker.into();
    report.topology.kernel_release = format!("6.18.71-{marker}");
    report.topology.cpu_model = marker.into();
    report.topology.gpus[0].driver = marker.into();
    report.units[0].active_state = marker.into();
    report.units[0].result = marker.into();
    report.checks[0].detail = marker.into();
    report.checks[0].id = marker.into();
    let projected = Summary::from_local(&report);
    assert_eq!(projected.journal, Journal::Unavailable);
    assert_eq!(projected.topology.kernel_series.as_deref(), Some("6.18"));
    assert_eq!(projected.niri_validate, "error");
    assert_eq!(projected.units[0].active_state, "unknown");
    assert!(!serde_json::to_string(&projected).unwrap().contains(marker));
    assert!(!render_summary_markdown(&report).contains(marker));
    let ctx = RedactionContext {
        username: Some("shell".into()),
        home_dir: Some("/srv/docs".into()),
        hostname: Some("status".into()),
    };
    let outcome = write_doctor_bundle(&path, &report, &ctx).unwrap();
    assert_eq!(outcome.entries, 9);
    let mut archive = Archive::new(GzDecoder::new(File::open(&path).unwrap()));
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        let mut body = String::new();
        entry.read_to_string(&mut body).unwrap();
        for omitted in [
            marker,
            "config.kdl",
            "/srv/",
            "active_theme_preset",
            "pid",
            "registry_name",
            "connector",
            "Fixture",
        ] {
            assert!(
                !body.contains(omitted),
                "leak in {:?}",
                entry.path().unwrap()
            );
        }
        assert_eq!(entry.header().mode().unwrap(), 0o600);
        if entry
            .path()
            .unwrap()
            .extension()
            .is_some_and(|ext| ext == "json")
        {
            let _: serde_json::Value = serde_json::from_str(&body).unwrap();
        }
    }
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn refuse_existing_files_racing_names_and_symlinked_parents() {
    let dir = temp_dir("new-name");
    let folder = dir.join("reports");
    fs::create_dir(&folder).unwrap();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    let path = folder.join("review.tar.gz");
    let target = Target::select(&path, None).unwrap();
    fs::write(&path, b"keep").unwrap();
    let stamp = fs::metadata(&path).unwrap().ino();
    assert!(matches!(
        target.publish(b"must not win"),
        Err(Issue::Occupied)
    ));
    assert!(matches!(Target::select(&path, None), Err(Issue::Occupied)));
    assert!(write_doctor_bundle(&path, &sample_report(), &sample_ctx()).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"keep");
    assert_eq!(fs::metadata(&path).unwrap().ino(), stamp);
    let link = dir.join("redirect");
    symlink(&folder, &link).unwrap();
    assert!(matches!(
        Target::select(&link.join("other.tgz"), None),
        Err(Issue::Folder)
    ));
    assert!(!folder.join("other.tgz").exists());
    let path = folder.join("safe.tgz");
    write_doctor_bundle(&path, &sample_report(), &sample_ctx()).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    assert_eq!(fs::metadata(&folder).unwrap().mode() & 0o777, 0o755);
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o770)).unwrap();
    assert!(matches!(
        Target::select(&folder.join("shared.tgz"), None),
        Err(Issue::Folder)
    ));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn bind_parent_identity_before_probes_and_reject_replacement() {
    let dir = temp_dir("folder-change");
    let selected = dir.join("selected");
    fs::create_dir(&selected).unwrap();
    let info = fs::metadata(&selected).unwrap();
    let expected = Some((info.dev(), info.ino()));
    let path = selected.join("new.tgz");
    let target = Target::select(&path, expected).unwrap();
    fs::rename(&selected, dir.join("moved")).unwrap();
    fs::create_dir(&selected).unwrap();
    assert!(matches!(target.publish(b"never"), Err(Issue::Changed)));
    assert!(matches!(
        Target::select(&path, expected),
        Err(Issue::Changed)
    ));
    assert!(!path.exists());
    assert!(!dir.join("moved/new.tgz").exists());
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn bundle_counts_are_explicit_and_old_local_defaults_are_unchanged() {
    let options = |tokens: &[&str]| {
        let CliCommand::Doctor(args) = parse_cli(tokens).unwrap().command else {
            panic!()
        };
        args
    };
    assert!(options(&["doctor"]).include_journal);
    assert!(!options(&["doctor", "--bundle=reports.tgz"]).include_journal);
    let selected = options(&[
        "doctor",
        "--bundle-parent-v2=2,5",
        "--bundle=/a/new.tgz",
        "--journal-lines=3",
    ]);
    assert_eq!(selected.bundle_parent, Some((2, 5)));
    assert!(selected.include_journal);
    assert_eq!(selected.journal_lines, 3);
    assert!(
        !options(&[
            "doctor",
            "--bundle=a.tgz",
            "--journal-lines=3",
            "--no-journal"
        ])
        .include_journal
    );
    for bad in [
        &["doctor", "--bundle", "--no-journal"][..],
        &["doctor", "--bundle-parent-v2=0,1"],
        &["doctor", "--bundle-parent-v2=x,1", "--bundle=a.tgz"],
        &["doctor", "--bundle=a.tgz", "-b", "b.tgz"],
    ] {
        assert!(parse_cli(bad).is_err());
    }
}
