"""Write the site's update manifest after the release archive has been built."""
import hashlib
import json
from pathlib import Path
import sys


def write_manifest(version, archive, destination):
    if not archive.is_file():
        raise FileNotFoundError(archive)
    previous = json.loads(destination.read_text()) if destination.exists() else {}
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    releases = "https://github.com/hitpoint-hi/keyclash/releases"
    manifest = {
        "version": version,
        "dmg_url": f"{releases}/download/v{version}/{archive.name}",
        "sha256": digest,
        "release_notes_url": f"{releases}/tag/v{version}",
        "highlights": previous.get("highlights", []) if previous.get("version") == version else [],
    }
    destination.write_text(json.dumps(manifest, indent=2, ensure_ascii=False) + "\n")


if __name__ == "__main__":
    write_manifest(sys.argv[1], Path(sys.argv[2]), Path(sys.argv[3]))
