//! Versioned commitments for a single reviewed change. No key material and
//! no file contents in argv. These strings detect stale previews and crossed
//! messages. They never authorize an edit without Polkit and the file policy.

use std::io;

use niridesk_fs::transaction::Snapshot;
use ring::digest::{Context, SHA256};
use ring::rand::{SecureRandom, SystemRandom};

use crate::SystemTarget;

fn hex(bytes: &[u8]) -> String {
    const ALPHABET: &[u8] = b"0123456789abcdef";
    let mut result = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        result.push(ALPHABET[(b >> 4) as usize] as char);
        result.push(ALPHABET[(b & 15) as usize] as char);
    }
    result
}

pub fn is_token(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
}

pub fn new_nonce() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    SystemRandom::new()
        .fill(&mut bytes)
        .map_err(|_| io::Error::other("random source unavailable"))?;
    Ok(hex(&bytes))
}

fn add(ctx: &mut Context, bytes: &[u8]) {
    ctx.update(&(bytes.len() as u64).to_le_bytes());
    ctx.update(bytes);
}

fn start(domain: &str, scope: &str) -> Context {
    let mut ctx = Context::new(&SHA256);
    add(&mut ctx, b"niridesk-config/v1");
    add(&mut ctx, domain.as_bytes());
    add(&mut ctx, scope.as_bytes());
    ctx
}

/// User configuration roots can change between sessions. Bind the journal
/// to its exact path bytes as well as the stable ID, without disclosing either.
pub fn scope_key(id: &str, path: &std::path::Path) -> String {
    let mut ctx = start("scope", id);
    add(&mut ctx, path.as_os_str().as_encoded_bytes());
    hex(ctx.finish().as_ref())
}

pub fn version(scope: &str, image: Option<&Snapshot>) -> String {
    let mut ctx = start("version", scope);
    if let Some(file) = image {
        let s = file.stamp;
        for value in [
            s.dev,
            s.ino,
            s.uid.into(),
            s.gid.into(),
            s.mode.into(),
            s.mtime.0 as u64,
            s.mtime.1 as u64,
            s.ctime.0 as u64,
            s.ctime.1 as u64,
        ] {
            ctx.update(&value.to_le_bytes());
        }
        add(&mut ctx, &file.data);
    }
    hex(ctx.finish().as_ref())
}

pub fn content(scope: &str, text: Option<&str>) -> String {
    content_bytes(scope, text.map(str::as_bytes))
}

/// Bind the exact reviewed data without a lossy binary-to-text conversion.
pub fn content_bytes(scope: &str, bytes: Option<&[u8]>) -> String {
    let mut ctx = start("content", scope);
    // Absence and an empty file must remain distinguishable, including undo.
    if let Some(data) = bytes {
        add(&mut ctx, data);
    }
    hex(ctx.finish().as_ref())
}

pub const READY: &[u8] = b"niridesk-config-v1 ready\n";
pub const COMMIT_PREFIX: &[u8] = b"niridesk-config-v1 submit\n";

/// Only the exact success line is a receipt. In particular exit(0) alone
/// never proves what a pre-existing, older helper installed.
pub fn receipt(installed: &str) -> String {
    format!("niridesk-config-v1 installed {installed}\n")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Save,
    Undo,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub target: SystemTarget,
    pub operation: Operation,
    pub base: String,
    pub desired: String,
    pub nonce: String,
}

impl Request {
    pub fn arguments(&self) -> [String; 6] {
        let op = match self.operation {
            Operation::Save => "save",
            Operation::Undo => "undo",
        };
        [
            "v1".into(),
            op.into(),
            self.target.id().to_owned(),
            self.base.clone(),
            self.desired.clone(),
            self.nonce.clone(),
        ]
    }

    pub fn parse(args: &[String]) -> Option<Self> {
        let [v, op, id, base, desired, nonce] = args else {
            return None;
        };
        if v != "v1" || ![base, desired, nonce].iter().all(|s| is_token(s)) {
            return None;
        }
        let operation = match op.as_str() {
            "save" => Operation::Save,
            "undo" => Operation::Undo,
            _ => return None,
        };
        Some(Self {
            target: SystemTarget::from_id(id)?,
            operation,
            base: base.clone(),
            desired: desired.clone(),
            nonce: nonce.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinct_scope_existence_and_protocol_version() {
        assert_ne!(content("etc.hosts", None), content("etc.hosts", Some("")));
        assert_ne!(
            content("etc.zram_niridesk", Some("")),
            content("etc.zram", Some(""))
        );
        assert_ne!(version("etc.hosts", None), content("etc.hosts", None));
        assert_ne!(
            scope_key("config", "/root/a".as_ref()),
            scope_key("config", "/root/b".as_ref())
        );
        let req = Request {
            target: SystemTarget::Hosts,
            operation: Operation::Undo,
            base: version("etc.hosts", None),
            desired: content("etc.hosts", Some("example")),
            nonce: new_nonce().unwrap(),
        };
        assert_eq!(Request::parse(&req.arguments()), Some(req.clone()));
        for (idx, bad) in [
            (0, "v0"),
            (1, "delete"),
            (2, "etc.zram"),
            (2, "/etc/hosts"),
            (3, "aa"),
            (4, &"Z".repeat(64)),
            (5, ""),
        ] {
            let mut args = req.arguments();
            args[idx] = bad.to_owned();
            assert!(Request::parse(&args).is_none());
        }
        assert!(Request::parse(&req.arguments()[..5]).is_none());
    }
}
