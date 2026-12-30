//! Exercise only configuration path resolution and the bounded validator.
//! No process-global environment mutation, service discovery or session IPC.
//! A stale child test filter used to succeed while running zero assertions.

use super::*;
use niridesk_fs::transaction::PrivateStage;
use std::path::Path;

fn synthetic_context() -> RedactionContext {
    RedactionContext {
        username: None,
        home_dir: None,
        hostname: None,
    }
}

#[tokio::test]
async fn relative_xdg_with_missing_or_relative_home_never_reaches_the_validator() {
    for home in [None, Some(OsString::from("relative/home"))] {
        let path = config_path(Some("relative/niri-cfg".into()), home);
        assert!(path.is_none());
        let (report, _) = validate_at(path, &synthetic_context()).await;
        assert_eq!(report.status, "config_missing");
        assert!(!report.ok);
        assert_eq!(report.config_path, "~/.config/niri/config.kdl");
        assert_eq!(report.output, "unable to resolve XDG_CONFIG_HOME or HOME");
    }
}

#[tokio::test]
async fn relative_xdg_falls_back_only_to_an_absolute_home() {
    let home = PrivateStage::in_runtime("doctor-home").unwrap();
    let path = config_path(Some("relative/config".into()), Some(home.path().into()));
    assert_eq!(path, Some(home.path().join(".config/niri/config.kdl")));
    let (report, _) = validate_at(path, &synthetic_context()).await;
    assert_eq!(report.status, "config_missing");
    assert!(!report.ok);
    assert!(report.config_path.ends_with(".config/niri/config.kdl"));
    assert_eq!(report.output, "config.kdl not found");
}

#[tokio::test]
async fn absolute_xdg_wins_and_bounded_niri_validate_distinguishes_good_and_bad_kdl() {
    let home = PrivateStage::in_runtime("doctor-home").unwrap();
    let present = has_sanitized_bin("niri");
    for (text, expected) in [
        ("layout {\n    gaps 16\n}\n", "ok"),
        ("layout {\n", "invalid"),
    ] {
        let mut xdg = PrivateStage::in_runtime("doctor-config").unwrap();
        let name = Path::new("niri/config.kdl");
        xdg.create_input(name, text.as_bytes()).unwrap();
        xdg.seal().unwrap();
        let path = config_path(Some(xdg.path().into()), Some(home.path().into()));
        assert_eq!(path, Some(xdg.path().join(name)));
        let (report, _) = validate_at(path, &synthetic_context()).await;
        xdg.verify().unwrap();
        let status = if present { expected } else { "tool_missing" };
        assert_eq!(report.status, status, "{}", report.output);
        assert_eq!(report.ok, status == "ok");
        eprintln!("DOCTOR_VALIDATION_VERIFIED {status}");
    }
}
