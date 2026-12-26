use serde_json::Value;
use std::{
    io::Write,
    process::{Command, Stdio},
};
fn cli(db: &std::path::Path, args: &[&str], body: Option<&str>) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_linn"))
        .arg("--store")
        .arg(db)
        .args(args)
        .stdin(if body.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(body) = body {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(body.as_bytes())
            .unwrap();
    }
    child.wait_with_output().unwrap()
}
#[cfg(unix)]
#[test]
fn closed_stdout_does_not_panic() {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("pipe.db");
    assert!(
        cli(&db, &["add", "-", "--unscoped"], Some("Pipe fixture."))
            .status
            .success()
    );
    for args in [
        &["list"][..],
        &["list", "--json"],
        &["--help"],
        &["sync:status"],
    ] {
        let (read, write) = UnixStream::pair().unwrap();
        drop(read);
        let output = Command::new(env!("CARGO_BIN_EXE_linn"))
            .arg("--store")
            .arg(&db)
            .args(args)
            .stdout(Stdio::from(OwnedFd::from(write)))
            .output()
            .unwrap();
        assert!(
            output.status.success() && output.stderr.is_empty(),
            "{args:?}: {output:?}"
        );
    }
    cli(&db, &["daemon:stop"], None);
}

#[cfg(unix)]
#[test]
fn closed_stderr_preserves_command_status_and_export_requires_a_writer() {
    use std::os::{fd::OwnedFd, unix::net::UnixStream};
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("errors.db");
    let closed = || {
        let (read, write) = UnixStream::pair().unwrap();
        drop(read);
        Stdio::from(OwnedFd::from(write))
    };
    for args in [
        &["--unknown"][..],
        &["search:more", "bad"],
        &["list", "--limit", "0"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_linn"))
            .arg("--store")
            .arg(&db)
            .args(args)
            .stderr(closed())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_linn"))
        .arg("--store")
        .arg(&db)
        .args([
            "add",
            "-",
            "--unscoped",
            "--source-path",
            "/tmp/file",
            "--json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(closed())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"See [link](linn:missing).")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let record: Value = serde_json::from_slice(&out.stdout).unwrap();
    for (args, code) in [
        (&["export"][..], 2),
        (&["show", record["record"].as_str().unwrap()], 0),
        (&["search", "link"], 0),
        (&["-v"], 0),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_linn"))
            .arg("--store")
            .arg(&db)
            .args(args)
            .stdout(closed())
            .stderr(closed())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}");
    }
    cli(&db, &["daemon:stop"], None);
}

#[cfg(unix)]
#[test]
fn uncaptured_diagnostics_tolerate_closed_stderr() {
    use std::os::{fd::OwnedFd, unix::net::UnixStream};
    const CHILD: &str = "LINN_TEST_DIAGNOSTIC_CHILD";
    if std::env::var_os(CHILD).is_some() {
        linn::diagnostics::emit("uncaptured warning".into());
        return;
    }
    let (read, write) = UnixStream::pair().unwrap();
    drop(read);
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "uncaptured_diagnostics_tolerate_closed_stderr",
            "--nocapture",
        ])
        .env(CHILD, "1")
        .stderr(Stdio::from(OwnedFd::from(write)))
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "{}",
        String::from_utf8_lossy(&child.stdout)
    );
}

#[test]
fn unknown_reference_and_link_warnings_quote_controls() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("references.db");
    let id = "missing\x1b[31m\u{7f}\u{9b}";
    let added = cli(
        &db,
        &["add", "-", "--unscoped"],
        Some(&format!("See [missing](linn:{id}).")),
    );
    assert!(added.status.success(), "{added:?}");
    let shown = cli(&db, &["show", id], None);
    assert!(!shown.status.success());
    for output in [added, shown] {
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(
            error.contains(r#""missing\u001b[31m\u007f\u009b""#),
            "{error:?}"
        );
        assert!(!error.contains(['\x1b', '\u{7f}', '\u{9b}']));
    }
    cli(&db, &["daemon:stop"], None);
}

#[test]
fn version_flags_do_not_resolve_or_open_a_store() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("never-created.db");
    for flag in ["-v", "--version"] {
        let output = Command::new(env!("CARGO_BIN_EXE_linn"))
            .args(["--store", store.to_str().unwrap(), flag])
            .env("XDG_DATA_HOME", "relative")
            .env("XDG_CONFIG_HOME", "relative")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0));
        assert_eq!(
            output.stdout,
            format!("linn {}\n", env!("CARGO_PKG_VERSION")).as_bytes()
        );
        assert!(output.stderr.is_empty());
        assert!(!store.exists());
    }
    let help = Command::new(env!("CARGO_BIN_EXE_linn"))
        .args(["--store", store.to_str().unwrap(), "--help"])
        .output()
        .unwrap();
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("-v, --version"));
    assert!(help.contains("Print version"));
    assert!(std::fs::read_dir(dir.path()).unwrap().next().is_none());
}

