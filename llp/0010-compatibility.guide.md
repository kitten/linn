# LLP 0010: Linn 1.x compatibility

**Type:** Guide\
**Status:** Proposed\
**Systems:** CLI, Store, Runtime, Sync\
**Related:** LLP 0001, LLP 0004, LLP 0007, LLP 0008, LLP 0009

## Automation

Keep documented 1.0 commands, options, defaults and exit meanings through 1.x
(LLP 0004 and LLP 0008). Preserve documented JSON fields, types, optionality
and meanings. Consumers must tolerate additions. Use stdout with `--json`
and check the exit code. Success is 0, no eligible result is 1, command
failure is 2 and a failed integrity check is 3. For sync also check
`complete` and per-peer failures. Unavailable peers can leave a partial
success. Human wording, layout, stderr diagnostics, timing counters and
ranking are outside the CLI compatibility guarantee. Treat cursors as opaque
and short-lived. See [CLI tests](../tests/cli.rs).

## Data and upgrades

Before upgrading, finish pending sync work, run `index:check` and use
`export --all-states --output backup.jsonl` without filters. Protect the
file as private text. Verify it with `import backup.jsonl` and `index:check`
on a fresh `--store`. Keep supporting bundle v1, including unknown original
envelope fields, history and tombstones. Import merges. It excludes indexes,
local suppression without a surviving witness, mesh keys and membership.
A backup predating a deletion still contains the original.

Support forward migration of released 0.x and earlier 1.x stores per LLP 0001.
Older clients must refuse unsupported newer schemas. Never lower the schema
version. On interruption, restore free space if needed and retry with the
current binary. Use `index:rebuild` for derived damage only. Preserve a damaged
store separately if originals fail validation. Check the backup before recovery.
A v1 fetch span keeps its byte offsets across upgrade, rebuild and restore
while its body hash is unambiguous and the record remains current. A fetch
reference cannot recover deleted history. See [package checks](../scripts/check_release.py).

## Runtime and peers

Newer clients replace older daemons through the handoff in LLP 0007.
On mismatch, inspect `daemon:status`, stop the selected owner with
`daemon:stop` and retry with the current CLI. Pair only trusted stores.
Invitations authorize membership. Peers can retain copies, and the relay
sees membership and traffic metadata while original content travels encrypted.
Run `sync:status --check` for reachability and retry `sync` when offline peers
return to propagate deletions. Mixed versions require compatible wire features
(LLP 0008). On a version failure upgrade both ends and retry. See
[runtime](../tests/runtime.rs) and [pairing tests](../tests/mesh_pairing.rs).
