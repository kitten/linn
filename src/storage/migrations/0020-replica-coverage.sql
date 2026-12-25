-- Empty is a one-time request to validate an upgraded store in full.
-- A missing row means a covered table changed outside a certified write.
INSERT OR IGNORE INTO projections VALUES('replica-coverage-v1',x'');
CREATE TRIGGER IF NOT EXISTS coverage_vectors_insert AFTER INSERT ON vectors BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_vectors_update AFTER UPDATE ON vectors BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_vectors_delete AFTER DELETE ON vectors BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_blocks_insert AFTER INSERT ON nav_blocks BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_blocks_update AFTER UPDATE ON nav_blocks BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_blocks_delete AFTER DELETE ON nav_blocks BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_block_order_insert AFTER INSERT ON block_order BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_block_order_update AFTER UPDATE ON block_order BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_block_order_delete AFTER DELETE ON block_order BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_record_headers_insert AFTER INSERT ON record_headers BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_record_headers_update AFTER UPDATE ON record_headers BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_record_headers_delete AFTER DELETE ON record_headers BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_record_read_index_insert AFTER INSERT ON record_read_index BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_record_read_index_update AFTER UPDATE ON record_read_index BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_record_read_index_delete AFTER DELETE ON record_read_index BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_record_index_totals_insert AFTER INSERT ON record_index_totals BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_record_index_totals_update AFTER UPDATE ON record_index_totals BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_record_index_totals_delete AFTER DELETE ON record_index_totals BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_record_expiry_totals_insert AFTER INSERT ON record_expiry_totals BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_record_expiry_totals_update AFTER UPDATE ON record_expiry_totals BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_record_expiry_totals_delete AFTER DELETE ON record_expiry_totals BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_surface_insert AFTER INSERT ON nav_surface BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_surface_update AFTER UPDATE ON nav_surface BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_nav_surface_delete AFTER DELETE ON nav_surface BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_surface_first_insert AFTER INSERT ON surface_first BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_surface_first_update AFTER UPDATE ON surface_first BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_surface_first_delete AFTER DELETE ON surface_first BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_section_means_insert AFTER INSERT ON section_means BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_section_means_update AFTER UPDATE ON section_means BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
CREATE TRIGGER IF NOT EXISTS coverage_section_means_delete AFTER DELETE ON section_means BEGIN
 DELETE FROM projections WHERE key='replica-coverage-v1';
END;
