-- Existing stores already use canonical IDs, including gaps after forget.
CREATE TABLE IF NOT EXISTS block_order(id INTEGER PRIMARY KEY,physical INTEGER NOT NULL UNIQUE);
INSERT OR IGNORE INTO block_order SELECT id,id FROM sections;
CREATE TRIGGER IF NOT EXISTS block_order_insert AFTER INSERT ON sections BEGIN
 INSERT INTO block_order VALUES(new.id,new.id);
END;
CREATE TRIGGER IF NOT EXISTS block_order_delete AFTER DELETE ON sections BEGIN
 DELETE FROM block_order WHERE physical=old.id;
END;
CREATE VIEW IF NOT EXISTS ordered_vectors AS SELECT o.id,v.record,v.emb FROM block_order o JOIN vectors v ON v.id=o.physical;
CREATE VIEW IF NOT EXISTS ordered_lengths AS SELECT o.id,d.sz FROM block_order o JOIN fts_docsize d ON d.id=o.physical;
CREATE VIEW IF NOT EXISTS ordered_pos AS SELECT o.id AS block,p.record,p.body_hash,p.identity,p.generation,p.data FROM block_order o JOIN pos_relations p ON p.block=o.physical;
CREATE VIEW IF NOT EXISTS ordered_pairs AS SELECT p.left_key,p.right_key,o.id AS block FROM pos_pair_lookup p JOIN block_order o ON o.physical=p.block;
CREATE VIEW IF NOT EXISTS ordered_blocks AS SELECT o.id,b.record,b.ordinal,b.heading,b.path,b.start,b.end FROM block_order o JOIN nav_blocks b ON b.id=o.physical;
CREATE VIEW IF NOT EXISTS ordered_words AS SELECT w.word,o.id AS block FROM nav_block_words w JOIN block_order o ON o.physical=w.block;
CREATE TABLE IF NOT EXISTS section_order(id INTEGER PRIMARY KEY,physical INTEGER NOT NULL UNIQUE);
INSERT OR IGNORE INTO section_order SELECT id,id FROM nav_sections;
CREATE TRIGGER IF NOT EXISTS section_order_delete AFTER DELETE ON nav_sections BEGIN
 DELETE FROM section_order WHERE physical=old.id;
END;
CREATE VIEW IF NOT EXISTS ordered_sections AS SELECT o.id,s.record,s.ordinal,s.data,s.own_nonempty FROM section_order o JOIN nav_sections s ON s.id=o.physical;
CREATE VIEW IF NOT EXISTS ordered_section_words AS SELECT w.word,o.id AS section,w.flags FROM nav_section_words w JOIN section_order o ON o.physical=w.section;
