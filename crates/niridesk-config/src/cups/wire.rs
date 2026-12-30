//! Fixed RFC 8010/8011 operation attributes and CUPS 2.x extensions.
//! The destination is always synthetic localhost, used only by the local
//! Unix socket. Never request all attributes or document metadata.

use super::{Issue, QueueAction, Result};

pub(super) const INTEGER: u8 = 0x21;
pub(super) const BOOLEAN: u8 = 0x22;
pub(super) const ENUM: u8 = 0x23;
pub(super) const NAME: u8 = 0x42;
pub(super) const KEYWORD: u8 = 0x44;
pub(super) const URI: u8 = 0x45;
pub(super) const CHARSET: u8 = 0x47;
pub(super) const LANGUAGE: u8 = 0x48;

// CUPS_PRINTER_CLASS, REMOTE, IMPLICIT, DISCOVERED. A queue configured
// on this host can use a networked printer. Its device URI is private and
// irrelevant here: no operation ever visits that printer directly.
pub(super) const EXCLUDED: u32 = 0x0001 | 0x0002 | 0x10000 | 0x1000000;
pub(super) const MAX_RECORDS: usize = 128;
const KEYS: &[&str] = &[
    "printer-name",
    "printer-uuid",
    "printer-id",
    "printer-uri-supported",
    "printer-type",
    "printer-is-temporary",
];
const QUEUES: &[&str] = &[
    "printer-name",
    "printer-uuid",
    "printer-id",
    "printer-uri-supported",
    "printer-type",
    "printer-is-temporary",
    "printer-config-change-time",
    "printer-state-change-time",
    "printer-state",
    "printer-state-reasons",
    "printer-is-accepting-jobs",
    "queued-job-count",
    "marker-levels",
];
const JOBS: &[&str] = &[
    "job-id",
    "job-uuid",
    "job-uri",
    "job-printer-uri",
    "job-originating-user-name",
    "job-state",
    "time-at-creation",
];

#[derive(Clone, Copy)]
pub(super) enum Call<'a> {
    Queues,
    Default,
    Jobs,
    Job(u32),
    Cancel(u32),
    Admin(QueueAction, &'a str),
}

impl Call<'_> {
    pub(super) fn path(self) -> &'static str {
        match self {
            Self::Admin(..) => "/admin/",
            Self::Job(_) | Self::Cancel(_) => "/jobs/",
            _ => "/",
        }
    }
    pub(super) fn change(self) -> bool {
        matches!(self, Self::Admin(..) | Self::Cancel(_))
    }
    pub(super) fn attributes(self) -> &'static [&'static str] {
        match self {
            Self::Queues => QUEUES,
            Self::Default => KEYS,
            Self::Job(_) | Self::Jobs => JOBS,
            _ => &[],
        }
    }
    pub(super) fn group(self) -> u8 {
        match self {
            Self::Job(_) | Self::Jobs | Self::Cancel(_) => 0x02,
            _ => 0x04,
        }
    }
    fn operation(self) -> u16 {
        match self {
            Self::Queues => 0x4002,
            Self::Default => 0x4001,
            Self::Jobs => 0x000a,
            Self::Job(_) => 0x0009,
            Self::Cancel(_) => 0x0008,
            Self::Admin(QueueAction::Pause, _) => 0x0010,
            Self::Admin(QueueAction::Resume, _) => 0x0011,
            Self::Admin(QueueAction::SetDefault, _) => 0x400a,
        }
    }
}

/// Exact equality is important here. Trimming a server-supplied label
/// could silently target a different queue after confirmation.
pub(super) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 127
        && !name.starts_with(['.', '-'])
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

pub(super) fn valid_user(user: &str) -> bool {
    !user.is_empty()
        && user.len() <= 128
        && user
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-' | b'$' | b'@'))
}

fn push(out: &mut Vec<u8>, tag: u8, name: &str, value: &[u8]) -> Result<()> {
    out.push(tag);
    for part in [name.as_bytes(), value] {
        let len = u16::try_from(part.len()).map_err(|_| Issue::Invalid)?;
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(part);
    }
    Ok(())
}

pub(super) fn encode(call: Call<'_>, id: u32, user: &str) -> Result<Vec<u8>> {
    if !(1..=i32::MAX as u32).contains(&id) || !valid_user(user) {
        return Err(Issue::Invalid);
    }
    let mut out = vec![2, 0];
    out.extend_from_slice(&call.operation().to_be_bytes());
    out.extend_from_slice(&id.to_be_bytes());
    out.push(0x01);
    push(&mut out, CHARSET, "attributes-charset", b"utf-8")?;
    push(&mut out, LANGUAGE, "attributes-natural-language", b"en")?;
    // The target URI precedes all optional operation attributes.
    match call {
        Call::Jobs => push(&mut out, URI, "printer-uri", b"ipp://localhost/printers/")?,
        Call::Job(job) | Call::Cancel(job) => {
            if !(1..=i32::MAX as u32).contains(&job) {
                return Err(Issue::Invalid);
            }
            push(
                &mut out,
                URI,
                "job-uri",
                format!("ipp://localhost/jobs/{job}").as_bytes(),
            )?;
        }
        Call::Admin(_, name) => {
            if !valid_name(name) {
                return Err(Issue::Invalid);
            }
            push(
                &mut out,
                URI,
                "printer-uri",
                format!("ipp://localhost/printers/{name}").as_bytes(),
            )?;
        }
        _ => {}
    }
    push(&mut out, NAME, "requesting-user-name", user.as_bytes())?;
    match call {
        Call::Queues => {
            push(&mut out, ENUM, "printer-type", &0_u32.to_be_bytes())?;
            push(&mut out, ENUM, "printer-type-mask", &EXCLUDED.to_be_bytes())?;
        }
        Call::Jobs => {
            push(&mut out, KEYWORD, "which-jobs", b"not-completed")?;
            push(&mut out, BOOLEAN, "my-jobs", &[1])?;
        }
        _ => {}
    }
    if matches!(call, Call::Queues | Call::Jobs) {
        push(
            &mut out,
            INTEGER,
            "limit",
            &((MAX_RECORDS + 1) as u32).to_be_bytes(),
        )?;
    }
    for (index, name) in call.attributes().iter().enumerate() {
        // A multi-valued keyword uses zero-length continuation names.
        push(
            &mut out,
            KEYWORD,
            if index == 0 {
                "requested-attributes"
            } else {
                ""
            },
            name.as_bytes(),
        )?;
    }
    out.push(0x03);
    Ok(out)
}
