//! Isolated chat-recipient, pagination and replay regression tests.
//! The stores are memory-only. Only the redirect test opens loopback sockets.
//! All credentials and transcripts are synthetic fixtures.

use super::super::*;
use crate::db::StateStore;

fn service() -> AiProfile {
    AiProfile {
        id: "local".into(),
        name: "Local".into(),
        settings: AiConnectionSettings::default(),
    }
}

#[test]
fn endpoint_or_profile_change_never_forwards_or_appends_old_history() {
    let db = StateStore::open_in_memory().unwrap();
    let mgr = AiSessionManager::new(&db);
    let profile = service();
    let (id, _) = mgr
        .prepare_send(&profile, None, "private", "system")
        .unwrap();
    mgr.record_assistant_reply(&id, "response").unwrap();
    let mut edited = profile.clone();
    edited.settings.endpoint = "https://example.org/v1".into();
    assert!(
        mgr.prepare_send(&edited, Some(&id), "new", "system")
            .is_err()
    );
    edited = profile.clone();
    edited.id = "different-profile".into();
    assert!(
        mgr.prepare_send(&edited, Some(&id), "new", "system")
            .is_err()
    );
    assert_eq!(db.list_ai_messages(&id).unwrap().len(), 2);

    edited = profile;
    edited.settings.api_key = Some("synthetic".into());
    edited.settings.model = "another".into();
    let (_, context) = mgr
        .prepare_send(&edited, Some(&id), "second", "system")
        .unwrap();
    assert_eq!(context.last().unwrap().content, "second");
    assert!(context.iter().any(|m| m.content == "private"));
    mgr.prepare_send(&edited, Some(&id), "second", "system")
        .unwrap();
    assert_eq!(db.list_ai_messages(&id).unwrap().len(), 3);
}

#[test]
fn imported_conversation_is_readable_but_cannot_be_adopted_by_a_new_endpoint() {
    let db = StateStore::open_in_memory().unwrap();
    let mgr = AiSessionManager::new(&db);
    let profile = service();
    let mut legacy = mgr.create_conversation(&profile, "new").unwrap();
    legacy.id = "legacy".into();
    db.upsert_ai_conversation(&legacy).unwrap();
    mgr.record_user_prompt(&legacy.id, "imported").unwrap();
    assert!(!mgr.can_continue(&legacy.id, &profile).unwrap());
    assert!(
        mgr.prepare_send(&profile, Some(&legacy.id), "new", "system")
            .is_err()
    );
    assert_eq!(
        db.transcript("legacy", None).unwrap().messages[0].content,
        "imported"
    );
    assert!(db.create_bound_conversation(&legacy, "other").is_err());
    assert!(mgr.delete_conversation(&legacy.id).unwrap());
    assert!(
        mgr.prepare_send(&profile, Some(&legacy.id), "new", "system")
            .is_err()
    );
}

#[test]
fn long_transcript_pages_are_disjoint_and_never_omit_the_question() {
    let db = StateStore::open_in_memory().unwrap();
    let mgr = AiSessionManager::new(&db);
    let profile = service();
    let conversation = mgr.create_conversation(&profile, "history").unwrap();
    let id = &conversation.id;
    for i in 0..210 {
        mgr.record_user_prompt(id, &format!("line-{i}")).unwrap();
    }
    let (_, context) = mgr
        .prepare_send(&profile, Some(id), "last question", "system")
        .unwrap();
    assert_eq!(context.last().unwrap().content, "last question");
    assert!(context.len() <= 97);
    let mut found = Vec::new();
    let mut cursor = None;
    loop {
        let page = db.transcript(id, cursor).unwrap();
        assert!(page.messages.windows(2).all(|pair| pair[0].id < pair[1].id));
        found.extend(page.messages.iter().map(|msg| msg.id));
        if !page.has_older {
            break;
        }
        cursor = Some(page.messages[0].id);
    }
    found.sort_unstable();
    found.dedup();
    assert_eq!(found.len(), 211);

    let large = "x".repeat(512 * 1024);
    for _ in 0..3 {
        mgr.record_assistant_reply(id, &large).unwrap();
    }
    let page = db.transcript(id, None).unwrap();
    assert!(page.has_older);
    assert_eq!(page.messages.len(), 2);
}

#[tokio::test]
async fn a_307_between_two_local_services_cannot_replay_a_chat_post() {
    use std::time::Duration;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let first = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let second = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/chat/completions", first.local_addr().unwrap());
    let other = second.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = first.accept().await.unwrap();
        let mut buf = [0_u8; 2048];
        assert!(stream.read(&mut buf).await.unwrap() > 0);
        let reply = format!(
            "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{other}/chat\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(reply.as_bytes()).await.unwrap();
    });
    let client = super::super::security::build_ai_http_client(true).unwrap();
    let reply = tokio::time::timeout(
        Duration::from_secs(2),
        client.post(url).body("private test conversation").send(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(reply.status(), 307);
    assert!(
        tokio::time::timeout(Duration::from_millis(30), second.accept())
            .await
            .is_err()
    );
    server.await.unwrap();
}
