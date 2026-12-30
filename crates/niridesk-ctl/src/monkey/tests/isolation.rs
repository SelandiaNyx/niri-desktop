//! Refusal must precede warm-up, including on an older Shell or replaced
//! endpoint. Exercise real framing and peer credentials on isolated sockets.
use super::*;
use crate::monkey::{MonkeyHarnessError, run_monkey_suite};
use niridesk_fs::sockets::SocketWorkspace;

#[tokio::test]
async fn no_warmup_against_normal_legacy_or_wrong_pid_shell() {
    for response in [
        DaemonResponse::ProbeSession {
            pid: std::process::id(),
            ephemeral: false,
        },
        DaemonResponse::ProbeSession {
            pid: std::process::id() + 1,
            ephemeral: true,
        },
        DaemonResponse::Pong {
            pid: std::process::id(),
            protocol_version: PROTOCOL_VERSION,
            timestamp_ns: 0,
        },
        DaemonResponse::Error {
            code: ErrorCode::InvalidArgument,
            message: "older peer".into(),
        },
    ] {
        let work = SocketWorkspace::new().unwrap();
        let path = work.join("test.sock");
        let listener = bind_unix_listener(&path).await.unwrap();
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let (ask, codec) = read_frame::<_, RpcRequestEnvelope>(&mut stream)
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(
                ask.request,
                DaemonRequest::MonkeyProbe(MonkeyAction::ProbeSession)
            ));
            write_frame(
                &mut stream,
                codec,
                &RpcResponseEnvelope {
                    request_id: ask.request_id,
                    response,
                },
            )
            .await
            .unwrap();
            let mut buf = [0; 1];
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(2), stream.read(&mut buf))
                    .await
                    .unwrap()
                    .unwrap(),
                0
            );
        });
        let mut config = test_config(&path);
        config.warmup_ops = 100;
        assert!(matches!(
            run_monkey_suite(config).await,
            Err(MonkeyHarnessError::Isolation)
        ));
        task.await.unwrap();
    }
}
