import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


class VersionManifestTest(unittest.TestCase):
    def test_rebuild_preserves_highlights_and_new_archive_replaces_them(self):
        writer = Path(__file__).with_name("write-version-manifest.py")
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            output = root / "version.json"
            output.write_text(json.dumps({"version": "0.1.5", "highlights": ["New actions"]}))
            for version, highlights in [("0.1.5", ["New actions"]), ("0.1.6", [])]:
                archive = root / f"Keyclash-{version}.zip"
                payload = f"archive-{version}".encode()
                archive.write_bytes(payload)
                subprocess.run([sys.executable, writer, version, archive, output], check=True)
                releases = "https://github.com/hitpoint-hi/keyclash/releases"
                self.assertEqual(json.loads(output.read_text()), {
                    "version": version,
                    "dmg_url": f"{releases}/download/v{version}/{archive.name}",
                    "sha256": hashlib.sha256(payload).hexdigest(),
                    "release_notes_url": f"{releases}/tag/v{version}",
                    "highlights": highlights,
                })
