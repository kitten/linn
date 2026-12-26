import hashlib
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from package_release import TARGETS, checksum, filename
from supplement_windows import prepare


class WindowsSupplement(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.directory = Path(temp.name)
        self.assets = {}
        self.original = []
        self.new = []
        for target in TARGETS:
            name = filename("1.0.0", target)
            path = self.directory / name
            path.write_bytes(name.encode())
            digest = checksum(path)
            line = f"{digest}  {name}\n"
            if name.endswith(".zip"):
                self.new.append(line)
                (self.directory / f"{name}.sha256").write_text(line)
            else:
                self.original.append(line)
                self.assets[name] = {"digest": f"sha256:{digest}"}
                path.unlink()
        self.original.sort(key=lambda line: line[66:])
        digest = hashlib.sha256("".join(self.original).encode()).hexdigest()
        self.assets["SHA256SUMS"] = {"digest": f"sha256:{digest}"}
        mock = patch("supplement_windows.ORIGINAL", digest)
        mock.start()
        self.addCleanup(mock.stop)

    def test_preserves_original_lines_and_verifies_both_zips(self):
        names, manifest = prepare(self.directory, self.assets)
        self.assertEqual(manifest.read_text(),
                         "".join(self.original + sorted(self.new, key=lambda line: line[66:])))
        for name in names:
            path = self.directory / name
            path.write_bytes(b"wrong")
            with self.assertRaises(ValueError):
                prepare(self.directory, self.assets)
            path.write_bytes(name.encode())

    def test_rejects_changed_originals_and_partial_publication(self):
        with self.assertRaises(ValueError):
            prepare(self.directory, {**self.assets, "existing.zip": {}})
        for name in self.assets:
            changed = {**self.assets, name: {"digest": "sha256:" + "0" * 64}}
            with self.assertRaises(ValueError):
                prepare(self.directory, changed)
