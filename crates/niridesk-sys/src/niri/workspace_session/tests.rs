//! Synthetic Niri sockets with two displays sharing workspace index one.
//! Prove ID targeting, review invalidation, lost replies and silent no-ops
//! without a real compositor, user session or environment mutation.

use super::*;
use crate::fs_safe::sockets::SocketWorkspace;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
};

struct Peer {
    dir: SocketWorkspace,
    worker: tokio::task::JoinHandle<()>,
}

fn items(name: Option<&str>, id: u64) -> Value {
    json!({"Ok":{"Workspaces":[
        {"id":4,"idx":1,"name":"Other","output":"first","is_focused":true},
        {"id":id,"idx":1,"name":name,"output":"second"}
    ]}})
}

type Step = (Value, Option<Value>);
fn list(name: Option<&str>, id: u64) -> Step {
    (json!("Workspaces"), Some(items(name, id)))
}
fn rename(ack: bool) -> Step {
    (
        json!({"Action":{"SetWorkspaceName":{"name":"Work","workspace":{"Id":87}}}}),
        ack.then(|| json!({"Ok":"Handled"})),
    )
}
fn unname() -> Step {
    (
        json!({"Action":{"UnsetWorkspaceName":{"reference":{"Id":87}}}}),
        Some(json!({"Ok":"Handled"})),
    )
}

impl Peer {
    fn new(steps: Vec<Step>) -> Self {
        let dir = SocketWorkspace::new().unwrap();
        let listener = UnixListener::bind(dir.join("peer")).unwrap();
        let worker = tokio::spawn(async move {
            for (request, reply) in steps {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), request);
                if let Some(data) = reply {
                    stream
                        .write_all(format!("{data}\n").as_bytes())
                        .await
                        .unwrap();
                }
            }
        });
        Self { dir, worker }
    }
    async fn review(&self) -> Session {
        let socket = Socket::pin(self.dir.join("peer")).await.unwrap();
        Session::open(socket).await.unwrap()
    }
    async fn finish(self) {
        timeout(REQUEST, self.worker).await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn id_targeting_verifies_effect_without_blind_retries() {
    let before = list(None, 87);
    let after = list(Some("Work"), 87);
    for acknowledged in [true, false] {
        let peer = Peer::new(vec![
            before.clone(),
            before.clone(),
            rename(acknowledged),
            after.clone(),
            after.clone(),
            after.clone(),
            unname(),
            before.clone(),
        ]);
        let session = peer.review().await;
        assert!(matches!(
            session.change(87, Some("oTHER".into())),
            Err(Issue::Duplicate)
        ));
        assert!(matches!(
            session.change(87, Some("test\n".into())),
            Err(Issue::Invalid)
        ));
        let result = session
            .change(87, Some("Work".into()))
            .unwrap()
            .apply()
            .await
            .unwrap();
        assert!(!result.disappeared);
        assert_eq!(result.acknowledged, acknowledged);
        let undo = result.session.refresh().await.unwrap().undo().unwrap();
        assert_eq!(undo.target().unwrap().id, 87);
        assert!(undo.desired().is_none());
        let reversed = undo.apply().await.unwrap();
        assert!(reversed.session.undo().is_none());
        peer.finish().await;
    }

    // Handled but no change, as with a name taken after validation.
    let mut script = vec![before.clone(), before.clone(), rename(true)];
    script.extend(vec![before.clone(); 5]);
    let peer = Peer::new(script);
    assert!(matches!(
        peer.review()
            .await
            .change(87, Some("Work".into()))
            .unwrap()
            .apply()
            .await,
        Err(Issue::Unverified)
    ));
    peer.finish().await;

    let peer = Peer::new(vec![before.clone(), list(None, 88)]);
    assert!(matches!(
        peer.review()
            .await
            .change(87, Some("Work".into()))
            .unwrap()
            .apply()
            .await,
        Err(Issue::Changed)
    ));
    peer.finish().await;

    let peer = Peer::new(vec![after.clone(), after, unname(), list(None, 90)]);
    let cleared = peer
        .review()
        .await
        .change(87, None)
        .unwrap()
        .apply()
        .await
        .unwrap();
    assert!(cleared.disappeared);
    assert!(cleared.session.undo().is_none());
    peer.finish().await;

    let peer = Peer::new(vec![before]);
    let selected = peer.review().await.change(87, Some("Work".into())).unwrap();
    let path = peer.dir.join("peer");
    std::fs::remove_file(&path).unwrap();
    let foreign = UnixListener::bind(path).unwrap();
    assert!(matches!(selected.apply().await, Err(Issue::Changed)));
    assert!(
        timeout(Duration::from_millis(25), foreign.accept())
            .await
            .is_err()
    );
    peer.finish().await;
}
