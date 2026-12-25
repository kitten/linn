-- Older publications could bless stale annotations or missing pair rows.
-- Re-establish lookup coverage separately from original-text evidence.
DELETE FROM projections WHERE key IN ('replica-base-v1','replica-coverage-v1',
 'forget-pos-v1','pos-pair-lookup-v1');
CREATE TRIGGER IF NOT EXISTS pair_lookup_insert AFTER INSERT ON pos_pair_lookup
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='pos-pair-lookup-v1') BEGIN
 DELETE FROM projections WHERE key='pos-pair-lookup-v1';
END;
CREATE TRIGGER IF NOT EXISTS pair_lookup_update AFTER UPDATE ON pos_pair_lookup
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='pos-pair-lookup-v1') BEGIN
 DELETE FROM projections WHERE key='pos-pair-lookup-v1';
END;
CREATE TRIGGER IF NOT EXISTS pair_lookup_delete AFTER DELETE ON pos_pair_lookup
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='pos-pair-lookup-v1') BEGIN
 DELETE FROM projections WHERE key='pos-pair-lookup-v1';
END;
