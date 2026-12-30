//! A private Niri-like peer. Replies use the real JSON envelopes. The tests
//! decide when to acknowledge without applying or to lose an acknowledgement.
//! No process environment edits or compositor socket discovery are involved.

use super::*;
use crate::fs_safe::{atomic_write_bytes_strict, sockets::SocketWorkspace};
use crate::niri::NiriClient;
use crate::niri::display::files::{Paths, Store};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::rc::Rc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;

pub(super) const ROOT: &str = "include optional=true \"conf/display-settings.kdl\"\n";

pub(super) fn config() -> (SocketWorkspace, Paths) {
    let dir = SocketWorkspace::new().unwrap();
    let paths = Paths {
        niri: dir.join("config & '$%\\ niri"),
        state: dir.join("state"),
    };
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&paths.niri)
        .unwrap();
    atomic_write_bytes_strict(&paths.niri.join("config.kdl"), ROOT.as_bytes(), 0o600, true)
        .unwrap();
    (dir, paths)
}

#[derive(Default)]
pub(super) struct Peer {
    pub outputs: Outputs,
    pub calls: Vec<(String, f64)>,
    pub ignore: Option<usize>,
    pub lose_next_snapshot: bool,
    pub next_reload_failure: bool,
    pub next_reload_disconnect: bool,
    pub lost_reply: Option<usize>,
    pub drag_after: Option<usize>,
    pub reset_on_publish: Option<(PathBuf, Option<&'static str>)>,
}

impl Peer {
    fn reply(&mut self, request: Value) -> Option<Value> {
        if request == "Outputs" {
            if std::mem::take(&mut self.lose_next_snapshot) {
                return None;
            }
            if self
                .reset_on_publish
                .as_ref()
                .is_some_and(|(file, expected)| {
                    file.is_file()
                        && expected.is_none_or(|text| fs::read_to_string(file).unwrap() == text)
                })
            {
                self.reset_on_publish = None;
                self.outputs
                    .get_mut("out-a")
                    .unwrap()
                    .logical
                    .as_mut()
                    .unwrap()
                    .scale = 2.0;
            }
            return Some(json!({"Ok":{"Outputs":self.outputs}}));
        }
        let name = request["Output"]["output"].as_str().unwrap();
        let scale = request["Output"]["action"]["Scale"]["scale"]["Specific"]
            .as_f64()
            .unwrap();
        self.calls.push((name.into(), scale));
        let index = Some(self.calls.len());
        if index != self.ignore {
            self.outputs
                .get_mut(name)
                .unwrap()
                .logical
                .as_mut()
                .unwrap()
                .scale = scale;
        }
        if index == self.drag_after {
            self.outputs
                .get_mut("out-b")
                .unwrap()
                .logical
                .as_mut()
                .unwrap()
                .x = 2740;
        }
        if index == self.lost_reply {
            return None;
        }
        Some(json!({"Ok":{"OutputConfigChanged":"Applied"}}))
    }
}

pub(in crate::niri::display) struct Rig {
    pub paths: Paths,
    pub target: PathBuf,
    pub client: NiriClient,
    pub(super) peer: Rc<RefCell<Peer>>,
    server: tokio::task::JoinHandle<()>,
    _dir: SocketWorkspace,
}

// The preview races a reload stream against an output query and may drop
// its losing socket. A cancelled reply must not kill the peer that handles
// subsequent recovery requests. All other fixture I/O errors remain fatal.
fn accepted<T>(result: std::io::Result<T>) -> Option<T> {
    use std::io::ErrorKind::{BrokenPipe, ConnectionAborted, ConnectionReset};
    match result {
        Ok(value) => Some(value),
        Err(error)
            if matches!(
                error.kind(),
                BrokenPipe | ConnectionReset | ConnectionAborted
            ) =>
        {
            None
        }
        Err(error) => panic!("unexpected test transport failure: {error}"),
    }
}

impl Rig {
    pub fn new() -> Self {
        let (dir, paths) = config();
        let target = paths.niri.join("conf/display-settings.kdl");
        let path = dir.join("compositor");
        let listener = UnixListener::bind(&path).unwrap();
        let client = NiriClient::new(path);
        let peer = Rc::new(RefCell::new(Peer::default()));
        peer.borrow_mut().outputs.insert("out-a".into(), sample());
        let state = peer.clone();
        let watched = target.clone();
        let server = tokio::task::spawn_local(async move {
            while let Ok((mut io, _)) = listener.accept().await {
                let mut line = String::new();
                if !matches!(
                    accepted(BufReader::new(&mut io).read_line(&mut line).await),
                    Some(1..)
                ) {
                    continue;
                }
                if line.trim() == "\"EventStream\"" {
                    let initial = fs::read(&watched).ok();
                    if accepted(io.write_all(b"{\"Ok\":\"Handled\"}\n{\"WindowsChanged\":{\"windows\":[]}}\n{\"ConfigLoaded\":{\"failed\":false}}\n").await).is_none() {continue;}
                    if std::mem::take(&mut state.borrow_mut().next_reload_disconnect) {
                        continue;
                    }
                    let failed = std::mem::take(&mut state.borrow_mut().next_reload_failure);
                    let path = watched.clone();
                    tokio::task::spawn_local(async move {
                        // Emit the second event only on actual commit (or
                        // reversal). A failed backup creates no such event.
                        for _ in 0..150 {
                            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                            if fs::read(&path).ok() != initial {
                                let event = json!({"ConfigLoaded":{"failed":failed}});
                                let _ = io.write_all(format!("{event}\n").as_bytes()).await;
                                return;
                            }
                        }
                    });
                    continue;
                }
                let value = state
                    .borrow_mut()
                    .reply(serde_json::from_str(&line).unwrap());
                if let Some(value) = value {
                    let _ = accepted(io.write_all(format!("{value}\n").as_bytes()).await);
                }
            }
        });
        Self {
            paths,
            target,
            client,
            peer,
            server,
            _dir: dir,
        }
    }

    pub fn request(&self, scale: f64) -> PreviewRequest {
        let context = self.context();
        let peer = self.peer.borrow();
        let mut edits = peer
            .outputs
            .values()
            .map(|out| {
                let mut target = context.targets[&out.name];
                target.scale = scale;
                DisplayEdit {
                    observed: out.clone(),
                    target,
                }
            })
            .collect::<Vec<_>>();
        edits.sort_by(|a, b| a.observed.name.cmp(&b.observed.name));
        PreviewRequest::Apply {
            edits,
            revision: context.revision,
        }
    }

    pub fn undo(&self) -> PreviewRequest {
        PreviewRequest::Undo {
            revision: self.context().revision,
        }
    }

    pub fn context(&self) -> DisplayContext {
        Store::open(self.paths.clone(), false)
            .unwrap()
            .context(&self.peer.borrow().outputs)
            .unwrap()
    }

    pub fn scale(&self) -> f64 {
        self.peer.borrow().outputs["out-a"]
            .logical
            .as_ref()
            .unwrap()
            .scale
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.server.abort();
    }
}

pub(in crate::niri::display) async fn run_case(f: impl std::future::Future<Output = ()>) {
    tokio::task::LocalSet::new().run_until(f).await;
}
