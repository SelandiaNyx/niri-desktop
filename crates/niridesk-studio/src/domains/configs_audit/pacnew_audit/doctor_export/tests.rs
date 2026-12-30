//! Fictitious files and isolated native GTK controls. No diagnostic
//! subprocess, external file chooser, session or real journal is involved.

use super::*;
use gtk4::prelude::*;
use niridesk_design::validate_single_language_copy;
use serde_json::json;
use std::fs;
use std::time::Instant;

#[test]
fn bind_receipts_to_exact_path_stamp_mode_and_selected_scope() {
    let folder = fs_safe::sockets::SocketWorkspace::new().unwrap();
    let dir = Directory::open(&folder, fs_safe::effective_uid()).unwrap();
    let name = OsStr::new("report.tgz");
    dir.create_private(name, b"data").unwrap();
    let path = folder.join(name);
    let file = fs::metadata(&path).unwrap();
    let known = json!({
        "schema": "niridesk.doctor.v2",
        "bundle":{"path": path, "bytes":4, "entries":9, "redactions_applied":0},
        "receipt":{
            "dev":file.dev(), "ino":file.ino(),
            "mtime":[file.mtime(), file.mtime_nsec()],
            "ctime":[file.ctime(), file.ctime_nsec()],
        },
        "report":{"journal":{"status":"skipped"}},
    });
    let accept = |value: &serde_json::Value, requested: bool| {
        receipt::verified(&serde_json::to_vec(value).unwrap(), &dir, &path, requested)
            .map(|r| r.journal)
    };
    assert_eq!(accept(&known, false), Ok(Journal::Skipped));
    assert_eq!(accept(&known, true), Err(Issue::Unverified));
    for (key, other) in [
        ("/schema", json!("niridesk.doctor.v1")),
        ("/receipt", json!(null)),
        ("/bundle/path", json!("another.tgz")),
        ("/bundle/entries", json!(8)),
        ("/bundle/bytes", json!(8)),
        ("/receipt/ino", json!(0)),
        ("/report/journal/status", json!("unexpected")),
    ] {
        let mut bad = known.clone();
        *bad.pointer_mut(key).unwrap() = other;
        assert_eq!(accept(&bad, false), Err(Issue::Unverified));
    }
    let mut changed = known.clone();
    changed["report"]["journal"] = json!({"status":"counted","limit":120,"emergency":0,
        "alert":0,"critical":1,"error":2,"warning":3});
    assert_eq!(accept(&changed, true), Ok(Journal::Counted(6)));
    assert_eq!(accept(&changed, false), Err(Issue::Unverified));
    changed["report"]["journal"]["error"] = json!(65535);
    assert_eq!(accept(&changed, true), Err(Issue::Unverified));
    fs::rename(&path, folder.join("before")).unwrap();
    dir.create_private(name, b"data").unwrap();
    assert_eq!(accept(&known, false), Err(Issue::Unverified));
}

#[test]
fn command_has_prewrite_guard_and_does_not_trust_stream_text() {
    let dest = Path::new("/example/资料 'a' & 1 $ % \\.tgz");
    for counts in [false, true] {
        let cmd = controller_command(
            Path::new("/example/ctl"),
            dest,
            Path::new(""),
            (11, 42),
            counts,
        )
        .unwrap();
        let args = cmd.as_std().get_args().collect::<Vec<_>>();
        assert_eq!(args[0], "--json");
        assert_eq!(args[1], "doctor");
        assert_eq!(args[2], "--bundle-parent-v2=11,42");
        assert_eq!(
            args[3],
            if counts {
                "--journal-lines=120"
            } else {
                "--no-journal"
            }
        );
        assert_eq!(
            args[4].to_str().unwrap(),
            format!("--bundle={}", dest.display())
        );
        assert_eq!(args.len(), 5);
    }
    let unknown = br#"{"schema":"niridesk.doctor.v2","error":"secret phrase"}"#;
    assert_eq!(receipt::failure(unknown), Issue::Unverified);
    let occupied = br#"{"schema":"niridesk.doctor.v2","error":"occupied"}"#;
    assert_eq!(receipt::failure(occupied), Issue::Occupied);
    for loc in UiLocale::ALL {
        for issue in [
            Issue::Chooser,
            Issue::Name,
            Issue::Folder,
            Issue::Occupied,
            Issue::Changed,
            Issue::Missing,
            Issue::Incompatible,
            Issue::Timeout,
            Issue::Unverified,
            Issue::Prepare,
        ] {
            validate_single_language_copy(loc, issue.text(loc)).unwrap();
            assert!(!issue.text(loc).contains("secret phrase"));
        }
    }
}

