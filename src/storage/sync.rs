//! @ref LLP 0008#replication-and-publication
use super::{
    Store, migrations,
    record::{Record, hash},
};
use crate::error::{Error, Result};
use libsql::{Builder, Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const PAGE: usize = 256;
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub hash: Option<String>,
}
#[derive(Clone, Debug)]
pub struct InventoryEntry {
    pub entry: Entry,
    pub frame_bytes: u64,
    pub envelope_bytes: u64,
}
impl Serialize for InventoryEntry {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeTuple;
        let mut row = serializer.serialize_tuple(4)?;
        row.serialize_element(&self.entry.id)?;
        row.serialize_element(&self.entry.hash)?;
        row.serialize_element(&self.frame_bytes)?;
        row.serialize_element(&self.envelope_bytes)?;
        row.end()
    }
}
impl<'de> Deserialize<'de> for InventoryEntry {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        let (id, hash, frame_bytes, envelope_bytes) =
            <(String, Option<String>, u64, u64)>::deserialize(deserializer)?;
        Ok(Self {
            entry: Entry { id, hash },
            frame_bytes,
            envelope_bytes,
        })
    }
}
#[derive(Debug, Serialize, Deserialize)]
pub struct InventoryPage {
    #[serde(deserialize_with = "deserialize_inventory_entries")]
    pub entries: Vec<InventoryEntry>,
    pub done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<[u8; 16]>,
    #[serde(skip)]
    pub(crate) floor: u64,
}
pub(crate) fn deserialize_inventory_entries<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Vec<InventoryEntry>, D::Error> {
    struct Entries;
    impl<'de> serde::de::Visitor<'de> for Entries {
        type Value = Vec<InventoryEntry>;
        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("at most 256 inventory entries")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut sequence: A,
        ) -> std::result::Result<Self::Value, A::Error> {
            let mut entries = Vec::new();
            while entries.len() < PAGE {
                let Some(entry) = sequence.next_element()? else {
                    return Ok(entries);
                };
                entries.push(entry);
            }
            if sequence.next_element::<serde::de::IgnoredAny>()?.is_some() {
                return Err(serde::de::Error::custom("oversized inventory page"));
            }
            Ok(entries)
        }
    }
    deserializer.deserialize_seq(Entries)
}
pub struct Prefix<T> {
    pub decisions: Vec<T>,
    pub error: Option<Error>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    // Serde normally treats missing Option fields as null. Require the
    // complete wire shape so omission never authorizes a permanent erasure.
    /// None is a permanent tombstone; otherwise the exact serialized envelope.
    #[serde(deserialize_with = "Option::deserialize")]
    pub envelope: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub envelope_hash: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub body_hash: Option<String>,
}
impl Item {
    pub(super) fn staged(id: &str, bytes: &[u8]) -> Result<Self> {
        let item: Self = serde_json::from_slice(bytes)?;
        if item.id != id {
            return Err(Error::Invalid(
                "staged item ID does not match its inventory key".into(),
            ));
        }
        Ok(item)
    }
    pub(crate) fn validate(&self, scope: Option<&str>) -> Result<Option<Record>> {
        // Replication and restore must preserve legacy identifiers, including
        // embedded NULs. Empty IDs cannot advance the inventory cursor.
        if self.id.is_empty() {
            return Err(Error::Invalid("record ID must be nonempty".into()));
        }
        let record = if let Some(envelope) = &self.envelope {
            let r: Record = serde_json::from_str(envelope)?;
            if r.id != self.id
                || Some(hash(envelope.as_bytes())) != self.envelope_hash
                || Some(r.body_hash()) != self.body_hash
            {
                return Err(Error::Invalid("sync envelope ID/hash mismatch".into()));
            }
            if scope.is_some_and(|s| r.scope.as_ref().is_none_or(|v| !v.eq_ignore_ascii_case(s))) {
                return Err(Error::Invalid("sync record outside selected scope".into()));
            }
            Some(r)
        } else {
            if self.body_hash.is_some() || self.envelope_hash.is_some() {
                return Err(Error::Invalid("invalid tombstone".into()));
            }
            None
        };
        Ok(record)
    }
}
// Captured under the same writer lock before records invalidate the old
// generation. Only pure additions can preserve a dense canonical prefix.
#[derive(Default)]
pub(super) struct Additions {
    pub(super) ids: std::collections::BTreeSet<String>,
}
impl Additions {
    pub(super) fn first(&self) -> &str {
        self.ids.first().expect("nonempty additions")
    }
    #[cfg(test)]
    async fn compatible(db: &Connection) -> Result<bool> {
        Self::check_base(db, false).await
    }
    async fn check_base(db: &Connection, lexical_verified: bool) -> Result<bool> {
        let mut rows = db
            .query(
                "SELECT s.value,c.value FROM projections s
             JOIN projections d ON d.key='replica-coverage-v1'
             JOIN projections c ON c.key='record-read-v1'
             JOIN projections m ON m.key='block-model-v1' AND m.value=?
             JOIN projections h ON h.key='record-headers-v1'
             JOIN projections v ON v.key='validity' AND typeof(v.value)='blob'
             JOIN projections t ON t.key='record-totals-v1' AND t.value=s.value
             JOIN projections b ON b.key='basenames-v1' AND b.value=s.value
             WHERE s.key='structure' AND typeof(s.value)='blob' AND typeof(c.value)='blob' AND d.value=c.value",
                [crate::language::embedding::ARTIFACT_MODEL.as_bytes()],
            )
            .await?;
        let Some(row) = rows.next().await? else {
            return Ok(false);
        };
        let generation: Vec<u8> = row.get(0)?;
        let catalog: Vec<u8> = row.get(1)?;
        let Ok((2, stamp, _, _)) = serde_json::from_slice::<(u8, Vec<u8>, usize, usize)>(&catalog)
        else {
            return Ok(false);
        };
        if stamp != generation
            || !stamp.starts_with(&[super::structure_version().as_slice(), b":"].concat())
        {
            return Ok(false);
        }
        drop(row);
        drop(rows);
        if lexical_verified {
            return Ok(true);
        }
        super::integrity::lexical_valid(db).await
    }
}

// Persist a checksum beside the opaque wire token. An inconsistent local
// cutoff, peer or lineage must never authorize skipping inventory.
fn issued_bytes(peer: &str, epoch: [u8; 16], cutoff: u64, token: [u8; 16]) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    let digest = Sha256::new()
        .chain_update(epoch)
        .chain_update(cutoff.to_le_bytes())
        .chain_update(token)
        .chain_update(peer.as_bytes())
        .finalize();
    [token.as_slice(), digest.as_slice()].concat()
}

fn verified_receipt(row: &libsql::Row, peer: &str, epoch: [u8; 16]) -> Option<(u64, [u8; 16])> {
    let bytes = row.get::<Vec<u8>>(0).ok()?;
    let cutoff = u64::try_from(row.get::<i64>(1).ok()?).ok()?;
    let token = bytes.get(..16)?.try_into().ok()?;
    (token != [0; 16] && issued_bytes(peer, epoch, cutoff, token) == bytes)
        .then_some((cutoff, token))
}

// Zero is the first-page sentinel. A nonpositive key would disappear even
// from a full inventory. This is a primary-key range probe, not a scan.
async fn check_ordinals(db: &Connection) -> Result<()> {
    let mut rows = db
        .query("SELECT 1 FROM sync_sizes WHERE ordinal<=0 LIMIT 1", ())
        .await?;
    if rows.next().await?.is_some() {
        return Err(Error::Invalid(
            "invalid sync inventory ordinal; run linn index:rebuild".into(),
        ));
    }
    Ok(())
}

