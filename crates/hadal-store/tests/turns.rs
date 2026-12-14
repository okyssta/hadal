use hadal_core::store::ConversationStore;
use hadal_store::SqliteStore;
use uuid::Uuid;

#[tokio::test]
async fn turns_are_idempotent_and_interrupt_on_restart() {
    let store = SqliteStore::open_memory().unwrap();
    let session = store.create_session("t", "mock", "m").await.unwrap();

    let first = store
        .enqueue_turn(session.id, "hello", Some("key"))
        .await
        .unwrap();
    let again = store
        .enqueue_turn(session.id, "different text", Some("key"))
        .await
        .unwrap();
    assert_eq!(first.id, again.id);
    assert_eq!(again.text, "hello");

    assert!(store.claim_turn(first.id).await.unwrap());
    assert!(!store.claim_turn(first.id).await.unwrap());
    assert_eq!(store.interrupt_open_turns().await.unwrap(), 1);

    let turn = store.get_turn(first.id).await.unwrap().unwrap();
    assert_eq!(turn.status, "interrupted");
    assert!(turn.error.unwrap().contains("restart"));

    let new = store
        .enqueue_turn(Uuid::new_v4(), "orphan", None)
        .await;
    assert!(new.is_err(), "foreign session should fail the FK");
}
