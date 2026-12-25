CREATE TABLE IF NOT EXISTS surface_first(word INTEGER PRIMARY KEY,block INTEGER NOT NULL);
INSERT OR IGNORE INTO surface_first
 SELECT w.word,w.block FROM nav_block_words w JOIN block_order o ON o.physical=w.block
 GROUP BY w.word HAVING min(o.id) IS NOT NULL;
CREATE TRIGGER IF NOT EXISTS surface_first_delete AFTER DELETE ON nav_surface BEGIN
 DELETE FROM surface_first WHERE word=old.word;
END;
CREATE INDEX IF NOT EXISTS sections_canonical ON sections(record,start,id);
CREATE INDEX IF NOT EXISTS trees_canonical ON nav_trees(kind,record,id);
