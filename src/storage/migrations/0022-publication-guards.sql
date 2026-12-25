-- Old receipts and publications predate the local consistency guards.
DELETE FROM sync_receipts;
UPDATE sync_lineage SET stamp=randomblob(16);
DELETE FROM projections WHERE key IN ('replica-base-v1','replica-coverage-v1');

CREATE TRIGGER IF NOT EXISTS validity_insert AFTER INSERT ON projections WHEN new.key='validity' BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS validity_update AFTER UPDATE ON projections WHEN old.key='validity' OR new.key='validity' BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS validity_delete AFTER DELETE ON projections WHEN old.key='validity' BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;

-- FTS5 virtual tables do not take triggers. Their row metadata is written
-- synchronously, before the writer certifies the publication.
CREATE TRIGGER IF NOT EXISTS exact_removed AFTER DELETE ON fts_docsize BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS exact_changed AFTER UPDATE ON fts_docsize BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS exact_added AFTER INSERT ON fts_docsize BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS stem_removed AFTER DELETE ON stem_content BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS stem_changed AFTER UPDATE ON stem_content BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS stem_added AFTER INSERT ON stem_content BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;

-- Full reconstruction has already cleared the external index. Normal
-- single-record deletion still removes each live posting before its source.
DROP TRIGGER IF EXISTS sections_ad;
CREATE TRIGGER sections_ad BEFORE DELETE ON sections BEGIN
 INSERT INTO fts(fts,rowid,heading,body,parts)
 SELECT 'delete',old.id,old.heading,old.body,old.parts
 WHERE EXISTS(SELECT 1 FROM fts_docsize WHERE id=old.id);
 DELETE FROM stem WHERE rowid=old.id;
 DELETE FROM vectors WHERE id=old.id;
END;
