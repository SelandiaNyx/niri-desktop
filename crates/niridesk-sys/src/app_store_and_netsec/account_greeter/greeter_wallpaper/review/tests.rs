//! User-side receipt checks. The "administrator" is a local fixture
//! replacing one bitmap. No real helpers or authentication prompts.

use super::*;
use crate::fs_safe::transaction::Directory;
use niridesk_config::greeter::Size;
use std::{
    fs,
    os::unix::fs::DirBuilderExt,
    sync::{Arc, atomic::AtomicBool},
};

struct Temp(PathBuf);
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn fixture() -> (Temp, Context) {
    let root = Temp(std::env::temp_dir().join(proof::new_nonce().unwrap()));
    fs::DirBuilder::new().mode(0o700).create(&root.0).unwrap();
    let dir = Directory::open(&root.0, effective_uid()).unwrap();
    dir.child("etc".as_ref(), true, false).unwrap();
    dir.child("state".as_ref(), true, true).unwrap();
    let context = Context {
        state: root.0.join("state"),
        etc: root.0.join("etc"),
        uid: effective_uid(),
        gid: rustix::process::getegid().as_raw(),
    };
    (root, context)
}

fn sample(n: u8) -> Bitmap {
    Bitmap::from_pixels(Size::new(1, 1).unwrap(), &[n, 2, 3], 3, 3).unwrap()
}

fn review(c: &Context, n: Option<u8>) -> Result<Review, Issue> {
    Review::new(c.clone(), n.map(sample), None)
}

fn applied(c: &Context, desired: Option<Bitmap>) -> Result<String, Issue> {
    let file = c.current()?;
    let target = c.public()?.child(bg::DIR.as_ref(), true, false).unwrap();
    let installed = target
        .lock()
        .unwrap()
        .replace(
            bg::NAME.as_ref(),
            bg::LIMIT,
            file.as_ref(),
            desired.as_ref().map(|b| (b.bytes(), 0o644)),
            |_| Ok(()),
        )
        .unwrap();
    Ok(bg::version(installed.as_ref()))
}

#[tokio::test]
async fn greeter_policy_private_records_survive_reload_then_allow_one_undo() {
    let (_tmp, scope) = fixture();
    let save = review(&scope, Some(7)).unwrap();
    assert!(save.before().is_none());
    assert_eq!(save.after().unwrap().rgb(), [7, 2, 3]);
    assert!(!save.is_undo());
    save.submit(|_, b, _| async { applied(&scope, b) })
        .await
        .unwrap();
    assert!(matches!(review(&scope, Some(7)), Err(Issue::Unchanged)));
    let restore = review(&scope, None).unwrap();
    assert!(restore.is_undo() && restore.after().is_none());
    let update = review(&scope, Some(9)).unwrap();
    update
        .submit(|_, b, _| async { applied(&scope, b) })
        .await
        .unwrap();
    assert_eq!(
        restore.submit(|_, _, _| async { panic!("stale") }).await,
        Err(Issue::Changed)
    );
    let undo = review(&scope, None).unwrap();
    assert_eq!(undo.before().unwrap().rgb(), [9, 2, 3]);
    assert_eq!(undo.after().unwrap().rgb(), [7, 2, 3]);
    undo.submit(|req, b, _| {
        assert!(b.is_none());
        assert_eq!(req.operation, Operation::Undo);
        async { applied(&scope, Some(sample(7))) }
    })
    .await
    .unwrap();
    assert!(matches!(review(&scope, None), Err(Issue::NoUndo)));
    assert!(review(&scope, Some(4)).is_ok());
}

#[tokio::test]
async fn greeter_policy_cancelled_mismatched_or_ambiguous_changes_do_not_arm_undo() {
    let (_tmp, scope) = fixture();
    let save = review(&scope, Some(8)).unwrap();
    assert_eq!(
        save.apply(Arc::new(AtomicBool::new(false))).await,
        Err(Issue::Cancelled)
    );
    assert_eq!(
        save.submit(|_, _, _| async { Err(Issue::Cancelled) }).await,
        Err(Issue::Cancelled)
    );
    assert!(scope.current().unwrap().is_none());
    assert!(matches!(review(&scope, None), Err(Issue::NoUndo)));
    assert_eq!(
        save.submit(|_, _, _| async { Ok(bg::version(None)) }).await,
        Err(Issue::Unconfirmed)
    );
    assert_eq!(
        save.submit(|_, _, _| async { applied(&scope, Some(sample(99))) })
            .await,
        Err(Issue::Unconfirmed)
    );
    assert!(matches!(review(&scope, None), Err(Issue::Unmanaged)));
    assert!(matches!(review(&scope, Some(7)), Err(Issue::Unmanaged)));
}

#[tokio::test]
async fn greeter_policy_directory_swap_and_other_greeter_images_stop_authorization() {
    let (_tmp, scope) = fixture();
    let save = review(&scope, Some(8)).unwrap();
    fs::rename(&scope.state, scope.state.with_extension("old")).unwrap();
    fs::create_dir(&scope.state).unwrap();
    assert_eq!(
        save.submit(|_, _, _| async { panic!("directory changed") })
            .await,
        Err(Issue::Changed)
    );
    let save = review(&scope, Some(8)).unwrap();
    fs::create_dir(scope.etc.join(bg::DIR)).unwrap();
    fs::write(scope.etc.join(bg::DIR).join("background.jpg"), b"manual").unwrap();
    assert_eq!(
        save.submit(|_, _, _| async { panic!("conflict") }).await,
        Err(Issue::OtherImage)
    );
    assert!(scope.current().unwrap().is_none());
}

#[tokio::test]
async fn greeter_policy_fresh_state_is_created_only_on_confirm_and_kept_pinned() {
    let (_tmp, mut scope) = fixture();
    scope.state.push("app");
    scope.state.push("niridesk");
    let save = review(&scope, Some(7)).unwrap();
    assert!(!scope.state.exists());
    let state = scope.state.clone();
    let result = save
        .submit(|_, _, witness| async move {
            assert!(witness.verify());
            let dir = state.join(bg::VERSION);
            fs::rename(&dir, state.join("moved")).unwrap();
            fs::create_dir(&dir).unwrap();
            assert!(!witness.verify());
            Err(Issue::Changed)
        })
        .await;
    assert_eq!(result, Err(Issue::Changed));
    assert!(scope.current().unwrap().is_none());
}