#[test]
fn stdin_versions_original_bytes_and_secure_forget() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("memory.db");
    let body = "A precise routing decision.\nUse the native menu.\n";
    let added = cli(
        &db,
        &[
            "add",
            "-",
            "--unscoped",
            "--source-path",
            "guide.md",
            "--json",
        ],
        Some(body),
    );
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    let id = serde_json::from_slice::<Value>(&added.stdout).unwrap()["record"]
        .as_str()
        .unwrap()
        .to_owned();
    let searched = cli(&db, &["search", "\"guide.md\"", "--json"], None);
    assert!(searched.status.success());
    let result: Value = serde_json::from_slice(&searched.stdout).unwrap();
    let fetch = result["cards"][0]["fetch"].as_str().unwrap();
    let shown = cli(&db, &["show", fetch, "--all", "--json"], None);
    assert!(shown.status.success());
    let result: Value = serde_json::from_slice(&shown.stdout).unwrap();
    assert_eq!(result["text"], body);
    let child = cli(
        &db,
        &["add", "-", "--unscoped", "--parent", &id, "--json"],
        Some("A replacement routing decision."),
    );
    assert!(child.status.success());
    let old = cli(&db, &["show", &id], None);
    assert_eq!(old.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&old.stdout).contains("superseded by"));
    let check = cli(&db, &["index:check"], None);
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    assert!(cli(&db, &["add:forget", &id], None).status.success());
    assert!(cli(&db, &["index:check"], None).status.success());
    assert!(cli(&db, &["daemon:stop"], None).status.success());
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    #[cfg(unix)]
    assert_eq!(
        std::fs::metadata(db).unwrap().permissions().mode() & 0o777,
        0o600
    );
}
#[test]
fn relative_xdg_is_an_error_and_help_needs_no_store() {
    let tmp = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_linn"))
        .env("XDG_DATA_HOME", "relative")
        .args(["search", "anything"])
        .current_dir(tmp.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(std::fs::read_dir(tmp.path()).unwrap().next().is_none());
    let output = Command::new(env!("CARGO_BIN_EXE_linn"))
        .env("XDG_DATA_HOME", "relative")
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success());
}

#[test]
fn damaged_index_has_maintenance_exit_code() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("broken.db");
    std::fs::write(&path, b"not a sqlite database").unwrap();
    let result = cli(&path, &["index:check"], None);
    assert_eq!(result.status.code(), Some(3));
    assert!(result.stdout.is_empty());
    assert!(cli(&path, &["daemon:stop"], None).status.success());
}

#[tokio::test]
async fn integrity_json_distinguishes_rebuildable_damage_from_original_damage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("damaged.db");
    assert!(
        cli(
            &path,
            &["add", "-", "--unscoped"],
            Some("Original content.")
        )
        .status
        .success()
    );
    for (sql, repairable) in [
        ("UPDATE pos_relations SET identity='stale'", true),
        ("UPDATE pos_relations SET data=x'5b5d'", true),
        ("DELETE FROM vectors", true),
        ("UPDATE records SET body_hash='bad'", false),
    ] {
        cli(&path, &["daemon:stop"], None);
        {
            let db = libsql::Builder::new_local(&path).build().await.unwrap();
            db.connect().unwrap().execute(sql, ()).await.unwrap();
        }
        let out = cli(&path, &["index:check", "--json"], None);
        assert_eq!(out.status.code(), Some(3));
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["integrity"], "damaged");
        assert!(result["error"].is_string());
        let err = String::from_utf8(out.stderr).unwrap();
        assert_eq!(
            err.contains(&format!("linn --store '{}' index:rebuild", path.display())),
            repairable,
            "{err}"
        );
        if repairable {
            assert!(cli(&path, &["index:rebuild"], None).status.success());
            assert!(cli(&path, &["index:check"], None).status.success());
        }
    }
    cli(&path, &["daemon:stop"], None);
}

