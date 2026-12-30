//! Synthetic scheduler records. Deliberately include unsolicited document
//! titles and private server diagnostics. Only the allowed identity and
//! operational fields may survive decoding.

use super::super::wire::*;

pub(super) const FIRST: &str = "Office_Laser-1";
pub(super) const SECOND: &str = "Other_Queue";
pub(super) const USER: &str = "alice";
pub(super) const ACTOR: u32 = 1001;
pub(super) const FIRST_ID: &str = "urn:uuid:92c3ba40-1111-4222-8111-555555555555";
pub(super) const SECOND_ID: &str = "urn:uuid:82c3ba40-2222-4333-8222-666666666666";
pub(super) const JOB_ID: &str = "urn:uuid:25c3ba40-3333-4444-8333-777777777777";

pub(super) fn field(bytes: &mut Vec<u8>, tag: u8, name: &str, value: &[u8]) {
    bytes.push(tag);
    for data in [name.as_bytes(), value] {
        bytes.extend_from_slice(&u16::try_from(data.len()).unwrap().to_be_bytes());
        bytes.extend_from_slice(data);
    }
}

pub(super) fn start(id: u32, status: u16) -> Vec<u8> {
    let mut out = vec![2, 0];
    out.extend_from_slice(&status.to_be_bytes());
    out.extend_from_slice(&id.to_be_bytes());
    out.push(1);
    field(&mut out, CHARSET, "attributes-charset", b"utf-8");
    field(&mut out, LANGUAGE, "attributes-natural-language", b"en-US");
    field(&mut out, 0x41, "status-message", b"private diagnostic");
    out
}

#[derive(Clone)]
pub(super) struct Printer {
    pub number: u32,
    pub name: &'static str,
    pub uuid: &'static str,
    pub uri: Option<&'static str>,
    pub flags: u32,
    pub temp: bool,
    pub revision: u32,
    pub changed: u32,
    pub state: u32,
    pub reason: &'static str,
    pub accepting: bool,
    pub queued: Option<u32>,
    pub marker: i32,
}

impl Printer {
    pub fn new(name: &'static str, uuid: &'static str) -> Self {
        Self {
            name,
            number: if name == FIRST { 1 } else { 2 },
            uuid,
            uri: None,
            flags: 0x0008,
            temp: false,
            revision: 2201,
            changed: 2301,
            state: 3,
            reason: "none",
            accepting: true,
            queued: Some(0),
            marker: 75,
        }
    }
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.push(4);
        field(out, NAME, "printer-name", self.name.as_bytes());
        field(out, URI, "printer-uuid", self.uuid.as_bytes());
        field(out, INTEGER, "printer-id", &self.number.to_be_bytes());
        let uri = format!("ipp://localhost:631/printers/{}", self.name);
        field(
            out,
            URI,
            "printer-uri-supported",
            self.uri.unwrap_or(&uri).as_bytes(),
        );
        field(out, ENUM, "printer-type", &self.flags.to_be_bytes());
        field(out, BOOLEAN, "printer-is-temporary", &[self.temp.into()]);
        field(
            out,
            INTEGER,
            "printer-config-change-time",
            &self.revision.to_be_bytes(),
        );
        field(
            out,
            INTEGER,
            "printer-state-change-time",
            &self.changed.to_be_bytes(),
        );
        field(out, ENUM, "printer-state", &self.state.to_be_bytes());
        field(
            out,
            KEYWORD,
            "printer-state-reasons",
            self.reason.as_bytes(),
        );
        field(
            out,
            BOOLEAN,
            "printer-is-accepting-jobs",
            &[self.accepting.into()],
        );
        if let Some(queued) = self.queued {
            field(out, INTEGER, "queued-job-count", &queued.to_be_bytes());
        }
        field(out, INTEGER, "marker-levels", &self.marker.to_be_bytes());
        field(out, INTEGER, "", &(-1_i32).to_be_bytes());
        field(out, URI, "device-uri", b"ipp://unrequested/hidden");
    }
}

#[derive(Clone)]
pub(super) struct Work {
    pub id: u32,
    pub uuid: &'static str,
    pub owner: &'static str,
    pub state: u32,
    pub created: u32,
    pub uri: Option<&'static str>,
    pub printer: &'static str,
}

impl Default for Work {
    fn default() -> Self {
        Self {
            id: 41,
            uuid: JOB_ID,
            owner: USER,
            state: 4,
            created: 2233,
            uri: None,
            printer: FIRST,
        }
    }
}

