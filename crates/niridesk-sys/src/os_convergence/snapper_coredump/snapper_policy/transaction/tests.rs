//! Simulated native calls with real private History snapshots. No privilege,
//! user settings, system services or snapshot operations are involved.
use super::super::{Field::*, tests::fixture};
use super::*;
use crate::fs_safe::transaction::PrivateStage;
use std::cell::Cell;
use std::future::ready;

fn preview(root: &Path) -> Document {
    document(fixture("data", "/data"), Timers::default(), Some(root))
}

#[test]
fn review_is_scoped_selective_and_rejects_unavailable_or_bad_fields() {
    let temp = PrivateStage::in_runtime("snapper-policy").unwrap();
    let mut doc = preview(temp.path());
    assert!(!temp.path().join("niridesk").exists());
    assert!(matches!(
        doc.review([(Daily, "2-10".into())]),
        Err(Issue::Unchanged)
    ));
    assert!(matches!(
        doc.review([(Daily, "4".into()), (Daily, "5".into())]),
        Err(Issue::Invalid(Daily))
    ));
    doc.state.values.remove(&Weekly);
    assert!(matches!(
        doc.review([(Weekly, "7".into())]),
        Err(Issue::Invalid(Weekly))
    ));
    let mut plan = doc
        .review([
            (Daily, "8".into()),
            (Regular, "3-8".into()),
            (Automatic, "no".into()),
            (TimelineAge, "3600".into()),
        ])
        .unwrap();
    assert_eq!(
        arguments(&plan).unwrap(),
        [
            "--disable-internal-agent",
            "snapper",
            "-c",
            "data",
            "set-config",
            "TIMELINE_CREATE=no",
            "TIMELINE_LIMIT_DAILY=8",
            "NUMBER_LIMIT=3-8"
        ]
    );
    plan.after.values.insert(Daily, "123 ALLOW_USERS=x".into());
    assert_eq!(arguments(&plan), Err(Issue::Invalid(Daily)));
    plan.before.config.name = "--config".into();
    assert_eq!(arguments(&plan), Err(Issue::Changed));
}

#[tokio::test]
async fn confirmed_save_survives_reload_and_only_this_volume_has_one_undo() {
    let temp = PrivateStage::in_runtime("snapper-receipt").unwrap();
    let root = temp.path();
    let doc = preview(root);
    let plan = doc
        .review([(Important, "7-12".into()), (TimelineAge, "86400".into())])
        .unwrap();
    let expected = plan.after.clone();
    let sent = Cell::new(false);
    let saved = execute(
        root,
        plan,
        || {
            ready(Ok(if sent.get() {
                expected.clone()
            } else {
                doc.state.clone()
            }))
        },
        |args| {
            assert_eq!(
                &args[5..],
                ["TIMELINE_MIN_AGE=86400", "NUMBER_LIMIT_IMPORTANT=7-12"]
            );
            let dir = directory(root, &doc.state.scope(), false).unwrap();
            Directory::open(&root.join("niridesk"), effective_uid())
                .unwrap()
                .require_private()
                .unwrap();
            let backup = dir
                .read(OsStr::new("prepared.json"), 8192)
                .unwrap()
                .unwrap();
            let text = String::from_utf8(backup.data).unwrap();
            assert_eq!(backup.stamp.mode, 0o600);
            assert!(
                text.contains("3600")
                    && !text.contains("do-not-copy")
                    && !text.contains("CUSTOM_OPTION")
            );
            assert!(dir.require_absent(OsStr::new("latest.json")).is_ok());
            sent.set(true);
            ready(Ok(()))
        },
    )
    .await
    .unwrap();
    assert!(saved == expected);
    assert!(inverse(&fixture("other", "/data"), root).unwrap().is_none());
    assert!(inverse(&fixture("data", "/other"), root).unwrap().is_none());
    let restored = document(saved.clone(), Timers::default(), Some(root));
    let inverse = restored.review_undo().unwrap();
    assert!(inverse.is_undo());
    let replay = restored.review_undo().unwrap();
    sent.set(false);
    let undone = execute(
        root,
        inverse,
        || {
            ready(Ok(if sent.get() {
                doc.state.clone()
            } else {
                saved.clone()
            }))
        },
        |args| {
            assert_eq!(
                &args[5..],
                ["TIMELINE_MIN_AGE=3600", "NUMBER_LIMIT_IMPORTANT=2-10"]
            );
            sent.set(true);
            ready(Ok(()))
        },
    )
    .await
    .unwrap();
    assert!(undone == doc.state);
    assert!(!preview(root).can_undo());
    let retry = execute(
        root,
        replay,
        || ready(Ok(saved.clone())),
        |_| -> std::future::Ready<Result<(), Issue>> { panic!("consumed inverse") },
    )
    .await;
    assert!(matches!(retry, Err(Issue::Changed)));
}

