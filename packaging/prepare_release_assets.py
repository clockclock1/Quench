"""Validate complete platform bundles and generate the release SHA-256 manifest."""
import argparse
import hashlib
import re
from pathlib import Path

CORE = {
    "windows-x86_64": (".zip", ".msi", "-setup.exe"),
    "windows-arm64": (".zip", ".msi", "-setup.exe"),
    "linux-x86_64": (".tar.gz", ".deb", ".rpm"),
    "linux-arm64": (".tar.gz", ".deb", ".rpm"),
}
MAC = {"macos-arm64": (".tar.gz", ".dmg")}
TAG_RE = r"v[0-9]+\.[0-9]+\.[0-9]+(?:-[0-9A-Za-z][0-9A-Za-z.-]*)?"


def expected(tag, targets):
    return {
        target: {f"quench-{tag}-{target}{suffix}" for suffix in suffixes}
        for target, suffixes in targets.items()
    }


def validate(names, bundles):
    remaining = set(names)
    missing = []
    for target, files in bundles.items():
        present = remaining & files
        if present and present != files:
            raise ValueError(f"Incomplete {target} bundle: missing {sorted(files - present)}")
        if not present:
            missing.append(target)
        remaining -= present
    if remaining:
        raise ValueError(f"Unexpected release files: {sorted(remaining)}")
    if len(missing) == len(bundles):
        raise ValueError("No complete platform bundle was built")
    return missing


def make_manifest(tag, directory, mode, base=None):
    if not re.fullmatch(TAG_RE, tag):
        raise ValueError("Invalid release tag")
    paths = list(directory.iterdir())
    if any(not p.is_file() or p.is_symlink() or p.stat().st_size == 0 for p in paths):
        raise ValueError("Release artifacts must be nonempty regular files")
    missing = validate({p.name for p in paths}, expected(tag, CORE if mode == "core" else MAC))
    entries = {}
    if mode == "mac":
        for line in base.read_text(encoding="ascii").splitlines():
            digest, sep, name = line.partition("  ")
            if not sep or not re.fullmatch(r"[0-9a-f]{64}", digest) or name in entries:
                raise ValueError("Malformed core checksum manifest")
            entries[name] = digest
        validate(entries, expected(tag, CORE))
    for p in paths:
        with p.open("rb") as data:
            entries[p.name] = hashlib.file_digest(data, "sha256").hexdigest()
    (directory / "SHA256SUMS.txt").write_text(
        "".join(f"{entries[name]}  {name}\n" for name in sorted(entries)),
        encoding="ascii",
        newline="\n",
    )
    return missing


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["core", "mac"])
    parser.add_argument("tag")
    parser.add_argument("directory", type=Path)
    parser.add_argument("--base", type=Path)
    args = parser.parse_args()
    if (args.mode == "mac") != (args.base is not None):
        parser.error("--base is required only in mac mode")
    print(", ".join(make_manifest(args.tag, args.directory, args.mode, args.base)))
