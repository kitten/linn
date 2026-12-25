-- SQLite defensive mode rejects persistent triggers on FTS5 shadow tables.
-- Remove the six guards installed by schema 22, leaving all postings intact.
DROP TRIGGER IF EXISTS exact_removed;
DROP TRIGGER IF EXISTS exact_changed;
DROP TRIGGER IF EXISTS exact_added;
DROP TRIGGER IF EXISTS stem_removed;
DROP TRIGGER IF EXISTS stem_changed;
DROP TRIGGER IF EXISTS stem_added;
