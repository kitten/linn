//! @ref LLP 0001#schema-versions-and-migrations
use crate::error::{Error, Result};
use libsql::{Connection, TransactionBehavior};

const MIGRATIONS: &[&str] = &[
    include_str!("0001-core.sql"),
    include_str!("0002-writer.sql"),
    include_str!("0003-derived-schema.sql"),
    include_str!("0004-sync.sql"),
    include_str!("0005-writer-filters.sql"),
    include_str!("0006-mesh.sql"),
    include_str!("0007-retire-remotes.sql"),
    include_str!("0008-membership-cache.sql"),
    include_str!("0009-retire-hints.sql"),
    include_str!("0010-sync-staging.sql"),
    include_str!("0011-sync-sizes.sql"),
    include_str!("0012-peer-names.sql"),
    include_str!("0013-block-order.sql"),
    include_str!("0014-replica-reuse.sql"),
    include_str!("0015-tree-order.sql"),
    include_str!("0016-fallback-order.sql"),
    include_str!("0017-inventory-receipts.sql"),
    include_str!("0018-surface-first.sql"),
    include_str!("0019-physical-means.sql"),
    include_str!("0020-replica-coverage.sql"),
    include_str!("0021-retained-postings.sql"),
    include_str!("0022-publication-guards.sql"),
    include_str!("0023-defensive-fts.sql"),
    include_str!("0024-forget-pos.sql"),
    include_str!("0025-pos-proof.sql"),
];
pub(super) const VERSION: usize = MIGRATIONS.len();

async fn version(db: &Connection) -> Result<usize> {
    let mut rows = db.query("PRAGMA user_version", ()).await?;
    let value = rows
        .next()
        .await?
        .ok_or_else(|| Error::Invalid("missing schema version".into()))?
        .get::<i64>(0)?;
    usize::try_from(value).map_err(|_| Error::Invalid("invalid schema version".into()))
}

fn supported(version: usize, latest: usize) -> Result<()> {
    if version > latest {
        return Err(Error::Schema {
            found: version,
            supported: latest,
        });
    }
    Ok(())
}

/// Check inside the same snapshot/write transaction as product SQL.
pub(super) async fn check(db: &Connection) -> Result<()> {
    let found = version(db).await?;
    if found != VERSION {
        return Err(Error::Schema {
            found,
            supported: VERSION,
        });
    }
    Ok(())
}

pub(super) async fn apply(db: &Connection) -> Result<()> {
    apply_steps(db, MIGRATIONS).await
}

#[cfg(test)]
pub(crate) async fn remove_size_schema_for_legacy_fixture(db: &Connection) {
    let mut rows = db
        .query(
            "SELECT name FROM sqlite_schema WHERE type='trigger' AND name GLOB 'sync_sizes_*'",
            (),
        )
        .await
        .unwrap();
    let mut names = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        names.push(row.get::<String>(0).unwrap());
    }
    drop(rows);
    for name in names {
        db.execute_batch(&format!("DROP TRIGGER {name}"))
            .await
            .unwrap();
    }
    db.execute_batch("DROP VIEW sync_size_source; DROP TABLE sync_sizes;")
        .await
        .unwrap();
}

