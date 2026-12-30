//! Private socketpair tests. No GTK initialization, display or running
//! compositor is required to test a silent, closed or malformed channel.
use super::*;

#[tokio::test]
async fn only_one_explicit_keep_during_confirmation_is_accepted() {
    for choice in [Some(KEEP), Some(CANCEL), Some(99), None] {
        let (mut a, mut b) = UnixStream::pair().unwrap();
        let ui = async move {
            assert!(matches!(
                read::<_, Message>(&mut b, REPLY_LIMIT).await,
                Ok(Message::Ready)
            ));
            if let Some(value) = choice {
                b.write_u8(value).await.unwrap();
            }
        };
        let (result, ()) = tokio::join!(vote(&mut a, Duration::from_secs(1)), ui);
        assert_eq!(result, choice == Some(KEEP));
    }
}

#[tokio::test]
async fn timeout_reverts_even_if_parent_is_alive_and_keeps_socket_open() {
    let (mut a, mut b) = UnixStream::pair().unwrap();
    let test = async {
        let ui = async {
            assert!(matches!(
                read::<_, Message>(&mut b, REPLY_LIMIT).await,
                Ok(Message::Ready)
            ));
            tokio::time::sleep(Duration::from_millis(80)).await;
            b.write_u8(KEEP).await.unwrap();
        };
        let (kept, ()) = tokio::join!(vote(&mut a, Duration::from_millis(20)), ui);
        assert!(!kept);
    };
    timeout(Duration::from_secs(2), test).await.unwrap();
}

#[tokio::test]
async fn no_early_confirmation_and_frame_lengths_are_bounded_before_allocation() {
    let (mut a, mut b) = UnixStream::pair().unwrap();
    b.write_u8(KEEP).await.unwrap();
    a.readable().await.unwrap();
    assert!(!vote(&mut a, Duration::from_secs(1)).await);
    for len in [0, u32::MAX, INPUT_LIMIT as u32 + 1] {
        b.write_u32(len).await.unwrap();
        assert!(matches!(
            read::<_, PreviewRequest>(&mut a, INPUT_LIMIT).await,
            Err(Error::GuardLost)
        ));
    }
    assert_eq!(
        send(&mut a, &PreviewRequest::Undo { revision: [0; 32] }, 1).await,
        Err(Error::Invalid)
    );
}

#[test]
fn unversioned_undo_is_never_accepted() {
    assert!(serde_json::from_str::<PreviewRequest>("\"Undo\"").is_err());
    let revision = [7u8; 32];
    let request = PreviewRequest::Undo { revision };
    let bytes = serde_json::to_vec(&request).unwrap();
    assert!(matches!(serde_json::from_slice::<PreviewRequest>(&bytes),
        Ok(PreviewRequest::Undo{revision:seen}) if seen==revision));
}

// Real monotonic time, using only two socketpairs. The client must be able
// to keep a change in the last second. A delayed main loop gets no grace
// period and cannot convert an automatic rollback to an accepted vote.
#[tokio::test]
async fn last_second_is_open_but_a_late_click_cannot_keep() {
    async fn trial(delay: Duration) -> bool {
        let (mut guard, mut ui) = UnixStream::pair().unwrap();
        let click = async {
            assert!(matches!(
                read::<_, Message>(&mut ui, REPLY_LIMIT).await,
                Ok(Message::Ready)
            ));
            tokio::time::sleep(delay).await;
            ui.write_u8(KEEP).await.unwrap();
        };
        let (result, ()) = tokio::join!(vote(&mut guard, CONFIRM_TIME), click);
        result
    }
    assert_eq!(CONFIRM_TIME, Duration::from_secs(10));
    let (on_time, late) = tokio::join!(
        trial(Duration::from_millis(9020)),
        trial(Duration::from_millis(10050))
    );
    assert!(on_time);
    assert!(!late);
}
