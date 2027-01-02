//! Disposable picker index. The snapshot alone remains authoritative.
use super::*;
use std::time::SystemTime;

const VERSION: u32 = 1;

#[derive(Serialize, Deserialize, PartialEq)]
struct Stamp {
    length: u64,
    modified: SystemTime,
}

async fn stamp(path: &Path) -> Option<Stamp> {
    let meta = tokio::fs::symlink_metadata(path).await.ok()?;
    if !meta.is_file() {
        return None;
    }
    Some(Stamp {
        length: meta.len(),
        modified: meta.modified().ok()?,
    })
}

#[derive(Serialize, Deserialize)]
pub(super) struct Record {
    schema_version: u32,
    stamp: Option<Stamp>,
    pub(super) snapshot_version: u32,
    pub(super) updated: Option<Timestamp>,
    pub(super) listing: Option<StoredListingMetadata>,
    pub(super) children: Vec<SessionId>,
}

impl Record {
    async fn write(&self, path: &Path) {
        if self.stamp.is_some()
            && let Ok(bytes) = serde_json::to_vec(self)
        {
            let _ = write_private_atomically(path, &bytes).await;
        }
    }
}

pub(super) async fn save(path: &Path, stored: &StoredSnapshot) {
    let snapshot = &stored.snapshot;
    Record {
        schema_version: VERSION,
        stamp: stamp(path).await,
        snapshot_version: stored.schema_version,
        updated: Some(snapshot.updated),
        listing: stored.listing.clone(),
        children: catalog_child_sessions(&snapshot.extension_state, &snapshot.id),
    }
    .write(&path.with_file_name(format!("{}.listing.json", snapshot.id)))
    .await;
}

impl FileSessionStore {
    pub(super) async fn listing(&self, path: &Path, id: &str) -> Option<Record> {
        let sidecar = path.with_file_name(format!("{id}.listing.json"));
        let before = stamp(path).await;
        if before.is_some()
            && let Ok(Some(bytes)) = read_private(&sidecar).await
            && let Ok(record) = serde_json::from_slice::<Record>(&bytes)
            && record.schema_version == VERSION
            && record.stamp == before
        {
            return Some(record);
        }
        #[cfg(test)]
        self.listing_reads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let bytes = match read_private(path).await {
            Ok(bytes) => bytes?,
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "skipping unreadable snapshot");
                return None;
            }
        };
        let version = match serde_json::from_slice::<StoredVersion>(&bytes) {
            Ok(version) => version.schema_version,
            Err(err) => {
                tracing::warn!(path = %path.display(), %err, "skipping unversioned snapshot");
                return None;
            }
        };
        let mut record = Record {
            schema_version: VERSION,
            stamp: before,
            snapshot_version: version,
            updated: None,
            listing: None,
            children: Vec::new(),
        };
        if matches!(version, INLINE_SCHEMA | SNAPSHOT_SCHEMA_VERSION)
            && let Ok(identity) = serde_json::from_slice::<StoredIdentity>(&bytes)
        {
            record.updated = Some(identity.snapshot.updated);
            record.listing = identity.listing;
            record.children =
                catalog_child_sessions(&identity.snapshot.extension_state, &SessionId::new(id));
        }
        // Listing has no lease. Never attach a concurrent replacement's stamp to old bytes.
        if record.stamp == stamp(path).await {
            record.write(&sidecar).await;
        }
        Some(record)
    }
}