impl Work {
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.push(2);
        field(out, INTEGER, "job-id", &self.id.to_be_bytes());
        field(out, URI, "job-uuid", self.uuid.as_bytes());
        let uri = format!("ipp://localhost:631/jobs/{}", self.id);
        field(out, URI, "job-uri", self.uri.unwrap_or(&uri).as_bytes());
        field(
            out,
            URI,
            "job-printer-uri",
            format!("ipp://localhost/printers/{}", self.printer).as_bytes(),
        );
        field(
            out,
            NAME,
            "job-originating-user-name",
            self.owner.as_bytes(),
        );
        field(out, ENUM, "job-state", &self.state.to_be_bytes());
        field(
            out,
            INTEGER,
            "time-at-creation",
            &self.created.to_be_bytes(),
        );
        field(out, NAME, "job-name", b"unrequested private document");
    }
}

#[derive(Clone, Copy)]
pub(super) enum Fault {
    Denied,
    Unchanged,
    Vanish,
    WrongId,
    Truncated,
    Redirect,
    Oversized,
    NoReply,
}

pub(super) struct Model {
    pub printers: Vec<Printer>,
    pub default: Option<&'static str>,
    pub jobs: Vec<Work>,
    pub log: Vec<(u16, String)>,
    pub fault: Option<(u16, Fault)>,
}

impl Default for Model {
    fn default() -> Self {
        Self {
            printers: vec![
                Printer::new(FIRST, FIRST_ID),
                Printer::new(SECOND, SECOND_ID),
            ],
            default: Some(FIRST),
            jobs: vec![],
            log: vec![],
            fault: None,
        }
    }
}

impl Model {
    pub fn changes(&self) -> Vec<u16> {
        self.log
            .iter()
            .map(|(op, _)| *op)
            .filter(|op| matches!(op, 8 | 16 | 17 | 0x400a))
            .collect()
    }
    pub fn response(&mut self, op: u16, id: u32, user: &str, target: &str) -> Vec<u8> {
        self.log.push((op, user.into()));
        let fault = self
            .fault
            .filter(|(code, _)| *code == op)
            .map(|(_, flag)| flag);
        let mut out = start(id, 0);
        if matches!(fault, Some(Fault::Denied)) {
            out = start(id, 0x0403);
        } else {
            match op {
                0x4001 => {
                    if let Some(p) = self.printers.iter().find(|p| Some(p.name) == self.default) {
                        p.encode(&mut out);
                    } else {
                        out = start(id, 0x0406);
                    }
                }
                0x4002 => {
                    for p in &self.printers {
                        p.encode(&mut out);
                    }
                }
                0x000a => {
                    for job in &self.jobs {
                        job.encode(&mut out);
                    }
                }
                0x0009 => {
                    if let Some(job) = self
                        .jobs
                        .iter()
                        .find(|j| target == format!("ipp://localhost/jobs/{}", j.id))
                    {
                        job.encode(&mut out);
                    } else {
                        out = start(id, 0x0406);
                    }
                }
                0x0010 | 0x0011 | 0x400a => {
                    assert_eq!(user, "root");
                    let queue = self
                        .printers
                        .iter_mut()
                        .find(|q| target == format!("ipp://localhost/printers/{}", q.name))
                        .unwrap();
                    if !matches!(fault, Some(Fault::Unchanged)) {
                        if op == 0x400a {
                            self.default = Some(queue.name);
                        } else {
                            queue.state = if op == 16 { 5 } else { 3 };
                            queue.reason = if op == 16 { "paused" } else { "none" };
                            queue.changed += 1;
                        }
                    }
                }
                0x0008 => {
                    assert_eq!(user, USER);
                    let job = self
                        .jobs
                        .iter_mut()
                        .find(|j| target == format!("ipp://localhost/jobs/{}", j.id))
                        .unwrap();
                    if !matches!(fault, Some(Fault::Unchanged)) {
                        job.state = 7;
                    }
                    if matches!(fault, Some(Fault::Vanish)) {
                        self.jobs.clear();
                    }
                }
                _ => panic!("unexpected operation"),
            }
        }
        out.push(3);
        match fault {
            Some(Fault::WrongId)=>out[7]^=0x40,
            Some(Fault::Truncated)=>{out.pop();}
            Some(Fault::Redirect)=>return b"HTTP/1.1 307 Redirect\r\nLocation: https://remote/\r\n\r\n".to_vec(),
            Some(Fault::Oversized)=>return b"HTTP/1.1 200 OK\r\nContent-Type: application/ipp\r\nContent-Length: 9999999\r\n\r\n".to_vec(),
            Some(Fault::NoReply)=>return vec![],
            _=>{}
        }
        let mut response=format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/ipp\r\nConnection: close\r\n\r\n",out.len()).into_bytes();
        response.extend_from_slice(&out);
        response
    }
}