#[test]
fn cursor_replays_without_repeating_the_first_card() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("memory.db");
    let added = cli(
        &db,
        &["add", "-", "--unscoped"],
        Some("# First\nneedle routing.\n# Second\nneedle routing.\n# Third\nneedle routing.\n"),
    );
    assert!(added.status.success());
    let first = cli(&db, &["search", "needle routing", "--json"], None);
    assert!(first.status.success());
    let first: Value = serde_json::from_slice(&first.stdout).unwrap();
    let cursor = first["cursor"].as_str().expect("additional section cursor");
    let next = cli(&db, &["search:more", cursor, "--json"], None);
    assert!(next.status.success());
    let repeated = cli(&db, &["search:more", cursor, "--json"], None);
    assert_eq!(next.stdout, repeated.stdout);
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let git = tmp.path().join("git");
    let log = tmp.path().join("git-called");
    std::fs::write(&git, "#!/bin/sh\n: > \"$GIT_CALL_LOG\"\nexit 1\n").unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o700)).unwrap();
    let replay = Command::new(env!("CARGO_BIN_EXE_linn"))
        .arg("--store")
        .arg(&db)
        .args(["search:more", cursor, "--json"])
        .current_dir(tmp.path())
        .env("PATH", tmp.path())
        .env("GIT_CALL_LOG", &log)
        .output()
        .unwrap();
    assert_eq!(replay.stdout, next.stdout);
    assert!(
        !log.exists(),
        "cursor replay must not invoke Git for discarded context"
    );
    let next: Value = serde_json::from_slice(&next.stdout).unwrap();
    assert_ne!(first["cards"][0]["fetch"], next["cards"][0]["fetch"]);
    assert!(cli(&db, &["daemon:stop"], None).status.success());
}

#[tokio::test]
async fn obsolete_algorithm_settings_cannot_change_ingest_or_search() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("fixed.db");
    let record = serde_json::from_value(serde_json::json!({
        "id":"scoped", "body":"# Cache policy\nCache invalidation policy controls cached response lifetime.\n",
        "scope":"example/repository", "state":"accepted", "kind":"doc"
    })).unwrap();
    drop(linn::store::Store::build(&db, vec![record]).await.unwrap());
    let invoke = |args: &[&str], obsolete: bool| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_linn"));
        command.arg("--store").arg(&db).args(args);
        for (name, value) in [
            ("LINN_POS_PAIRS", "0"),
            ("LINN_ORDERED_PAIR_WEIGHT", "0"),
            ("LINN_HEADING_TREE", "null-scope-only"),
        ] {
            command.env_remove(name);
            if obsolete {
                command.env(name, value);
            }
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    };
    let baseline = invoke(&["search", "cache invalidation", "--json"], false);
    invoke(&["index:rebuild"], true);
    let actual = invoke(&["search", "cache invalidation", "--json"], true);
    let normalize = |bytes: &[u8]| {
        let mut value: Value = serde_json::from_slice(bytes).unwrap();
        // The cursor carries wall clock; preserve whether another call exists.
        if value["cursor"].is_string() {
            value["cursor"] = Value::String("clock-bearing cursor".into());
        }
        value
    };
    assert_eq!(normalize(&baseline.stdout), normalize(&actual.stdout));
    assert!(cli(&db, &["daemon:stop"], None).status.success());
    let store = linn::store::Store::open(&db).await.unwrap();
    for table in ["pos_relations", "nav_trees"] {
        let mut rows = store
            .db
            .query(&format!("SELECT count(*) FROM {table}"), ())
            .await
            .unwrap();
        assert!(
            rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap() > 0,
            "{table}"
        );
    }
}

