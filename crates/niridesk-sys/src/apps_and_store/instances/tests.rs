//! The fixture owns one short-lived process and a private compositor socket.
//! No actions on real windows, no global environment overrides, no invocation of the UI.

use super::super::parse_desktop_entry_str;
use super::*;
use crate::niri::NiriWindow;
use serde_json::{Value, json};
use std::{
    path::Path,
    process::{Child, Command, Stdio},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
};

struct Fixture(Child, DesktopAppEntry);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn app(id: &str, executable: &str) -> DesktopAppEntry {
    let ini = format!(
        "[Desktop Entry]\nName=Sample\nType=Application\nExec={executable}\nStartupWMClass=Reader\n"
    );
    parse_desktop_entry_str(id, Path::new(id), &ini).unwrap()
}

impl Fixture {
    fn new() -> Self {
        let child = Command::new("/usr/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        Self(child, app("sample.desktop", "/usr/bin/sleep"))
    }

    fn window(&self, id: u64, alias: &str) -> NiriWindow {
        serde_json::from_value(json!({
            "id":id, "app_id":alias,"pid": self.0.id(),"title":"one\n\u{202e}two"
        }))
        .unwrap()
    }

    fn key(&self) -> Key {
        self.resolve(&[self.window(9, "sample")])
            .windows
            .pop()
            .unwrap()
            .key
    }

    fn resolve(&self, windows: &[NiriWindow]) -> AppWindows {
        matching::resolve(&self.1, std::slice::from_ref(&self.1), windows).unwrap()
    }
}

#[test]
fn legitimate_windows_share_a_process_but_have_individual_actions() {
    let f = Fixture::new();
    let mut second = f.window(9, "reader");
    second.is_focused = true;
    let live = f.resolve(&[
        f.window(5, "SAMPLE.desktop"),
        second,
        f.window(11, "sample-copy"),
    ]);
    assert_eq!(live.unverified, 0);
    let [current, other] = &live.windows[..] else {
        panic!("expected two windows")
    };
    assert_eq!((current.id(), other.id()), (9, 5));
    assert_eq!(current.pid(), f.0.id() as i32);
    assert!(!current.title().contains(['\n', '\u{202e}']));
    assert!(current.focused() && !other.focused());
    assert_eq!(current.pid(), other.pid());
    assert_ne!(current.key, other.key);
}

#[test]
fn a_title_alias_or_matching_process_name_alone_never_grants_control() {
    let mut f = Fixture::new();
    let mut missing = f.window(1, "sample");
    missing.pid = None;
    let mut wrong = f.window(2, "SAMPLE");
    wrong.pid = Some(std::process::id() as i32);
    let mut title = f.window(3, "other");
    title.title = Some("Reader".into());
    let live = f.resolve(&[missing, wrong, title]);
    assert!(live.windows.is_empty());
    assert_eq!(live.unverified, 2);
    f.1 = app("sample.desktop", "/usr/bin/true");
    assert_eq!(f.resolve(&[f.window(4, "Reader")]).unverified, 1);
    f.1 = app("sample.desktop", "/usr/bin/sleep");
    f.1.terminal = true;
    assert_eq!(f.resolve(&[f.window(4, "sample")]).unverified, 1);
}

#[test]
fn collisions_changed_entries_and_duplicate_windows_fail_closed() {
    let f = Fixture::new();
    let catalog = [f.1.clone(), app("other.desktop", "/usr/bin/sleep")];
    let win = f.window(9, "ReAdEr");
    let matched =
        matching::resolve(&f.1, &catalog, &[win.clone(), f.window(10, "sample")]).unwrap();
    assert_eq!((matched.windows.len(), matched.unverified), (1, 1));
    assert!(matches!(
        matching::resolve(&f.1, &catalog[1..], &[]),
        Err(WindowError::Changed)
    ));
    assert!(matches!(
        matching::resolve(&f.1, &catalog, &[win, f.window(9, "other")]),
        Err(WindowError::Changed)
    ));
}

#[test]
fn untrusted_window_list_has_a_bounded_control_count() {
    let f = Fixture::new();
    let selected = f.resolve(
        &(1..=150)
            .map(|id| f.window(id, "Reader"))
            .collect::<Vec<_>>(),
    );
    assert_eq!((selected.windows.len(), selected.unverified), (128, 22));
}

async fn exercise(
    key: &Key,
    action: WindowAction,
    messages: Vec<(Value, Option<Value>)>,
) -> Result<WindowResult, WindowError> {
    let ws = crate::fs_safe::sockets::SocketWorkspace::new().unwrap();
    let path = ws.path().join("s");
    let server = UnixListener::bind(&path).unwrap();
    let client = NiriClient::new(path);
    let serve = async {
        for (request, ok) in messages {
            let (stream, _) = server.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), request);
            // A missing reply models a disconnect after delivery.
            if let Some(reply) = ok {
                let line = format!("{}\n", json!({"Ok":reply}));
                reader.get_mut().write_all(line.as_bytes()).await.unwrap();
            }
        }
        drop(server);
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        let (_, result) = tokio::join!(serve, actions::dispatch(&client, key, action));
        result
    })
    .await
    .unwrap()
}

fn report(windows: &[NiriWindow]) -> (Value, Option<Value>) {
    (json!("Windows"), Some(json!({"Windows":windows})))
}

fn close() -> Value {
    json!({"Action":{"CloseWindow":{"id":9}}})
}

#[tokio::test]
async fn lost_close_ack_is_reconciled_by_readback_without_resending() {
    let f = Fixture::new();
    let steps = vec![
        report(&[f.window(9, "sample")]),
        (close(), None),
        report(&[f.window(11, "sample")]),
    ];
    assert_eq!(
        exercise(&f.key(), WindowAction::RequestClose, steps)
            .await
            .unwrap(),
        WindowResult::Closed
    );
}

#[tokio::test]
async fn close_with_save_prompt_remains_pending() {
    let f = Fixture::new();
    let before = report(&[f.window(9, "sample")]);
    let mut steps = vec![before.clone(), (close(), Some(json!("Handled")))];
    steps.extend(std::iter::repeat_n(before, 4));
    assert_eq!(
        exercise(&f.key(), WindowAction::RequestClose, steps)
            .await
            .unwrap(),
        WindowResult::Pending
    );
}

#[tokio::test]
async fn focus_requires_the_specific_window_to_be_focused() {
    let f = Fixture::new();
    let mut second = f.window(9, "sample");
    let before = report(std::slice::from_ref(&second));
    second.title = Some("changed while waiting".into());
    second.is_focused = true;
    let steps = vec![
        before.clone(),
        (
            json!({"Action":{"FocusWindow":{"id":9}}}),
            Some(json!("Handled")),
        ),
        before,
        report(&[second]),
    ];
    assert_eq!(
        exercise(&f.key(), WindowAction::Focus, steps)
            .await
            .unwrap(),
        WindowResult::Focused
    );
}

#[tokio::test]
async fn final_read_rejects_window_reuse_or_target_exit() {
    let mut f = Fixture::new();
    let key = f.key();
    for step in [report(&[f.window(9, "other")]), report(&[])] {
        assert!(matches!(
            exercise(&key, WindowAction::RequestClose, vec![step]).await,
            Err(WindowError::Changed)
        ));
    }
    let before = report(&[f.window(9, "sample")]);
    f.0.kill().unwrap();
    f.0.wait().unwrap();
    assert!(matches!(
        exercise(&key, WindowAction::Focus, vec![before]).await,
        Err(WindowError::Process(_))
    ));
}
