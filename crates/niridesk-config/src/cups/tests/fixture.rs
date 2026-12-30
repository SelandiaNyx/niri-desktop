//! A bounded synthetic Unix socket, no system service or user files.
//! Decode outbound requests independently, checking the credential type,
//! operation, target, continuation encoding and exact allowlist.

use super::{
    super::{Catalog, Client, wire::*},
    model::*,
};
use niridesk_fs::sockets::SocketWorkspace;
use std::{
    io::{ErrorKind, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

pub(super) struct Fixture {
    _workspace: SocketWorkspace,
    pub path: PathBuf,
    data: Arc<Mutex<Model>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Fixture {
    pub fn new() -> Self {
        let workspace = SocketWorkspace::new().unwrap();
        let path = workspace.join("test.sock");
        let server = UnixListener::bind(&path).unwrap();
        server.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let exit = stop.clone();
        let data = Arc::new(Mutex::new(Model::default()));
        let model = data.clone();
        let worker = thread::spawn(move || {
            while !exit.load(Ordering::Acquire) {
                match server.accept() {
                    Ok((mut stream, _)) => {
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        stream
                            .set_write_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        let reply = request(&mut stream, &model);
                        let _ = stream.write_all(&reply);
                    }
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1))
                    }
                    Err(error) => panic!("fixture {error:?}"),
                }
            }
        });
        Self {
            _workspace: workspace,
            path,
            data,
            stop,
            worker: Some(worker),
        }
    }
    pub fn state(&self) -> MutexGuard<'_, Model> {
        self.data.lock().unwrap()
    }
    pub fn reset(&self) {
        *self.state() = Model::default();
    }
    pub fn user(&self) -> Client {
        Client::fixture(&self.path, USER, ACTOR)
    }
    pub fn root(&self) -> Client {
        Client::fixture(&self.path, "root", 0)
    }
    pub fn queues(&self) -> Catalog {
        self.user().queues(ACTOR).unwrap()
    }
    pub fn inspect(&self) -> Catalog {
        let mut client = self.user();
        let mut list = client.queues(ACTOR).unwrap();
        client.own_jobs(&mut list);
        list
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let result = self.worker.take().unwrap().join();
        if !thread::panicking() {
            result.unwrap();
        }
    }
}

fn bytes<'a>(frame: &mut &'a [u8]) -> &'a [u8] {
    let len = u16::from_be_bytes(frame[..2].try_into().unwrap()) as usize;
    let (value, rest) = frame[2..].split_at(len);
    *frame = rest;
    value
}

fn request(stream: &mut UnixStream, model: &Mutex<Model>) -> Vec<u8> {
    let mut data = Vec::new();
    let mut scratch = [0_u8; 2048];
    let (header, payload) = loop {
        let n = stream.read(&mut scratch).unwrap();
        assert!(n > 0 && data.len() < 10 * 1024);
        data.extend_from_slice(&scratch[..n]);
        let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") else {
            continue;
        };
        let header = std::str::from_utf8(&data[..end]).unwrap();
        let size = header
            .lines()
            .find_map(|line| line.strip_prefix("Content-Length: "))
            .unwrap()
            .parse::<usize>()
            .unwrap();
        if data.len() >= end + 4 + size {
            break (header, &data[end + 4..]);
        }
    };
    assert_eq!(payload[..2], [2, 0]);
    let op = u16::from_be_bytes(payload[2..4].try_into().unwrap());
    let id = u32::from_be_bytes(payload[4..8].try_into().unwrap());
    assert!(id > 0 && id <= i32::MAX as u32);
    let path = match op {
        16 | 17 | 0x400a => "/admin/",
        8 | 9 => "/jobs/",
        _ => "/",
    };
    let user = header
        .lines()
        .find_map(|line| line.strip_prefix("Authorization: PeerCred "))
        .unwrap();
    assert!(matches!(user, USER | "root"));
    assert_eq!(
        header,
        format!(
            "POST {path} HTTP/1.1\r\nHost: localhost:631\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\nAuthorization: PeerCred {user}\r\nConnection: close",
            payload.len()
        )
    );
    let mut fields = &payload[9..];
    assert_eq!(payload[8], 1);
    let mut target = String::new();
    let mut requested = Vec::new();
    let mut mine = false;
    let mut owner = false;
    let mut typed = false;
    let mut masked = false;
    let mut active = false;
    while fields != [3] {
        let tag = fields[0];
        fields = &fields[1..];
        let name = std::str::from_utf8(bytes(&mut fields)).unwrap();
        let value = bytes(&mut fields);
        if !requested.is_empty() {
            assert_eq!(name, "");
        }
        match (tag, name) {
            (CHARSET, "attributes-charset") => assert_eq!(value, b"utf-8"),
            (LANGUAGE, "attributes-natural-language") => assert_eq!(value, b"en"),
            (URI, "printer-uri" | "job-uri") => target = String::from_utf8(value.into()).unwrap(),
            (NAME, "requesting-user-name") => {
                assert_eq!(value, user.as_bytes());
                owner = true;
            }
            (ENUM, "printer-type") => {
                assert_eq!(value, [0; 4]);
                typed = true;
            }
            (ENUM, "printer-type-mask") => {
                assert_eq!(value, 0x01010003_u32.to_be_bytes());
                masked = true;
            }
            (BOOLEAN, "my-jobs") => {
                assert_eq!(value, [1]);
                mine = true;
            }
            (KEYWORD, "which-jobs") => {
                assert_eq!(value, b"not-completed");
                active = true;
            }
            (INTEGER, "limit") => assert_eq!(value, 129_u32.to_be_bytes()),
            (KEYWORD, "requested-attributes" | "") => {
                assert_eq!(requested.is_empty(), !name.is_empty());
                requested.push(std::str::from_utf8(value).unwrap());
            }
            _ => panic!("unexpected field"),
        }
    }
    assert!(owner);
    if op == 0x4002 {
        assert!(typed && masked);
    }
    if op == 10 {
        assert!(mine && active);
        assert_eq!(target, "ipp://localhost/printers/");
    }
    if matches!(op, 8..=10) {
        assert_ne!(user, "root");
    }
    if matches!(op, 9 | 10 | 0x4001 | 0x4002) {
        assert!(!requested.is_empty());
        assert!(!requested.iter().any(|v| matches!(
            *v,
            "all"
                | "device-uri"
                | "job-name"
                | "job-originating-host-name"
                | "job-password"
                | "document-name"
                | "document-uri"
        )));
        if matches!(op, 9 | 10) {
            assert_eq!(
                requested,
                [
                    "job-id",
                    "job-uuid",
                    "job-uri",
                    "job-printer-uri",
                    "job-originating-user-name",
                    "job-state",
                    "time-at-creation"
                ]
            );
        }
    } else {
        assert!(requested.is_empty());
    }
    model.lock().unwrap().response(op, id, user, &target)
}
