//! Original-byte ownership shared with the serialized secure-forget writer.
use super::failure::Kind;
use crate::{
    error::Result,
    storage::sync::{Entry, Item},
};
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::watch;

#[derive(Default)]
pub(crate) struct Buffers(Mutex<State>);
#[derive(Default)]
struct State {
    epoch: u64,
    cells: Vec<Weak<Cell>>,
}
struct Cell {
    entry: Entry,
    contents: Mutex<Payload>,
    erased: watch::Sender<Option<Invalidation>>,
}
#[derive(Clone, Copy)]
enum Invalidation {
    Forgotten,
    SourceEnded,
}
pub(super) enum Payload {
    Receiving(Vec<u8>),
    Discarding,
    Item(Item),
    Encoded(Vec<u8>),
    Missing,
    Empty,
}
#[derive(Clone)]
pub struct Body(Arc<Cell>);
pub(crate) struct WeakBody(Weak<Cell>);
impl WeakBody {
    pub(crate) fn alive(&self) -> bool {
        self.0.strong_count() != 0
    }
    pub(crate) fn discard(&self) {
        if let Some(cell) = self.0.upgrade() {
            let mut contents = cell.contents.lock().unwrap();
            *contents = Payload::Empty;
            cell.erased.send_replace(Some(Invalidation::SourceEnded));
        }
    }
}
impl Buffers {
    #[cfg(test)]
    pub(crate) fn live_count(&self) -> usize {
        self.0
            .lock()
            .unwrap()
            .cells
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|cell| !matches!(*cell.contents.lock().unwrap(), Payload::Empty))
            .count()
    }
    pub(crate) fn epoch(&self) -> u64 {
        self.0.lock().unwrap().epoch
    }
    pub(super) fn receive(&self, epoch: u64, entry: Entry) -> Result<Body> {
        self.insert(epoch, entry, Payload::Receiving(Vec::new()))
    }
    pub(super) fn original(&self, item: Item) -> Body {
        let mut state = self.0.lock().unwrap();
        let entry = Entry {
            id: item.id.clone(),
            hash: item.envelope_hash.clone(),
        };
        Self::insert_locked(&mut state, entry, Payload::Item(item))
    }
    fn insert(&self, epoch: u64, entry: Entry, payload: Payload) -> Result<Body> {
        let mut state = self.0.lock().unwrap();
        if state.epoch != epoch {
            return Err(Body::erased_error());
        }
        Ok(Self::insert_locked(&mut state, entry, payload))
    }
    fn insert_locked(state: &mut State, entry: Entry, payload: Payload) -> Body {
        state.cells.retain(|cell| cell.strong_count() != 0);
        let cell = Arc::new(Cell {
            entry,
            contents: Mutex::new(payload),
            erased: watch::channel(None).0,
        });
        state.cells.push(Arc::downgrade(&cell));
        Body(cell)
    }
    pub(crate) fn forget(&self, id: &str) {
        self.invalidate(id, false);
    }
    pub(crate) fn forget_committed(&self, id: &str) {
        self.invalidate(id, true);
    }
    fn invalidate(&self, id: &str, committed: bool) {
        let mut state = self.0.lock().unwrap();
        state.epoch += 1;
        state.cells.retain(|weak| {
            let Some(cell) = weak.upgrade() else {
                return false;
            };
            let mut contents = cell.contents.lock().unwrap();
            if cell.entry.id == id {
                if cell.entry.hash.is_none() {
                    match &*contents {
                        Payload::Receiving(_) if committed => {
                            // Erase unvalidated bytes; the reader drains the obsolete frame.
                            *contents = Payload::Discarding;
                            return true;
                        }
                        Payload::Discarding | Payload::Missing | Payload::Empty => return true,
                        Payload::Item(item) if is_tombstone(item) => return true,
                        // Only validated tombstones are encoded with a hashless entry.
                        Payload::Encoded(_) => return true,
                        _ => {}
                    }
                }
                *contents = Payload::Empty;
                cell.erased.send_replace(Some(Invalidation::Forgotten));
            }
            true
        });
    }
}
pub(super) fn is_tombstone(item: &Item) -> bool {
    item.envelope.is_none() && item.envelope_hash.is_none() && item.body_hash.is_none()
}
impl Body {
    pub(crate) fn downgrade(&self) -> WeakBody {
        WeakBody(Arc::downgrade(&self.0))
    }
    pub(super) fn discard(&self) {
        *self.0.contents.lock().unwrap() = Payload::Empty;
    }
    pub(super) fn discard_incomplete(&self) {
        let mut contents = self.0.contents.lock().unwrap();
        if !matches!(*contents, Payload::Item(_) | Payload::Missing) {
            *contents = Payload::Empty;
        }
    }
    pub(super) fn entry(&self) -> Entry {
        self.0.entry.clone()
    }
    pub(super) fn complete(&self) -> bool {
        matches!(*self.0.contents.lock().unwrap(), Payload::Item(_))
    }
    pub(super) fn missing(&self) -> bool {
        matches!(*self.0.contents.lock().unwrap(), Payload::Missing)
    }
    pub(super) fn erased_error() -> crate::error::Error {
        Kind::Cancelled.local_error("local forget invalidated buffered original bytes")
    }
    pub(super) async fn erased(&self) {
        let mut erased = self.0.erased.subscribe();
        let _ = erased.wait_for(Option::is_some).await;
    }
    pub(super) fn invalidation_error(&self) -> crate::error::Error {
        match *self.0.erased.borrow() {
            Some(Invalidation::Forgotten) => Self::erased_error(),
            Some(Invalidation::SourceEnded) => {
                Kind::Cancelled.error("source operation authority ended")
            }
            None => Kind::Cancelled.error("buffer has no accepted original"),
        }
    }
    pub(super) fn with<T>(&self, work: impl FnOnce(&mut Payload) -> Result<T>) -> Result<T> {
        let mut contents = self.0.contents.lock().unwrap();
        if matches!(*contents, Payload::Empty) {
            return Err(self.invalidation_error());
        }
        work(&mut contents)
    }
    // Call only on the serialized writer: no forget can interleave with Apply.
    pub(crate) fn take(&self) -> Result<Item> {
        self.with(|payload| match std::mem::replace(payload, Payload::Empty) {
            Payload::Item(item) => Ok(item),
            Payload::Receiving(_) | Payload::Discarding => {
                Err(Kind::Cancelled.error("response was incomplete before cleanup"))
            }
            _ => Err(Kind::Protocol.error("decoded original expected")),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(id: &str) -> Item {
        Item {
            id: id.into(),
            envelope: Some("secret".into()),
            envelope_hash: Some("hash".into()),
            body_hash: None,
        }
    }
    fn bundle_input(items: &[Item]) -> std::fs::File {
        use sha2::{Digest, Sha256};
        use std::io::{Seek, SeekFrom, Write};
        let mut input = tempfile::tempfile().unwrap();
        writeln!(
            input,
            "{}",
            serde_json::json!({"format": "linn-export", "version": 1})
        )
        .unwrap();
        let mut digest = Sha256::new();
        for item in items {
            let line = format!("{}\n", serde_json::json!({"type": "item", "item": item}));
            digest.update(line.as_bytes());
            input.write_all(line.as_bytes()).unwrap();
        }
        writeln!(
            input,
            "{}",
            serde_json::json!({
                "type": "end", "count": items.len(), "sha256": format!("{:x}", digest.finalize())
            })
        )
        .unwrap();
        input.seek(SeekFrom::Start(0)).unwrap();
        input
    }

    #[tokio::test]
    async fn import_erases_only_accepted_tombstones_even_when_a_later_item_fails() {
        use crate::{
            application::{Application, Caller, Operation},
            storage::{Store, sync::Replica},
        };
        for outcome in ["success", "conflict", "rejected_tombstone"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("store.db");
            let records = ["a", "b", "c"]
                .map(|id| {
                    serde_json::from_value(
                        serde_json::json!({"id": id, "body": format!("Original text for {id}.")}),
                    )
                    .unwrap()
                })
                .to_vec();
            drop(Store::build(&path, records).await.unwrap());
            let replica = Replica::open(&path).await.unwrap();
            let buffers = Arc::new(Buffers::default());
            let original = replica.get("a", None).await.unwrap().unwrap();
            let deleted = buffers.original(original.clone());
            let unaffected = buffers.original(replica.get("c", None).await.unwrap().unwrap());
            let rejected = buffers.original(replica.get("b", None).await.unwrap().unwrap());
            let pending = buffers
                .receive(
                    buffers.epoch(),
                    Entry {
                        id: "a".into(),
                        hash: None,
                    },
                )
                .unwrap();
            drop(replica);
            let tombstone = |id: &str| Item {
                id: id.into(),
                envelope: None,
                envelope_hash: None,
                body_hash: None,
            };
            let mut items = vec![tombstone("a")];
            if outcome == "conflict" {
                let envelope = serde_json::to_string(&serde_json::json!({
                    "id": "b", "body": "Conflicting text."
                }))
                .unwrap();
                let record: crate::storage::record::Record =
                    serde_json::from_str(&envelope).unwrap();
                items.push(Item {
                    id: "b".into(),
                    envelope_hash: Some(crate::storage::record::hash(envelope.as_bytes())),
                    body_hash: Some(record.body_hash()),
                    envelope: Some(envelope),
                });
            } else if outcome == "rejected_tombstone" {
                let database = libsql::Builder::new_local(&path).build().await.unwrap();
                database.connect().unwrap().execute_batch(
                    "CREATE TRIGGER reject_import BEFORE INSERT ON sync_incoming WHEN NEW.id='b' BEGIN SELECT RAISE(ABORT,'fixture rejection'); END;"
                ).await.unwrap();
                items.extend([tombstone("b"), tombstone("c")]);
            }
            let caller = || Caller {
                scope: None,
                writer: None,
                diagnostics: Default::default(),
            };
            let mut app = Application::new(path.clone());
            app.mesh_buffers = Some(buffers.clone());
            let result = app
                .execute(Operation::Import, caller(), Some(bundle_input(&items)))
                .await;
            assert_eq!(result.is_ok(), outcome == "success", "{outcome}");
            assert!(
                matches!(deleted.take().unwrap_err(), crate::error::Error::Mesh(error)
                if error.kind == Kind::Cancelled && error.local)
            );
            assert!(
                pending
                    .with(|payload| Ok(matches!(payload, Payload::Discarding)))
                    .unwrap()
            );
            assert_eq!(rejected.take().unwrap().id, "b");
            assert_eq!(unaffected.take().unwrap().id, "c");
            let replica = Replica::open(&path).await.unwrap();
            assert!(
                replica
                    .get("a", None)
                    .await
                    .unwrap()
                    .unwrap()
                    .envelope
                    .is_none()
            );
            drop(replica);
            if outcome == "success" {
                // Replaying an accepted tombstone must also fence stale registered copies.
                let stale = buffers.original(original);
                let reply = app
                    .execute(Operation::Import, caller(), Some(bundle_input(&items)))
                    .await
                    .unwrap();
                let crate::application::Value::Imported(counts) = reply.value else {
                    panic!("import reply expected")
                };
                assert_eq!(counts.unchanged, 1);
                assert!(stale.take().is_err());
            }
        }
    }

    #[test]
    fn unfinished_tombstone_drain_is_cleanup_cancellation() {
        let buffers = Buffers::default();
        let body = buffers
            .receive(
                buffers.epoch(),
                Entry {
                    id: "a".into(),
                    hash: None,
                },
            )
            .unwrap();
        buffers.forget_committed("a");
        assert!(!body.complete());
        let error = body.take().unwrap_err();
        assert!(matches!(error, crate::error::Error::Mesh(failure)
            if failure.kind == Kind::Cancelled && !failure.local));
    }

    #[tokio::test]
    async fn replicated_forget_preserves_concurrent_tombstone_transfers() {
        let buffers = Buffers::default();
        let entry = Entry {
            id: "a".into(),
            hash: None,
        };
        let receiving = buffers.receive(buffers.epoch(), entry).unwrap();
        receiving
            .with(|payload| {
                *payload = Payload::Receiving(b"unvalidated response".to_vec());
                Ok(())
            })
            .unwrap();
        let tombstone = Item {
            id: "a".into(),
            envelope: None,
            envelope_hash: None,
            body_hash: None,
        };
        let decoded = buffers.original(tombstone.clone());
        let encoded = buffers.original(tombstone);
        encoded
            .with(|payload| {
                *payload = Payload::Encoded(b"tombstone".to_vec());
                Ok(())
            })
            .unwrap();
        let original = buffers.original(item("a"));

        // A parallel Apply has committed this record's tombstone.
        buffers.forget_committed("a");

        assert!(original.take().is_err());
        assert!(
            receiving
                .with(|payload| Ok(matches!(payload, Payload::Discarding)))
                .unwrap()
        );
        assert!(decoded.take().unwrap().envelope.is_none());
        assert!(encoded.with(|_| Ok(())).is_ok());
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), receiving.erased())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn local_forget_cannot_resolve_an_uncommitted_tombstone_response() {
        let buffers = Buffers::default();
        let body = buffers
            .receive(
                buffers.epoch(),
                Entry {
                    id: "a".into(),
                    hash: None,
                },
            )
            .unwrap();
        buffers.forget("a");
        body.erased().await;
        assert!(
            matches!(body.take().unwrap_err(), crate::error::Error::Mesh(error)
            if error.local && error.kind == Kind::Cancelled)
        );
    }

    #[tokio::test]
    async fn forget_drops_known_and_undecoded_bytes_and_fences_late_allocations() {
        let buffers = Buffers::default();
        let epoch = buffers.epoch();
        let raw = buffers
            .receive(
                epoch,
                Entry {
                    id: "a".into(),
                    hash: Some("hash".into()),
                },
            )
            .unwrap();
        raw.with(|payload| {
            *payload = Payload::Receiving(b"secret".to_vec());
            Ok(())
        })
        .unwrap();
        let forgotten = buffers.original(item("a"));
        let encoded = buffers.original(item("a"));
        encoded
            .with(|payload| {
                *payload = Payload::Encoded(b"secret".to_vec());
                Ok(())
            })
            .unwrap();
        let other = buffers.original(item("b"));
        buffers.forget("a");
        raw.erased().await;
        assert!(raw.with(|_| Ok(())).is_err());
        assert!(forgotten.take().is_err());
        assert!(encoded.with(|_| Ok(())).is_err());
        assert_eq!(other.take().unwrap().id, "b");
        assert!(
            buffers
                .receive(
                    epoch,
                    Entry {
                        id: "a".into(),
                        hash: None
                    }
                )
                .is_err()
        );
        let fresh = buffers
            .receive(
                buffers.epoch(),
                Entry {
                    id: "b".into(),
                    hash: None,
                },
            )
            .unwrap();
        assert!(fresh.with(|_| Ok(())).is_ok());
        drop((raw, forgotten, encoded, other, fresh));
        let _body = buffers.original(item("c"));
        assert_eq!(buffers.0.lock().unwrap().cells.len(), 1);
    }
}
