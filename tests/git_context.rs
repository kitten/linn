//! File-based caller scope must preserve Git's effective configuration semantics.
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};
fn command(program: &str, cwd: &Path, env: &[(&str, &str)]) -> Command {
    let mut command = Command::new(program);
    command
        .current_dir(cwd)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_COUNT", "0")
        .env_remove("GIT_CONFIG_PARAMETERS");
    for (key, value) in env {
        command.env(key, value);
    }
    command
}
fn git(cwd: &Path, args: &[&str]) -> String {
    let out = command("git", cwd, &[]).args(args).output().unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}
async fn check(cwd: &Path, db: &Path, env: &[(&str, &str)], expected: Option<&str>) {
    let mut child = command(env!("CARGO_BIN_EXE_linn"), cwd, env)
        .arg("--store")
        .arg(db)
        .args(["add", "-", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"Original caller-context verification.\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let database = libsql::Builder::new_local(db).build().await.unwrap();
    let connection = database.connect().unwrap();
    let mut rows = connection
        .query(
            "SELECT original_scope FROM records WHERE id=?",
            [value["record"].as_str().unwrap()],
        )
        .await
        .unwrap();
    let actual: Option<String> = rows.next().await.unwrap().unwrap().get(0).unwrap();
    assert_eq!(actual.as_deref(), expected, "cwd={}", cwd.display());
    assert!(
        command(env!("CARGO_BIN_EXE_linn"), cwd, env)
            .arg("--store")
            .arg(db)
            .arg("daemon:stop")
            .output()
            .unwrap()
            .status
            .success()
    );
}
#[tokio::test]
async fn local_scope_is_shared_across_worktrees_and_preserves_source_paths() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let db = root.join("private/context.db");
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(
        &repo,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "seed",
        ],
    );
    let worktree = root.join("worktree");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-qb",
            "linked",
            worktree.to_str().unwrap(),
        ],
    );
    let local = format!("local:{}", git(&repo, &["rev-parse", "--show-toplevel"]));
    for checkout in [&repo, &worktree] {
        let subdir = checkout.join("nested");
        std::fs::create_dir(&subdir).unwrap();
        std::fs::write(
            subdir.join("document.md"),
            format!("Original bytes from {}.\n", checkout.display()),
        )
        .unwrap();
        let out = command(env!("CARGO_BIN_EXE_linn"), &subdir, &[])
            .arg("--store")
            .arg(&db)
            .args(["add", "document.md", "--json"])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let database = libsql::Builder::new_local(&db).build().await.unwrap();
        let connection = database.connect().unwrap();
        let mut rows = connection
            .query(
                "SELECT original_scope,envelope FROM records WHERE id=?",
                [value["record"].as_str().unwrap()],
            )
            .await
            .unwrap();
        let row = rows.next().await.unwrap().unwrap();
        assert_eq!(row.get::<String>(0).unwrap(), local);
        let envelope: serde_json::Value =
            serde_json::from_slice(&row.get::<Vec<u8>>(1).unwrap()).unwrap();
        assert_eq!(envelope["source_path"], "nested/document.md");
    }
    let bare = root.join("bare.git");
    git(
        root,
        &[
            "clone",
            "--bare",
            "-q",
            repo.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );
    git(&bare, &["remote", "remove", "origin"]);
    let local = format!("local:{}", git(&bare, &["rev-parse", "--absolute-git-dir"]));
    for branch in ["bare-one", "bare-two"] {
        let checkout = root.join(branch);
        git(
            &bare,
            &["worktree", "add", "-qb", branch, checkout.to_str().unwrap()],
        );
        check(&checkout, &db, &[], Some(&local)).await;
    }

    git(
        &repo,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            bare.to_str().unwrap(),
            "module",
        ],
    );
    let module = repo.join("module");
    git(&module, &["remote", "remove", "origin"]);
    let local = format!("local:{}", git(&module, &["rev-parse", "--show-toplevel"]));
    check(&module, &db, &[], Some(&local)).await;

    let gitdirs = root.join("gitdirs");
    std::fs::create_dir(&gitdirs).unwrap();
    for name in ["separate-a", "separate-b"] {
        let common = gitdirs.join(name);
        let checkout = root.join(name);
        git(
            root,
            &[
                "clone",
                "-q",
                "--separate-git-dir",
                common.to_str().unwrap(),
                repo.to_str().unwrap(),
                checkout.to_str().unwrap(),
            ],
        );
        git(&checkout, &["remote", "remove", "origin"]);
        let linked = root.join(format!("{name}-linked"));
        git(
            &checkout,
            &["worktree", "add", "-qb", "linked", linked.to_str().unwrap()],
        );
        let local = format!(
            "local:{}",
            git(&checkout, &["rev-parse", "--absolute-git-dir"])
        );
        for cwd in [&checkout, &linked] {
            check(cwd, &db, &[], Some(&local)).await;
        }
    }
}