fn wait_mapped(widget: &gtk4::Widget) {
    let until = Instant::now() + Duration::from_secs(4);
    while !widget.is_mapped() {
        assert!(Instant::now() < until, "widget did not map");
        let _ = glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn localized_inset_defaults_skip_and_cancels_stale_choosers() {
    crate::run_on_adw_test_thread(|| {
        let window = gtk4::Window::builder().default_width(620).build();
        window.present();
        for loc in UiLocale::ALL {
            let (preview, disabled) = ui::widgets(loc, true);
            window.set_child(Some(&preview));
            wait_mapped(preview.upcast_ref());
            assert!(disabled.begin().is_none());
            let (body, view) = ui::widgets(loc, false);
            window.set_child(Some(&body));
            wait_mapped(body.upcast_ref());
            assert!(body.measure(gtk4::Orientation::Horizontal, -1).0 <= 520);
            let check = body
                .first_child()
                .unwrap()
                .next_sibling()
                .unwrap()
                .next_sibling()
                .unwrap()
                .downcast::<gtk4::CheckButton>()
                .unwrap();
            let path = body
                .last_child()
                .unwrap()
                .downcast::<gtk4::Label>()
                .unwrap();
            let status = path
                .prev_sibling()
                .unwrap()
                .downcast::<gtk4::Label>()
                .unwrap();
            assert!(!check.is_active() && !path.is_visible());
            let (old, token) = view.begin().unwrap();
            assert!(view.begin().is_none() && !check.is_sensitive());
            body.set_visible(false);
            assert!(token.is_cancelled());
            body.set_visible(true);
            wait_mapped(body.upcast_ref());
            let (current, _) = view.begin().unwrap();
            let selected = || Ok(gio::File::for_path("/example/fictitious"));
            assert!(view.selected(old, selected()).is_none());
            let cancelled = glib::Error::new(gtk4::DialogError::Dismissed, "private fixture");
            assert!(view.selected(current, Err(cancelled)).is_none());
            assert!(check.is_sensitive() && !status.is_visible());
            let (remote, _) = view.begin().unwrap();
            assert!(
                view.selected(remote, Ok(gio::File::for_uri("resource:///local-test")))
                    .is_none()
            );
            assert_eq!(status.text(), Issue::Name.text(loc));
            check.set_active(true);
            let (ready, _) = view.begin().unwrap();
            let dest = view.selected(ready, selected()).unwrap();
            assert_eq!(dest, Path::new("/example/fictitious.tar.gz"));
            assert!(view.selected(ready, selected()).is_none());
            assert!(view.begin().is_none());
            view.finish(old, Err(Issue::Changed));
            assert!(!check.is_sensitive());
            view.finish(
                ready,
                Ok(Saved {
                    summary: DoctorBundleSummary {
                        path: dest.display().to_string(),
                        bytes: 2038,
                        entries: 9,
                        redactions_applied: 0,
                    },
                    journal: Journal::Unavailable,
                }),
            );
            assert!(check.is_sensitive() && !check.is_active());
            assert!(path.is_visible() && path.has_css_class("nd-user-content"));
            assert_eq!(path.text(), dest.to_str().unwrap());
            validate_single_language_copy(loc, &status.text()).unwrap();
            let (next, _) = view.begin().unwrap();
            let _ = view.selected(next, selected()).unwrap();
            view.finish(next, Err(Issue::Occupied));
            assert_eq!(status.text(), Issue::Occupied.text(loc));
            assert!(check.is_sensitive() && !path.is_visible() && path.text().is_empty());
            eprintln!("SUPPORT_GTK_COMPLETED {loc:?}");
        }
        window.close();
    });
}
