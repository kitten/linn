# Local libSQL patches

Library sources and manifest come from the published libsql 0.9.30 crate,
SHA-256 `30fe980ac5693ed1f3db490559fb578885e913a018df64af8a1a46e1959a78df`.
Upstream non-library targets and their manifest declarations are omitted.
License: https://github.com/tursodatabase/libsql/blob/libsql-0.9.30/LICENSE.md

## Connection teardown

In [src/local/connection.rs](src/local/connection.rs), clear `self.raw` after
closing the SQLite handle. The outer `LibsqlConnection` destructor calls
`disconnect`, followed by the inner `Connection` destructor calling it again.
Clearing the pointer makes the second close a harmless SQLite null-handle call.
This backports https://github.com/tursodatabase/libsql/pull/2261 without changing
the libsql-sys/libsql-ffi versions or SQLite engine.

## Local row reads

- [src/value.rs](src/value.rs) reads SQLite TEXT using the byte count after
  requesting UTF-8 text. Embedded NULs survive. The raw SQLite value conversion
  to owned `Value` uses `TryFrom` in place of `From` so malformed UTF-8 returns
  `InvalidColumnType` without a panic or replacement characters.
- [src/local/rows.rs](src/local/rows.rs) routes owned values through that
  fallible conversion. Direct `String` and `&str` reads also use the full byte
  length and validate UTF-8.
- [src/rows.rs](src/rows.rs) returns `InvalidColumnType` for mismatched typed
  reads instead of treating unexpected SQLite storage classes as unreachable.

## Updating the dependency

The workspace enables only `core`. Remote and sync adapters stay disabled.
Remove the Cargo patch only when the adopted release covers both teardown and
row reads. Verify the [original byte requirements](../../llp/0001-storage-and-sections.explainer.md#original-bytes)
with `nul_ids_are_rejected_and_sql_text_is_never_truncated` in
[src/storage/sync.rs](../../src/storage/sync.rs), including owned values,
typed reads, invalid UTF-8 and embedded NULs.
