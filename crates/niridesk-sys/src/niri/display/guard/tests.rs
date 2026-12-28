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
        send(&mut a, &PreviewRequest::Undo, 1).await,
        Err(Error::Invalid)
    );
}