async fn apply_steps(db: &Connection, steps: &[&str]) -> Result<()> {
    let current = version(db).await?;
    supported(current, steps.len())?;
    if current == steps.len() {
        return Ok(());
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .await?;
    let result = async {
        // Another opener may have completed migration while we waited for the lock.
        let current = version(&tx).await?;
        supported(current, steps.len())?;
        for (index, sql) in steps.iter().enumerate().skip(current) {
            // Repair legacy canonical membership before version 15 uses
            // negative keys as scratch space and remaps to physical IDs.
            if index + 1 == 15 {
                tx.execute(
                    "DELETE FROM nav_tree_rows WHERE block NOT IN (SELECT id FROM block_order)",
                    (),
                )
                .await?;
            }
            tx.execute_batch(sql).await?;
            tx.execute_batch(&format!("PRAGMA user_version={}", index + 1))
                .await?;
        }
        Ok(())
    }
    .await;
    match result {
        Ok(()) => {
            tx.commit().await?;
            Ok(())
        }
        Err(error) => {
            tx.rollback().await?;
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn assert_sizes(db: &Connection, item: &crate::storage::sync::Item) {
        let encoded = serde_json::to_vec(&crate::mesh::wire::Frame::Response(
            crate::sync::protocol::Response::Item {
                item: Some(item.clone()),
            },
        ))
        .unwrap();
        let mut rows = db
            .query(
                "SELECT frame_bytes,envelope_bytes FROM sync_sizes WHERE id=?",
                [item.id.as_str()],
            )
            .await
            .unwrap();
        let row = rows.next().await.unwrap().unwrap();
        assert_eq!(row.get::<i64>(0).unwrap() as usize, encoded.len() + 4);
        assert_eq!(
            row.get::<i64>(1).unwrap() as usize,
            item.envelope.as_ref().map_or(0, String::len)
        );
    }

    #[tokio::test]
    async fn upgrade_retires_unverified_pos_evidence_for_forget() {
        use crate::storage::Store;
        for damaged in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("forget.db");
            let database = libsql::Builder::new_local(&path).build().await.unwrap();
            let db = database.connect().unwrap();
            apply_steps(&db, &MIGRATIONS[..21]).await.unwrap();
            // Upgrade a synthetic version 21 publication with matching markers.
            db.execute_batch("INSERT INTO projections VALUES('replica-base-v1',x'01'),('pos-pair-lookup-v1',x'01');").await.unwrap();
            if damaged {
                db.execute_batch("INSERT INTO pos_relations VALUES(1,'old','hash','old',x'01',x'5b5d'); DELETE FROM pos_relations;").await.unwrap();
            }
            apply(&db).await.unwrap();
            let mut rows=db.query("SELECT EXISTS(SELECT 1 FROM projections WHERE key='forget-pos-v1' AND value=x'01'),EXISTS(SELECT 1 FROM projections WHERE key='replica-base-v1')",()).await.unwrap();
            let row = rows.next().await.unwrap().unwrap();
            assert_eq!(row.get::<i64>(0).unwrap(), 0);
            assert_eq!(row.get::<i64>(1).unwrap(), 0);
            drop(row);
            drop(rows);
            let records = ["keep", "drop"].map(|id| {
                serde_json::from_value(
                    serde_json::json!({"id":id,"body":"Fresh garden herbs and tomato soup."}),
                )
                .unwrap()
            });
            let mut store = Store::build(&path, records.into()).await.unwrap();
            store
                .db
                .execute("DELETE FROM projections WHERE key='replica-base-v1'", ())
                .await
                .unwrap();
            if damaged {
                store
                    .db
                    .execute(
                        "UPDATE pos_relations SET data=x'5b5d' WHERE record='keep'",
                        (),
                    )
                    .await
                    .unwrap();
            } else {
                store.db.execute_batch("CREATE TEMP TRIGGER guard_pos BEFORE INSERT ON pos_relations WHEN new.record='keep' BEGIN SELECT RAISE(ABORT,'retagged'); END;").await.unwrap();
            }
            store.forget("drop").await.unwrap();
            store.integrity().await.unwrap();
        }
    }

    #[tokio::test]
    async fn forget_repairs_missing_pairs_without_retagging_verified_annotations() {
        use crate::storage::Store;
        let dir = tempfile::tempdir().unwrap();
        let records=["keep","drop"].map(|id|serde_json::from_value(serde_json::json!({"id":id,"body":"Local cache handles banana cake and HoneyCake88."})).unwrap());
        let mut store = Store::build(&dir.path().join("pairs.db"), records.into())
            .await
            .unwrap();
        assert!(
            store
                .db
                .execute("DELETE FROM pos_pair_lookup", ())
                .await
                .unwrap()
                > 0
        );
        assert!(store.integrity().await.is_err());
        store.db.execute_batch("CREATE TEMP TRIGGER guard_pos BEFORE INSERT ON pos_relations WHEN new.record='keep' BEGIN SELECT RAISE(ABORT,'retagged'); END;").await.unwrap();
        store.forget("drop").await.unwrap();
        store.integrity().await.unwrap();
    }

    #[tokio::test]
    async fn defensive_schema_reads_after_upgrade() {
        use libsql::ffi;
        for version in [0, 12, 22] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("defensive.db");
            let database = libsql::Builder::new_local(&path).build().await.unwrap();
            let db = database.connect().unwrap();
            apply_steps(&db, &MIGRATIONS[..version]).await.unwrap();
            apply(&db).await.unwrap();
            let mut rows = db
                .query(
                    "SELECT name FROM sqlite_schema WHERE type='trigger'
                AND tbl_name IN (SELECT name FROM pragma_table_list WHERE type='shadow')",
                    (),
                )
                .await
                .unwrap();
            assert!(rows.next().await.unwrap().is_none(), "schema {version}");
            drop(rows);
            drop(db);
            drop(database);

            // Set defensive mode before SQLite parses the persisted schema.
            let path = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
            let mut handle = std::ptr::null_mut();
            // SAFETY: the fresh handle is used synchronously and closed exactly once.
            unsafe {
                assert_eq!(
                    ffi::sqlite3_open(path.as_ptr(), &mut handle),
                    ffi::SQLITE_OK
                );
                let mut enabled = 0i32;
                let config = ffi::sqlite3_db_config(
                    handle,
                    ffi::SQLITE_DBCONFIG_DEFENSIVE,
                    1i32,
                    &mut enabled as *mut i32,
                );
                let read = ffi::sqlite3_exec(
                    handle,
                    c"SELECT count(*) FROM records".as_ptr(),
                    None,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                ffi::sqlite3_close(handle);
                assert_eq!((config, enabled, read), (ffi::SQLITE_OK, 1, ffi::SQLITE_OK));
            }
        }
    }

    #[tokio::test]
    async fn malformed_legacy_validity_cannot_block_forward_migration() {
        let db = libsql::Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap();
        apply_steps(&db, &MIGRATIONS[..12]).await.unwrap();
        db.execute_batch(
            "INSERT INTO tombstones VALUES('gone');
            INSERT INTO record_headers VALUES('target',CAST('{}' AS BLOB),5,1,'hash');
            INSERT INTO record_read_index VALUES('target',0,0,'');
            INSERT INTO projections VALUES('validity',x'7b');",
        )
        .await
        .unwrap();
        apply(&db).await.unwrap();
        assert_eq!(version(&db).await.unwrap(), VERSION);
        let mut rows = db
            .query(
                "SELECT eligible FROM record_read_index WHERE record='target'",
                (),
            )
            .await
            .unwrap();
        assert_eq!(
            rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
            0
        );
    }

    #[tokio::test]
    async fn upgrade_distinguishes_stale_eligibility_from_intentional_suppression() {
        for suppressed in [false, true] {
            let db = libsql::Builder::new_local(":memory:")
                .build()
                .await
                .unwrap()
                .connect()
                .unwrap();
            apply_steps(&db, &MIGRATIONS[..20]).await.unwrap();
            db.execute_batch(
                "INSERT INTO tombstones VALUES('gone');
                INSERT INTO record_headers VALUES('target',CAST('{}' AS BLOB),5,1,'hash');
                INSERT INTO record_read_index VALUES('target',0,0,'');
                INSERT INTO projections VALUES('structure',x'01');
                INSERT OR REPLACE INTO projections VALUES('replica-coverage-v1',x'01');",
            )
            .await
            .unwrap();
            let targets = if suppressed { vec!["target"] } else { vec![] };
            let validity = serde_json::json!({"closed": [],"superseded":targets});
            db.execute(
                "INSERT INTO projections VALUES('validity',?)",
                [serde_json::to_vec(&validity).unwrap()],
            )
            .await
            .unwrap();
            apply(&db).await.unwrap();
            let mut rows = db
                .query(
                    "SELECT EXISTS(SELECT 1 FROM projections WHERE key='structure'),
                EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1'),
                (SELECT value FROM projections WHERE key='validity')",
                    (),
                )
                .await
                .unwrap();
            let row = rows.next().await.unwrap().unwrap();
            assert_eq!(row.get::<i64>(0).unwrap(), i64::from(suppressed));
            assert_eq!(row.get::<i64>(1).unwrap(), 0);
            assert_eq!(
                row.get::<Vec<u8>>(2).unwrap(),
                serde_json::to_vec(&validity).unwrap()
            );
        }
    }

    #[tokio::test]
    async fn orphan_tree_member_cannot_block_physical_remapping() {
        let db = libsql::Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap();
        apply_steps(&db, &MIGRATIONS[..14]).await.unwrap();
        db.execute_batch(
            "INSERT INTO block_order VALUES(1,2);
            INSERT INTO nav_trees VALUES(0,0,'a');
            INSERT INTO nav_tree_rows VALUES(0,0,1),(0,0,2),(0,0,-2);",
        )
        .await
        .unwrap();
        apply(&db).await.unwrap();
        let mut rows = db
            .query("SELECT block FROM nav_tree_rows", ())
            .await
            .unwrap();
        assert_eq!(
            rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
            2
        );
        assert!(rows.next().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn migrate_permuted_tree_members_without_colliding() {
        let db = libsql::Builder::new_local(":memory:")
            .build()
            .await
            .unwrap()
            .connect()
            .unwrap();
        apply_steps(&db, &MIGRATIONS[..14]).await.unwrap();
        db.execute_batch(
            "INSERT INTO block_order VALUES(1,2),(2,3),(3,1);
            INSERT INTO section_means VALUES(1,0,x'01'),(2,1,x'02'),(3,2,x'03');
            INSERT INTO nav_surface VALUES(5,2,0); INSERT INTO nav_block_words VALUES(5,1),(5,2);
            INSERT INTO nav_trees VALUES(0,0,'a'),(1,0,'a');
            INSERT INTO nav_tree_rows VALUES(0,0,1),(0,0,2),(1,0,3);",
        )
        .await
        .unwrap();
        apply(&db).await.unwrap();
        let mut means = db
            .query("SELECT block,emb FROM ordered_means ORDER BY ordinal", ())
            .await
            .unwrap();
        for i in 1..=3 {
            let row = means.next().await.unwrap().unwrap();
            assert_eq!(row.get::<i64>(0).unwrap(), i);
            assert_eq!(row.get::<Vec<u8>>(1).unwrap(), [i as u8]);
        }
        let mut first = db
            .query("SELECT block FROM surface_first WHERE word=5", ())
            .await
            .unwrap();
        assert_eq!(
            first.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
            2
        );
        let mut rows = db
            .query(
                "SELECT kind,tree,block FROM ordered_tree_rows ORDER BY kind,block",
                (),
            )
            .await
            .unwrap();
        for (kind, block) in [(0, 1), (0, 2), (1, 3)] {
            let row = rows.next().await.unwrap().unwrap();
            assert_eq!(
                (
                    row.get::<i64>(0).unwrap(),
                    row.get::<i64>(1).unwrap(),
                    row.get::<i64>(2).unwrap()
                ),
                (kind, 0, block)
            );
        }
        assert!(rows.next().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn sync_sizes_backfill_and_follow_original_precedence_transactionally() {
        use crate::storage::sync::Item;
        let dir = tempfile::tempdir().unwrap();
        let database = libsql::Builder::new_local(dir.path().join("sizes.db"))
            .build()
            .await
            .unwrap();
        let db = database.connect().unwrap();
        apply_steps(&db, &MIGRATIONS[..10]).await.unwrap();
        fixture(&db).await;
        let before = originals(&db).await;
        apply(&db).await.unwrap();
        assert_eq!(originals(&db).await, before);
        let item = Item {
            id: before[0].0.clone(),
            envelope: Some(String::from_utf8(before[0].2.clone()).unwrap()),
            envelope_hash: Some(before[0].4.clone()),
            body_hash: Some(before[0].3.clone()),
        };
        assert_sizes(&db, &item).await;
        let tombstone = Item {
            envelope: None,
            envelope_hash: None,
            body_hash: None,
            ..item.clone()
        };
        for text in ["escaped\"\\\n\t\r\u{0001}", "日本語 🐱 \u{2028}\u{2029}"] {
            let staged = Item {
                envelope: Some(
                    serde_json::json!({"id":item.id,"body":text,"scope":"Org/Repo"}).to_string(),
                ),
                ..item.clone()
            };
            db.execute(
                "INSERT OR REPLACE INTO sync_incoming VALUES(?,?)",
                libsql::params![item.id.as_str(), serde_json::to_vec(&staged).unwrap()],
            )
            .await
            .unwrap();
            assert_sizes(&db, &staged).await;
            db.execute("INSERT INTO tombstones VALUES(?)", [item.id.as_str()])
                .await
                .unwrap();
            assert_sizes(&db, &tombstone).await;
            db.execute("DELETE FROM tombstones WHERE id=?", [item.id.as_str()])
                .await
                .unwrap();
            assert_sizes(&db, &staged).await;
            db.execute("DELETE FROM sync_incoming WHERE id=?", [item.id.as_str()])
                .await
                .unwrap();
            assert_sizes(&db, &item).await;
        }
        let tx = db.transaction().await.unwrap();
        tx.execute("DELETE FROM records WHERE id=?", [item.id.as_str()])
            .await
            .unwrap();
        let mut rows = tx
            .query(
                "SELECT count(*) FROM sync_sizes WHERE id=?",
                [item.id.as_str()],
            )
            .await
            .unwrap();
        assert_eq!(
            rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
            0
        );
        drop(rows);
        tx.rollback().await.unwrap();
        assert_sizes(&db, &item).await;
    }

    async fn originals(db: &Connection) -> Vec<(String, Vec<u8>, Vec<u8>, String, String)> {
        let mut rows = db
            .query(
                "SELECT id,body,envelope,body_hash,envelope_hash FROM records ORDER BY id",
                (),
            )
            .await
            .unwrap();
        let mut result = Vec::new();
        while let Some(row) = rows.next().await.unwrap() {
            result.push((
                row.get(0).unwrap(),
                row.get(1).unwrap(),
                row.get(2).unwrap(),
                row.get(3).unwrap(),
                row.get(4).unwrap(),
            ));
        }
        result
    }

    async fn fixture(db: &Connection) {
        let body = b"Immutable original body.";
        let envelope =
            br#"{"id":"legacy","body":"Immutable original body.","writer":"legacy@example.org"}"#;
        db.execute(
            "INSERT INTO records VALUES('legacy',NULL,'org/repo','accepted',?,?,?,?)",
            libsql::params![
                body.to_vec(),
                crate::storage::record::hash(body),
                envelope.to_vec(),
                crate::storage::record::hash(envelope)
            ],
        )
        .await
        .unwrap();
        db.execute("INSERT INTO tombstones VALUES('forgotten')", ())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn upgrades_preserve_originals_and_current_schema_is_a_noop() {
        for old in 1..MIGRATIONS.len() {
            let dir = tempfile::tempdir().unwrap();
            let database = libsql::Builder::new_local(dir.path().join("upgrade.db"))
                .build()
                .await
                .unwrap();
            let db = database.connect().unwrap();
            apply_steps(&db, &MIGRATIONS[..old]).await.unwrap();
            fixture(&db).await;
            let before = originals(&db).await;
            apply(&db).await.unwrap();
            assert_eq!(version(&db).await.unwrap(), MIGRATIONS.len());
            assert_eq!(originals(&db).await, before);
            let mut rows = db.query("SELECT id FROM tombstones", ()).await.unwrap();
            assert_eq!(
                rows.next()
                    .await
                    .unwrap()
                    .unwrap()
                    .get::<String>(0)
                    .unwrap(),
                "forgotten"
            );
            drop(rows);
            let mut rows = db.query("SELECT writer FROM records", ()).await.unwrap();
            assert_eq!(
                rows.next()
                    .await
                    .unwrap()
                    .unwrap()
                    .get::<String>(0)
                    .unwrap(),
                "legacy@example.org"
            );
            drop(rows);
            let mut rows = db.query("PRAGMA schema_version", ()).await.unwrap();
            let schema: i64 = rows.next().await.unwrap().unwrap().get(0).unwrap();
            drop(rows);
            apply(&db).await.unwrap();
            let mut rows = db.query("PRAGMA schema_version", ()).await.unwrap();
            assert_eq!(
                rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
                schema
            );
        }
    }

    #[tokio::test]
    async fn failure_rolls_back_ddl_and_version_then_retry_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let database = libsql::Builder::new_local(dir.path().join("rollback.db"))
            .build()
            .await
            .unwrap();
        let db = database.connect().unwrap();
        apply_steps(&db, &MIGRATIONS[..1]).await.unwrap();
        fixture(&db).await;
        let before = originals(&db).await;
        let bad = [
            MIGRATIONS[0],
            MIGRATIONS[1],
            "CREATE TABLE partial_migration(id INTEGER); INSERT INTO missing_table VALUES(1);",
        ];
        assert!(apply_steps(&db, &bad).await.is_err());
        assert_eq!(version(&db).await.unwrap(), 1);
        assert_eq!(originals(&db).await, before);
        let mut rows = db
            .query(
                "SELECT count(*) FROM sqlite_schema WHERE name='partial_migration'",
                (),
            )
            .await
            .unwrap();
        assert_eq!(
            rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap(),
            0
        );
        drop(rows);
        assert!(db.query("SELECT writer FROM records", ()).await.is_err());
        apply(&db).await.unwrap();
        assert_eq!(version(&db).await.unwrap(), MIGRATIONS.len());
        assert_eq!(originals(&db).await, before);
    }

    #[tokio::test]
    async fn newer_schema_is_rejected_without_changes() {
        let dir = tempfile::tempdir().unwrap();
        let database = libsql::Builder::new_local(dir.path().join("future.db"))
            .build()
            .await
            .unwrap();
        let db = database.connect().unwrap();
        db.execute_batch("CREATE TABLE future_only(value TEXT); INSERT INTO future_only VALUES('untouched'); PRAGMA user_version=999;").await.unwrap();
        assert!(apply(&db).await.unwrap_err().to_string().contains("newer"));
        assert_eq!(version(&db).await.unwrap(), 999);
        let mut rows = db.query("SELECT value FROM future_only", ()).await.unwrap();
        assert_eq!(
            rows.next()
                .await
                .unwrap()
                .unwrap()
                .get::<String>(0)
                .unwrap(),
            "untouched"
        );
    }

    #[test]
    fn concurrent_initialization_and_upgrades_are_serialized() {
        for old in 0..MIGRATIONS.len() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("concurrent.db");
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let database = libsql::Builder::new_local(&path).build().await.unwrap();
                    let db = database.connect().unwrap();
                    apply_steps(&db, &MIGRATIONS[..old]).await.unwrap();
                });
            let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
            let workers: Vec<_> = (0..2)
                .map(|_| {
                    let path = path.clone();
                    let barrier = barrier.clone();
                    std::thread::spawn(move || {
                        tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                            .unwrap()
                            .block_on(async {
                                let database =
                                    libsql::Builder::new_local(path).build().await.unwrap();
                                let db = database.connect().unwrap();
                                db.execute_batch("PRAGMA busy_timeout=5000;").await.unwrap();
                                barrier.wait();
                                apply(&db).await.unwrap();
                                assert_eq!(version(&db).await.unwrap(), MIGRATIONS.len());
                            });
                    })
                })
                .collect();
            for worker in workers {
                worker.join().unwrap();
            }
        }
    }
}
