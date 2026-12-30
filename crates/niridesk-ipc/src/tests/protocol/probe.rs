//! Append-only wire identifiers. The read-only session handshake must never
//! decode as an earlier stress action on an older Shell or control client.
use crate::*;

#[test]
fn session_handshake_appends_to_both_codecs() {
    let ask = MonkeyAction::ProbeSession;
    let reply = DaemonResponse::ProbeSession {
        pid: 73,
        ephemeral: true,
    };
    for codec in [WireCodec::Bincode, WireCodec::Json] {
        let bytes = encode_frame_to_vec(codec, &ask).unwrap();
        assert_eq!(
            decode_frame_from_slice::<MonkeyAction>(&bytes).unwrap().0,
            ask
        );
        let answer = encode_frame_to_vec(codec, &reply).unwrap();
        assert_eq!(
            decode_frame_from_slice::<DaemonResponse>(&answer)
                .unwrap()
                .0,
            reply
        );
        if codec == WireCodec::Bincode {
            assert_eq!(&bytes[8..12], &9u32.to_le_bytes());
            assert_eq!(&answer[8..12], &13u32.to_le_bytes());
        }
    }
}
