-- Existing Markdown references may acquire a target when a record arrives.
CREATE INDEX IF NOT EXISTS record_link_sources ON records(id) WHERE instr(body,x'5d28')>0;
-- A direct annotation repair cannot certify unchanged unit boundaries.
CREATE TRIGGER IF NOT EXISTS reuse_pos_ai AFTER INSERT ON pos_relations BEGIN
 DELETE FROM projections WHERE key='replica-base-v1';
END;
CREATE TRIGGER IF NOT EXISTS reuse_pos_ad AFTER DELETE ON pos_relations BEGIN
 DELETE FROM projections WHERE key='replica-base-v1';
END;
CREATE TRIGGER IF NOT EXISTS reuse_pos_au AFTER UPDATE ON pos_relations BEGIN
 DELETE FROM projections WHERE key='replica-base-v1';
END;
CREATE TRIGGER IF NOT EXISTS reuse_fallback_artifacts_update AFTER UPDATE ON fallback_artifacts BEGIN
 DELETE FROM projections WHERE key='replica-base-v1';
END;
CREATE TRIGGER IF NOT EXISTS reuse_fallback_artifacts_delete AFTER DELETE ON fallback_artifacts BEGIN
 DELETE FROM projections WHERE key='replica-base-v1';
END;
CREATE TRIGGER IF NOT EXISTS reuse_fallback_artifacts_insert AFTER INSERT ON fallback_artifacts BEGIN
 DELETE FROM projections WHERE key='replica-base-v1';
END;
CREATE TRIGGER IF NOT EXISTS reuse_fallback_vectors_update AFTER UPDATE ON fallback_vectors BEGIN
 DELETE FROM projections WHERE key='replica-base-v1';
END;
CREATE TRIGGER IF NOT EXISTS reuse_fallback_vectors_delete AFTER DELETE ON fallback_vectors BEGIN
 DELETE FROM projections WHERE key='replica-base-v1';
END;
CREATE TRIGGER IF NOT EXISTS reuse_fallback_vectors_insert AFTER INSERT ON fallback_vectors BEGIN
 DELETE FROM projections WHERE key='replica-base-v1';
END;
