CREATE TABLE IF NOT EXISTS fallback_order(kind TEXT PRIMARY KEY,positions BLOB NOT NULL) WITHOUT ROWID;
INSERT OR IGNORE INTO fallback_order SELECT kind,x'' FROM fallback_artifacts;
CREATE TRIGGER IF NOT EXISTS fallback_order_delete AFTER DELETE ON fallback_artifacts BEGIN
 DELETE FROM fallback_order WHERE kind=old.kind;
END;
CREATE TRIGGER IF NOT EXISTS fallback_order_ai AFTER INSERT ON fallback_order BEGIN
 DELETE FROM projections WHERE key='replica-base-v1';
END;
CREATE TRIGGER IF NOT EXISTS fallback_order_au AFTER UPDATE ON fallback_order BEGIN
 DELETE FROM projections WHERE key='replica-base-v1';
END;
CREATE TRIGGER IF NOT EXISTS fallback_order_ad AFTER DELETE ON fallback_order BEGIN
 DELETE FROM projections WHERE key='replica-base-v1';
END;
