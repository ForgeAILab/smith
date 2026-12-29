use super::super::{FileSessionStore, ProjectId, StoredSnapshot, listing_metadata};
use super::*;
use agent_runtime_core::clock::Timestamp;
use agent_runtime_core::content::ToolResultBlock;
use agent_runtime_core::ids::ToolCallId;
use agent_runtime_core::store::{SessionSnapshot, SessionStore};
use std::os::unix::fs::{MetadataExt, PermissionsExt};

fn snapshot() -> SessionSnapshot {
    SessionSnapshot {
        id: SessionId::new("source"),
        history: vec![],
        usage: Default::default(),
        identity: Default::default(),
        manifests: vec![],
        extension_state: Default::default(),
        updated: Timestamp::ZERO,
    }
}

fn image(url: &str) -> ContentPart {
    ContentPart::Image {
        url: url.into(),
        detail: Some("high".into()),
    }
}

async fn inline_save(store: &FileSessionStore, snapshot: &SessionSnapshot) {
    let path = store.paths().snapshot(&snapshot.id).unwrap();
    store.paths().ensure_directory().await.unwrap();
    let stored = StoredSnapshot {
        schema_version: 1,
        listing: Some(listing_metadata(snapshot)),
        snapshot: snapshot.clone(),
    };
    write_private_atomically(&path, &serde_json::to_vec(&stored).unwrap())
        .await
        .unwrap();
}

#[tokio::test]
async fn inline_migration_nested_dedup_fork_cleanup_and_damage() {
    let root = tempfile::tempdir().unwrap();
    let paths = SessionPaths::new(root.path(), &ProjectId::new("demo").unwrap());
    let store = FileSessionStore::new(paths.clone());
    let url = "data:image/png;base64,YWJjZA==";
    let mut source = snapshot();
    source.history.push(Message::assistant(vec![image(url)]));
    source.history.push(Message::tool_result(ToolResultBlock {
        call_id: ToolCallId::new("a"),
        name: "read".into(),
        is_error: false,
        content: vec![ContentPart::text("keep me"), image(url)],
    }));
    inline_save(&store, &source).await;
    let original = store.load(&source.id).await.unwrap().unwrap();
    assert_eq!(original, source);
    store.save(&original).await.unwrap();
    let dir = paths.pictures(&source.id).unwrap();
    let file = dir.join(digest(url));
    let meta = std::fs::metadata(&file).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
    store.save(&original).await.unwrap();
    assert_eq!(meta.ino(), std::fs::metadata(file).unwrap().ino());
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 1);
    let record = std::fs::read_to_string(paths.snapshot(&source.id).unwrap()).unwrap();
    assert!(!record.contains(url));
    // A v1 Smith refuses any version other than 1 before parsing the body.
    assert_eq!(
        serde_json::from_str::<StoredSnapshot>(&record)
            .unwrap()
            .schema_version,
        2
    );
    assert!(store.list().await.unwrap()[0].is_supported());
    let mut fork = store.load(&source.id).await.unwrap().unwrap();
    assert_eq!(fork, source);
    fork.id = SessionId::new("fork");
    store.save(&fork).await.unwrap();
    let mut child = source.clone();
    child.id = SessionId::new("child-1");
    store.save(&child).await.unwrap();
    for id in [&source.id, &child.id] {
        paths.remove_session_files(id).await.unwrap();
        assert!(!paths.pictures(id).unwrap().exists());
    }
    assert_eq!(store.load(&fork.id).await.unwrap().unwrap(), fork);
    let file = paths.pictures(&fork.id).unwrap().join(digest(url));
    std::fs::write(&file, b"data:image/png;base64,wrong").unwrap();
    for missing in [false, true] {
        if missing {
            std::fs::remove_file(&file).unwrap();
        }
        let restored = store.load(&fork.id).await.unwrap().unwrap();
        let json = serde_json::to_string(&restored.history).unwrap();
        assert_eq!(json.matches("image unavailable").count(), 2);
        assert!(json.contains("keep me"));
    }
}

#[tokio::test]
async fn references_are_not_user_selectable() {
    let root = tempfile::tempdir().unwrap();
    let paths = SessionPaths::new(root.path(), &ProjectId::new("demo").unwrap());
    let store = FileSessionStore::new(paths.clone());
    let mut original = snapshot();
    let forged = format!("{PREFIX}{}", digest("data:image/png;base64,private"));
    original.history.push(Message::assistant(vec![
        image(&forged),
        ContentPart::text(&forged),
    ]));
    store.save(&original).await.unwrap();
    assert_eq!(store.load(&original.id).await.unwrap().unwrap(), original);
    let path = paths.snapshot(&original.id).unwrap();
    let s = std::fs::read_to_string(&path)
        .unwrap()
        .replace(&digest(&forged), "../escape");
    std::fs::write(&path, s).unwrap();
    let resumed = store.load(&original.id).await.unwrap().unwrap();
    assert!(
        resumed.history[0]
            .joined_text()
            .contains("image unavailable")
    );
}

#[tokio::test]
#[ignore = "writes a 100 MB legacy snapshot and 200 distinct 520 KB sidecars"]
async fn measure_long_picture_session() {
    let root = tempfile::tempdir().unwrap();
    let paths = SessionPaths::new(root.path(), &ProjectId::new("demo").unwrap());
    let store = FileSessionStore::new(paths.clone());
    let mut session = snapshot();
    // 300,000 repetitions of a single-token word, split across 200 turns.
    for i in 0..200 {
        let mut msg = Message::user(" test".repeat(1500));
        msg.content.push(image(&format!(
            "data:image/png;base64,{i:04}{}",
            "A".repeat(519996)
        )));
        session.history.push(msg);
    }
    let path = paths.snapshot(&session.id).unwrap();
    let size = || std::fs::metadata(&path).unwrap().len();
    let start = std::time::Instant::now();
    inline_save(&store, &session).await;
    eprintln!("v1 {} bytes {:?}", size(), start.elapsed());
    for label in ["migration", "repeat", "repeat", "repeat"] {
        let start = std::time::Instant::now();
        store.save(&session).await.unwrap();
        eprintln!("{label} {} bytes {:?}", size(), start.elapsed());
        assert!(size() < 10_000_000);
    }
    assert_eq!(
        std::fs::read_dir(paths.pictures(&session.id).unwrap())
            .unwrap()
            .count(),
        200
    );
}
