//! Framing, privacy and target isolation. These fixtures deliberately
//! contain unsolicited private attributes, redirects and ambiguous IDs.

use super::{
    super::{codec::decode, transport::http, wire::*},
    *,
};
use niridesk_fs::sockets::SocketWorkspace;
use std::{fs, os::unix::fs::symlink};

#[test]
fn ignore_unrequested_values_and_never_accept_truncated_packets() {
    let mut packet = start(7, 0);
    Printer::new(FIRST, FIRST_ID).encode(&mut packet);
    field(&mut packet, NAME, "job-name", b"private document");
    field(&mut packet, URI, "document-uri", b"file:///private");
    packet.push(3);
    let result = decode(&packet, 7, Call::Queues).unwrap();
    let [queue] = result.as_slice() else {
        panic!("queue")
    };
    assert_eq!(queue.lowest_marker(), Some(75));
    for key in ["job-name", "device-uri", "document-uri", "status-message"] {
        assert_eq!(queue.candidates(key).count(), 0);
    }
    for len in 0..packet.len() {
        assert!(decode(&packet[..len], 7, Call::Queues).is_err());
    }
    assert!(decode(&packet, 8, Call::Queues).is_err());
    assert!(decode(&packet, 7, Call::Jobs).is_err());
    packet.push(3);
    assert!(decode(&packet, 7, Call::Queues).is_err());

    let mut missing = start(7, 0x0406);
    assert_eq!(
        decode(&missing, 7, Call::Default).err(),
        Some(Issue::Invalid)
    );
    missing.push(3);
    assert_eq!(
        decode(&missing, 7, Call::Default).err(),
        Some(Issue::NotFound)
    );
}

#[test]
fn malformed_or_ambiguous_fields_cannot_select_a_target() {
    let mut duplicate = start(3, 0);
    Printer::new(FIRST, FIRST_ID).encode(&mut duplicate);
    field(&mut duplicate, NAME, "printer-name", SECOND.as_bytes());
    duplicate.push(3);
    let result = decode(&duplicate, 3, Call::Queues).unwrap();
    assert_eq!(result[0].text("printer-name", NAME), None);
    assert_eq!(result[0].candidates("printer-name").count(), 2);

    for tag in [NAME, 0x34, 0x4a, 0x37, 1, 5] {
        let mut packet = start(3, 0);
        packet.push(4);
        field(&mut packet, tag, "", b"unsolicited");
        packet.push(3);
        assert!(decode(&packet, 3, Call::Queues).is_err());
    }
    let mut packet = start(3, 0);
    packet.push(4);
    field(
        &mut packet,
        INTEGER,
        "marker-levels",
        &(-1_i32).to_be_bytes(),
    );
    for v in [101_i32, 30, 0, 9] {
        field(&mut packet, INTEGER, "", &v.to_be_bytes());
    }
    packet.push(3);
    assert_eq!(
        decode(&packet, 3, Call::Queues).unwrap()[0].lowest_marker(),
        Some(0)
    );
    packet.pop();
    field(&mut packet, KEYWORD, "", b"invalid additional-value tag");
    packet.push(3);
    assert!(decode(&packet, 3, Call::Queues).is_err());

    let mut packet = start(4, 0);
    packet.extend([4; MAX_RECORDS + 2]);
    packet.push(3);
    assert_eq!(
        decode(&packet, 4, Call::Queues).err(),
        Some(Issue::Incomplete)
    );
}

#[test]
fn only_unambiguous_bounded_local_http_can_reach_ipp() {
    assert_eq!(http(b"HTTP/1.1 200 OK\r\n"), Ok(None));
    let success = "HTTP/1.1 200 OK\r\ncontent-type: application/ipp\r\nContent-Length: 42\r\n";
    for header in [
        "Location: ipp://elsewhere/printers/q",
        "Content-Length: 42",
        "Content-Type: application/ipp",
        "Transfer-encoding: chunked",
        "Content-encoding: gzip",
        " Header: folded",
        "X: bad\nvalue",
        "Invalid Header: true",
    ] {
        let data = format!("{success}{header}\r\n\r\n");
        assert_eq!(http(data.as_bytes()), Err(Issue::Invalid));
    }
    let data = format!("{success}\r\n");
    assert_eq!(http(data.as_bytes()), Ok(Some((data.len(), 42))));
    assert_eq!(
        http(b"HTTP/1.1 401 Unauthorized\r\n\r\n"),
        Err(Issue::Denied)
    );
    assert_eq!(
        http(b"HTTP/1.1 200 OK\nX: bad\r\n\r\n"),
        Err(Issue::Invalid)
    );
    assert_eq!(http(&[b'x'; 8192]), Err(Issue::Invalid));
}

#[test]
fn malformed_arguments_are_never_sent_or_promoted_to_admin() {
    for value in [
        "", " bad", "bad ", "-option", "../q", "x@host", "q%2f", "q\r\n", "q?x", "q#2", "q\0",
    ] {
        assert!(encode(Call::Admin(QueueAction::Pause, value), 1, USER).is_err());
    }
    for value in ["", "x\nX: y", "x:y", " a", "a "] {
        assert!(encode(Call::Jobs, 1, value).is_err());
    }
    assert!(encode(Call::Queues, 0, USER).is_err());
    assert!(encode(Call::Cancel(0), 1, USER).is_err());
    assert!(encode(Call::Job(u32::MAX), 1, USER).is_err());
    let token = crate::proof::content("fixture", Some("queue"));
    for action in ["cancel", "job", "print", "set-default", "resume ", "paused"] {
        assert!(Request::parse(&["cups-v1".into(), action.into(), token.clone()]).is_none());
    }
    assert!(Request::parse(&["cups-v1".into(), "pause".into(), FIRST.into()]).is_none());
}

#[test]
fn absent_socket_regular_file_and_symlinks_never_fall_back() {
    let f = Fixture::new();
    let private = SocketWorkspace::new().unwrap();
    let absent = private.join("none.sock");
    assert_eq!(
        Client::fixture(&absent, USER, ACTOR).queues(ACTOR).err(),
        Some(Issue::Unavailable)
    );
    let regular = private.join("file.sock");
    fs::write(&regular, b"no scheduler").unwrap();
    let link = private.join("link.sock");
    symlink(&f.path, &link).unwrap();
    for path in [&regular, &link] {
        assert_eq!(
            Client::fixture(path, USER, ACTOR).queues(ACTOR).err(),
            Some(Issue::Unsafe)
        );
    }
    assert!(f.state().log.is_empty());
}

#[test]
fn a_replaced_endpoint_receives_no_request_bytes() {
    use std::{io::Read, os::unix::net::UnixListener, time::Duration};
    let f = Fixture::new();
    let mut client = f.user();
    let _ = client.queues(ACTOR).unwrap();
    fs::rename(&f.path, f.path.with_file_name("retired.sock")).unwrap();
    let replaced = UnixListener::bind(&f.path).unwrap();
    // Same process credentials alone must not authorize an unreviewed
    // replacement socket. No username or command crosses to that peer.
    assert_eq!(client.call(Call::Cancel(41)).err(), Some(Issue::Changed));
    replaced.set_nonblocking(true).unwrap();
    let (mut stream, _) = replaced.accept().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_millis(150)))
        .unwrap();
    assert_eq!(stream.read(&mut [0; 1]).unwrap(), 0);
}
