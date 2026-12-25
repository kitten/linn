-- A canonical permutation can contain cycles. Invalidated projections may
-- contain orphans during recovery, which have no physical key to preserve.
DELETE FROM section_means WHERE NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='ordered_means')
 AND block NOT IN (SELECT id FROM block_order);
UPDATE section_means SET block=-(SELECT physical FROM block_order WHERE id=block)
 WHERE NOT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='ordered_means');
UPDATE section_means SET block=-block WHERE block<0;
CREATE VIEW IF NOT EXISTS ordered_means AS
 SELECT o.id AS block,m.ordinal,m.emb FROM section_means m JOIN block_order o ON o.physical=m.block;
