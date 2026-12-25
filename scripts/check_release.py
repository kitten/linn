#!/usr/bin/env python3
"""Exercise a packaged binary using synthetic data and an isolated home.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import tempfile


def run(command, *, env, cwd, input=None, code=0):
    result = subprocess.run(
        [str(arg) for arg in command], env=env, cwd=cwd, input=input,
        text=True, capture_output=True, timeout=120,
    )
    if result.returncode != code:
        raise AssertionError(f"{command}: exit {result.returncode}\n{result.stderr}")
    return result.stdout


def originals(path):
    with sqlite3.connect(path) as db:
        return db.execute(
            "SELECT id,body,envelope,body_hash,envelope_hash FROM records ORDER BY id"
        ).fetchall()


def smoke(binary, root, env):
    def cli(db, *args, **kwargs):
        return run([binary, "--store", root / db, *args], env=env, cwd=root, **kwargs)

    body = "The resolver preserves query parameters. Café remains UTF-8.\n"
    record = json.loads(cli("source.db", "add", "-", "--json", input=body))["record"]
    page = json.loads(cli("source.db", "search", "resolver query parameters", "--json"))
    assert any(card["record"] == record for card in page["cards"])
    assert json.loads(cli("source.db", "show", record, "--all", "--json"))["text"] == body
    forgotten = json.loads(cli("source.db", "add", "-", "--json", input="Obsolete protocol detail."))["record"]
    cli("source.db", "add:forget", forgotten)
    before = originals(root / "source.db")

    backup = root / "backup.jsonl"
    cli("source.db", "export", "--all-states", "--output", backup)
    cli("restored.db", "import", backup)
    assert originals(root / "restored.db") == before
    assert json.loads(cli("restored.db", "import", backup, "--json"))["changed"] == 0
    with sqlite3.connect(root / "restored.db") as db:
        assert db.execute("SELECT id FROM tombstones WHERE id=?", (forgotten,)).fetchone()
    cli("restored.db", "index:check")

    # Start from historical DDL. A current store with a lowered user_version
    # still has newer tables, indexes and triggers that migrations need to create.
    migrations = sorted((Path(__file__).resolve().parents[1] / "src/storage/migrations").glob("[0-9][0-9][0-9][0-9]-*.sql"))
    for version in (4, 12, 24):
        name = f"legacy-{version}.db"
        with sqlite3.connect(root / name) as db:
            for step in migrations[:version]:
                db.executescript(step.read_text())
            db.execute(f"PRAGMA user_version={version}")
            if version == 4:
                db.execute("INSERT INTO sync_remotes VALUES('old','ssh://retired/store',NULL)")
            db.executemany("INSERT INTO records(id,body,envelope,body_hash,envelope_hash,state) VALUES(?,?,?,?,?,'accepted')", before)
            db.execute("INSERT INTO tombstones VALUES(?)", (forgotten,))
            db.execute("INSERT INTO sync_state VALUES('pending',1)")
        cli(name, "sync")
        cli(name, "daemon:stop")
        cli(name, "index:check")
        assert originals(root / name) == before
        with sqlite3.connect(root / name) as db:
            assert db.execute("PRAGMA user_version").fetchone() == (len(migrations),)
            assert not db.execute("SELECT 1 FROM sqlite_master WHERE name='sync_remotes'").fetchone()
            assert not db.execute("SELECT 1 FROM sync_state WHERE key='pending'").fetchone()
            assert db.execute("SELECT id FROM tombstones").fetchall() == [(forgotten,)]
        cli(name, "daemon:stop")

    # A truncated backup must fail before creating the destination.
    damaged = root / "truncated.jsonl"
    damaged.write_bytes(backup.read_bytes()[:-1])
    cli("uncreated.db", "import", damaged, code=2)
    assert not (root / "uncreated.db").exists()

    for command in ["sync:remote", "sync:serve"]:
        cli("source.db", command, code=2)
    cli("source.db", "sync")
    print("PASS: isolated binary, search/show, exact backup restore, retry, schema upgrade, truncation and retired-command rejection")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="linn-release-") as directory, tempfile.TemporaryDirectory(
        prefix="ls-", dir=os.environ.get("LINN_TEST_TMPDIR", "/tmp")
    ) as runtime:
        Path(runtime).chmod(0o700)
        root = Path(directory).resolve()
        (root / "bin").mkdir()
        binary = root / "bin/linn"
        shutil.copy2(args.binary.resolve(), binary)
        (root / "home").mkdir()
        env = {
            "HOME": str(root / "home"), "PATH": os.environ.get("PATH", ""),
            "XDG_CONFIG_HOME": str(root / "config"), "XDG_DATA_HOME": str(root / "data"),
            "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull,
            "LANG": "C", "TMPDIR": str(root), "XDG_RUNTIME_DIR": runtime,
        }
        try:
            smoke(binary, root, env)
        finally:
            for store in root.rglob("*.db"):
                subprocess.run(
                    [str(binary), "--store", str(store), "daemon:stop"],
                    env=env, cwd=root, capture_output=True, timeout=30,
                )


if __name__ == "__main__":
    main()
