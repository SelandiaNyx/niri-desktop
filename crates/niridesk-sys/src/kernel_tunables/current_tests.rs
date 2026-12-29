//! Test live review and undo with private runtime directories. All
//! authorization and kernel data here are synthetic, including ownership
//! drift, cancellation, lost readback, and a fresh Studio instance.

use super::*;
use niridesk_config::memory::{Field::*, live::Reading};
use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

const VM: Group = Group::VirtualMemory;
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let root = std::env::temp_dir().join(proof::new_nonce().unwrap());
        fs::DirBuilder::new().mode(0o700).create(&root).unwrap();
        Self(root)
    }
    fn session(&self) -> io::Result<Session> {
        Session::at(self.0.clone(), VM)
    }
    fn load(&self, image: &Image) -> Current {
        Current::load(image.clone(), vec![Swappiness], self.session())
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn sample(value: &str) -> Image {
    Image::capture(VM, |field| match field {
        Swappiness => Reading::parse(field, (42, 1), value, None),
        MapCount => Reading::parse(field, (42, 2), "65530", None),
        _ => Err(ErrorKind::NotFound.into()),
    })
}
fn plan(scratch: &Scratch, now: &Image, next: Option<&str>) -> Plan {
    let edit = next.map(|v| Edit::new(VM, [(Swappiness, v)]).unwrap());
    let current = scratch.load(now);
    let review = current.prepare(edit.as_ref(), now).unwrap();
    assert_eq!(review.changes().len(), 1);
    assert_eq!(review.is_undo(), next.is_none());
    let Target::Live(plan) = review.target else {
        panic!("wrong scope")
    };
    plan
}

#[test]
fn read_only_review_does_not_create_private_state() {
    let s = Scratch::new();
    let image = sample("100");
    let current = s.load(&image);
    let edit = Edit::new(VM, [(MapCount, "200000")]).unwrap();
    assert!(matches!(
        current.prepare(Some(&edit), &image),
        Err(Issue::ReadOnly)
    ));
    assert!(matches!(current.prepare(None, &image), Err(Issue::NoUndo)));
    assert!(matches!(
        current.prepare(Some(&edit), &sample("20")),
        Err(Issue::Changed)
    ));
    assert!(!s.0.join("niridesk").exists());
}

#[tokio::test]
async fn verified_inverse_survives_restart_cancel_and_later_reverts_once() {
    let s = Scratch::new();
    let from = sample("100");
    let to = sample("20");
    let state = RefCell::new(from.clone());
    let save = plan(&s, &from, Some("20"));
    let nonce = save.nonce.clone();
    let read = |_| state.borrow().clone();
    save.run(false, read, |req, body| {
        assert_eq!(body.as_deref(), Some(to.encode().unwrap().as_str()));
        *state.borrow_mut() = to.clone();
        async move { Ok(req.desired) }
    })
    .await
    .unwrap();
    assert!(s.load(&sample("21")).inverse.is_none());
    let cancelled = plan(&s, &to, Some("30"));
    assert_eq!(
        cancelled
            .run(false, read, |_, _| async { Err(Issue::Cancelled) })
            .await,
        Err(Issue::Cancelled)
    );
    let undo = plan(&s, &to, None);
    assert_eq!(undo.nonce, nonce);
    undo.run(true, read, |req, body| {
        assert_eq!(req.operation, Operation::Undo);
        assert_eq!(req.nonce, nonce);
        assert!(body.is_none());
        *state.borrow_mut() = from.clone();
        async move { Ok(req.desired) }
    })
    .await
    .unwrap();
    assert!(s.load(&to).inverse.is_none());
    assert!(s.load(&from).inverse.is_none());
    assert_eq!(
        undo.run(
            true,
            |_| to.clone(),
            |_, _| async { panic!("must not elevate") }
        )
        .await,
        Err(Issue::Changed)
    );
}

#[tokio::test]
async fn preflight_drift_and_failed_readback_never_arm_undo() {
    let s = Scratch::new();
    let original = sample("50");
    let save = plan(&s, &original, Some("20"));
    assert_eq!(
        save.run(
            false,
            |_| sample("40"),
            |_, _| async { panic!("must not elevate") }
        )
        .await,
        Err(Issue::Changed)
    );
    assert_eq!(
        save.run(
            false,
            |_| original.clone(),
            |req, _| async move { Ok(req.desired) }
        )
        .await,
        Err(Issue::Unverified)
    );
    assert!(s.load(&sample("20")).inverse.is_none());
    let state = RefCell::new(original.clone());
    assert_eq!(
        save.run(
            false,
            |_| state.borrow().clone(),
            |_, _| {
                *state.borrow_mut() = sample("20");
                async { Ok("a".repeat(64)) }
            }
        )
        .await,
        Err(Issue::Unverified)
    );
    assert!(s.load(&state.borrow()).inverse.is_none());
}

#[tokio::test]
async fn insecure_or_rebound_session_never_starts_authorization() {
    let s = Scratch::new();
    let initial = sample("60");
    let submit = plan(&s, &initial, Some("50"));
    let prior = s.0.with_extension("old");
    fs::rename(&s.0, &prior).unwrap();
    fs::DirBuilder::new().mode(0o700).create(&s.0).unwrap();
    assert_eq!(
        submit
            .run(
                false,
                |_| initial.clone(),
                |_, _| async { panic!("must not elevate") }
            )
            .await,
        Err(Issue::ReadOnly)
    );
    fs::remove_dir(prior).unwrap();
    fs::set_permissions(&s.0, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(s.load(&initial).issue(), Some(Issue::ReadOnly));
}

#[test]
fn distinct_stable_errors_without_forwarding_helper_text() {
    for (code, issue) in [
        (126, Issue::Cancelled),
        (127, Issue::Denied),
        (2, Issue::Unsupported),
        (4, Issue::Changed),
        (5, Issue::Denied),
        (1, Issue::Unverified),
    ] {
        assert_eq!(
            authorization(PkexecError::from_exit(code, "sensitive")),
            issue
        );
    }
    assert_eq!(authorization(PkexecError::NotFound), Issue::NoHelper);
}
