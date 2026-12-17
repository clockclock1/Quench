"""Release packaging regression tests: python -m unittest discover -s packaging."""
import hashlib
import tempfile
import unittest
from pathlib import Path

from prepare_release_assets import CORE, MAC, expected, make_manifest


class ReleaseManifestTest(unittest.TestCase):
    tag = "v0.6.2"

    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.core = self.root / "core"
        self.mac = self.root / "mac"
        self.core.mkdir()
        self.mac.mkdir()

    def put_bundle(self, directory, platform, definitions):
        payload = b"test-only package"
        names = expected(self.tag, definitions)[platform]
        for name in names:
            (directory / name).write_bytes(payload)
        return {name: hashlib.sha256(payload).hexdigest() for name in names}

    def read_manifest(self, directory):
        return {
            name: digest
            for digest, name in (
                line.split("  ") for line in (directory / "SHA256SUMS.txt").read_text().splitlines()
            )
        }

    def test_windows_is_publishable_without_linux_or_mac(self):
        want = self.put_bundle(self.core, "windows-x86_64", CORE)
        self.assertCountEqual(
            make_manifest(self.tag, self.core, "core"),
            ["windows-arm64", "linux-x86_64", "linux-arm64"],
        )
        self.assertEqual(self.read_manifest(self.core), want)

    def test_all_core_and_late_macos_share_one_manifest(self):
        want = {}
        for target in CORE:
            want.update(self.put_bundle(self.core, target, CORE))
        self.assertEqual(make_manifest(self.tag, self.core, "core"), [])
        want.update(self.put_bundle(self.mac, "macos-arm64", MAC))
        self.assertEqual(
            make_manifest(self.tag, self.mac, "mac", self.core / "SHA256SUMS.txt"), []
        )
        self.assertEqual(self.read_manifest(self.mac), want)

    def test_missing_incomplete_and_unexpected_packages_are_refused(self):
        with self.assertRaisesRegex(ValueError, "No complete platform"):
            make_manifest(self.tag, self.core, "core")
        files = self.put_bundle(self.core, "windows-x86_64", CORE)
        (self.core / next(iter(files))).unlink()
        with self.assertRaisesRegex(ValueError, "Incomplete windows-x86_64"):
            make_manifest(self.tag, self.core, "core")
        self.put_bundle(self.core, "windows-x86_64", CORE)
        (self.core / "quench-v0.0.0-linux-x86_64.deb").write_bytes(b"other version")
        with self.assertRaisesRegex(ValueError, "Unexpected release files"):
            make_manifest(self.tag, self.core, "core")

    def test_mac_refuses_duplicate_and_invalid_base_entries(self):
        self.put_bundle(self.mac, "macos-arm64", MAC)
        base = self.root / "SHA256SUMS.txt"
        name = sorted(expected(self.tag, CORE)["windows-arm64"])[0]
        line = f"{'0' * 64}  {name}\n"
        for content in (line * 2, f"bad  {name}\n", f"{'f' * 64}  ../{name}\n"):
            base.write_text(content)
            with self.assertRaises(ValueError):
                make_manifest(self.tag, self.mac, "mac", base)


if __name__ == "__main__":
    unittest.main()
