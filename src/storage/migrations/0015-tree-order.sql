-- Schema 14 stored canonical block IDs in tree membership. Convert via
-- negative keys so a permutation cannot collide with another member.
CREATE TABLE IF NOT EXISTS tree_order(kind INTEGER, id INTEGER, physical INTEGER NOT NULL,
 PRIMARY KEY(kind,id), UNIQUE(kind,physical)) WITHOUT ROWID;
UPDATE nav_tree_rows SET block=-(SELECT physical FROM block_order WHERE id=block)
 WHERE NOT EXISTS(SELECT 1 FROM tree_order) AND block IN (SELECT id FROM block_order WHERE id<>physical);
UPDATE nav_tree_rows SET block=-block WHERE block<0;
INSERT OR IGNORE INTO tree_order SELECT kind,id,id FROM nav_trees;
CREATE INDEX IF NOT EXISTS nav_tree_record ON nav_trees(record,kind,id);
CREATE TRIGGER IF NOT EXISTS tree_order_delete AFTER DELETE ON nav_trees BEGIN
 DELETE FROM tree_order WHERE kind=old.kind AND physical=old.id;
 DELETE FROM nav_tree_rows WHERE kind=old.kind AND tree=old.id;
END;
CREATE VIEW IF NOT EXISTS ordered_trees AS
 SELECT n.kind,o.id,n.record FROM nav_trees n JOIN tree_order o ON o.kind=n.kind AND o.physical=n.id;
CREATE VIEW IF NOT EXISTS ordered_tree_rows AS
 SELECT t.kind,o.id AS tree,b.id AS block FROM nav_tree_rows t
 JOIN tree_order o ON o.kind=t.kind AND o.physical=t.tree
 JOIN block_order b ON b.physical=t.block;