#[tokio::test]
async fn file_configuration_scope_covers_legacy_includes_and_worktrees() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let db = root.join("private/context.db");
    let repo = root.join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(
        &repo,
        &["config", "remote.origin.url", "ssh://host/group/origin.git"],
    );
    check(&repo, &db, &[], Some("group/origin")).await;
    // Search must resolve file-based scope even when invoking Git is unavailable.
    let fake = root.join("no-git");
    std::fs::create_dir(&fake).unwrap();
    let git_log = root.join("git-called");
    std::fs::write(
        fake.join("git"),
        "#!/bin/sh\n: > \"$GIT_CALL_LOG\"\nexit 42\n",
    )
    .unwrap();
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    #[cfg(unix)]
    std::fs::set_permissions(fake.join("git"), std::fs::Permissions::from_mode(0o700)).unwrap();
    let output = command(env!("CARGO_BIN_EXE_linn"), &repo, &[])
        .arg("--store")
        .arg(&db)
        .args(["search", "verification", "--json"])
        .env("PATH", &fake)
        .env("GIT_CALL_LOG", &git_log)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!git_log.exists(), "scope must not invoke a Git subprocess");
    // Older dotted headers are valid Git configuration, with lowercase subsections.
    let legacy = root.join("legacy.inc");
    std::fs::write(&legacy,"[remote.UpStream]\nurl = short:group/legacy.git\n[url \"ssh://host/\"]\ninsteadOf = short:\n").unwrap();
    git(&repo, &["config", "include.path", legacy.to_str().unwrap()]);
    assert!(git(&repo, &["remote", "-v"]).contains("ssh://host/group/legacy.git (fetch)"));
    check(&repo, &db, &[], Some("group/legacy")).await;
    git(&repo, &["config", "--unset", "include.path"]);
    // Longest prefix wins; a push-only rewrite must not alter fetch scope.
    git(
        &repo,
        &[
            "config",
            "remote.origin.url",
            "short:specific/repository.git",
        ],
    );
    git(
        &repo,
        &["config", "url.ssh://host/broad/.insteadOf", "short:"],
    );
    git(
        &repo,
        &[
            "config",
            "url.ssh://host/narrow/.insteadOf",
            "short:specific/",
        ],
    );
    git(
        &repo,
        &[
            "config",
            "url.ssh://host/push-only/.pushInsteadOf",
            "short:",
        ],
    );
    assert!(git(&repo, &["remote", "-v"]).contains("ssh://host/narrow/repository.git (fetch)"));
    check(&repo, &db, &[], Some("narrow/repository")).await;
    git(
        &repo,
        &[
            "config",
            "--add",
            "remote.origin.url",
            "ssh://host/ignored/second.git",
        ],
    );
    check(&repo, &db, &[], Some("narrow/repository")).await;
    // URL strings are original metadata, including valid quoted escapes.
    git(&repo, &["config", "--unset-all", "remote.origin.url"]);
    git(
        &repo,
        &[
            "config",
            "remote.origin.url",
            "ssh://host/group/line\nbreak.git",
        ],
    );
    check(&repo, &db, &[], Some("group/line\nbreak")).await;
    // Command-scoped injected remote config is intentionally outside this file-based resolver.
    let env = [
        ("GIT_CONFIG_COUNT", "1"),
        ("GIT_CONFIG_KEY_0", "remote.upstream.url"),
        ("GIT_CONFIG_VALUE_0", "ssh://host/group/environment.git"),
    ];
    let native = command("git", &repo, &env)
        .args(["remote", "-v"])
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&native.stdout)
            .contains("ssh://host/group/environment.git (fetch)")
    );
    check(&repo, &db, &env, Some("group/line\nbreak")).await;
    // Conditional includes are resolved relative to the real Git directory.
    let included = root.join("conditional.inc");
    std::fs::write(
        &included,
        "[remote \"upstream\"]\nurl = ssh://host/group/conditional.git\n",
    )
    .unwrap();
    let key = format!(
        "includeIf.gitdir:{}.path",
        git(&repo, &["rev-parse", "--absolute-git-dir"])
    );
    git(&repo, &["config", &key, included.to_str().unwrap()]);
    assert!(git(&repo, &["remote", "-v"]).contains("ssh://host/group/conditional.git (fetch)"));
    check(&repo, &db, &[], Some("group/conditional")).await;
    git(&repo, &["config", "--unset", &key]);
    // Global configuration contributes before the repository's additional URLs.
    let global = root.join("global.config");
    std::fs::write(
        &global,
        "[remote \"upstream\"]\nurl = ssh://host/group/global-first.git\n",
    )
    .unwrap();
    git(
        &repo,
        &[
            "config",
            "remote.upstream.url",
            "ssh://host/group/local-second.git",
        ],
    );
    let global_env = [("GIT_CONFIG_GLOBAL", global.to_str().unwrap())];
    let native = command("git", &repo, &global_env)
        .args(["remote", "get-url", "upstream"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(native.stdout).unwrap().trim(),
        "ssh://host/group/global-first.git"
    );
    check(&repo, &db, &global_env, Some("group/global-first")).await;
    git(&repo, &["config", "--unset", "remote.upstream.url"]);

    git(
        &repo,
        &["config", "remote.origin.url", "ssh://host/group/origin.git"],
    );
    git(
        &repo,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-qm",
            "seed",
        ],
    );
    let worktree = root.join("worktree");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-qb",
            "worktree",
            worktree.to_str().unwrap(),
        ],
    );
    check(&worktree, &db, &[], Some("group/origin")).await;
    git(&repo, &["config", "extensions.worktreeConfig", "true"]);
    git(
        &worktree,
        &[
            "config",
            "--worktree",
            "remote.upstream.url",
            "ssh://host/group/worktree.git",
        ],
    );
    check(&worktree, &db, &[], Some("group/worktree")).await;
    let bare = root.join("bare");
    std::fs::create_dir(&bare).unwrap();
    git(&bare, &["init", "--bare", "-q"]);
    check(&bare, &db, &[], None).await;
    // Exercise discovery boundaries even when the system temp directory is outside Git.
    let ceiling = repo.join("scratch");
    let nested = ceiling.join("child");
    std::fs::create_dir_all(&nested).unwrap();
    check(&nested, &db, &[], Some("group/origin")).await;
    let env = [("GIT_CEILING_DIRECTORIES", ceiling.to_str().unwrap())];
    check(&nested, &db, &env, None).await;
}

