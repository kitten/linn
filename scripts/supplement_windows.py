"""Add the Windows port to v1.0.0 without moving the tag or replacing binaries."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess

from package_release import TARGETS, checksum, filename, version

TAG = "v1.0.0"
BASE = "0fa222ef6e3075846642618001b03f77a89820a4"
REPO = "kitten/linn"
ORIGINAL = "aba61b06c1bc5b26b09d95fc0b5bece66044181d6cedcf1d05ef011c2367f139"


def gh(*args):
    return subprocess.check_output(["gh", *args])


def api(path, *args):
    return json.loads(gh("api", f"repos/{REPO}/releases/{path}", *args) or b"null")


def release():
    info = api(f"tags/{TAG}")
    if info["immutable"] or info["draft"] or info["tag_name"] != TAG:
        raise ValueError("expected the published, mutable v1.0.0 release")
    return info, {a["name"]: a for a in info["assets"]}


def prepare(directory, assets):
    names = sorted(filename(version(TAG), system) for system in TARGETS)
    archives = [name for name in names if name.endswith(".zip")]
    old = [name for name in names if name not in archives]
    if set(assets) != {*old, "SHA256SUMS"}:
        raise ValueError("expected exactly the original three archives and SHA256SUMS")
    lines = []
    for name in old:
        digest = assets[name]["digest"]
        if not digest.startswith("sha256:"):
            raise ValueError(f"missing original digest for {name}")
        lines.append(f"{digest[7:]}  {name}\n")
    # Match GitHub's server-computed archive digests to the frozen published manifest.
    if (hashlib.sha256("".join(lines).encode()).hexdigest() != ORIGINAL
            or assets["SHA256SUMS"]["digest"] != f"sha256:{ORIGINAL}"):
        raise ValueError("original release checksum mismatch")
    for name in archives:
        line = f"{checksum(directory / name)}  {name}\n"
        if (directory / f"{name}.sha256").read_text() != line:
            raise ValueError(f"Windows archive checksum mismatch for {name}")
        lines.append(line)
    staged = directory / "SHA256SUMS.windows"
    staged.write_bytes("".join(lines).encode())
    return archives, staged


def rename(asset, name):
    api(f"assets/{asset['id']}", "--method", "PATCH", "-f", f"name={name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--publish", action="store_true")
    args = parser.parse_args()
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    if subprocess.check_output(["git", "rev-parse", f"{TAG}^{{commit}}"], text=True).strip() != BASE:
        raise ValueError("unexpected tag target")
    subprocess.run(["git", "merge-base", "--is-ancestor", BASE, revision], check=True)
    info, original = release()
    archives, staged = prepare(args.directory, original)
    print(staged.read_text())
    if not args.publish:
        return

    # Stage all uploads before touching the original manifest. Never use --clobber.
    gh("release", "upload", TAG, "--repo", REPO, staged, *(args.directory / n for n in archives))
    current, assets = release()
    for name in [*archives, staged.name]:
        if assets[name]["digest"] != "sha256:" + checksum(args.directory / name):
            raise ValueError(f"uploaded digest mismatch for {name}")
    if (current["id"] != info["id"] or current["body"] != info["body"]
            or any(assets[n]["id"] != a["id"] for n, a in original.items())):
        raise ValueError("release changed during upload")
    previous = original["SHA256SUMS"]
    rename(previous, "SHA256SUMS.original")
    try:
        rename(assets[staged.name], "SHA256SUMS")
    except subprocess.CalledProcessError:
        if "SHA256SUMS" not in release()[1]:
            rename(previous, "SHA256SUMS")
        raise
    notes = (info["body"] or "").rstrip() + (
        f"\n\nWindows x64 and ARM64 were added after publication. "
        f"The Windows ZIPs were built from [{revision}](https://github.com/{REPO}/commit/{revision}). "
        f"The original Linux and macOS archives and the {TAG} tag are unchanged.")
    api(str(info["id"]), "--method", "PATCH", "-f", f"body={notes}")
    if release()[1]["SHA256SUMS"]["digest"] != "sha256:" + checksum(staged):
        raise ValueError("published manifest did not verify")
    api(f"assets/{previous['id']}", "--method", "DELETE")


if __name__ == "__main__":
    main()
