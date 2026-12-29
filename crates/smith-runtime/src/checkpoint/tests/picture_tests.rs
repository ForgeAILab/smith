use super::*;
#[tokio::test]
async fn checkpoint_offloads_large_images_and_round_trips_after_reopening() {
    let root = tempfile::tempdir().unwrap();
    let writer = store(root.path(), "project-a", [7; KEY_BYTES]).await;
    let session = SessionId::new("session-a");
    let input = UserInput::text("continue");
    let mut snapshot = snapshot(&session);
    snapshot
        .history
        .push(Message::assistant(vec![ContentPart::Image {
            url: format!("data:image/png;base64,{}", "A".repeat(33 * 1024 * 1024)),
            detail: Some("high".into()),
        }]));
    snapshot.history.push(input.clone().into_message());
    let checkpoint = TurnCheckpoint::accepted(
        TurnId::new("turn-a"),
        input,
        snapshot,
        1,
        Deadline::never(),
        1,
        7,
        Timestamp::ZERO,
    )
    .unwrap();

    writer.save(&checkpoint).await.unwrap();
    let path = writer.paths().checkpoint(&checkpoint.session).unwrap();
    assert!(tokio::fs::metadata(path).await.unwrap().len() < 4096);
    drop(writer);

    let reopened = store(root.path(), "project-a", [7; KEY_BYTES]).await;
    let restored = reopened.load_latest(&checkpoint.session).await.unwrap();
    assert!(restored.as_ref() == Some(&checkpoint));
    reopened.save(&checkpoint).await.unwrap();
}

#[tokio::test]
async fn accepted_picture_is_sealed_once_and_missing_or_damaged_content_is_recoverable() {
    let root = tempfile::tempdir().unwrap();
    let store = store(root.path(), "project", [34; KEY_BYTES]).await;
    let id = SessionId::new("child");
    let url = format!("data:image/png;base64,{}", "private-picture".repeat(1000));
    let mut input = UserInput::text("compare");
    input.parts.push(ContentPart::Image {
        url: url.clone(),
        detail: None,
    });
    let mut snapshot = snapshot(&id);
    snapshot.history.push(input.clone().into_message());
    let accepted = TurnCheckpoint::accepted(
        TurnId::new("t"),
        input,
        snapshot,
        0,
        Deadline::never(),
        1,
        7,
        Timestamp::ZERO,
    )
    .unwrap();
    // Old inline authenticated records can still be opened.
    let path = store.paths().checkpoint(&id).unwrap();
    write_private_atomically(&path, &store.seal(&accepted, 1).unwrap())
        .await
        .unwrap();
    assert_eq!(store.load_latest(&id).await.unwrap().unwrap(), accepted);
    tokio::fs::remove_file(&path).await.unwrap();
    store.save(&accepted).await.unwrap();
    assert_eq!(store.load_latest(&id).await.unwrap().unwrap(), accepted);
    assert!(std::fs::metadata(path).unwrap().len() < 4096);
    let mut files = std::fs::read_dir(store.paths().pictures(&id).unwrap()).unwrap();
    let file = files.next().unwrap().unwrap().path();
    assert!(files.next().is_none());
    let bytes = std::fs::read(&file).unwrap();
    assert!(!bytes.windows(15).any(|w| w == b"private-picture"));
    assert_eq!(
        std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    std::fs::write(&file, b"damaged").unwrap();
    for absent in [false, true] {
        if absent {
            std::fs::remove_file(&file).unwrap();
        }
        let recovered = store.load_latest(&id).await.unwrap().unwrap();
        recovered.validate().unwrap();
        assert!(
            recovered.snapshot.history[0]
                .joined_text()
                .contains("image unavailable")
        );
    }
}