#[tokio::test]
async fn file_source_ref_reuses_body_hash_without_git_commands() {
    for format in ["sha1", "sha256"] {
        file_input_case(format).await;
    }
}
async fn file_input_case(format: &str) {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    let mut builder = tempfile::Builder::new();
    builder.prefix("lgi-");
    // Keep the Unix socket pathname short on macOS.
    #[cfg(unix)]
    let dir = builder.tempdir_in("/tmp").unwrap();
    #[cfg(windows)]
    let dir = builder.tempdir().unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q", &format!("--object-format={format}")]);
    git(&repo, &["config", "user.email", "file@example.org"]);
    git(
        &repo,
        &[
            "config",
            "filter.marker.clean",
            "printf '%s' \"$CLEAN_MARKER\"; cat",
        ],
    );
    std::fs::write(repo.join(".gitattributes"), "*.md filter=marker\n").unwrap();
    let body = "Original snapshot.\r\n";
    std::fs::write(repo.join("document.md"), body).unwrap();
    let db = dir.path().join("private/store.db");
    let bin = dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    let log = dir.path().join("git-calls");
    let quote = |s: &str| format!("'{}'", s.replace('\'', "'\\''"));
    std::fs::write(
        bin.join("git"),
        format!(
            "#!/bin/sh\nprintf 'called\\n' >> {}\nexit 42\n",
            quote(log.to_str().unwrap())
        ),
    )
    .unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o700)).unwrap();
    let search = std::env::var_os("PATH").unwrap_or_default();
    let path =
        std::env::join_paths(std::iter::once(bin).chain(std::env::split_paths(&search))).unwrap();
    let cli = |cwd: &Path| {
        let mut command = command(env!("CARGO_BIN_EXE_linn"), cwd, &[]);
        command
            .arg("--store")
            .arg(&db)
            .env("XDG_RUNTIME_DIR", dir.path())
            .env("PATH", &path);
        command
    };
    let first = cli(dir.path()).args(["list", "--json"]).output().unwrap();
    assert_eq!(
        first.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    let output = cli(&repo)
        .env("GIT_CONFIG_COUNT", "1")
        .env("GIT_CONFIG_KEY_0", "user.email")
        .env("GIT_CONFIG_VALUE_0", "ignored@example.org")
        .args(["add", "document.md", "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let id: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let database = libsql::Builder::new_local(&db).build().await.unwrap();
    let connection = database.connect().unwrap();
    let mut rows = connection
        .query(
            "SELECT envelope,body_hash FROM records WHERE id=?",
            [id["record"].as_str().unwrap()],
        )
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let envelope: serde_json::Value =
        serde_json::from_slice(&row.get::<Vec<u8>>(0).unwrap()).unwrap();
    let body_hash: String = row.get(1).unwrap();
    assert_eq!(envelope["body"], body);
    assert_eq!(envelope["writer"], "file@example.org");
    assert_eq!(envelope["source_path"], "document.md");
    assert_eq!(envelope["source"]["ref"], body_hash);
    assert_eq!(body_hash, linn::record::hash(body.as_bytes()));
    assert!(!log.exists(), "file ingest must not invoke Git");
    assert_eq!(
        std::fs::read_dir(repo.join(".git/objects"))
            .unwrap()
            .count(),
        2
    );
    assert!(
        cli(dir.path())
            .arg("daemon:stop")
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[tokio::test]
async fn source_hash_uses_snapshot_and_keeps_legacy_envelopes_on_rebuild() {
    use linn::{
        application::{AddOptions, Application, Caller, FileInput, InputTask, Operation, Value},
        record::hash,
    };
    use std::io::Seek;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let path = root.join("private/store.db");
    let legacy = r#"{ "id":"legacy", "body":"Historical original.", "kind":"doc", "source":{"type":"repo-file","ref":"0123456789012345678901234567890123456789"}, "created":"2026-11-13T00:00:00Z" }"#;
    let replica = linn::storage::sync::Replica::open(&path).await.unwrap();
    replica
        .apply(
            &linn::storage::sync::Item {
                id: "legacy".into(),
                envelope: Some(legacy.into()),
                envelope_hash: Some(hash(legacy.as_bytes())),
                body_hash: Some(hash(b"Historical original.")),
            },
            None,
        )
        .await
        .unwrap();
    replica.finish().await.unwrap();
    let file = root.join("queued.md");
    let body = b"Original queued bytes.\r\n";
    std::fs::write(&file, body).unwrap();
    let mut snapshot = tempfile::tempfile().unwrap();
    snapshot.write_all(body).unwrap();
    snapshot.rewind().unwrap();
    std::fs::remove_file(&file).unwrap();
    let caller = || Caller {
        diagnostics: Default::default(),
        scope: None,
        writer: None,
    };
    let mut app = Application::new(path.clone());
    let reply = app
        .execute(
            Operation::Add(AddOptions {
                label: None,
                input_name: Some("queued.md".into()),
                input: InputTask::File(FileInput {
                    path: file,
                    repository: Some(root),
                }),
                parent: None,
                stale_after: None,
                unscoped: true,
            }),
            caller(),
            snapshot,
        )
        .await
        .unwrap();
    let Value::Added(id) = reply.value else {
        panic!("expected added record");
    };
    app.execute(Operation::Rebuild, caller(), tempfile::tempfile().unwrap())
        .await
        .unwrap();
    let database = libsql::Builder::new_local(&path).build().await.unwrap();
    let db = database.connect().unwrap();
    let mut rows = db
        .query("SELECT envelope,body_hash FROM records WHERE id=?", [id])
        .await
        .unwrap();
    let row = rows.next().await.unwrap().unwrap();
    let envelope: serde_json::Value =
        serde_json::from_slice(&row.get::<Vec<u8>>(0).unwrap()).unwrap();
    assert_eq!(envelope["body"], std::str::from_utf8(body).unwrap());
    assert_eq!(envelope["source"]["ref"], row.get::<String>(1).unwrap());
    assert_eq!(envelope["source"]["ref"], hash(body));
    drop(rows);
    let mut rows = db
        .query("SELECT envelope FROM records WHERE id='legacy'", ())
        .await
        .unwrap();
    assert_eq!(
        rows.next()
            .await
            .unwrap()
            .unwrap()
            .get::<Vec<u8>>(0)
            .unwrap(),
        legacy.as_bytes()
    );
}