#[test]
fn list_filters_paginates_and_validates_input() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("list.db");
    let mut ids = Vec::new();
    for body in ["First useful discovery.", "Second useful discovery."] {
        let output = cli(
            &db,
            &[
                "add",
                "-",
                "--unscoped",
                "--stale-after",
                "2099-01-01T00:00:00Z",
                "--json",
            ],
            Some(body),
        );
        assert!(output.status.success());
        ids.push(
            serde_json::from_slice::<Value>(&output.stdout).unwrap()["record"]
                .as_str()
                .unwrap()
                .to_owned(),
        );
    }
    let output = cli(
        &db,
        &[
            "list",
            "--kind",
            "note",
            "--since",
            "7d",
            "--before",
            "2099-01-01T00:00:00Z",
            "--limit",
            "1",
            "--json",
        ],
        None,
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let first: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(first["records"].as_array().unwrap().len(), 1);
    let next = first["next"].as_str().unwrap();
    let output = cli(&db, &["list", "--cursor", next, "--json"], None);
    assert!(output.status.success());
    let second: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_ne!(
        first["records"][0]["record"],
        second["records"][0]["record"]
    );
    assert!(second["next"].is_null());
    let empty = cli(&db, &["list", "--expiring-within", "1d", "--json"], None);
    assert_eq!(empty.status.code(), Some(1));
    assert_eq!(
        serde_json::from_slice::<Value>(&empty.stdout).unwrap()["records"],
        serde_json::json!([])
    );
    for args in [
        vec!["list", "--since", "🦀"],
        vec!["list", "--since", "2026-11-02t00:00:00z"],
        vec!["export", "--since", "2026-11-02 00:00:00Z"],
        vec!["list", "--before", "0d"],
        vec!["list", "--before", "2026-12-31T23:59:60Z"],
        vec!["list", "--before", "9999-12-31T23:59:59-23:59"],
        vec!["list", "--since", "9999-12-31T23:59:59-23:59"],
        vec!["export", "--since", "9999-12-31T23:59:59-23:59"],
        vec!["list", "--before", "2026-11-02T00:00:00.001Z"],
        vec!["list", "--cursor", next, "--before", "30d"],
        vec!["list", "--limit", "0"],
        vec!["list", "--cursor", "invalid"],
        vec!["list", "--cursor", next, "--kind", "note"],
    ] {
        assert_eq!(cli(&db, &args, None).status.code(), Some(2));
    }
    assert!(
        cli(&db, &["add:close", &ids[0], "--reason", "correct"], None)
            .status
            .success()
    );
    let stale = cli(&db, &["list", "--cursor", next], None);
    assert_eq!(stale.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&stale.stderr)
            .contains(&format!("linn --store '{}' list again", db.display()))
    );
    cli(&db, &["daemon:stop"], None);
}