pub(super) async fn check_inventory(db: &Connection) -> Result<()> {
    check_ordinals(db).await?;
    // The sizing view uses the queue key, so comparing it with sync_sizes
    // alone cannot detect an item stored under another record's ID.
    let mut staged = db.query("SELECT i.id,i.item,r.envelope_hash FROM sync_incoming i
        LEFT JOIN records r ON r.id=i.id AND NOT EXISTS(SELECT 1 FROM tombstones t WHERE t.id=i.id)", ()).await?;
    while let Some(row) = staged.next().await? {
        let item = Item::staged(&row.get::<String>(0)?, &row.get::<Vec<u8>>(1)?)?;
        item.validate(None)?;
        if let (Some(staged), Some(published)) = (item.envelope_hash, row.get::<Option<String>>(2)?)
            && staged != published
        {
            return Err(Error::Invalid(format!(
                "immutable record conflict: {}",
                crate::error::display_record_id(item.id)?
            )));
        }
    }
    drop(staged);
    let mut rows=db.query("SELECT EXISTS(SELECT id,hash,scope,frame_bytes,envelope_bytes FROM sync_sizes EXCEPT SELECT * FROM sync_size_source)
      OR EXISTS(SELECT * FROM sync_size_source EXCEPT SELECT id,hash,scope,frame_bytes,envelope_bytes FROM sync_sizes)
      OR NOT EXISTS(SELECT 1 FROM sync_lineage WHERE singleton=1 AND typeof(stamp)='blob' AND length(stamp)=16)
      OR EXISTS(SELECT 1 FROM sync_receipts WHERE (issued IS NULL)!=(cutoff IS NULL) OR
        (received IS NOT NULL AND (typeof(received)!='blob' OR length(received)!=16)))",()).await?;
    if rows.next().await?.unwrap().get::<i64>(0)? != 0 {
        return Err(Error::Invalid("sync inventory coverage mismatch".into()));
    }
    drop(rows);
    let mut rows=db.query("SELECT issued,cutoff,peer,stamp,(SELECT coalesce(max(ordinal),0) FROM sync_sizes) FROM sync_receipts CROSS JOIN sync_lineage WHERE issued IS NOT NULL",()).await?;
    while let Some(row) = rows.next().await? {
        if verified_receipt(&row, &row.get::<String>(2)?, receipt_bytes(&row, 3)?).is_none()
            || row.get::<i64>(1)? > row.get::<i64>(4)?
        {
            return Err(Error::Invalid("invalid inventory receipt".into()));
        }
    }
    Ok(())
}

fn receipt_bytes(row: &libsql::Row, index: i32) -> Result<[u8; 16]> {
    row.get::<Vec<u8>>(index)?
        .try_into()
        .map_err(|_| Error::Invalid("invalid inventory receipt".into()))
}

pub struct Replica {
    // Only this connection's successful publications can establish a proof.
    // data_version observes other connections, total_changes our own writes.
    lexical_proof: std::sync::Mutex<Option<(i64, u64)>>,
    _database: libsql::Database,
    pub(super) db: Connection,
    pub(super) path: PathBuf,
    pub(crate) read_barrier: Option<super::publication::ReadBarrier>,
}
impl Replica {
    pub async fn open(path: &Path) -> Result<Self> {
        #[cfg(windows)]
        crate::windows::prepare_store(path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(parent)?;
            }
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
            {
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
        let database = Builder::new_local(path).build().await?;
        let db = database.connect()?;
        db.execute_batch(
            "PRAGMA busy_timeout=5000; PRAGMA secure_delete=ON; PRAGMA foreign_keys=ON; PRAGMA temp_store=MEMORY; PRAGMA cache_size=-2000; PRAGMA mmap_size=0;",
        )
        .await?;
        migrations::apply(&db).await?;
        super::publication::enable_wal(&db).await?;
        let mut rows = db.query("SELECT NOT EXISTS(SELECT 1 FROM records) AND NOT EXISTS(SELECT 1 FROM projections WHERE key='structure') AND NOT EXISTS(SELECT 1 FROM sync_state WHERE key='pending')", ()).await?;
        let initialize = rows.next().await?.unwrap().get::<i64>(0)? != 0;
        drop(rows);
        if initialize {
            Store::open(path).await?;
        }
        Ok(Self {
            lexical_proof: Default::default(),
            _database: database,
            db,
            read_barrier: None,
            path: path.to_owned(),
        })
    }
    pub(super) async fn transaction(
        &self,
        behavior: TransactionBehavior,
    ) -> Result<super::publication::Transaction> {
        let tx = super::publication::transaction(&self.db, behavior).await?;
        migrations::check(&tx).await?;
        Ok(tx)
    }
    pub async fn inventory(
        &self,
        tombstones: bool,
        after: Option<&str>,
        scope: Option<&str>,
    ) -> Result<Vec<Entry>> {
        Ok(self
            .inventory_page(tombstones, after, scope, None)
            .await?
            .entries
            .into_iter()
            .map(|entry| entry.entry)
            .collect())
    }
    pub async fn inventory_page(
        &self,
        tombstones: bool,
        after: Option<&str>,
        scope: Option<&str>,
        cutoff: Option<u64>,
    ) -> Result<InventoryPage> {
        self.inventory_range(tombstones, after, scope, cutoff, 0)
            .await
    }

    pub(crate) async fn inventory_range(
        &self,
        tombstones: bool,
        after: Option<&str>,
        scope: Option<&str>,
        cutoff: Option<u64>,
        floor: u64,
    ) -> Result<InventoryPage> {
        let tx = self.transaction(TransactionBehavior::Deferred).await?;
        check_ordinals(&tx).await?;
        let after = after.unwrap_or("");
        let cutoff = cutoff
            .map(i64::try_from)
            .transpose()
            .map_err(|_| Error::Invalid("invalid snapshot cutoff".into()))?;
        let mut rows = if tombstones {
            tx.query("SELECT id,hash,frame_bytes,envelope_bytes FROM sync_sizes WHERE hash IS NULL AND id>? AND (? IS NULL OR ordinal<=?) ORDER BY id LIMIT 257", params![after,cutoff,cutoff]).await?
        } else if let Some(scope) = scope {
            tx.query("SELECT id,hash,frame_bytes,envelope_bytes FROM sync_sizes WHERE hash IS NOT NULL AND id>? AND scope=? COLLATE NOCASE AND (? IS NULL OR ordinal<=?) ORDER BY id LIMIT 257", params![after,scope,cutoff,cutoff]).await?
        } else if floor > 0 && cutoff.is_some_and(|end| end.saturating_sub(floor as i64) <= 1024) {
            tx.query("SELECT id,hash,frame_bytes,envelope_bytes FROM sync_sizes INDEXED BY sync_sizes_live_ordinal WHERE hash IS NOT NULL AND ordinal>? AND ordinal<=? AND id>? ORDER BY id LIMIT 257",params![floor as i64,cutoff,after]).await?
        } else {
            tx.query("SELECT id,hash,frame_bytes,envelope_bytes FROM sync_sizes INDEXED BY sync_sizes_records WHERE hash IS NOT NULL AND id>? AND ordinal>? AND (? IS NULL OR ordinal<=?) ORDER BY id LIMIT 257", params![after,floor as i64,cutoff,cutoff]).await?
        };
        let mut out = Vec::new();
        while let Some(r) = rows.next().await? {
            out.push(InventoryEntry {
                entry: Entry {
                    id: r.get(0)?,
                    hash: r.get(1)?,
                },
                frame_bytes: r
                    .get::<i64>(2)?
                    .try_into()
                    .map_err(|_| Error::Invalid("invalid inventory frame byte size".into()))?,
                envelope_bytes: r
                    .get::<i64>(3)?
                    .try_into()
                    .map_err(|_| Error::Invalid("invalid inventory envelope byte size".into()))?,
            });
        }
        let done = out.len() <= PAGE;
        out.truncate(PAGE);
        Ok(InventoryPage {
            entries: out,
            done,
            receipt: None,
            floor,
        })
    }
    pub(crate) async fn checkpoint(&self, peer: &str) -> Result<([u8; 16], [u8; 16])> {
        let tx = self.transaction(TransactionBehavior::Deferred).await?;
        let mut rows=tx.query("SELECT stamp,CASE WHEN typeof(received)='blob' AND length(received)=16 THEN received ELSE zeroblob(16) END FROM sync_lineage LEFT JOIN sync_receipts ON peer=?", [peer]).await?;
        let row = rows
            .next()
            .await?
            .ok_or_else(|| Error::Invalid("missing inventory lineage".into()))?;
        Ok((receipt_bytes(&row, 0)?, receipt_bytes(&row, 1)?))
    }
    pub(crate) async fn remember(
        &self,
        peer: &str,
        epoch: [u8; 16],
        receipt: [u8; 16],
    ) -> Result<()> {
        let tx = self.transaction(TransactionBehavior::Immediate).await?;
        tx.execute("INSERT INTO sync_receipts(peer,received) SELECT ?,? FROM sync_lineage WHERE stamp=?
            ON CONFLICT(peer) DO UPDATE SET received=excluded.received WHERE received IS NOT excluded.received",
            params![peer,receipt.to_vec(),epoch.to_vec()]).await?;
        tx.commit().await
    }
    pub(crate) async fn issue_receipt(
        &self,
        peer: &str,
        received: [u8; 16],
        cutoff: u64,
    ) -> Result<(u64, [u8; 16])> {
        let tx = self.transaction(TransactionBehavior::Immediate).await?;
        let mut rows=tx.query("SELECT issued,cutoff,stamp,randomblob(16) FROM sync_lineage LEFT JOIN sync_receipts ON peer=?", [peer]).await?;
        let row = rows
            .next()
            .await?
            .ok_or_else(|| Error::Invalid("missing inventory lineage".into()))?;
        let epoch = receipt_bytes(&row, 2)?;
        let mut floor = 0;
        if let Some((previous, issued)) = verified_receipt(&row, peer, epoch) {
            if issued == received && previous <= cutoff {
                floor = previous;
            }
            if previous == cutoff {
                return Ok((floor, issued));
            }
        }
        let issued = receipt_bytes(&row, 3)?;
        drop(rows);
        tx.execute(
            "INSERT INTO sync_receipts(peer,issued,cutoff) VALUES(?,?,?)
            ON CONFLICT(peer) DO UPDATE SET issued=excluded.issued,cutoff=excluded.cutoff",
            params![
                peer,
                issued_bytes(peer, epoch, cutoff, issued),
                cutoff as i64
            ],
        )
        .await?;
        tx.commit().await?;
        Ok((floor, issued))
    }
    pub(crate) async fn source_snapshot(&self) -> Result<u64> {
        let tx = self.transaction(TransactionBehavior::Deferred).await?;
        check_ordinals(&tx).await?;
        let mut rows = tx
            .query("SELECT coalesce(max(ordinal),0) FROM sync_sizes", ())
            .await?;
        rows.next()
            .await?
            .unwrap()
            .get::<i64>(0)?
            .try_into()
            .map_err(|_| Error::Invalid("invalid source snapshot ordinal".into()))
    }
    pub async fn get(&self, id: &str, scope: Option<&str>) -> Result<Option<Item>> {
        let tx = self.transaction(TransactionBehavior::Deferred).await?;
        let mut rows = tx.query("SELECT item FROM sync_incoming WHERE id=? AND NOT EXISTS(SELECT 1 FROM tombstones WHERE id=?)", params![id,id]).await?;
        if let Some(row) = rows.next().await? {
            let item = Item::staged(id, &row.get::<Vec<u8>>(0)?)?;
            let record = item.validate(None)?;
            if scope.is_some_and(|s| {
                record.as_ref().is_some_and(|r| {
                    r.scope
                        .as_deref()
                        .is_none_or(|v| !v.eq_ignore_ascii_case(s))
                })
            }) {
                return Ok(None);
            }
            return Ok(Some(item));
        }
        drop(rows);
        let mut rows = tx
            .query("SELECT id FROM tombstones WHERE id=?", [id])
            .await?;
        if rows.next().await?.is_some() {
            return Ok(Some(Item {
                id: id.into(),
                envelope: None,
                envelope_hash: None,
                body_hash: None,
            }));
        }
        let mut rows=tx.query("SELECT envelope,envelope_hash,body_hash FROM records WHERE id=? AND (? IS NULL OR original_scope=? COLLATE NOCASE)",params![id,scope,scope]).await?;
        rows.next()
            .await?
            .map(|r| {
                Ok(Item {
                    id: id.into(),
                    envelope: Some(
                        String::from_utf8(r.get::<Vec<u8>>(0)?)
                            .map_err(|_| Error::Invalid("non-UTF-8 envelope".into()))?,
                    ),
                    envelope_hash: Some(r.get(1)?),
                    body_hash: Some(r.get(2)?),
                })
            })
            .transpose()
    }
    pub async fn sizes(&self, entries: Vec<Entry>) -> Result<Vec<InventoryEntry>> {
        if entries.len() > PAGE {
            return Err(Error::Invalid("oversized inventory".into()));
        }
        let tx = self.transaction(TransactionBehavior::Deferred).await?;
        let statement = tx
            .prepare("SELECT frame_bytes,envelope_bytes FROM sync_sizes WHERE id=?")
            .await?;
        let mut sized = Vec::with_capacity(entries.len());
        for entry in entries {
            statement.reset();
            let mut rows = statement.query([entry.id.as_str()]).await?;
            let row = rows
                .next()
                .await?
                .ok_or_else(|| Error::Invalid("missing item size".into()))?;
            sized.push(InventoryEntry {
                entry,
                frame_bytes: row
                    .get::<i64>(0)?
                    .try_into()
                    .map_err(|_| Error::Invalid("invalid frame size".into()))?,
                envelope_bytes: row
                    .get::<i64>(1)?
                    .try_into()
                    .map_err(|_| Error::Invalid("invalid envelope size".into()))?,
            });
        }
        Ok(sized)
    }
    pub async fn needs(&self, entry: &Entry) -> Result<bool> {
        let mut prefix = self.needs_page(std::slice::from_ref(entry)).await?;
        match prefix.error {
            Some(error) => Err(error),
            None => Ok(prefix.decisions.remove(0)),
        }
    }
    pub async fn needs_page(&self, entries: &[Entry]) -> Result<Prefix<bool>> {
        if entries.len() > PAGE {
            return Err(Error::Invalid("oversized inventory".into()));
        }
        let tx = self.transaction(TransactionBehavior::Deferred).await?;
        let ids: Vec<_> = entries.iter().map(|entry| entry.id.as_str()).collect();
        let mut rows=tx.query(
            "SELECT s.id IS NULL,s.hash FROM json_each(?) q LEFT JOIN sync_sizes s ON s.id=q.value ORDER BY q.key",
            [serde_json::to_string(&ids)?]).await?;
        let mut prefix = Prefix {
            decisions: Vec::with_capacity(entries.len()),
            error: None,
        };
        for entry in entries {
            let decision = async {
                let row = rows
                    .next()
                    .await?
                    .ok_or_else(|| Error::Invalid("missing inventory decision".into()))?;
                if row.get::<i64>(0)? != 0 {
                    return Ok(true);
                }
                let hash = row.get::<Option<String>>(1)?;
                if hash.is_none() || hash == entry.hash {
                    Ok(false)
                } else if entry.hash.is_none() {
                    Ok(true)
                } else {
                    Err(crate::mesh::failure::Kind::Conflict.error(format!(
                        "immutable record conflict: {}",
                        crate::error::display_record_id(entry.id.clone())?
                    )))
                }
            }
            .await;
            match decision {
                Ok(needed) => prefix.decisions.push(needed),
                Err(error) => {
                    prefix.error = Some(error);
                    break;
                }
            }
        }
        Ok(prefix)
    }
    async fn apply_published(
        &self,
        item: &Item,
        scope: Option<&str>,
        lexical_cleared: &mut bool,
    ) -> Result<bool> {
        let record = item.validate(scope)?;
        let tx = self.transaction(TransactionBehavior::Immediate).await?;
        let mut rows = tx
            .query("SELECT 1 FROM tombstones WHERE id=?", [item.id.as_str()])
            .await?;
        let forgotten = rows.next().await?.is_some();
        drop(rows);
        if forgotten {
            tx.rollback().await?;
            return Ok(false);
        }
        if let Some(r) = record {
            let mut rows = tx
                .query(
                    "SELECT envelope_hash FROM records WHERE id=?",
                    [item.id.as_str()],
                )
                .await?;
            if let Some(row) = rows.next().await? {
                let same = Some(row.get::<String>(0)?) == item.envelope_hash;
                drop(rows);
                tx.rollback().await?;
                return if same {
                    Ok(false)
                } else {
                    Err(crate::mesh::failure::Kind::Conflict.error(format!(
                        "immutable record conflict: {}",
                        crate::error::display_record_id(item.id.clone())?
                    )))
                };
            }
            drop(rows);
            tx.execute(
                "INSERT INTO records VALUES(?,NULL,?,?,?,?,?,?)",
                params![
                    r.id,
                    r.scope,
                    r.state,
                    r.body.as_bytes().to_vec(),
                    item.body_hash.clone(),
                    item.envelope.as_ref().unwrap().as_bytes().to_vec(),
                    item.envelope_hash.clone()
                ],
            )
            .await?;
        } else {
            // The first effective tombstone forces full reconstruction.
            // Clear once for the batch, never for an already forgotten ID.
            if !*lexical_cleared {
                super::publication::clear_lexical(&tx).await?;
                *lexical_cleared = true;
            }
            super::publication::erase_record(&tx, &item.id).await?;
        }
        tx.execute("INSERT OR REPLACE INTO sync_state VALUES('pending',1)", ())
            .await?;
        tx.commit().await?;
        Ok(true)
    }
    pub async fn apply(&self, item: &Item, scope: Option<&str>) -> Result<bool> {
        let tx = self.transaction(TransactionBehavior::Immediate).await?;
        let changed = self.apply_staged(&tx, item, scope).await?;
        tx.commit().await?;
        Ok(changed)
    }
    pub async fn apply_group(&self, items: &[Item], scope: Option<&str>) -> Result<Prefix<bool>> {
        if items.len() > PAGE {
            return Err(Error::Invalid("oversized Apply group".into()));
        }
        let tx = self.transaction(TransactionBehavior::Immediate).await?;
        let mut prefix = Prefix {
            decisions: Vec::with_capacity(items.len()),
            error: None,
        };
        for item in items {
            match self.apply_staged(&tx, item, scope).await {
                Ok(changed) => prefix.decisions.push(changed),
                Err(error) => {
                    prefix.error = Some(error);
                    break;
                }
            }
        }
        tx.commit()
            .await
            .map_err(crate::mesh::failure::Kind::publication)?;
        Ok(prefix)
    }
    async fn apply_staged(
        &self,
        tx: &Connection,
        item: &Item,
        scope: Option<&str>,
    ) -> Result<bool> {
        item.validate(scope)?;
        let mut rows = tx
            .query(
                "SELECT item FROM sync_incoming WHERE id=?",
                [item.id.as_str()],
            )
            .await?;
        let staged = rows
            .next()
            .await?
            .map(|r| r.get::<Vec<u8>>(0))
            .transpose()?;
        drop(rows);
        if let Some(bytes) = &staged {
            let previous = Item::staged(&item.id, bytes)?;
            previous.validate(None)?;
            if previous.envelope.is_none() {
                return Ok(false);
            }
            if item.envelope.is_some() && previous.envelope_hash != item.envelope_hash {
                return Err(crate::mesh::failure::Kind::Conflict.error(format!(
                    "immutable record conflict: {}",
                    crate::error::display_record_id(item.id.clone())?
                )));
            }
        }
        // Published tombstones always win; published identical records are no-ops.
        let mut rows = tx
            .query("SELECT 1 FROM tombstones WHERE id=?", [item.id.as_str()])
            .await?;
        if rows.next().await?.is_some() {
            return Ok(false);
        }
        drop(rows);
        if item.envelope.is_some() {
            let mut rows = tx
                .query(
                    "SELECT envelope_hash FROM records WHERE id=?",
                    [item.id.as_str()],
                )
                .await?;
            if let Some(row) = rows.next().await? {
                return if Some(row.get::<String>(0)?) == item.envelope_hash {
                    Ok(false)
                } else {
                    Err(crate::mesh::failure::Kind::Conflict.error(format!(
                        "immutable record conflict: {}",
                        crate::error::display_record_id(item.id.clone())?
                    )))
                };
            }
            // A duplicate staged original is a no-op only after checking
            // the published hash. A new tombstone still replaces it.
            if staged.is_some() {
                return Ok(false);
            }
        }
        let before = tx.total_changes();
        tx.execute(
            "INSERT OR REPLACE INTO sync_incoming VALUES(?,?)",
            params![item.id.as_str(), serde_json::to_vec(item)?],
        )
        .await?;
        // Staging writes inventory metadata only. Never advance over an
        // intervening local write. Rolled-back staging cannot change FTS.
        let mut proof = self.lexical_proof.lock().unwrap();
        if let Some((_, changes)) = proof.as_mut()
            && *changes == before
        {
            *changes = tx.total_changes();
        }
        Ok(true)
    }
    async fn lexical_version(&self) -> Result<(i64, u64)> {
        let mut rows = self.db.query("PRAGMA data_version", ()).await?;
        Ok((rows.next().await?.unwrap().get(0)?, self.db.total_changes()))
    }
    pub async fn finish(&self) -> Result<()> {
        self.publish(false).await
    }
    pub(crate) async fn rebuild(&self) -> Result<()> {
        self.publish(true).await
    }
    async fn publish(&self, force: bool) -> Result<()> {
        // Acquire the writer before opening the reconstruction handle, so all
        // original changes and every derived publication share one transaction.
        let _span = crate::diagnostics::sync::start("local_finish");
        let tx = self.transaction(TransactionBehavior::Immediate).await?;
        if force {
            tx.execute_batch(
                "DELETE FROM sync_receipts;
                INSERT OR REPLACE INTO sync_lineage VALUES(1,randomblob(16));
                DELETE FROM sync_sizes WHERE ordinal<=0;
                INSERT INTO sync_sizes(id,hash,scope,frame_bytes,envelope_bytes) SELECT * FROM sync_size_source WHERE true ON CONFLICT(id) DO UPDATE SET hash=excluded.hash,scope=excluded.scope,frame_bytes=excluded.frame_bytes,envelope_bytes=excluded.envelope_bytes; DELETE FROM sync_sizes WHERE NOT EXISTS(SELECT 1 FROM sync_size_source s WHERE s.id=sync_sizes.id);",
            )
            .await?;
        }
        let mut rows = tx.query("SELECT EXISTS(SELECT 1 FROM sync_state WHERE key='pending'),EXISTS(SELECT 1 FROM sync_state WHERE key='erase-checkpoint')", ()).await?;
        let row = rows.next().await?.unwrap();
        let pending = row.get::<i64>(0)? != 0;
        let mut erased = pending || row.get::<i64>(1)? != 0;
        drop(row);
        drop(rows);
        let mut changed = false;
        let mut lexical_cleared = false;
        let mut check_base = !force && !pending;
        let mut additions = None;
        loop {
            let mut rows = tx
                .query(
                    "SELECT item,id FROM sync_incoming ORDER BY id LIMIT 256",
                    (),
                )
                .await?;
            let mut items = Vec::new();
            let mut bytes = 0;
            while let Some(row) = rows.next().await? {
                let encoded = row.get::<Vec<u8>>(0)?;
                bytes += encoded.len();
                items.push(Item::staged(&row.get::<String>(1)?, &encoded)?);
                if bytes >= 4 * 1024 * 1024 {
                    break;
                }
            }
            drop(rows);
            if items.is_empty() {
                break;
            }
            if std::mem::take(&mut check_base) {
                let version = self.lexical_version().await?;
                let verified = *self.lexical_proof.lock().unwrap() == Some(version);
                if Additions::check_base(&tx, verified).await? {
                    additions = Some(Additions::default());
                }
            }
            for item in items {
                let applied = self
                    .apply_published(&item, None, &mut lexical_cleared)
                    .await?;
                // Preserve the ID's ordinal through staging -> publication.
                // Rollback restores both representations on a later failure.
                tx.execute("DELETE FROM sync_incoming WHERE id=?", [item.id.as_str()])
                    .await?;
                // A discarded staged original may already have a tombstone.
                erased |= item.envelope.is_none() || !applied;
                if item.envelope.is_none() {
                    additions = None;
                } else if applied && let Some(delta) = &mut additions {
                    delta.ids.insert(item.id);
                }
                changed |= applied;
            }
        }
        if erased {
            tx.execute(
                "INSERT OR REPLACE INTO sync_state VALUES('erase-checkpoint',random())",
                (),
            )
            .await?;
        }
        if !force && !changed && !pending && !erased {
            tx.rollback().await?;
            return super::publication::settle_wal(&self.db).await;
        }
        if force || changed || pending {
            if let Some(barrier) = &self.read_barrier {
                let _publication = barrier.write().await;
                barrier.clear_reader();
            }
            let _publication = crate::diagnostics::sync::start("local_indexing");
            let _indexing = self
                .read_barrier
                .as_ref()
                .map(|barrier| barrier.begin_indexing());
            let database = Builder::new_local(&self.path).build().await?;
            let mut store = Store::open_connection(database, self.db.clone(), true).await?;
            store
                .reconstruct(
                    !force && !pending,
                    additions.as_ref().filter(|a| !a.ids.is_empty()),
                )
                .await?;
        }
        let mut readers = if let Some(barrier) = &self.read_barrier {
            Some(barrier.write().await)
        } else {
            None
        };
        // Sample the external version under the writer lock. FTS may flush
        // buffered segments during commit, so read our change count afterwards.
        let version = if force || changed || pending {
            Some(self.lexical_version().await?.0)
        } else {
            None
        };
        tx.commit().await?;
        if let Some(version) = version {
            *self.lexical_proof.lock().unwrap() = Some((version, self.db.total_changes()));
        }
        if let Some(barrier) = &self.read_barrier {
            barrier.clear_reader();
        }
        if (force || changed || pending)
            && let Some(readers) = readers.as_mut()
        {
            **readers = None;
        }
        if erased {
            super::publication::checkpoint_erasure(&self.db).await?;
        } else {
            super::publication::settle_wal(&self.db).await?;
        }
        self.db.execute_batch("PRAGMA shrink_memory").await?;
        Ok(())
    }
}

#[cfg(test)]
mod schema_tests {
    use super::*;
    fn item(id: &str) -> Item {
        item_with_body(id, "Original bytes.")
    }
    fn item_with_body(id: &str, body: &str) -> Item {
        let envelope = serde_json::json!({"id":id,"body":body}).to_string();
        Item {
            id: id.into(),
            envelope_hash: Some(hash(envelope.as_bytes())),
            body_hash: Some(hash(body.as_bytes())),
            envelope: Some(envelope),
        }
    }

    #[tokio::test]
    async fn full_disk_keeps_originals_and_staging_for_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("full.db");
        let replica = Replica::open(&path).await.unwrap();
        let original = item("a");
        let incoming = item_with_body("b", &"Original bytes.\n".repeat(2048));
        replica.apply(&original, None).await.unwrap();
        replica.finish().await.unwrap();
        replica.apply(&incoming, None).await.unwrap();

        // Limit this writer to its current file size, leaving the host disk alone.
        let mut rows = replica.db.query("PRAGMA page_count", ()).await.unwrap();
        let pages: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
        drop(rows);
        replica
            .db
            .execute_batch(&format!("PRAGMA max_page_count={pages}"))
            .await
            .unwrap();
        let error = replica.finish().await.unwrap_err();
        assert!(error.to_string().contains("disk is full"), "{error}");
        drop(replica);

        let replica = Replica::open(&path).await.unwrap();
        let mut rows = replica
            .db
            .query(
                "SELECT (SELECT count(*) FROM records), (SELECT id FROM sync_incoming)",
                (),
            )
            .await
            .unwrap();
        let row = rows.next().await.unwrap().unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), 1);
        assert_eq!(row.get::<String>(1).unwrap(), "b");
        drop(row);
        drop(rows);
        replica.finish().await.unwrap();
        for expected in [original, incoming] {
            let actual = replica.get(&expected.id, None).await.unwrap().unwrap();
            assert_eq!(actual.envelope, expected.envelope);
        }
        Store::open(&path).await.unwrap().integrity().await.unwrap();
    }

    #[tokio::test]
    async fn incremental_catalog_does_not_materialize_unrelated_headers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("headers.db");
        let r = Replica::open(&path).await.unwrap();
        for id in ["a", "c", "d"] {
            r.apply(&item(id), None).await.unwrap();
        }
        r.finish().await.unwrap();
        let tx = r.transaction(TransactionBehavior::Immediate).await.unwrap();
        assert!(Additions::compatible(&tx).await.unwrap());
        r.apply_published(&item("b"), None, &mut false)
            .await
            .unwrap();
        let db = Builder::new_local(&path).build().await.unwrap();
        let mut writer = Store::open_connection(db, r.db.clone(), true)
            .await
            .unwrap();
        let delta = Additions {
            ids: ["b".to_owned()].into(),
        };
        writer.reconstruct(true, Some(&delta)).await.unwrap();
        assert_eq!(writer.records.keys().collect::<Vec<_>>(), ["b"]);
        tx.commit().await.unwrap();
        Store::open(&path).await.unwrap().integrity().await.unwrap();
    }

    #[tokio::test]
    async fn sync_remaps_unchanged_annotations_and_matches_a_full_rebuild() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("remap.db");
        let records = ["b", "c", "d", "e", "f", "g"]
            .into_iter()
            .map(|id| {
                serde_json::from_value(serde_json::json!({
                    "id":id,"body":format!("Cache invalidation policy for document {id}.")
                }))
                .unwrap()
            })
            .collect();
        let mut store = Store::build(&path, records).await.unwrap();
        store.db.execute_batch(
            "UPDATE pos_relations SET identity='stale' WHERE record='c';
             UPDATE pos_relations SET body_hash='different' WHERE record='d';
             UPDATE pos_relations SET data=CAST(json_set(CAST(data AS TEXT),'$[0][0]',999) AS BLOB) WHERE record='e';
             UPDATE pos_relations SET data=CAST('{}' AS BLOB) WHERE record='f';
             UPDATE pos_relations SET data='{}' WHERE record='g';"
        ).await.unwrap();
        let earlier = item("a");
        store
            .records
            .insert("a".into(), earlier.validate(None).unwrap().unwrap());
        store.make_rows();
        let saved = store.sync_annotations().await.unwrap();
        assert_eq!(saved.len(), 3);
        assert!(saved.contains_key(&2) && saved.contains_key(&5) && saved.contains_key(&6));
        drop(store);

        async fn snapshot(
            path: &Path,
            ctx: &crate::storage::Context,
        ) -> (Vec<Vec<u8>>, serde_json::Value) {
            let mut store = Store::open(path).await.unwrap();
            let mut rows = store
                .db
                .query("SELECT data FROM ordered_pos ORDER BY block", ())
                .await
                .unwrap();
            let mut data = Vec::new();
            while let Some(row) = rows.next().await.unwrap() {
                data.push(row.get(0).unwrap());
            }
            drop(rows);
            let page = store.agent("cache invalidation policy", ctx).await.unwrap();
            assert!(page.iter().any(|call| !call.cards.is_empty()));
            (data, serde_json::to_value(page).unwrap())
        }
        let ctx = crate::storage::Context::default();
        let replica = Replica::open(&path).await.unwrap();
        replica.apply(&earlier, None).await.unwrap();
        replica.finish().await.unwrap();
        let synced = snapshot(&path, &ctx).await;
        replica.rebuild().await.unwrap();
        assert_eq!(synced, snapshot(&path, &ctx).await);
    }

    #[tokio::test]
    async fn incremental_publication_preserves_stable_rows_and_matches_rebuild() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("incremental.db");
        let records = ["b","d"].into_iter().map(|id| serde_json::from_value(serde_json::json!({
            "id":id, "stale_after":if id=="b" {"2077-01-01"} else {"2100-01-01"}, "body":format!("# Cache policy {id}\n[Existing target](b) Cache invalidation uses CacheKey01. Check the second sentence here.\n## More\n{}","Several additional words about storage. ".repeat(50))
        })).unwrap()).collect();
        drop(Store::build(&path, records).await.unwrap());
        let replica = Replica::open(&path).await.unwrap();
        async fn snapshot(path: &Path) -> (Vec<Vec<u8>>, Vec<serde_json::Value>) {
            let mut store = Store::open(path).await.unwrap();
            store.integrity().await.unwrap();
            let mut bytes = Vec::new();
            for sql in [
                "SELECT emb FROM ordered_vectors ORDER BY id",
                "SELECT CAST(json_array(source,target) AS BLOB) FROM nav_links ORDER BY source,target",
                "SELECT CAST(json_array(term,ordinal) AS BLOB) FROM beam_terms ORDER BY ordinal",
                "SELECT CAST(json_array(block,ordinal,hex(emb)) AS BLOB) FROM ordered_means ORDER BY ordinal",
                "SELECT data FROM ordered_pos ORDER BY block",
                "SELECT metadata FROM fallback_artifacts ORDER BY kind",
                "SELECT data FROM ordered_sections ORDER BY id",
                "SELECT CAST(json_array(n.surface,s.df,s.ord) AS BLOB) FROM nav_surface s JOIN nav_lexemes n ON n.id=s.word ORDER BY s.ord",
                "SELECT CAST(json_array(n.surface,o.id) AS BLOB) FROM surface_first f JOIN block_order o ON o.physical=f.block JOIN nav_lexemes n ON n.id=f.word ORDER BY n.surface",
                "SELECT CAST(json_array(n.surface,w.block) AS BLOB) FROM ordered_words w JOIN nav_lexemes n ON n.id=w.word ORDER BY n.surface,w.block",
                "SELECT CAST(json_array(n.surface,w.section,w.flags) AS BLOB) FROM ordered_section_words w JOIN nav_lexemes n ON n.id=w.word ORDER BY n.surface,w.section",
                "SELECT CAST(json_array(kind,tree,block) AS BLOB) FROM ordered_tree_rows ORDER BY kind,tree,block",
                "SELECT CAST(json_array(record,ordinal,eligible,expires) AS BLOB) FROM record_read_index ORDER BY ordinal",
                "SELECT CAST(json_array(expires,blocks,length) AS BLOB) FROM record_expiry_totals ORDER BY expires",
            ] {
                let mut rows = store.db.query(sql, ()).await.unwrap();
                while let Some(row) = rows.next().await.unwrap() {
                    bytes.push(row.get(0).unwrap());
                }
            }
            for kind in [
                "forms",
                "beam",
                crate::retrieval::fallback::SENTENCE_DICTIONARY,
            ] {
                let (_, matrix) = store
                    .fallback_artifact::<serde_json::Value>(kind)
                    .await
                    .unwrap()
                    .unwrap();
                for chunk in matrix.chunks() {
                    bytes.push(bytemuck::cast_slice(chunk).to_vec());
                }
            }
            let mut pages = Vec::new();
            for q in [
                "cache invalidation",
                "CacheKey01",
                "additional storage words",
                "original bytes",
                "writer:author repeated content",
                "CaseKey01 second sentence",
                "shared second sentence",
                "Next repeated content",
                "writer:author CaseKey01",
            ] {
                pages.push(
                    serde_json::to_value(store.agent(q, &Default::default()).await.unwrap())
                        .unwrap(),
                );
            }
            (bytes, pages)
        }
        for id in ["z", "c", "a", "d"] {
            if id != "d" {
                replica
                    .db
                    .execute_batch(
                        "CREATE TEMP TRIGGER stable_section BEFORE DELETE ON main.sections
                     BEGIN SELECT RAISE(ABORT,'stable section'); END;
                     CREATE TEMP TRIGGER stable_pos BEFORE DELETE ON main.pos_relations
                     BEGIN SELECT RAISE(ABORT,'stable pos'); END;
                     CREATE TEMP TRIGGER stable_generation BEFORE UPDATE ON main.pos_relations
                     BEGIN SELECT RAISE(ABORT,'retained POS row changed'); END;
                     CREATE TEMP TRIGGER stable_headers BEFORE DELETE ON main.record_headers
                     BEGIN SELECT RAISE(ABORT,'stable header'); END;
                     CREATE TEMP TRIGGER stable_surface BEFORE DELETE ON main.nav_surface
                     BEGIN SELECT RAISE(ABORT,'stable surface'); END;
                     CREATE TEMP TRIGGER stable_links BEFORE DELETE ON main.nav_links
                     BEGIN SELECT RAISE(ABORT,'stable links'); END;
                     CREATE TEMP TRIGGER stable_tree BEFORE DELETE ON main.nav_trees
                     WHEN old.record='d' BEGIN SELECT RAISE(ABORT,'stable tree'); END;
                     CREATE TEMP TRIGGER stable_member BEFORE DELETE ON main.nav_tree_rows
                     WHEN EXISTS(SELECT 1 FROM nav_blocks WHERE id=old.block AND record='d')
                     BEGIN SELECT RAISE(ABORT,'stable tree member'); END;
                     CREATE TEMP TRIGGER stable_chunk BEFORE DELETE ON main.fallback_vectors
                     WHEN old.kind IN ('forms','sentences-dictionary-v1')
                     BEGIN SELECT RAISE(ABORT,'retained vector chunk'); END;
                     CREATE TEMP TRIGGER stable_mean BEFORE DELETE ON main.section_means
                     BEGIN SELECT RAISE(ABORT,'stable mean'); END;
                     CREATE TEMP TRIGGER stable_beam BEFORE DELETE ON main.beam_terms
                     BEGIN SELECT RAISE(ABORT,'stable beam'); END;
                     CREATE TEMP TRIGGER stable_nav BEFORE DELETE ON main.nav_blocks
                     BEGIN SELECT RAISE(ABORT,'stable navigation'); END;
                     CREATE TEMP TRIGGER stable_catalog BEFORE DELETE ON main.record_read_index
                     BEGIN SELECT RAISE(ABORT,'stable catalog'); END;",
                    )
                    .await
                    .unwrap();
            }
            if id == "c" {
                let mut inserted = item("cc");
                let body =
                    "Éclair [earlier](d) words about CacheKey02. More words about storage here.";
                let envelope =
                    serde_json::json!({"id":"cc","body":body,"stale_after":"2100-01-01"})
                        .to_string();
                inserted.envelope_hash = Some(hash(envelope.as_bytes()));
                inserted.body_hash = Some(hash(body.as_bytes()));
                inserted.envelope = Some(envelope);
                assert!(replica.apply(&inserted, None).await.unwrap());
            }
            let change = if id == "d" {
                Item {
                    id: id.into(),
                    envelope: None,
                    envelope_hash: None,
                    body_hash: None,
                }
            } else if id == "z" {
                let mut child = item(id);
                let envelope = serde_json::json!({"id":id,"body":"Original bytes.","parent":"b","stale_after":"2099-01-01","source_path":"guide/child.md"}).to_string();
                child.envelope_hash = Some(hash(envelope.as_bytes()));
                child.envelope = Some(envelope);
                child
            } else {
                item(id)
            };
            assert!(replica.apply(&change, None).await.unwrap());
            replica.finish().await.unwrap();
            replica
                .db
                .execute_batch(
                    "DROP TRIGGER IF EXISTS stable_mean; DROP TRIGGER IF EXISTS stable_beam; DROP TRIGGER IF EXISTS stable_section; DROP TRIGGER IF EXISTS stable_pos; DROP TRIGGER IF EXISTS stable_generation; DROP TRIGGER IF EXISTS stable_headers; DROP TRIGGER IF EXISTS stable_tree; DROP TRIGGER IF EXISTS stable_member; DROP TRIGGER IF EXISTS stable_chunk; DROP TRIGGER IF EXISTS stable_nav; DROP TRIGGER IF EXISTS stable_catalog; DROP TRIGGER IF EXISTS stable_surface; DROP TRIGGER IF EXISTS stable_links;",
                )
                .await
                .unwrap();
            let before = snapshot(&path).await;
            replica.rebuild().await.unwrap();
            let after = snapshot(&path).await;
            assert!(before.0 == after.0, "different derived bytes after {id}");
            assert_eq!(before.1, after.1, "different page after {id}");
        }
        // Multiple overlapping hash ranges without a rebuild between batches.
        // Include late link targets, duplicate form spellings and sentence rows.
        for batch in 0..3 {
            for i in 0..9 {
                // Eight documents qualify. The ninth retires only this form
                // from earlier means while preserving other occurrences.
                let rare = if batch == 0 && i == 8 {
                    ""
                } else {
                    " RareKey88 RareKey88"
                };
                let body = format!(
                    "# CaseKey01 and alphaBeta{i}{rare}\nUnique{} words for this document. A shared second sentence appears here. [guide](target.md)\n## Next\nCaseKey01 has repeated content.",
                    (b'a' + (9 * batch + i) as u8) as char
                );
                let id = format!("{}-{batch}-{i}", &hash(body.as_bytes())[..16]);
                let envelope = serde_json::json!({"id":id,"body":body,"source_path":if batch==2 && i==1 {"target.md"} else {"source.md"},"writer":"author"}).to_string();
                let item = Item {
                    id,
                    body_hash: Some(hash(body.as_bytes())),
                    envelope_hash: Some(hash(envelope.as_bytes())),
                    envelope: Some(envelope),
                };
                replica.apply(&item, None).await.unwrap();
            }
            replica.finish().await.unwrap();
        }
        let mut store = Store::open(&path).await.unwrap();
        assert!(store.replica_base().await.unwrap().is_some());
        let mut keys = replica
            .db
            .query("SELECT count(*) FROM block_order WHERE id<>physical", ())
            .await
            .unwrap();
        assert!(keys.next().await.unwrap().unwrap().get::<i64>(0).unwrap() > 0);
        drop(keys);
        let mut record = replica
            .db
            .query(
                "SELECT record FROM ordered_blocks WHERE id<>0 ORDER BY id LIMIT 1",
                (),
            )
            .await
            .unwrap();
        let forgotten: String = record.next().await.unwrap().unwrap().get(0).unwrap();
        drop(record);
        drop(store);
        let before = snapshot(&path).await;
        let copy = dir.path().join("rebuilt.db");
        replica
            .db
            .execute("VACUUM INTO ?", [copy.to_str().unwrap()])
            .await
            .unwrap();
        Replica::open(&copy).await.unwrap().rebuild().await.unwrap();
        let rebuilt = snapshot(&copy).await;
        assert!(before.0 == rebuilt.0, "multi-batch derived bytes");
        assert_eq!(before.1, rebuilt.1);
        let mut store = Store::open(&path).await.unwrap();
        store.forget(&forgotten).await.unwrap();
        store.integrity().await.unwrap();
        drop(store);
        replica.apply(&item("zz"), None).await.unwrap();
        replica.finish().await.unwrap();
        let after = snapshot(&path).await;
        replica.rebuild().await.unwrap();
        let rebuilt = snapshot(&path).await;
        assert!(after.0 == rebuilt.0);
        assert_eq!(after.1, rebuilt.1);
    }

    #[tokio::test]
    async fn integrity_detects_missing_derived_rows_before_rebuild() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("derived.db");
        let records = [serde_json::json!({"id":"a","body":"# Food\nBanana cake recipe and HoneyCake88. [source](b) More text on this topic.","source_path":"notes/test.md"}),
            serde_json::json!({"id":"b","body":"# Gardening\nSunlight helps the flowering garden grow. Enjoy the first day of spring."})]
            .into_iter().map(|r|serde_json::from_value(r).unwrap()).collect();
        drop(Store::build(&path, records).await.unwrap());
        let replica = Replica::open(&path).await.unwrap();
        for table in [
            "nav_links",
            "record_basenames",
            "nav_section_words",
            "pos_pair_lookup",
            "pos_relations",
            "record_index_totals",
            "record_expiry_totals",
            "section_means",
            "fallback_order",
        ] {
            let store = Store::open(&path).await.unwrap();
            assert!(
                replica
                    .db
                    .execute(&format!("DELETE FROM {table}"), ())
                    .await
                    .unwrap()
                    > 0,
                "{table}"
            );
            assert!(store.integrity().await.is_err(), "{table}");
            drop(store);
            replica.rebuild().await.unwrap();
            Store::open(&path).await.unwrap().integrity().await.unwrap();
        }
    }

    #[tokio::test]
    async fn partial_index_damage_is_detected_and_rebuild_restores_coverage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("partial.db");
        let records = [
            (
                "a",
                "# Orchard\nExceptional orange tulips.\n## Tulips\nExceptional blooms.",
            ),
            ("b", "No relevant content."),
        ]
        .into_iter()
        .map(|(id, body)| serde_json::from_value(serde_json::json!({"id":id,"body":body})).unwrap())
        .collect();
        let store = Store::build(&path, records).await.unwrap();
        store.integrity().await.unwrap();
        for damage in [
            "DELETE FROM nav_blocks WHERE id=1",
            "UPDATE nav_blocks SET record='b' WHERE id=1",
            "UPDATE nav_blocks SET start=10000 WHERE id=1",
            "DELETE FROM nav_tree_rows WHERE block=2 AND tree=0",
            "UPDATE nav_section_words SET flags=0 WHERE section=0",
            "UPDATE nav_sections SET data=x'00' WHERE id=0",
            "UPDATE record_read_index SET eligible=1 WHERE record='a'",
            "UPDATE record_read_index SET ordinal=20 WHERE record='a'",
            "UPDATE record_index_totals SET length=length+1 WHERE record='a'",
            "UPDATE record_headers SET data=CAST(json_set(CAST(data AS TEXT),'$.label','changed') AS BLOB) WHERE record='a'",
            "DELETE FROM sync_sizes WHERE id='a'",
            "DELETE FROM nav_block_words WHERE block=2 AND word IN (SELECT word FROM nav_block_words WHERE block=1)",
            "UPDATE nav_surface SET df=99",
            "UPDATE nav_lexemes SET norm='wrong'",
            "UPDATE projections SET value=CAST('{\"closed\":[\"future\"],\"superseded\":[]}' AS BLOB) WHERE key='validity'",
        ] {
            let tx = store.publication_transaction().await.unwrap();
            assert!(tx.execute(damage, ()).await.unwrap() > 0, "{damage}");
            assert!(
                matches!(store.integrity().await, Err(Error::Invalid(_))),
                "{damage}"
            );
            tx.rollback().await.unwrap();
        }
        store
            .db
            .execute("DELETE FROM nav_tree_rows WHERE block=2 AND tree=0", ())
            .await
            .unwrap();
        Replica::open(&path).await.unwrap().rebuild().await.unwrap();
        Store::open(&path).await.unwrap().integrity().await.unwrap();
    }

    #[tokio::test]
    async fn legacy_nul_ids_roundtrip_without_aliasing_the_prefix() {
        use crate::storage::bundle::{Selection, import_bundle, stage};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.db");
        let r = Replica::open(&path).await.unwrap();
        let legacy = item("a\0b");
        let prefix = item("a");
        r.apply(&prefix, None).await.unwrap();
        r.finish().await.unwrap();
        let entry = Entry {
            id: legacy.id.clone(),
            hash: legacy.envelope_hash.clone(),
        };
        assert!(r.needs(&entry).await.unwrap());
        r.apply(&legacy, None).await.unwrap();
        r.apply(&item("other"), None).await.unwrap();
        r.finish().await.unwrap();
        assert!(!r.needs(&entry).await.unwrap());
        assert_eq!(
            r.inventory(false, None, None)
                .await
                .unwrap()
                .into_iter()
                .map(|e| e.id)
                .collect::<Vec<_>>(),
            ["a", "a\0b", "other"]
        );
        let mut store = Store::open(&path).await.unwrap();
        store.integrity().await.unwrap();
        assert_eq!(
            store.resolve_loaded("a\0b", None).await.unwrap().0.id,
            "a\0b"
        );
        let target = Replica::open(&dir.path().join("target.db")).await.unwrap();
        for forgotten in [false, true] {
            if forgotten {
                store.forget("a\0b").await.unwrap();
            }
            let mut bytes = Vec::new();
            store
                .export_bundle(
                    &Selection {
                        all_states: true,
                        ..Default::default()
                    },
                    &mut bytes,
                )
                .await
                .unwrap();
            import_bundle(&target, stage(&mut bytes.as_slice()).unwrap())
                .await
                .unwrap();
            assert_eq!(
                target.get("a", None).await.unwrap().unwrap().envelope,
                prefix.envelope
            );
            assert_eq!(
                target.get("a\0b", None).await.unwrap().unwrap().envelope,
                if forgotten {
                    None
                } else {
                    legacy.envelope.clone()
                }
            );
            assert!(target.get("other", None).await.unwrap().is_some());
            Store::open(&target.path)
                .await
                .unwrap()
                .integrity()
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn nul_ids_are_rejected_and_sql_text_is_never_truncated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nul.db");
        let r = Replica::open(&path).await.unwrap();
        let local =
            serde_json::from_value(serde_json::json!({"id":"a\0b","body":"local"})).unwrap();
        assert!(Store::build(&path, vec![local]).await.is_err());
        assert!(r.apply(&item(""), None).await.is_err());
        assert!(
            r.apply(
                &Item {
                    id: String::new(),
                    envelope: None,
                    envelope_hash: None,
                    body_hash: None
                },
                None
            )
            .await
            .is_err()
        );
        assert_eq!(r.source_snapshot().await.unwrap(), 0);
        let mut rows =
            r.db.query("SELECT ?1,CAST(?1 AS BLOB),CAST(x'80' AS TEXT)", ["a\0b"])
                .await
                .unwrap();
        let row = rows.next().await.unwrap().unwrap();
        assert_eq!(row.get::<String>(0).unwrap(), "a\0b");
        assert_eq!(
            row.get_value(0).unwrap(),
            libsql::Value::Text("a\0b".into())
        );
        assert_eq!(
            row.get_value(1).unwrap(),
            libsql::Value::Blob(b"a\0b".to_vec())
        );
        for result in [row.get::<String>(1), row.get::<String>(2)] {
            assert!(matches!(result, Err(libsql::Error::InvalidColumnType)));
        }
        assert!(matches!(
            row.get_value(2),
            Err(libsql::Error::InvalidColumnType)
        ));
        assert!(matches!(
            row.get_str(2),
            Err(libsql::Error::InvalidColumnType)
        ));
        drop(row);
        drop(rows);
        let record = serde_json::from_value(
            serde_json::json!({"id":"a","body":"abc\0def","source_path":"test\0path.md"}),
        )
        .unwrap();
        let store = Store::build(&path, vec![record]).await.unwrap();
        store.integrity().await.unwrap();
        r.rebuild().await.unwrap();
        Store::open(&path).await.unwrap().integrity().await.unwrap();
    }

    #[tokio::test]
    async fn stripped_pos_evidence_is_diagnosed_and_recomputed_on_import() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pos.db");
        let rec = serde_json::from_value(
            serde_json::json!({"id":"a","body":"Banana cake recipe and HoneyCake88."}),
        )
        .unwrap();
        let store = Store::build(&path, vec![rec]).await.unwrap();
        let read = || async {
            let mut rows = store
                .db
                .query("SELECT data FROM pos_relations WHERE record='a'", ())
                .await
                .unwrap();
            rows.next()
                .await
                .unwrap()
                .unwrap()
                .get::<Vec<u8>>(0)
                .unwrap()
        };
        let before = read().await;
        let mut stripped: serde_json::Value = serde_json::from_slice(&before).unwrap();
        for unit in stripped.as_array_mut().unwrap() {
            unit[2] = serde_json::json!([]);
        }
        let damaged = serde_json::to_vec(&stripped).unwrap();
        assert_ne!(before, damaged);
        store
            .db
            .execute("UPDATE pos_relations SET data=?", [damaged])
            .await
            .unwrap();
        assert!(store.integrity().await.is_err());
        let replica = Replica::open(&path).await.unwrap();
        replica.apply(&item("b"), None).await.unwrap();
        replica.finish().await.unwrap();
        assert_eq!(read().await, before);
        Store::open(&path).await.unwrap().integrity().await.unwrap();
    }

    #[tokio::test]
    async fn lexical_proof_covers_staging_but_not_another_writer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proof.db");
        let r = Replica::open(&path).await.unwrap();
        r.apply(&item("a"), None).await.unwrap();
        r.finish().await.unwrap();
        r.apply_group(&[item("b"), item("c")], None).await.unwrap();
        let before = r.lexical_version().await.unwrap();
        assert_eq!(*r.lexical_proof.lock().unwrap(), Some(before));
        let other = Replica::open(&path).await.unwrap();
        other
            .db
            .execute("UPDATE fts_docsize SET sz=x'000100' WHERE id=1", ())
            .await
            .unwrap();
        assert_ne!(before, r.lexical_version().await.unwrap());
        r.finish().await.unwrap();
        Store::open(&path).await.unwrap().integrity().await.unwrap();
    }

    #[tokio::test]
    async fn forget_recovers_pairs_when_incremental_generation_is_lost() {
        for damage in [
            "DELETE FROM projections WHERE key='pos-generation-v1'",
            "UPDATE projections SET value='bad' WHERE key='pos-generation-v1'",
            "UPDATE projections SET value=CAST('[[],[]]' AS BLOB) WHERE key='pos-generation-v1'",
            "UPDATE projections SET value=x'7b' WHERE key='pos-generation-v1'",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("pairs.db");
            let keep = item_with_body("keep", "We use a local cache for fast access.");
            let r = Replica::open(&path).await.unwrap();
            r.apply(&keep, None).await.unwrap();
            r.finish().await.unwrap();
            r.apply(&item("drop"), None).await.unwrap();
            r.finish().await.unwrap();
            assert!(
                r.db.execute("DELETE FROM pos_pair_lookup", ())
                    .await
                    .unwrap()
                    > 0
            );
            assert_eq!(r.db.execute(damage, ()).await.unwrap(), 1);
            let mut store = Store::open(&path).await.unwrap();
            store.forget("drop").await.unwrap();
            store.integrity().await.unwrap();
            let mut rows =
                r.db.query("SELECT 1 FROM pos_pair_lookup LIMIT 1", ())
                    .await
                    .unwrap();
            assert!(rows.next().await.unwrap().is_some());
        }
    }

    #[tokio::test]
    async fn failed_stem_check_preserves_staging_for_retry() {
        let dir = tempfile::tempdir().unwrap();
        let r = Replica::open(&dir.path().join("check.db")).await.unwrap();
        r.apply(&item("a"), None).await.unwrap();
        r.finish().await.unwrap();
        r.apply(&item("b"), None).await.unwrap();
        let r = Replica::open(&r.path).await.unwrap();
        // Shadow just the FTS command, leaving the real stem_content intact.
        r.db.execute_batch(
            "CREATE TEMP TABLE stem(stem,rank);
            CREATE TEMP TRIGGER fail_check BEFORE INSERT ON stem BEGIN
                SELECT RAISE(ABORT,'injected stem check failure');
            END;",
        )
        .await
        .unwrap();
        assert!(
            r.finish()
                .await
                .unwrap_err()
                .to_string()
                .contains("injected stem check failure")
        );
        let mut rows =
            r.db.query("SELECT id FROM sync_incoming", ())
                .await
                .unwrap();
        assert_eq!(
            rows.next()
                .await
                .unwrap()
                .unwrap()
                .get::<String>(0)
                .unwrap(),
            "b"
        );
        drop(rows);
        r.db.execute_batch("DROP TABLE temp.stem").await.unwrap();
        r.finish().await.unwrap();
        Store::open(&r.path)
            .await
            .unwrap()
            .integrity()
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn warm_stem_recovery() {
        for damage in [
            "UPDATE stem_data SET block=x'ffffffffffff' WHERE id=10",
            "DELETE FROM stem_data WHERE id=10",
            "DELETE FROM stem_data",
        ] {
            for mode in ["add", "erase", "rebuild", "forget", "empty"] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("warm.db");
                let r = Replica::open(&path).await.unwrap();
                if mode == "empty" {
                    r.rebuild().await.unwrap();
                } else {
                    r.apply(&item("a"), None).await.unwrap();
                    r.apply(&item("b"), None).await.unwrap();
                    r.finish().await.unwrap();
                }
                let mut store = Store::open(&path).await.unwrap();
                if mode == "forget" {
                    store.integrity().await.unwrap();
                    store.db.execute_batch(damage).await.unwrap();
                    store.forget("b").await.unwrap();
                } else {
                    store.db.execute_batch(damage).await.unwrap();
                    if mode == "rebuild" {
                        r.rebuild().await.unwrap();
                    } else {
                        let change = if mode == "erase" {
                            Item {
                                id: "b".into(),
                                envelope: None,
                                envelope_hash: None,
                                body_hash: None,
                            }
                        } else {
                            item("c")
                        };
                        r.apply(&change, None).await.unwrap();
                        if mode == "erase" {
                            r.db.execute_batch("CREATE TEMP TRIGGER fail_erase BEFORE DELETE ON records BEGIN SELECT RAISE(ABORT,'rollback erasure'); END;").await.unwrap();
                            assert!(
                                r.finish()
                                    .await
                                    .unwrap_err()
                                    .to_string()
                                    .contains("rollback erasure")
                            );
                            r.db.execute_batch("DROP TRIGGER temp.fail_erase")
                                .await
                                .unwrap();
                            let mut rows=r.db.query("SELECT 1 FROM records JOIN sync_incoming USING(id) WHERE id='b' AND NOT EXISTS(SELECT 1 FROM tombstones)",()).await.unwrap();
                            assert!(rows.next().await.unwrap().is_some());
                        }
                        r.finish().await.unwrap();
                    }
                }
                store.integrity().await.unwrap();
                let mut rows =
                    r.db.query("SELECT count(*) FROM stem WHERE stem MATCH 'original'", ())
                        .await
                        .unwrap();
                assert_eq!(
                    rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
                    match mode {
                        "add" => 3,
                        "rebuild" => 2,
                        _ => 1,
                    },
                    "{mode}: {damage}"
                );
            }
        }
    }

    #[tokio::test]
    async fn untyped_publication_markers() {
        for key in [
            "pos-pair-lookup-v1",
            "replica-base-v1",
            "replica-coverage-v1",
        ] {
            for bad in ["'bad'", "123", "1.5"] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("marker.db");
                let r = Replica::open(&path).await.unwrap();
                r.apply(
                    &item_with_body("a", "We use a local cache for fast access."),
                    None,
                )
                .await
                .unwrap();
                r.finish().await.unwrap();
                let damage = format!("UPDATE projections SET value={bad} WHERE key=?");
                assert_eq!(r.db.execute(&damage, [key]).await.unwrap(), 1);
                let store = Store::open(&path).await.unwrap();
                store.integrity().await.unwrap();
                assert_eq!(r.db.execute(&damage, [key]).await.unwrap(), 1);
                r.apply(&item("b"), None).await.unwrap();
                r.finish().await.unwrap();
                store.integrity().await.unwrap();
                let mut store = Store::open(&path).await.unwrap();
                let query = "local cache";
                let expected =
                    serde_json::to_value(store.agent(query, &Default::default()).await.unwrap())
                        .unwrap();
                assert_eq!(store.db.execute(&damage, [key]).await.unwrap(), 1);
                assert_eq!(
                    serde_json::to_value(store.agent(query, &Default::default()).await.unwrap())
                        .unwrap(),
                    expected
                );
                store.forget("b").await.unwrap();
                store.integrity().await.unwrap();
            }
        }
    }

    #[tokio::test]
    async fn invalid_lifecycle_does_not_block_reconstruction() {
        for damage in ["'bad'", "123", "1.5", "x'7b'", "x'5b5d'"] {
            for mode in ["add", "rebuild", "replica"] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("validity.db");
                let r = Replica::open(&path).await.unwrap();
                let original = item("a");
                r.apply(&original, None).await.unwrap();
                let envelope =
                    serde_json::json!({"id":"child","parent":"a","body":"Updated."}).to_string();
                r.apply(
                    &Item {
                        id: "child".into(),
                        envelope_hash: Some(hash(envelope.as_bytes())),
                        body_hash: Some(hash(b"Updated.")),
                        envelope: Some(envelope),
                    },
                    None,
                )
                .await
                .unwrap();
                r.finish().await.unwrap();
                r.db.execute_batch(&format!("UPDATE projections SET value={damage} WHERE key='validity';
                    INSERT OR REPLACE INTO projections SELECT 'replica-coverage-v1',value FROM projections WHERE key='record-read-v1';")).await.unwrap();
                let mut store = Store::open(&path).await.unwrap();
                match mode {
                    "add" => store
                        .add(item("new").validate(None).unwrap().unwrap())
                        .await
                        .unwrap(),
                    "rebuild" => store.rebuild().await.unwrap(),
                    _ => {
                        r.apply(&item("new"), None).await.unwrap();
                        r.finish().await.unwrap();
                    }
                }
                store.integrity().await.unwrap();
                assert_eq!(
                    r.get("a", None).await.unwrap().unwrap().envelope,
                    original.envelope
                );
                let mut rows =
                    r.db.query(
                        "SELECT eligible FROM record_read_index WHERE record='a'",
                        (),
                    )
                    .await
                    .unwrap();
                assert_eq!(
                    rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap() & 1,
                    0
                );
            }
        }
    }

    #[tokio::test]
    async fn missing_lifecycle_cannot_revive_a_forgotten_witness_on_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("forgotten.db");
        let parent = item("parent").validate(None).unwrap().unwrap();
        let child = serde_json::from_value(
            serde_json::json!({"id":"child","body":"New version.","parent":"parent"}),
        )
        .unwrap();
        let mut store = Store::build(&path, vec![parent, child]).await.unwrap();
        store.forget("child").await.unwrap();
        store
            .db
            .execute_batch("DELETE FROM projections WHERE key IN ('validity','record-read-v1')")
            .await
            .unwrap();
        drop(store);
        assert!(
            Store::open(&path)
                .await
                .err()
                .unwrap()
                .to_string()
                .contains("index:rebuild")
        );
        let r = Replica::open(&path).await.unwrap();
        r.rebuild().await.unwrap();
        Store::open(&path).await.unwrap().integrity().await.unwrap();
    }

    #[tokio::test]
    async fn invalid_lifecycle_is_diagnosed_without_changing_originals() {
        for damage in ["'bad'", "123", "1.5", "x'7b'", "x'5b5d'"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("audit.db");
            let r = Replica::open(&path).await.unwrap();
            r.apply(&item("live"), None).await.unwrap();
            r.finish().await.unwrap();
            r.db.execute_batch(&format!(
                "UPDATE projections SET value={damage} WHERE key='validity'"
            ))
            .await
            .unwrap();
            let mut store = Store::open(&path).await.unwrap();
            assert!(
                matches!(store.integrity().await,Err(Error::Invalid(reason)) if reason=="lifecycle coverage mismatch")
            );
            assert!(
                store
                    .forget("live")
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("index:rebuild")
            );
            assert!(
                r.get("live", None)
                    .await
                    .unwrap()
                    .unwrap()
                    .envelope
                    .is_some()
            );
            r.db.execute("DELETE FROM projections WHERE key='record-read-v1'", ())
                .await
                .unwrap();
            assert!(
                Store::open(&path)
                    .await
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("index:rebuild")
            );
            r.rebuild().await.unwrap();
            Store::open(&path).await.unwrap().integrity().await.unwrap();
        }
    }

    #[tokio::test]
    async fn non_blob_projection_recovery() {
        for key in [
            "fallback-read-v1",
            "basenames-v1",
            "block-model-v1",
            "record-read-v1",
            "record-totals-v1",
            "structure",
        ] {
            for bad in ["'bad'", "123", "1.5"] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("projection.db");
                let r = Replica::open(&path).await.unwrap();
                let original = item("a");
                r.apply(&original, None).await.unwrap();
                r.finish().await.unwrap();
                let damage = format!("UPDATE projections SET value={bad} WHERE key=?");
                assert_eq!(r.db.execute(&damage, [key]).await.unwrap(), 1);
                if key == "record-totals-v1" {
                    r.db.execute("DELETE FROM projections WHERE key='record-read-v1'", ())
                        .await
                        .unwrap();
                }
                if key == "block-model-v1" {
                    assert!(
                        Store::open(&path)
                            .await
                            .err()
                            .unwrap()
                            .to_string()
                            .contains("index:rebuild")
                    );
                } else {
                    Store::open(&path).await.unwrap().integrity().await.unwrap();
                }
                assert_eq!(r.db.execute(&damage, [key]).await.unwrap(), 1);
                r.apply(&item("b"), None).await.unwrap();
                r.finish().await.unwrap();
                Store::open(&path).await.unwrap().integrity().await.unwrap();
                assert_eq!(r.db.execute(&damage, [key]).await.unwrap(), 1);
                r.rebuild().await.unwrap();
                Store::open(&path).await.unwrap().integrity().await.unwrap();
                assert_eq!(
                    r.get("a", None).await.unwrap().unwrap().envelope,
                    original.envelope
                );
            }
        }
    }

    #[tokio::test]
    async fn control_ids_in_storage_errors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("errors.db");
        let r = Replica::open(&path).await.unwrap();
        let id = "id\x1b[31m\u{7f}\u{9b}end";
        let raw = item(id);
        let record = raw.validate(None).unwrap().unwrap();
        let check = |error: Error| {
            let text = error.to_string();
            assert!(!text.chars().any(char::is_control), "{text:?}");
            assert!(
                text.contains(r#""id\u001b[31m\u007f\u009bend""#),
                "{text:?}"
            );
        };
        r.apply(&raw, None).await.unwrap();
        let mut store = Store::open(&path).await.unwrap();
        check(store.resolve(id, None).unwrap_err());
        check(store.resolve_loaded(id, None).await.unwrap_err());
        let span = format!("deadbeef0000:0-1{id}");
        for err in [
            store.resolve(&span, None).unwrap_err(),
            store.resolve_loaded(&span, None).await.unwrap_err(),
        ] {
            let text = err.to_string();
            assert!(!text.chars().any(char::is_control));
            assert!(text.contains("deadbeef0000:0-1id"));
        }
        check(store.add(record.clone()).await.unwrap_err());
        r.finish().await.unwrap();
        let mut store = Store::open(&path).await.unwrap();
        check(store.add(record.clone()).await.unwrap_err());
        let other = item_with_body("other", "Other bytes.")
            .validate(None)
            .unwrap()
            .unwrap();
        check(
            store
                .resolve_candidates("a", None, vec![&record, &other])
                .unwrap_err(),
        );
        r.db.execute("UPDATE records SET body_hash='bad'", ())
            .await
            .unwrap();
        check(store.integrity().await.unwrap_err());
    }

    #[tokio::test]
    async fn cold_rebuild_recovers_unreadable_fts_structure_records() {
        for table in ["fts", "stem"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("cold.db");
            let r = Replica::open(&path).await.unwrap();
            let original = item("a");
            r.apply(&original, None).await.unwrap();
            r.finish().await.unwrap();
            assert_eq!(
                r.db.execute(
                    &format!("UPDATE {table}_data SET block=x'ffffffffffff' WHERE id=10"),
                    ()
                )
                .await
                .unwrap(),
                1
            );
            drop(r);
            let r = Replica::open(&path).await.unwrap();
            r.db.execute_batch("CREATE TEMP TRIGGER fail_reset BEFORE DELETE ON sections BEGIN SELECT RAISE(ABORT,'injected rollback'); END;").await.unwrap();
            assert!(
                r.rebuild()
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("injected rollback")
            );
            let mut rows =
                r.db.query(&format!("SELECT block FROM {table}_data WHERE id=10"), ())
                    .await
                    .unwrap();
            assert_eq!(
                rows.next()
                    .await
                    .unwrap()
                    .unwrap()
                    .get::<Vec<u8>>(0)
                    .unwrap(),
                [255; 6]
            );
            drop(rows);
            r.db.execute_batch("DROP TRIGGER temp.fail_reset")
                .await
                .unwrap();
            drop(r);
            let r = Replica::open(&path).await.unwrap();
            r.rebuild().await.unwrap();
            assert_eq!(
                r.get("a", None).await.unwrap().unwrap().envelope,
                original.envelope
            );
            let mut rows =
                r.db.query(
                    &format!("SELECT count(*) FROM {table} WHERE {table} MATCH 'original'"),
                    (),
                )
                .await
                .unwrap();
            assert_eq!(
                rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
                1
            );
            drop(rows);
            Store::open(&path).await.unwrap().integrity().await.unwrap();
        }
    }

    #[tokio::test]
    async fn erasure_recovers_damaged_lexical_indexes() {
        for damage in [
            "UPDATE stem_data SET block=x'80' WHERE id=1",
            "UPDATE stem_data SET block=zeroblob(length(block)) WHERE id>10",
            "UPDATE stem SET text='wrong' WHERE rowid=1",
            "INSERT INTO fts(fts) VALUES('delete-all')",
        ] {
            for mode in ["forget", "finish", "rebuild"] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("erase.db");
                let r = Replica::open(&path).await.unwrap();
                r.apply(&item("a"), None).await.unwrap();
                r.apply(&item_with_body("b", "Discard this."), None)
                    .await
                    .unwrap();
                r.finish().await.unwrap();
                r.db.execute_batch(damage).await.unwrap();
                if mode == "forget" {
                    Store::open(&path).await.unwrap().forget("b").await.unwrap();
                } else {
                    let deletion = Item {
                        id: "b".into(),
                        envelope: None,
                        envelope_hash: None,
                        body_hash: None,
                    };
                    r.apply(&deletion, None).await.unwrap();
                    if mode == "finish" {
                        r.finish().await.unwrap();
                    } else {
                        r.rebuild().await.unwrap();
                    }
                }
                Store::open(&path).await.unwrap().integrity().await.unwrap();
                let mut rows=r.db.query("SELECT (SELECT count(*) FROM fts WHERE fts MATCH 'original'),(SELECT count(*) FROM stem WHERE stem MATCH 'original'),(SELECT count(*) FROM records),(SELECT count(*) FROM tombstones WHERE id='b')",()).await.unwrap();
                let row = rows.next().await.unwrap().unwrap();
                assert_eq!(
                    [0, 1, 2, 3].map(|i| row.get::<i64>(i).unwrap()),
                    [1; 4],
                    "{mode}: {damage}"
                );
            }
        }
    }

    #[tokio::test]
    async fn damaged_lexical_rows_and_validity_require_reconstruction() {
        for damage in [
            "INSERT INTO fts(fts,rowid,heading,body,parts) SELECT 'delete',id,heading,body,parts FROM sections WHERE id=1",
            "INSERT INTO fts(fts) VALUES('delete-all'); INSERT INTO fts(rowid,heading,body,parts) SELECT id,heading,'Replaced words.',parts FROM sections",
            "UPDATE fts_docsize SET sz=x'000100' WHERE id=1",
            "UPDATE stem_data SET block=x'80' WHERE id=1",
            "UPDATE fts_data SET block=x'80' WHERE id=1",
            "UPDATE stem_docsize SET sz=x'00' WHERE id=1",
            "UPDATE stem_data SET block=zeroblob(length(block)) WHERE id>10",
            "DELETE FROM stem WHERE rowid=1",
            "UPDATE stem SET text='wrong' WHERE rowid=1",
            r#"UPDATE projections SET value=CAST('{"closed":["b"],"superseded":[]}' AS BLOB) WHERE key='validity'"#,
            "UPDATE projections SET value=x'7b' WHERE key='validity'",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("lexical.db");
            let r = Replica::open(&path).await.unwrap();
            r.apply(&item("a"), None).await.unwrap();
            r.finish().await.unwrap();
            r.db.execute_batch(damage).await.unwrap();
            assert!(!Additions::compatible(&r.db).await.unwrap(), "{damage}");
            r.apply(&item("b"), None).await.unwrap();
            r.finish().await.unwrap();
            let mut rows=r.db.query("SELECT (SELECT count(*) FROM fts WHERE fts MATCH 'original'),(SELECT count(*) FROM stem WHERE stem MATCH 'original'),eligible FROM record_read_index WHERE record='b'",()).await.unwrap();
            let row = rows.next().await.unwrap().unwrap();
            assert_eq!(
                [0, 1, 2].map(|i| row.get::<i64>(i).unwrap()),
                [2, 2, 3],
                "{damage}"
            );
            drop(row);
            drop(rows);
            Store::open(&path).await.unwrap().integrity().await.unwrap();
            r.db.execute_batch(damage).await.unwrap();
            r.rebuild().await.unwrap();
            Store::open(&path).await.unwrap().integrity().await.unwrap();
        }
    }

    #[tokio::test]
    async fn import_repairs_missing_retained_tree_members() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("postings.db");
        let replica = Replica::open(&path).await.unwrap();
        replica.apply(&item("a"), None).await.unwrap();
        replica.finish().await.unwrap();
        assert_eq!(
            replica
                .db
                .execute("DELETE FROM nav_tree_rows", ())
                .await
                .unwrap(),
            2
        );
        assert!(Store::open(&path).await.unwrap().integrity().await.is_err());
        replica.apply(&item("b"), None).await.unwrap();
        replica.finish().await.unwrap();
        Store::open(&path).await.unwrap().integrity().await.unwrap();
        assert!(Additions::compatible(&replica.db).await.unwrap());
        let mut rows = replica
            .db
            .query("SELECT count(*) FROM ordered_tree_rows WHERE block=1", ())
            .await
            .unwrap();
        assert_eq!(
            rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
            2
        );
    }

    #[tokio::test]
    async fn rebuild_discards_orphans_and_repairs_permuted_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orphan.db");
        let replica = Replica::open(&path).await.unwrap();
        for id in ["a", "b"] {
            replica.apply(&item(id), None).await.unwrap();
        }
        replica.finish().await.unwrap();
        for damage in [
            "DELETE FROM record_headers",
            "UPDATE record_headers SET body_hash='wrong' WHERE record='b'",
            "UPDATE block_order SET physical=999 WHERE id=1",
            "UPDATE block_order SET id=3 WHERE id=1",
            "INSERT INTO block_order VALUES(777,777)",
            "INSERT INTO section_order VALUES(777,777)",
            "INSERT INTO tree_order VALUES(0,777,777)",
            "INSERT INTO surface_first VALUES(777,777)",
            "INSERT INTO vectors SELECT 777,record,emb FROM vectors WHERE id=1",
        ] {
            replica.db.execute(damage, ()).await.unwrap();
            assert!(
                Store::open(&path).await.unwrap().integrity().await.is_err(),
                "{damage}"
            );
            replica.rebuild().await.unwrap();
            Store::open(&path).await.unwrap().integrity().await.unwrap();
        }
        replica.apply(&item("aa"), None).await.unwrap();
        replica.finish().await.unwrap();
        Store::open(&path).await.unwrap().integrity().await.unwrap();
    }

    #[tokio::test]
    async fn missing_base_rebuilds_lifecycle_and_trees_together() {
        for relationship in [
            serde_json::json!({"parent":"target"}),
            serde_json::json!({"close":{"target":"target","reason":"correct"}}),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("lifecycle.db");
            let mut last = relationship;
            last["id"] = "zzz".into();
            last["body"] = "Replacement content.".into();
            let records = [serde_json::json!({"id":"target","body":"# Poster\nCopperplate engraving in the old orchard."}), last]
                .into_iter().map(|r| serde_json::from_value(r).unwrap()).collect();
            let mut store = Store::build(&path, records).await.unwrap();
            store.forget("zzz").await.unwrap();
            // Dense physical IDs alone cannot establish a reusable lifecycle projection.
            store.db.execute_batch("DELETE FROM projections WHERE key='replica-base-v1';
                INSERT OR REPLACE INTO projections SELECT 'replica-coverage-v1',value FROM projections WHERE key='record-read-v1'").await.unwrap();
            drop(store);
            let replica = Replica::open(&path).await.unwrap();
            for id in ["other", "third"] {
                replica.apply(&item(id), None).await.unwrap();
                replica.finish().await.unwrap();
                let mut rows = replica.db.query("SELECT eligible,(SELECT count(*) FROM ordered_tree_rows r JOIN ordered_trees t ON t.kind=r.kind AND t.id=r.tree WHERE t.record='target') FROM record_read_index WHERE record='target'", ()).await.unwrap();
                let row = rows.next().await.unwrap().unwrap();
                assert_eq!(row.get::<i64>(0).unwrap(), 3);
                assert!(row.get::<i64>(1).unwrap() > 0);
            }
        }
    }

    #[tokio::test]
    async fn replica_reuse_rejects_gaps_stale_generations_and_incomplete_vectors() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("guards.db");
        let replica = Replica::open(&path).await.unwrap();
        for id in ["a", "b", "c"] {
            replica.apply(&item(id), None).await.unwrap();
        }
        replica.finish().await.unwrap();
        assert!(Additions::compatible(&replica.db).await.unwrap());
        for invalidate in [
            "UPDATE projections SET value=x'' WHERE key='replica-coverage-v1'",
            "DELETE FROM nav_block_words",
            "DELETE FROM nav_section_words",
            "DELETE FROM nav_tree_rows",
            "INSERT INTO nav_links VALUES('a','b')",
            "INSERT INTO record_basenames VALUES('x','a')",
            "UPDATE nav_lexemes SET norm='changed'",
            "DELETE FROM section_order",
            "DELETE FROM tree_order",
            "UPDATE nav_sections SET ordinal=42",
            "UPDATE nav_trees SET record='wrong'",
            "INSERT INTO pos_pair_lookup VALUES('one','two',1)",
            "UPDATE projections SET value=x'00' WHERE key='block-model-v1'",
            "UPDATE projections SET value=x'00' WHERE key='structure'",
            "DELETE FROM projections WHERE key='record-headers-v1'",
            "DELETE FROM projections WHERE key='validity'",
            "DELETE FROM record_headers WHERE record='a'",
            "DELETE FROM record_index_totals WHERE record='b'",
            "DELETE FROM record_read_index WHERE record='c'",
            "UPDATE block_order SET id=0 WHERE id=1",
            "INSERT INTO block_order VALUES(4,4)",
            "DELETE FROM vectors WHERE id=2",
            "DELETE FROM nav_blocks WHERE id=1",
            "UPDATE record_read_index SET eligible=0 WHERE record='a'",
            "DELETE FROM record_expiry_totals",
            "DELETE FROM surface_first",
            "DELETE FROM nav_surface",
            "DELETE FROM projections WHERE key='replica-coverage-v1'",
            "UPDATE projections SET value=x'01' WHERE key='replica-coverage-v1'",
            "UPDATE vectors SET emb=x'00' WHERE id=1",
        ] {
            let tx = replica
                .transaction(TransactionBehavior::Immediate)
                .await
                .unwrap();
            tx.execute(invalidate, ()).await.unwrap();
            assert!(!Additions::compatible(&tx).await.unwrap(), "{invalidate}");
            tx.rollback().await.unwrap();
        }
        let mut store = Store::open(&path).await.unwrap();
        store.forget("b").await.unwrap();
        drop(store);
        assert!(!Additions::compatible(&replica.db).await.unwrap());
        replica.apply(&item("z"), None).await.unwrap();
        replica.finish().await.unwrap();
        assert!(Additions::compatible(&replica.db).await.unwrap());
        let mut rows = replica
            .db
            .query("SELECT id,record FROM sections ORDER BY id", ())
            .await
            .unwrap();
        for (id, record) in [(1, "a"), (2, "c"), (3, "z")] {
            let row = rows.next().await.unwrap().unwrap();
            assert_eq!(row.get::<i64>(0).unwrap(), id);
            assert_eq!(row.get::<String>(1).unwrap(), record);
        }
        assert!(rows.next().await.unwrap().is_none());
        drop(rows);
        Store::open(&path).await.unwrap().integrity().await.unwrap();
    }

    #[tokio::test]
    async fn publication_never_attempts_to_reinsert_an_existing_original() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("originals.db");
        let replica = Replica::open(&path).await.unwrap();
        replica
            .db
            .execute_batch(
                "CREATE TEMP TRIGGER reject_reinsert BEFORE INSERT ON main.records
             WHEN EXISTS(SELECT 1 FROM records WHERE id=new.id)
             BEGIN SELECT RAISE(ABORT,'redundant original'); END;",
            )
            .await
            .unwrap();
        for id in ["b", "a"] {
            replica.apply(&item(id), None).await.unwrap();
            replica.finish().await.unwrap();
        }
        replica.rebuild().await.unwrap();
        for id in ["a", "b"] {
            assert_eq!(
                replica.get(id, None).await.unwrap().unwrap().envelope,
                item(id).envelope
            );
        }
    }

    #[tokio::test]
    async fn finish_builds_structure_once_per_changed_batch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("publication.db");
        let replica = Replica::open(&path).await.unwrap();
        replica
            .db
            .execute_batch(
                "CREATE TEMP TABLE builds(id INTEGER PRIMARY KEY);
             CREATE TEMP TRIGGER count_builds AFTER INSERT ON main.projections
             WHEN new.key='structure' BEGIN INSERT INTO builds VALUES(NULL); END;",
            )
            .await
            .unwrap();
        for id in ["later", "earlier"] {
            replica.apply(&item(id), None).await.unwrap();
            replica.finish().await.unwrap();
        }
        replica.finish().await.unwrap();
        let mut rows = replica
            .db
            .query("SELECT count(*) FROM builds", ())
            .await
            .unwrap();
        assert_eq!(
            rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
            2
        );
        drop(rows);
        let store = Store::open(&path).await.unwrap();
        for id in ["earlier", "later"] {
            assert!(store.contains_record(id).await.unwrap());
        }
        store.integrity().await.unwrap();
    }

    #[test]
    #[ignore = "child process for the grouped staging crash-recovery test"]
    fn grouped_staging_crash_child() {
        let path = std::env::var_os("LINN_GROUP_CRASH_STORE").expect("crash fixture path");
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let replica = Replica::open(Path::new(&path)).await.unwrap();
                let committed: Vec<_> = (0..32).map(|n| item(&format!("crash-{n:03}"))).collect();
                assert!(
                    replica
                        .apply_group(&committed, None)
                        .await
                        .unwrap()
                        .error
                        .is_none()
                );
                let tx = replica
                    .transaction(TransactionBehavior::Immediate)
                    .await
                    .unwrap();
                for n in 32..64 {
                    replica
                        .apply_staged(&tx, &item(&format!("crash-{n:03}")), None)
                        .await
                        .unwrap();
                }
                let _filling: Vec<_> = (64..96).map(|n| item(&format!("crash-{n:03}"))).collect();
                // No destructors or graceful SQLite close: the second group is
                // staged inside its transaction and the third exists only in RAM.
                #[cfg(windows)]
                std::process::exit(99);
                #[cfg(unix)]
                unsafe {
                    libc::kill(libc::getpid(), libc::SIGKILL);
                }
                #[cfg(unix)]
                unreachable!("SIGKILL must terminate the crash fixture");
            });
    }

    #[tokio::test]
    async fn process_crash_recovers_committed_staging_and_refetches_two_groups_idempotently() {
        #[cfg(unix)]
        use std::os::unix::process::ExitStatusExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("crash.db");
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "storage::sync::schema_tests::grouped_staging_crash_child",
                "--ignored",
            ])
            .env("LINN_GROUP_CRASH_STORE", &path)
            .output()
            .unwrap();
        #[cfg(windows)]
        assert_eq!(output.status.code(), Some(99));
        #[cfg(unix)]
        assert_eq!(
            output.status.signal(),
            Some(libc::SIGKILL),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let replica = Replica::open(&path).await.unwrap();
        for n in 0..96 {
            let actual = replica.get(&format!("crash-{n:03}"), None).await.unwrap();
            if n < 32 {
                assert_eq!(
                    actual.unwrap().envelope,
                    item(&format!("crash-{n:03}")).envelope
                );
            } else {
                assert!(actual.is_none());
            }
        }
        let originals: Vec<_> = (0..96).map(|n| item(&format!("crash-{n:03}"))).collect();
        let entries: Vec<_> = originals
            .iter()
            .map(|item| Entry {
                id: item.id.clone(),
                hash: item.envelope_hash.clone(),
            })
            .collect();
        let needed = replica.needs_page(&entries).await.unwrap();
        assert!(needed.error.is_none());
        assert_eq!(&needed.decisions[..32], &[false; 32]);
        let missing: Vec<_> = originals
            .iter()
            .zip(needed.decisions)
            .filter_map(|(item, needed)| needed.then_some(item.clone()))
            .collect();
        assert_eq!(missing.len(), 64);
        for group in missing.chunks(32) {
            let prefix = replica.apply_group(group, None).await.unwrap();
            assert!(prefix.error.is_none());
            assert_eq!(prefix.decisions, [true; 32]);
        }
        for group in originals.chunks(32) {
            let prefix = replica.apply_group(group, None).await.unwrap();
            assert!(prefix.error.is_none());
            assert_eq!(prefix.decisions, [false; 32]);
        }
        replica.finish().await.unwrap();
        for n in 0..96 {
            assert_eq!(
                replica
                    .get(&format!("crash-{n:03}"), None)
                    .await
                    .unwrap()
                    .unwrap()
                    .envelope,
                item(&format!("crash-{n:03}")).envelope
            );
        }
    }

    #[tokio::test]
    async fn grouped_staging_commits_only_the_valid_prefix_and_replays_idempotently() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("groups.db");
        let replica = Replica::open(&path).await.unwrap();
        let mut invalid = item("b");
        invalid.envelope_hash = Some("wrong".into());
        let prefix = replica
            .apply_group(&[item("a"), invalid, item("c")], None)
            .await
            .unwrap();
        assert_eq!(prefix.decisions, [true]);
        assert!(prefix.error.is_some());
        drop(replica);
        let replica = Replica::open(&path).await.unwrap();
        assert_eq!(
            replica.get("a", None).await.unwrap().unwrap().envelope,
            item("a").envelope
        );
        assert!(replica.get("b", None).await.unwrap().is_none());
        assert!(replica.get("c", None).await.unwrap().is_none());
        let prefix = replica
            .apply_group(&[item("a"), item("c")], None)
            .await
            .unwrap();
        assert_eq!(prefix.decisions, [false, true]);
        assert!(prefix.error.is_none());
        let decisions = replica
            .needs_page(&[
                Entry {
                    id: "missing".into(),
                    hash: Some("new".into()),
                },
                Entry {
                    id: "a".into(),
                    hash: Some("conflicting".into()),
                },
                Entry {
                    id: "later".into(),
                    hash: None,
                },
            ])
            .await
            .unwrap();
        assert_eq!(decisions.decisions, [true]);
        assert_eq!(
            crate::mesh::failure::Kind::of(&decisions.error.unwrap()),
            crate::mesh::failure::Kind::Conflict
        );
        replica
            .db
            .execute("INSERT INTO tombstones VALUES('a')", ())
            .await
            .unwrap();
        let prefix = replica.apply_group(&[item("a")], None).await.unwrap();
        assert_eq!(prefix.decisions, [false]);
        assert!(prefix.error.is_none());
        replica.finish().await.unwrap();
        assert!(
            replica
                .get("a", None)
                .await
                .unwrap()
                .unwrap()
                .envelope
                .is_none()
        );
    }

    #[tokio::test]
    async fn needs_join_preserves_duplicates_and_the_first_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let r = Replica::open(&dir.path().join("needs.db")).await.unwrap();
        let original = item("é\"x");
        r.apply(&original, None).await.unwrap();
        r.db.execute("INSERT INTO tombstones VALUES('gone')", ())
            .await
            .unwrap();
        let known = Entry {
            id: original.id,
            hash: original.envelope_hash,
        };
        let mut entries = vec![known.clone(); PAGE];
        entries[1] = Entry {
            id: "new".into(),
            hash: None,
        };
        entries[2] = Entry {
            id: "gone".into(),
            hash: Some("other".into()),
        };
        entries[3].hash = None;
        for at in [0, PAGE / 2, PAGE - 1] {
            let mut request = entries.clone();
            request[at].hash = Some("conflict".into());
            let prefix = r.needs_page(&request).await.unwrap();
            assert_eq!(prefix.decisions.len(), at);
            assert!(prefix.error.is_some());
            for (i, needed) in prefix.decisions.into_iter().enumerate() {
                assert_eq!(needed, matches!(i, 1 | 3));
            }
        }
    }

    #[tokio::test]
    async fn damaged_cutoff_cannot_skip_an_unseen_original() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("damage.db");
        let r = Replica::open(&path).await.unwrap();
        r.apply(&item("a"), None).await.unwrap();
        r.finish().await.unwrap();
        let (_, token) = r
            .issue_receipt("p", [0; 16], r.source_snapshot().await.unwrap())
            .await
            .unwrap();
        r.apply(&item("b"), None).await.unwrap();
        r.finish().await.unwrap();
        let end = r.source_snapshot().await.unwrap();
        r.db.execute("UPDATE sync_receipts SET cutoff=?", [end as i64])
            .await
            .unwrap();
        assert!(Store::open(&path).await.unwrap().integrity().await.is_err());
        let (floor, next) = r.issue_receipt("p", token, end).await.unwrap();
        assert_eq!(floor, 0);
        assert_ne!(next, token);
        assert_eq!(
            r.inventory_range(false, None, None, Some(end), floor)
                .await
                .unwrap()
                .entries
                .len(),
            2
        );
        assert_eq!(r.issue_receipt("p", next, end).await.unwrap().0, end);
        r.rebuild().await.unwrap();
        assert_eq!(r.issue_receipt("p", next, end).await.unwrap().0, 0);
    }

    #[tokio::test]
    async fn invalid_staging_cannot_suppress_or_replace_a_valid_item() {
        let dir = tempfile::tempdir().unwrap();
        let r = Replica::open(&dir.path().join("invalid.db")).await.unwrap();
        let live = item("a");
        let deletion = Item {
            id: "a".into(),
            envelope: None,
            envelope_hash: None,
            body_hash: None,
        };
        for bad in [
            Item {
                envelope_hash: Some("bad".into()),
                ..deletion.clone()
            },
            Item {
                envelope: item("other").envelope,
                ..live.clone()
            },
            Item {
                body_hash: Some("bad".into()),
                ..live.clone()
            },
        ] {
            let bytes = serde_json::to_vec(&bad).unwrap();
            r.db.execute(
                "INSERT OR REPLACE INTO sync_incoming VALUES('a',?)",
                [bytes.clone()],
            )
            .await
            .unwrap();
            for candidate in [&live, &deletion] {
                assert!(r.apply(candidate, None).await.is_err());
                let mut rows =
                    r.db.query("SELECT item FROM sync_incoming WHERE id='a'", ())
                        .await
                        .unwrap();
                assert_eq!(
                    rows.next()
                        .await
                        .unwrap()
                        .unwrap()
                        .get::<Vec<u8>>(0)
                        .unwrap(),
                    bytes
                );
            }
        }
    }

    #[tokio::test]
    async fn integrity_checks_staged_immutable_conflicts_but_allows_erasure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("conflicts.db");
        let r = Replica::open(&path).await.unwrap();
        r.apply(&item("a"), None).await.unwrap();
        r.finish().await.unwrap();
        let store = Store::open(&path).await.unwrap();
        let conflict = item_with_body("a", "Other bytes.");
        r.db.execute(
            "INSERT INTO sync_incoming VALUES('a',?)",
            [serde_json::to_vec(&conflict).unwrap()],
        )
        .await
        .unwrap();
        assert!(
            store
                .integrity()
                .await
                .unwrap_err()
                .to_string()
                .contains("immutable record conflict")
        );
        let err = r.apply(&conflict, None).await.unwrap_err();
        assert_eq!(
            crate::mesh::failure::Kind::of(&err),
            crate::mesh::failure::Kind::Conflict
        );
        assert!(r.finish().await.is_err());
        r.db.execute(
            "UPDATE sync_incoming SET item=?",
            [serde_json::to_vec(&item("a")).unwrap()],
        )
        .await
        .unwrap();
        assert!(!r.apply(&item("a"), None).await.unwrap());
        store.integrity().await.unwrap();
        r.apply(
            &Item {
                id: "a".into(),
                envelope: None,
                envelope_hash: None,
                body_hash: None,
            },
            None,
        )
        .await
        .unwrap();
        store.integrity().await.unwrap();
    }

    #[tokio::test]
    async fn integrity_uses_current_snapshot_after_another_writer_publishes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("snapshot.db");
        let r = Replica::open(&path).await.unwrap();
        r.apply(&item("b"), None).await.unwrap();
        r.finish().await.unwrap();
        let resident = Store::open(&path).await.unwrap();
        r.apply(&item("a"), None).await.unwrap();
        r.finish().await.unwrap();
        resident.integrity().await.unwrap();
        r.rebuild().await.unwrap();
        resident.integrity().await.unwrap();
        r.db.execute("DELETE FROM fallback_artifacts WHERE kind='forms'", ())
            .await
            .unwrap();
        assert!(
            resident
                .integrity()
                .await
                .unwrap_err()
                .to_string()
                .contains("fallback index coverage")
        );
    }

    #[tokio::test]
    async fn missing_item_fields_never_authorize_erasure() {
        let dir = tempfile::tempdir().unwrap();
        let r = Replica::open(&dir.path().join("missing.db")).await.unwrap();
        r.apply(&item("live"), None).await.unwrap();
        r.finish().await.unwrap();
        let tombstone = serde_json::json!({
            "id":"live", "envelope":null, "envelope_hash":null, "body_hash":null
        });
        for key in ["envelope", "envelope_hash", "body_hash"] {
            let mut incomplete = tombstone.clone();
            incomplete.as_object_mut().unwrap().remove(key);
            assert!(serde_json::from_value::<Item>(incomplete).is_err(), "{key}");
        }
        r.db.execute(
            "INSERT INTO sync_incoming VALUES('live',?)",
            [br#"{"id":"live"}"#.to_vec()],
        )
        .await
        .unwrap();
        let store = Store::open(&r.path).await.unwrap();
        assert!(matches!(
            store.reject_staged_id("live").await,
            Err(Error::Json(_))
        ));
        assert!(check_inventory(&r.db).await.is_err());
        assert!(r.get("live", None).await.is_err());
        assert!(r.finish().await.is_err());
        assert!(r.rebuild().await.is_err());
        let mut rows =
            r.db.query(
                "SELECT 1 FROM records JOIN sync_incoming USING(id)
            WHERE id='live' AND NOT EXISTS(SELECT 1 FROM tombstones)",
                (),
            )
            .await
            .unwrap();
        assert!(rows.next().await.unwrap().is_some());
        drop(rows);
        r.db.execute("DELETE FROM sync_incoming", ()).await.unwrap();
        r.apply(&serde_json::from_value(tombstone).unwrap(), None)
            .await
            .unwrap();
        r.finish().await.unwrap();
        assert!(
            r.get("live", None)
                .await
                .unwrap()
                .unwrap()
                .envelope
                .is_none()
        );
    }

    #[tokio::test]
    async fn mismatched_staging_keys_stop_publication_before_erasure() {
        let dir = tempfile::tempdir().unwrap();
        let r = Replica::open(&dir.path().join("stage.db")).await.unwrap();
        r.apply(&item("live"), None).await.unwrap();
        r.finish().await.unwrap();
        r.apply(&item("a"), None).await.unwrap();
        check_inventory(&r.db).await.unwrap();
        r.db.execute(
            "UPDATE sync_incoming SET item=? WHERE id='a'",
            [serde_json::to_vec(&Item {
                id: "live".into(),
                envelope: None,
                envelope_hash: None,
                body_hash: None,
            })
            .unwrap()],
        )
        .await
        .unwrap();
        let store = Store::open(&r.path).await.unwrap();
        let error = store.integrity().await.unwrap_err();
        assert!(error.to_string().contains("staged item ID"), "{error}");
        assert!(r.get("a", None).await.is_err());
        assert!(r.finish().await.is_err());
        assert!(
            r.get("live", None)
                .await
                .unwrap()
                .unwrap()
                .envelope
                .is_some()
        );
    }

    #[tokio::test]
    async fn invalid_inventory_ordinals_cannot_hide_records() {
        let dir = tempfile::tempdir().unwrap();
        let r = Replica::open(&dir.path().join("ordinal.db")).await.unwrap();
        for id in ["a", "b", "c"] {
            r.apply(&item(id), None).await.unwrap();
        }
        r.finish().await.unwrap();
        let cutoff = r.source_snapshot().await.unwrap();
        let token = r.issue_receipt("peer", [0; 16], cutoff).await.unwrap().1;
        r.db.execute_batch("UPDATE sync_sizes SET ordinal=0 WHERE id='a'; UPDATE sync_sizes SET ordinal=-1 WHERE id='b'").await.unwrap();
        assert!(check_inventory(&r.db).await.is_err());
        assert!(r.source_snapshot().await.is_err());
        assert!(
            r.inventory_range(false, None, None, Some(cutoff), 0)
                .await
                .is_err()
        );
        r.rebuild().await.unwrap();
        check_inventory(&r.db).await.unwrap();
        let end = r.source_snapshot().await.unwrap();
        assert!(end > cutoff);
        assert_eq!(r.issue_receipt("peer", token, end).await.unwrap().0, 0);
        let page = r
            .inventory_range(false, None, None, Some(end), 0)
            .await
            .unwrap();
        assert_eq!(
            page.entries
                .iter()
                .map(|e| e.entry.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        let old = r
            .inventory_range(false, None, None, Some(cutoff), 0)
            .await
            .unwrap();
        assert_eq!(old.entries.len(), 1);
        assert_eq!(old.entries[0].entry.id, "c");
    }

    #[tokio::test]
    async fn receipts_only_skip_covered_ordinals_and_expire_on_loss() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("receipt.db");
        let r = Replica::open(&path).await.unwrap();
        r.apply(&item("z"), None).await.unwrap();
        let cutoff = r.source_snapshot().await.unwrap();
        let first = r.issue_receipt("p", [0; 16], cutoff).await.unwrap();
        assert_eq!(first.0, 0);
        assert_eq!(
            r.issue_receipt("other", first.1, cutoff).await.unwrap().0,
            0
        );
        let (epoch, token) = r.checkpoint("p").await.unwrap();
        assert_eq!(token, [0; 16]);
        r.remember("p", epoch, first.1).await.unwrap();
        r.finish().await.unwrap();
        drop(r);
        let r = Replica::open(&path).await.unwrap();
        assert_eq!(r.checkpoint("p").await.unwrap().1, first.1);
        for id in ["b", "a"] {
            r.apply(&item(id), None).await.unwrap();
        }
        let end = r.source_snapshot().await.unwrap();
        let (floor, next) = r.issue_receipt("p", first.1, end).await.unwrap();
        assert_eq!(floor, cutoff);
        r.apply(&item("aa"), None).await.unwrap();
        let page = r
            .inventory_range(false, None, None, Some(end), floor)
            .await
            .unwrap();
        assert_eq!(
            page.entries
                .iter()
                .map(|e| e.entry.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
        // Lost acknowledgement must never advance the receiver.
        assert_eq!(r.issue_receipt("p", first.1, end).await.unwrap().0, 0);
        assert_eq!(r.issue_receipt("p", next, end).await.unwrap().0, end);
        r.db.execute("INSERT INTO tombstones VALUES('z')", ())
            .await
            .unwrap();
        r.remember("p", epoch, next).await.unwrap();
        assert_eq!(r.checkpoint("p").await.unwrap().1, [0; 16]);
        assert_eq!(r.issue_receipt("p", next, end).await.unwrap().0, 0);
        assert_eq!(
            r.inventory_range(true, None, None, Some(end), end)
                .await
                .unwrap()
                .entries[0]
                .entry
                .id,
            "z"
        );
    }

    #[tokio::test]
    async fn sized_inventory_marks_a_full_last_page_without_an_empty_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let replica = Replica::open(&dir.path().join("pages.db")).await.unwrap();
        let tx = replica.db.transaction().await.unwrap();
        for index in 0..PAGE {
            tx.execute("INSERT INTO tombstones VALUES(?)", [format!("{index:04}")])
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();
        let page = replica
            .inventory_page(true, None, None, None)
            .await
            .unwrap();
        assert_eq!(page.entries.len(), PAGE);
        assert!(page.done);
        assert!(
            page.entries
                .iter()
                .all(|entry| entry.frame_bytes > 4 && entry.envelope_bytes == 0)
        );
        replica
            .db
            .execute("INSERT INTO tombstones VALUES('last')", ())
            .await
            .unwrap();
        let page = replica
            .inventory_page(true, None, None, None)
            .await
            .unwrap();
        assert!(!page.done);
        let page = replica
            .inventory_page(
                true,
                Some(&page.entries.last().unwrap().entry.id),
                None,
                None,
            )
            .await
            .unwrap();
        assert!(page.done);
        assert_eq!(page.entries[0].entry.id, "last");
    }

    #[tokio::test]
    async fn group_sql_errors_preserve_prefix_and_commit_failures_accept_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("commit-errors.db");
        let replica = Replica::open(&path).await.unwrap();
        replica.db.execute_batch("CREATE TRIGGER reject_second BEFORE INSERT ON sync_incoming WHEN NEW.id='b' BEGIN SELECT RAISE(ABORT,'injected statement failure'); END;").await.unwrap();
        let prefix = replica
            .apply_group(&[item("a"), item("b"), item("c")], None)
            .await
            .unwrap();
        assert_eq!(prefix.decisions, [true]);
        assert!(prefix.error.is_some());
        replica.db.execute_batch("DROP TRIGGER reject_second; CREATE TRIGGER rollback_second BEFORE INSERT ON sync_incoming WHEN NEW.id='e' BEGIN SELECT RAISE(ROLLBACK,'injected rollback'); END;").await.unwrap();
        let failure = replica
            .apply_group(&[item("d"), item("e")], None)
            .await
            .err()
            .unwrap();
        assert_eq!(
            crate::mesh::failure::Kind::of(&failure),
            crate::mesh::failure::Kind::Publication
        );
        drop(replica);
        let replica = Replica::open(&path).await.unwrap();
        assert!(replica.get("a", None).await.unwrap().is_some());
        for id in ["b", "c", "d", "e"] {
            assert!(replica.get(id, None).await.unwrap().is_none(), "{id}");
        }
        let mut rows = replica.db.query("PRAGMA synchronous", ()).await.unwrap();
        assert_eq!(
            rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
            2
        );
    }

    #[tokio::test]
    async fn source_cutoff_survives_publication_rebuild_and_earlier_insertions() {
        let dir = tempfile::tempdir().unwrap();
        let replica = Replica::open(&dir.path().join("snapshot.db"))
            .await
            .unwrap();
        replica.apply(&item("z-original"), None).await.unwrap();
        let cutoff = replica.source_snapshot().await.unwrap();
        for number in 0..PAGE + 1 {
            replica
                .apply(&item(&format!("a-later-{number:04}")), None)
                .await
                .unwrap();
        }
        for rebuild in [false, true] {
            if rebuild {
                replica.rebuild().await.unwrap();
            } else {
                replica.finish().await.unwrap();
            }
            let page = replica
                .inventory_page(false, None, None, Some(cutoff))
                .await
                .unwrap();
            assert!(page.done);
            assert_eq!(page.entries.len(), 1);
            assert_eq!(page.entries[0].entry.id, "z-original");
        }
        let tombstone = Item {
            id: "z-original".into(),
            envelope: None,
            envelope_hash: None,
            body_hash: None,
        };
        replica.apply(&tombstone, None).await.unwrap();
        let page = replica
            .inventory_page(true, None, None, Some(cutoff))
            .await
            .unwrap();
        assert_eq!(page.entries[0].entry.id, "z-original");
        assert!(
            replica
                .inventory_page(false, None, None, Some(cutoff))
                .await
                .unwrap()
                .entries
                .is_empty()
        );
    }
    #[tokio::test]
    async fn resident_handles_refuse_future_schema_without_changing_data() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("future.db");
        let mut store = Store::open(&path).await.unwrap();
        let replica = Replica::open(&path).await.unwrap();
        let database = Builder::new_local(&path).build().await.unwrap();
        let writer = database.connect().unwrap();
        writer.execute_batch(&format!("BEGIN IMMEDIATE; CREATE TABLE future_only(value TEXT); INSERT INTO future_only VALUES('untouched'); PRAGMA user_version={}; COMMIT;", super::super::SCHEMA_VERSION + 1)).await.unwrap();
        for result in [
            replica
                .apply(
                    &Item {
                        id: "blocked".into(),
                        envelope: None,
                        envelope_hash: None,
                        body_hash: None,
                    },
                    None,
                )
                .await
                .map(|_| ()),
            replica.finish().await,
            replica.inventory(false, None, None).await.map(|_| ()),
            replica.get("blocked", None).await.map(|_| ()),
            replica
                .needs(&Entry {
                    id: "blocked".into(),
                    hash: None,
                })
                .await
                .map(|_| ()),
            store.integrity().await,
            store.forget("blocked").await,
        ] {
            let error = crate::error::ApplicationError::new(result.unwrap_err(), true);
            assert!(matches!(error.code, crate::error::ErrorCode::Schema));
        }
        let mut rows = writer
            .query(
                "SELECT (SELECT count(*) FROM tombstones),(SELECT value FROM future_only)",
                (),
            )
            .await
            .unwrap();
        let row = rows.next().await.unwrap().unwrap();
        assert_eq!(row.get::<i64>(0).unwrap(), 0);
        assert_eq!(row.get::<String>(1).unwrap(), "untouched");
        assert!(Store::open(&path).await.is_err());
        assert!(Replica::open(&path).await.is_err());
    }

    #[test]
    fn queued_writer_checks_schema_after_acquiring_sqlite_write_lock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("race.db");
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn({
            let path = path.clone();
            move || {
                tokio::runtime::Runtime::new().unwrap().block_on(async {
                    let replica = Replica::open(&path).await.unwrap();
                    ready_tx.send(()).unwrap();
                    go_rx.recv().unwrap();
                    replica
                        .apply(
                            &Item {
                                id: "blocked".into(),
                                envelope: None,
                                envelope_hash: None,
                                body_hash: None,
                            },
                            None,
                        )
                        .await
                })
            }
        });
        ready_rx.recv().unwrap();
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let database = Builder::new_local(&path).build().await.unwrap();
            let db = database.connect().unwrap();
            let migration = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .await
                .unwrap();
            migration
                .execute_batch(&format!(
                    "CREATE TABLE future_only(value TEXT); PRAGMA user_version={};",
                    super::super::SCHEMA_VERSION + 1
                ))
                .await
                .unwrap();
            go_tx.send(()).unwrap();
            migration.commit().await.unwrap();
            let result = worker.join().unwrap();
            assert!(matches!(result, Err(Error::Schema { .. })), "{result:?}");
            let mut rows = db
                .query("SELECT count(*) FROM tombstones", ())
                .await
                .unwrap();
            assert_eq!(
                rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
                0
            );
        });
    }
}
