-- A prior incremental import could revive a forgotten target in validity
-- while leaving it suppressed in the read catalog. Reproject from stored
-- validity, preserving intentionally suppressed targets after local forget.
DELETE FROM projections WHERE key='structure'
 AND EXISTS(SELECT 1 FROM tombstones)
 AND EXISTS(
   SELECT 1 FROM record_read_index i JOIN record_headers h USING(record)
   WHERE i.eligible=0 AND h.body_bytes>0
    AND json_valid(CAST(h.data AS TEXT))
    AND EXISTS(SELECT 1 FROM projections WHERE key='validity' AND json_valid(CAST(value AS TEXT)))
    AND coalesce(json_extract(CAST(h.data AS TEXT),'$.state'),'accepted')='accepted'
    AND json_extract(CAST(h.data AS TEXT),'$.close') IS NULL
    AND i.record NOT IN (
      SELECT j.value FROM projections p,json_each(CASE WHEN json_valid(CAST(p.value AS TEXT)) THEN CAST(p.value AS TEXT) END,'$.closed') j WHERE p.key='validity'
      UNION ALL
      SELECT j.value FROM projections p,json_each(CASE WHEN json_valid(CAST(p.value AS TEXT)) THEN CAST(p.value AS TEXT) END,'$.superseded') j WHERE p.key='validity'
    )
 );
-- Previous coverage could not attest to all retained postings.
DELETE FROM projections WHERE key='replica-coverage-v1';
CREATE TRIGGER IF NOT EXISTS coverage_nav_block_words_insert AFTER INSERT ON nav_block_words
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_block_words_update AFTER UPDATE ON nav_block_words
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_block_words_delete AFTER DELETE ON nav_block_words
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_section_words_insert AFTER INSERT ON nav_section_words
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_section_words_update AFTER UPDATE ON nav_section_words
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_section_words_delete AFTER DELETE ON nav_section_words
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_tree_rows_insert AFTER INSERT ON nav_tree_rows
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_tree_rows_update AFTER UPDATE ON nav_tree_rows
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_tree_rows_delete AFTER DELETE ON nav_tree_rows
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_links_insert AFTER INSERT ON nav_links
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_links_update AFTER UPDATE ON nav_links
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_links_delete AFTER DELETE ON nav_links
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_record_basenames_insert AFTER INSERT ON record_basenames
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_record_basenames_update AFTER UPDATE ON record_basenames
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_record_basenames_delete AFTER DELETE ON record_basenames
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_lexemes_insert AFTER INSERT ON nav_lexemes
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_lexemes_update AFTER UPDATE ON nav_lexemes
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_lexemes_delete AFTER DELETE ON nav_lexemes
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_section_order_insert AFTER INSERT ON section_order
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_section_order_update AFTER UPDATE ON section_order
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_section_order_delete AFTER DELETE ON section_order
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_tree_order_insert AFTER INSERT ON tree_order
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_tree_order_update AFTER UPDATE ON tree_order
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_tree_order_delete AFTER DELETE ON tree_order
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_sections_insert AFTER INSERT ON nav_sections
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_sections_update AFTER UPDATE ON nav_sections
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_sections_delete AFTER DELETE ON nav_sections
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_trees_insert AFTER INSERT ON nav_trees
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_trees_update AFTER UPDATE ON nav_trees
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_trees_delete AFTER DELETE ON nav_trees
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_pos_pair_lookup_insert AFTER INSERT ON pos_pair_lookup
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_pos_pair_lookup_update AFTER UPDATE ON pos_pair_lookup
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_pos_pair_lookup_delete AFTER DELETE ON pos_pair_lookup
 WHEN EXISTS(SELECT 1 FROM projections WHERE key='replica-coverage-v1') BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