#[tokio::test]
async fn changed_identity_failed_authorization_and_missing_receipts_never_arm_undo() {
    for (case, writes, result) in [
        ("stale", 0, Issue::Changed),
        ("expired", 0, Issue::Changed),
        ("denied", 1, Issue::Denied),
        ("cancelled", 1, Issue::Cancelled),
        ("unreadable", 1, Issue::Unconfirmed),
        ("lost", 1, Issue::Unconfirmed),
        ("other", 1, Issue::Unconfirmed),
        ("partial", 1, Issue::Unconfirmed),
    ] {
        let temp = PrivateStage::in_runtime("snapper-failure").unwrap();
        let root = temp.path();
        let doc = preview(root);
        let mut plan = doc
            .review([(Hourly, "6".into()), (Daily, "3".into())])
            .unwrap();
        if case == "expired" {
            plan.reviewed -= Duration::from_secs(121);
        }
        let expected = plan.after.clone();
        let calls = Cell::new(0);
        let run = execute(
            root,
            plan,
            || {
                let after = calls.get() != 0;
                let mut result = if after {
                    expected.clone()
                } else {
                    doc.state.clone()
                };
                match (case, after) {
                    ("stale", false) => result.config.subvolume = "/other".into(),
                    ("other", true) => result.rest = String::new(),
                    ("partial", true) => {
                        result.values.insert(Daily, "2-10".into());
                    }
                    ("unreadable", true) => return ready(Err(Issue::Unavailable)),
                    _ => {}
                }
                ready(Ok(result))
            },
            |_| {
                calls.set(calls.get() + 1);
                ready(match case {
                    "denied" => Err(Issue::Denied),
                    "cancelled" => Err(Issue::Cancelled),
                    "lost" => Err(Issue::Unconfirmed),
                    _ => Ok(()),
                })
            },
        )
        .await;
        assert_eq!(run.err(), Some(result), "{case}");
        assert_eq!(calls.get(), writes, "{case}");
        assert!(inverse(&expected, root).unwrap().is_none());
    }
}

#[tokio::test]
async fn unsafe_history_directory_blocks_dispatch_without_touching_another_directory() {
    let temp = PrivateStage::in_runtime("snapper-history").unwrap();
    let root = temp.path();
    let plan = preview(root).review([(Daily, "7".into())]).unwrap();
    std::fs::create_dir(root.join("foreign")).unwrap();
    std::os::unix::fs::symlink(root.join("foreign"), root.join("niridesk")).unwrap();
    assert!(!preview(root).backup_available());
    let wrote = Cell::new(false);
    let result = execute(
        root,
        plan,
        || ready(Ok(fixture("data", "/data"))),
        |_| {
            wrote.set(true);
            ready(Ok(()))
        },
    )
    .await;
    assert!(matches!(result, Err(Issue::Backup)) && !wrote.get());
    assert_eq!(std::fs::read_dir(root.join("foreign")).unwrap().count(), 0);
    std::fs::remove_file(root.join("niridesk")).unwrap();
}
