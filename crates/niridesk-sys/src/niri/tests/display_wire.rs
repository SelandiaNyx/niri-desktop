//! Pin Niri 26.04 wire spellings independently of the KDL renderer.
//! All requests terminate on a disposable Unix socket. No live outputs are changed.

use super::super::{NiriClient, NiriOutputAction as Action};
use serde_json::json;

#[test]
fn kdl_rotation_and_wire_transforms_have_distinct_spellings() {
    for (kdl, ipc) in [
        ("normal", "Normal"),
        ("90", "90"),
        ("180", "180"),
        ("270", "270"),
        ("flipped", "Flipped"),
        ("flipped-90", "Flipped90"),
        ("flipped-180", "Flipped180"),
        ("flipped-270", "Flipped270"),
    ] {
        let action = Action::Transform(kdl.into());
        let request = action.to_wire_json("out");
        assert_eq!(request["Output"]["action"]["Transform"]["transform"], ipc);
        assert!(action.validate().is_ok());
    }
    for invalid in ["", "landscape", "0", "flip-270", "90\n"] {
        assert!(Action::Transform(invalid.into()).validate().is_err());
    }
}

#[tokio::test]
async fn output_action_requires_an_explicit_applied_acknowledgement() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::UnixListener;
    let ws = crate::fs_safe::sockets::SocketWorkspace::new().unwrap();
    let path = ws.path().join("s");
    let server = UnixListener::bind(&path).unwrap();
    let client = NiriClient::new(path);
    for (ok, success) in [
        (json!({"OutputConfigChanged":"Applied"}), true),
        (json!({"OutputConfigChanged":"OutputWasMissing"}), false),
        (json!({"OutputConfigChanged":{"unknown":true}}), false),
        (json!("Handled"), false),
        (json!("Applied"), false),
    ] {
        let serve = async {
            let (stream, _) = server.accept().await.unwrap();
            let mut reader = BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            assert!(line.contains("\"Scale\""));
            let reply = format!("{}\n", json!({"Ok":ok}));
            reader.get_mut().write_all(reply.as_bytes()).await.unwrap();
        };
        let (_, result) = tokio::join!(serve, client.output_action("out", Action::Scale(1.25)));
        assert_eq!(result.is_ok(), success, "{ok} gave {result:?}");
    }
}

#[test]
fn matching_uses_the_full_wire_name_and_never_collides_with_a_connector() {
    use super::super::OutputIdentityMode::AutoEdid;
    use super::mk_output;
    for (serial, expected) in [
        (None, "ACME Pro Unknown"),
        (Some("0000"), "ACME Pro 0000"),
        (Some("N/A"), "ACME Pro N/A"),
        (Some("S 42"), "ACME Pro S 42"),
    ] {
        let a = mk_output("drm-a", "ACME", "Pro", serial);
        assert_eq!(a.resolve_kdl_selector(&[&a], AutoEdid).selector, expected);
        let b = mk_output(expected, "Other", "Panel", None);
        assert_eq!(
            a.resolve_kdl_selector(&[&a, &b], AutoEdid).selector,
            "drm-a"
        );
    }
    for field in ["ACME\n", "厂\u{2068}商", " ACME ", "a\u{85}b"] {
        let a = mk_output("drm-a", field, "Pro", Some("S"));
        assert!(!a.resolve_kdl_selector(&[&a], AutoEdid).uses_edid);
    }
}
