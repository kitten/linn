-- Only a successful receiver may return an issued receipt. No original IDs,
-- bodies or hashes are copied into this table.
CREATE TABLE IF NOT EXISTS sync_receipts(peer TEXT PRIMARY KEY, issued BLOB, cutoff INTEGER, received BLOB) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS sync_lineage(singleton INTEGER PRIMARY KEY CHECK(singleton=1), stamp BLOB NOT NULL);
INSERT OR IGNORE INTO sync_lineage VALUES(1,randomblob(16));
CREATE TRIGGER IF NOT EXISTS sync_sizes_receipt_delete AFTER DELETE ON sync_sizes BEGIN
 DELETE FROM sync_receipts;
 UPDATE sync_lineage SET stamp=randomblob(16);
END;
CREATE TRIGGER IF NOT EXISTS sync_sizes_receipt_change AFTER UPDATE ON sync_sizes
 WHEN old.id!=new.id OR old.ordinal!=new.ordinal OR old.hash IS NOT new.hash BEGIN
 DELETE FROM sync_receipts;
 UPDATE sync_lineage SET stamp=randomblob(16);
END;
CREATE TRIGGER IF NOT EXISTS sync_sizes_receipt_backfill AFTER INSERT ON sync_sizes
 WHEN EXISTS(SELECT 1 FROM sync_sizes WHERE ordinal>new.ordinal) BEGIN
 DELETE FROM sync_receipts;
 UPDATE sync_lineage SET stamp=randomblob(16);
END;
CREATE TRIGGER IF NOT EXISTS sync_receipts_reset AFTER DELETE ON mesh_identity BEGIN
 DELETE FROM sync_receipts;
 UPDATE sync_lineage SET stamp=randomblob(16);
END;
CREATE INDEX IF NOT EXISTS sync_sizes_live_ordinal ON sync_sizes(ordinal,id) WHERE hash IS NOT NULL;
