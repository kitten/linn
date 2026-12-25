-- Local erasure may retain verified annotations independently of fallback
-- reuse. Never synthesize trust from a regenerated pair index alone.
INSERT OR REPLACE INTO projections
 SELECT 'forget-pos-v1',b.value FROM projections b JOIN projections p
 ON p.key='pos-pair-lookup-v1' AND p.value=b.value
 WHERE b.key='replica-base-v1';
CREATE TRIGGER IF NOT EXISTS forget_pos_insert AFTER INSERT ON pos_relations BEGIN
 DELETE FROM projections WHERE key='forget-pos-v1';
END;
CREATE TRIGGER IF NOT EXISTS forget_pos_update AFTER UPDATE ON pos_relations BEGIN
 DELETE FROM projections WHERE key='forget-pos-v1';
END;
CREATE TRIGGER IF NOT EXISTS forget_pos_delete AFTER DELETE ON pos_relations BEGIN
 DELETE FROM projections WHERE key='forget-pos-v1';
END;