#[tokio::test]
async fn git_email_attribution_is_captured_for_notes_documents_and_closes() {
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("attribution.db");
    let config = tmp.path().join("gitconfig");
    std::fs::write(&config, "[user]\nemail = global@example.org\n").unwrap();
    let write = |args: &[&str], body: Option<&str>| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_linn"))
            .args(["--store", db.to_str().unwrap(), "--json"])
            .args(args)
            .current_dir(tmp.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", &config)
            .env("GIT_CONFIG_COUNT", "0")
            .env("GIT_AUTHOR_EMAIL", "not-the-configured-email@example.org")
            .env_remove("GIT_CONFIG_PARAMETERS")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(body) = body {
            child
                .stdin
                .take()
                .unwrap()
                .write_all(body.as_bytes())
                .unwrap();
        } else {
            drop(child.stdin.take());
        }
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["record"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let global = write(&["add", "-", "--unscoped"], Some("A global-config note."));
    for args in [
        vec!["init", "-q"],
        vec!["config", "--local", "user.email", "local@example.org"],
    ] {
        assert!(
            Command::new("git")
                .args(args)
                .current_dir(tmp.path())
                .status()
                .unwrap()
                .success()
        );
    }
    std::fs::write(tmp.path().join("note.md"), "Original file content.").unwrap();
    let local = write(&["add", "note.md"], None);
    let close = write(&["add:close", &local, "--reason", "correct"], None);
    assert!(
        Command::new("git")
            .args(["config", "--local", "--unset", "user.email"])
            .current_dir(tmp.path())
            .status()
            .unwrap()
            .success()
    );
    std::fs::write(&config, "").unwrap();
    let unknown = write(&["add", "-", "--unscoped"], Some("No configured email."));
    assert!(cli(&db, &["daemon:stop"], None).status.success());
    let mut store = linn::storage::Store::open(&db).await.unwrap();
    for rebuild in [false, true] {
        if rebuild {
            store.rebuild().await.unwrap();
        }
        for (id, expected) in [
            (&global, Some("global@example.org")),
            (&local, Some("local@example.org")),
            (&close, Some("local@example.org")),
            (&unknown, None),
        ] {
            let mut rows = store
                .db
                .query(
                    "SELECT writer,envelope FROM records WHERE id=?",
                    [id.as_str()],
                )
                .await
                .unwrap();
            let row = rows.next().await.unwrap().unwrap();
            let sql: Option<String> = row.get(0).unwrap();
            assert_eq!(sql.as_deref(), expected);
            let envelope: Value = serde_json::from_slice(&row.get::<Vec<u8>>(1).unwrap()).unwrap();
            assert_eq!(
                envelope.get("writer"),
                Some(&serde_json::to_value(expected).unwrap())
            );
        }
    }
}

#[test]
fn reference_filters_share_execution_and_display_resolution() {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("refs.db");
    let body = "# First\nResolver bridge exact details.\n\n# Second\nResolver bridge more details.\n\n# Third\nResolver bridge further details.\n";
    let added = cli(&db, &["add", "-", "--json"], Some(body));
    assert!(added.status.success());
    let id = serde_json::from_slice::<Value>(&added.stdout).unwrap()["record"]
        .as_str()
        .unwrap()
        .to_owned();
    let initial = cli(&db, &["search", "resolver bridge", "--json"], None);
    assert!(initial.status.success());
    let result: Value = serde_json::from_slice(&initial.stdout).unwrap();
    let fetch = result["cards"][0]["fetch"].as_str().unwrap();
    let hash = fetch.split(':').next().unwrap();
    for reference in [id.as_str(), fetch, hash] {
        for filter in [format!("id:{reference}"), format!("id:\"{reference}\"")] {
            let query = format!("resolver bridge {filter}");
            let output = cli(&db, &["search", &query, "--json"], None);
            assert!(
                output.status.success(),
                "{query}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let page: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert!(
                page["cards"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|card| card["record"] == id)
            );
            if let Some(cursor) = page["cursor"].as_str() {
                let value: Value = serde_json::from_slice(
                    &URL_SAFE_NO_PAD
                        .decode(cursor.strip_prefix("s1.").unwrap())
                        .unwrap(),
                )
                .unwrap();
                assert_eq!(value[0], query);
                let more = cli(&db, &["search:more", cursor, "--json"], None);
                assert!(more.status.success());
            }
        }
    }
    assert!(cli(&db, &["add:forget", &id], None).status.success());
    assert!(cli(&db, &["index:check"], None).status.success());
    assert!(cli(&db, &["daemon:stop"], None).status.success());
}

#[tokio::test]
async fn writer_filters_list_search_and_replay_without_reassigning_unknowns() {
    use linn::storage::Store;
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("writers.db");
    let mut records = Vec::new();
    for i in 0..12 {
        records.push(serde_json::from_value(serde_json::json!({
            "id":format!("record-{i:02}"),"body":format!("Routing marker integration number {i}."),
            "kind":"note","writer":if i%2==0 {"a@example.test"} else {"b@example.test"},
            "created":"2026-11-10T00:00:00Z"
        })).unwrap());
    }
    records.push(
        serde_json::from_value(
            serde_json::json!({"id":"null","body":"Routing marker unknown.","writer":null}),
        )
        .unwrap(),
    );
    records.push(
        serde_json::from_value(serde_json::json!({"id":"legacy","body":"Routing marker legacy."}))
            .unwrap(),
    );
    drop(Store::build(&db, records).await.unwrap());
    let out = cli(
        &db,
        &[
            "list",
            "--writer",
            "a@example.test",
            "--limit",
            "2",
            "--json",
        ],
        None,
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let page: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(page["records"][0]["record"], "record-10");
    assert_eq!(page["records"][0]["writer"], "a@example.test");
    let alias = cli(
        &db,
        &[
            "list",
            "--author",
            "a@example.test",
            "--limit",
            "2",
            "--json",
        ],
        None,
    );
    assert!(alias.status.success());
    let alias: Value = serde_json::from_slice(&alias.stdout).unwrap();
    assert_eq!(alias["records"], page["records"]);
    let cursor = page["next"].as_str().unwrap();
    assert!(
        !cli(
            &db,
            &["list", "--cursor", cursor, "--writer", "a@example.test"],
            None
        )
        .status
        .success()
    );
    let out = cli(&db, &["list", "--cursor", cursor, "--json"], None);
    let next: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(next["records"][0]["record"], "record-06");
    for query in [
        "routing marker writer:a@example.test",
        "routing marker writer:\"a@example.test\"",
    ] {
        let out = cli(&db, &["search", query, "--json"], None);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let mut page: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(!page["cards"].as_array().unwrap().is_empty());
        loop {
            for key in ["cards", "hints", "related"] {
                for item in page[key].as_array().into_iter().flatten() {
                    let id = item["record"].as_str().unwrap();
                    let number = id
                        .strip_prefix("record-")
                        .unwrap()
                        .parse::<usize>()
                        .unwrap();
                    assert_eq!(number % 2, 0);
                }
            }
            let Some(cursor) = page["cursor"].as_str() else {
                break;
            };
            let out = cli(&db, &["search:more", cursor, "--json"], None);
            page = serde_json::from_slice(&out.stdout).unwrap();
        }
    }
    for query in [
        "routing marker writer:missing@example.test",
        "routing marker writer:A@example.test",
        "routing marker writer:a@example.test writer:b@example.test",
    ] {
        let out = cli(&db, &["search", query, "--json"], None);
        assert_eq!(
            out.status.code(),
            Some(1),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let page: Value = serde_json::from_slice(&out.stdout).unwrap();
        for key in ["cards", "hints", "related"] {
            assert!(page[key].as_array().is_none_or(Vec::is_empty));
        }
    }
    assert!(cli(&db, &["daemon:stop"], None).status.success());
}

#[tokio::test]
async fn explicit_scope_filters_search_and_replay_by_original_repository() {
    use linn::storage::Store;
    let tmp = tempfile::tempdir().unwrap();
    let db = tmp.path().join("scopes.db");
    let records = (0..14).map(|i| serde_json::from_value(serde_json::json!({
        "id":format!("record-{i:02}"),
        "body":format!("# Routing marker\nRouting marker integration number {i}.\n\n## Routing details\nRouting marker integration details number {i}.\n"),
        "kind":"doc",
        "scope":match i { 12 => None, 13 => Some(""), n if n % 2 == 0 => Some("Owner/Repo"), _ => Some("other/repo") },
        "created":"2026-11-10T00:00:00Z"
    })).unwrap()).collect();
    drop(Store::build(&db, records).await.unwrap());
    let search = |query: &str| {
        let out = cli(&db, &["search", query, "--json"], None);
        assert!(
            matches!(out.status.code(), Some(0 | 1)),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    for query in [
        "routing marker scope:owner/repo",
        "routing marker scope:\"OWNER/REPO\"",
        "routing marker scope:owner/repo kind:doc",
        "routing absent scope:owner/repo",
    ] {
        let mut page = search(query);
        if !query.contains("absent") {
            assert!(!page["cards"].as_array().unwrap().is_empty());
        }
        loop {
            for key in ["cards", "hints", "related"] {
                for item in page[key].as_array().into_iter().flatten() {
                    let number = item["record"]
                        .as_str()
                        .unwrap()
                        .strip_prefix("record-")
                        .unwrap()
                        .parse::<usize>()
                        .unwrap();
                    assert!(number < 12 && number % 2 == 0, "{query}: {item}");
                }
            }
            let Some(cursor) = page["cursor"].as_str() else {
                break;
            };
            let out = cli(&db, &["search:more", cursor, "--json"], None);
            assert!(matches!(out.status.code(), Some(0 | 1)));
            page = serde_json::from_slice(&out.stdout).unwrap();
        }
    }
    for query in [
        "routing marker scope:missing/repo",
        "routing marker scope:owner/repo scope:other/repo",
    ] {
        let page = search(query);
        for key in ["cards", "hints", "related"] {
            assert!(page[key].as_array().is_none_or(Vec::is_empty));
        }
    }
    for (scope, id) in [("Owner/Repo", "record-00"), ("other/repo", "record-01")] {
        assert!(
            !search(&format!("routing marker scope:{scope}"))["cards"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(
            !search(&format!("routing marker id:{id}"))["cards"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
    for id in ["record-12", "record-13"] {
        assert!(
            !search(&format!("routing marker id:{id}"))["cards"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert!(
            search(&format!("routing marker id:{id} scope:owner/repo"))["cards"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
    let help = cli(&db, &["search", "--help"], None);
    assert!(!String::from_utf8_lossy(&help.stdout).contains("does not narrow"));
    cli(&db, &["daemon:stop"], None);
}

#[test]
fn empty_search_and_malformed_cursors_give_concise_next_steps() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("memory.db");
    for query in ["kind:note", "scope:missing/repository kind:doc", "", "the"] {
        let output = cli(&db, &["search", query], None);
        assert_eq!(
            output.status.code(),
            Some(1),
            "{query:?} {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "Nothing qualified. Supply text terms, or use show/outline navigation.\n"
        );
        assert!(output.stderr.is_empty());
    }
    let miss = cli(&db, &["search", "no_such_fixture_991"], None);
    assert_eq!(miss.stdout, b"Nothing qualified.\n");
    for cursor in ["broken", "s1.!", "s1.e30", "s1.bm90LWpzb24", "s1."] {
        let output = cli(&db, &["search:more", cursor], None);
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert_eq!(
            output.stderr,
            format!(
                "linn: invalid search cursor; run linn --store '{}' search again\n",
                db.display()
            )
            .as_bytes()
        );
    }
    for (args, expected) in [
        (vec!["import", "--help"], "Bundle file, or - for stdin"),
        (vec!["search:more", "--help"], "Cursor printed by search"),
        (vec!["show:outline", "--help"], "Up to 20 entries:"),
    ] {
        let output = cli(&db, &args, None);
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains(expected));
    }
    assert!(cli(&db, &["daemon:stop"], None).status.success());
}

#[test]
fn help_guides_bounded_source_navigation_without_opening_a_store() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("help-only.db");
    for args in [&["-h"][..], &["search", "-h"][..]] {
        let output = cli(&db, args, None);
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        let help = String::from_utf8(output.stdout).unwrap();
        for navigation in [
            "linn show <fetch-id>",
            "linn show:outline <ref>",
            "linn search:more <cursor>",
            "another section in that document",
            "same query",
            "Stop when you have enough evidence",
        ] {
            assert!(help.contains(navigation), "missing {navigation}: {help}");
        }
        assert!(!help.contains("--all"));
        assert!(!help.contains('\x1b'));
    }
    assert!(!db.exists());
}

#[test]
fn hygiene_warnings_preserve_json_original_bytes_and_exit_status() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("hygiene.db");
    let token = format!("ghp_{}", "A".repeat(36));
    let body = format!("Fake credential test\n{token}\n[temporary](/tmp/fake-citation.md)\n");
    let added = cli(
        &db,
        &["--json", "add", "-", "--source-path", "/tmp/fake-note.md"],
        Some(&body),
    );
    assert_eq!(added.status.code(), Some(0));
    serde_json::from_slice::<Value>(&added.stdout).unwrap();
    let warnings = String::from_utf8(added.stderr).unwrap();
    assert!(warnings.contains("Possible secret: GitHub token"));
    assert!(warnings.contains("Ephemeral citation in source_path"));
    assert!(warnings.contains("Ephemeral citation in Markdown link"));
    assert!(!warnings.contains(&token));
    let exported = cli(&db, &["--json", "export"], None);
    assert_eq!(exported.status.code(), Some(0));
    let export_warnings = String::from_utf8(exported.stderr).unwrap();
    assert_eq!(export_warnings.matches("Possible secret:").count(), 1);
    assert!(!export_warnings.contains("Ephemeral"));
    assert!(!export_warnings.contains(&token));
    let frames: Vec<Value> = std::str::from_utf8(&exported.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let envelope = frames[1]["item"]["envelope"].as_str().unwrap();
    let original: Value = serde_json::from_str(envelope).unwrap();
    let body_hash = frames[1]["item"]["body_hash"].as_str().unwrap();
    assert!(export_warnings.contains(&format!("{}: Possible secret:", &body_hash[..12])));
    assert_eq!(original["body"], body);
    assert_eq!(original["source_path"], "/tmp/fake-note.md");
    let _ = cli(&db, &["daemon:stop"], None);
}

#[test]
fn note_links_use_callers_checkout() {
    let dir = tempfile::tempdir().unwrap();
    git2::Repository::init(dir.path()).unwrap();
    std::fs::create_dir(dir.path().join("notes")).unwrap();
    std::fs::write(dir.path().join("README.md"), "exists").unwrap();
    let db = dir.path().join("links.db");
    let mut child = Command::new(env!("CARGO_BIN_EXE_linn"))
        .current_dir(dir.path())
        .args([
            "--store",
            db.to_str().unwrap(),
            "--json",
            "add",
            "-",
            "--source-path",
            "notes/note.md",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"[existing](../README.md) [missing](missing.md)\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0));
    serde_json::from_slice::<Value>(&output.stdout).unwrap();
    assert_eq!(
        String::from_utf8_lossy(&output.stderr)
            .matches("Unresolved relative repository link")
            .count(),
        1
    );
    let _ = cli(&db, &["daemon:stop"], None);
}

#[tokio::test]
async fn export_warning_uses_hash_instead_of_secret_like_record_id() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("export-warning.db");
    let fake = format!("ghp_{}", "A".repeat(36));
    let record =
        serde_json::from_value(serde_json::json!({"id":fake,"body":fake,"kind":"note"})).unwrap();
    drop(
        linn::storage::Store::build(&db, vec![record])
            .await
            .unwrap(),
    );
    let output = cli(&db, &["--json", "export"], None);
    assert_eq!(output.status.code(), Some(0));
    let warnings = String::from_utf8(output.stderr).unwrap();
    assert_eq!(warnings.matches("Possible secret:").count(), 1);
    assert!(!warnings.contains(&fake));
    assert!(warnings.starts_with(&linn::storage::record::hash(fake.as_bytes())[..12]));
    let _ = cli(&db, &["daemon:stop"], None);
}

#[test]
fn sync_timing_requires_explicit_opt_in() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("timings.db");
    for setting in ["0", "", "1"] {
        let out = Command::new(env!("CARGO_BIN_EXE_linn"))
            .arg("--store")
            .arg(&db)
            .arg("sync")
            .env("LINN_SYNC_TIMINGS", setting)
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8_lossy(&out.stderr)
                .matches("linn sync timing:")
                .count(),
            usize::from(setting == "1")
        );
    }
    cli(&db, &["daemon:stop"], None);
}

#[test]
fn global_options_and_recovery_commands_are_explicit() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("custom path.db");
    for (command, description) in [
        ("list", "1 to 100"),
        ("sync:revoke", "Full peer ID"),
        ("export", "already JSONL"),
        ("search", "Search terms"),
        ("add", "Document path"),
        ("show", "Record ID"),
    ] {
        let out = cli(&db, &[command, "--help"], None);
        let help = String::from_utf8(out.stdout).unwrap();
        assert!(
            help.contains("Global options:") && help.contains(description),
            "{help}"
        );
    }
    let invalid = cli(&db, &["list", "--cursor", "broken"], None);
    assert_eq!(invalid.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&invalid.stderr)
            .contains(&format!("linn --store '{}' list", db.display()))
    );
    cli(&db, &["daemon:stop"], None);
}

#[test]
fn suggestions_quote_the_explicit_store() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("private").join("it's local.db");
    for body in ["First entry.", "Second entry."] {
        assert!(
            cli(&db, &["add", "-", "--unscoped"], Some(body))
                .status
                .success()
        );
    }
    #[cfg(windows)]
    let escape = "''";
    #[cfg(unix)]
    let escape = "'\\''";
    let prefix = format!(
        "linn --store '{}'",
        db.display().to_string().replace('\'', escape)
    );
    for (args, command) in [
        (&["list", "--limit", "1"][..], "list --cursor "),
        (&["sync:status"], "sync:pair"),
    ] {
        let output = cli(&db, args, None);
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.contains(&format!("{prefix} {command}")), "{text}");
    }
    cli(&db, &["daemon:stop"], None);
}

#[test]
fn fetch_survives_rebuild_and_bundle_restore_but_respects_correction() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.db");
    let target = dir.path().join("target.db");
    let bundle = dir.path().join("backup.jsonl");
    let invoke = |db: &std::path::Path, args: &[&str], body, code| {
        let output = cli(db, args, body);
        assert_eq!(
            output.status.code(),
            Some(code),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let body = "Glacier survey records café temperatures.\r\n";
    let added = invoke(
        &source,
        &["add", "-", "--unscoped", "--json"],
        Some(body),
        0,
    );
    let page = invoke(&source, &["search", "glacier survey", "--json"], None, 0);
    assert_eq!(page["status"], "results");
    assert_eq!(page["call"], 1);
    assert_eq!(page["cards"][0]["record"], added["record"]);
    let fetch = page["cards"][0]["fetch"].as_str().unwrap();
    assert!(fetch.contains(":v1:"));
    let show = ["show", fetch, "--all", "--json"];
    let original = invoke(&source, &show, None, 0);
    assert_eq!(original["text"], body);
    assert_eq!(original["truncated"], false);
    assert!(cli(&source, &["index:rebuild"], None).status.success());
    assert_eq!(invoke(&source, &show, None, 0), original);
    assert!(
        cli(
            &source,
            &[
                "export",
                "--all-states",
                "--output",
                bundle.to_str().unwrap()
            ],
            None
        )
        .status
        .success()
    );
    assert!(
        cli(&target, &["import", bundle.to_str().unwrap()], None)
            .status
            .success()
    );
    assert_eq!(invoke(&target, &show, None, 0), original);
    let update = invoke(
        &target,
        &["add", "-", "--unscoped", "--parent", fetch, "--json"],
        Some("Revised survey."),
        0,
    );
    let stale = invoke(&target, &show, None, 1);
    assert_eq!(stale["status"], "not_current");
    assert_eq!(stale["superseded_by"], update["record"]);
    assert_ne!(stale["text"], body);
    for db in [&source, &target] {
        assert!(cli(db, &["daemon:stop"], None).status.success());
    }
}
