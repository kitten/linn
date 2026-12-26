"""Stage the MSVC build, check its PE architecture and smoke test the exact ZIP."""
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile
import zipfile

from package_release import package, version


def main():
    target = os.environ["TARGET"]
    value = version(os.environ.get("RELEASE_TAG", ""))
    binary = Path("target") / target / "release/linn.exe"
    with binary.open("rb") as exe:
        exe.seek(60)
        exe.seek(struct.unpack("<I", exe.read(4))[0])
        signature, machine = struct.unpack("<4sH", exe.read(6))
        expected = {"x86_64-pc-windows-msvc": 0x8664, "aarch64-pc-windows-msvc": 0xAA64}
        if signature != b"PE\0\0" or machine != expected[target]:
            raise ValueError("unexpected PE architecture")
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        docs = root / "share/doc/linn"
        docs.mkdir(parents=True)
        for notice in ("LICENSE", "THIRD_PARTY_NOTICES"):
            shutil.copyfile(notice, docs / notice)
        shutil.copyfile("src/nlp/LICENSE", docs / "NLP-LICENSE")
        (root / "bin").mkdir()
        shutil.copyfile(binary, root / "bin/linn.exe")
        archive = package(root, Path("dist"), target, value)
        with zipfile.ZipFile(archive) as zipped:
            zipped.extractall(root)
        exe = root / archive.stem / "linn.exe"
        store = root / "Linn 雪" / "store.db"

        env = os.environ.copy()
        for key in ("LINN_MODEL", "LINN_POS_TOKENIZER_BUILD", "LINN_STORE"):
            env.pop(key, None)

        def run(*args, body=None):
            return subprocess.run([exe, "--store", store, *args], cwd=root, env=env,
                                  input=body, stdout=subprocess.PIPE, check=True,
                                  timeout=90).stdout

        try:
            if run("--version").decode().strip() != f"linn {value}":
                raise ValueError("wrong version")
            body = b"Windows publication smoke WIN_SAMPLE_42.\n"
            record = json.loads(run("add", "-", "--json", "--unscoped", body=body))["record"]
            run("daemon:stop")
            cards = json.loads(run("search", "WIN_SAMPLE_42", "--json"))["cards"]
            if cards[0]["record"] != record:
                raise ValueError("search result changed after restart")
            run("add:forget", record)
            run("index:check")
        finally:
            run("daemon:stop")
        store.unlink()
        # The console probe allocates its own console in a separate process.
        probe = Path(__file__).with_name("windows_console.py").resolve()
        subprocess.run([sys.executable, probe, exe, store], cwd=root, env=env,
                       check=True, timeout=90)


if __name__ == "__main__":
    main()
