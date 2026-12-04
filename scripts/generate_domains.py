#!/usr/bin/env python3
"""Generate the bundled disposable domain list from the pinned upstream source.

Never edit `crates/core/data/*` by hand; run this script instead. It

1. reads the domain list that propaganistas/laravel-disposable-email ships at the release this port
   follows (the same bytes as disposable/disposable-email-domains at a known commit),
2. checks the bytes, the entry count and every entry against the pinned values below,
3. writes a deterministic gzip of the newline-separated list and a `PROVENANCE.json` with the hashes.

Usage, from the repository root:

    python3 scripts/generate_domains.py path/to/domains.json

To ship a newer list, change PINNED_SHA256 and PINNED_COUNT in one change with `bundled::SHA256` in the
core crate, then run the script again.
"""

from __future__ import annotations

import gzip
import hashlib
import io
import json
import platform
import re
import sys
import zlib
from pathlib import Path

DATA = Path(__file__).resolve().parent.parent / "crates" / "core" / "data"
BUNDLE = DATA / "domains.json.gz"
PROVENANCE = DATA / "PROVENANCE.json"

PACKAGE = "propaganistas/laravel-disposable-email"
PACKAGE_VERSION = "3.0.1"
PACKAGE_COMMIT = "c122db2140a329a63b1d4f1d6ac02c7870b0d750"
LIST_REPOSITORY = "disposable/disposable-email-domains"
LIST_COMMIT = "c1eff2e77919a7adaf1fcdd814e6f133fba092f8"

PINNED_SHA256 = "38e9f61b8e527629c6f9e2ca08d1192f6244d70a504078f3cbc2be986ec957ab"
PINNED_COUNT = 109388

LABEL = re.compile(r"^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$")
GZIP_LEVEL = 9


def fail(message: str) -> int:
    print(f"generate_domains.py: {message}", file=sys.stderr)
    return 1


def valid(domain: str) -> bool:
    """A lowercase ASCII DNS name of valid labels, at most 253 characters."""
    if not domain or len(domain) > 253:
        return False
    return all(LABEL.match(label) for label in domain.split("."))


def main(argv: list[str]) -> int:
    if len(argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    source = Path(argv[1])
    try:
        data = source.read_bytes()
    except OSError as error:
        return fail(f"cannot read {source}: {error}")

    digest = hashlib.sha256(data).hexdigest()
    if digest != PINNED_SHA256:
        return fail(f"{source} has sha256 {digest}, expected {PINNED_SHA256}")

    try:
        domains = json.loads(data)
    except ValueError:
        return fail(f"{source} is not JSON")
    if not isinstance(domains, list) or not all(isinstance(item, str) for item in domains):
        return fail(f"{source} is not a JSON array of strings")
    if len(domains) != PINNED_COUNT:
        return fail(f"{source} holds {len(domains)} domains, expected {PINNED_COUNT}")
    for domain in domains:
        if not valid(domain):
            return fail(f"invalid domain in the source: {domain!r}")

    text = "".join(f"{domain}\n" for domain in domains).encode("ascii")
    buffer = io.BytesIO()
    with gzip.GzipFile(fileobj=buffer, mode="wb", compresslevel=GZIP_LEVEL, mtime=0) as archive:
        archive.write(text)
    bundle = buffer.getvalue()

    DATA.mkdir(parents=True, exist_ok=True)
    BUNDLE.write_bytes(bundle)
    PROVENANCE.write_text(
        json.dumps(
            {
                "generator": "scripts/generate_domains.py",
                "source": {
                    "package": PACKAGE,
                    "version": PACKAGE_VERSION,
                    "commit": PACKAGE_COMMIT,
                    "path": "domains.json",
                    "url": (
                        f"https://raw.githubusercontent.com/Propaganistas/Laravel-Disposable-Email/"
                        f"{PACKAGE_COMMIT}/domains.json"
                    ),
                    "sha256": digest,
                },
                "list": {"repository": LIST_REPOSITORY, "commit": LIST_COMMIT, "license": "MIT"},
                "domains": len(domains),
                "format": "newline-separated lowercase ASCII domains, sorted, unique",
                "text_sha256": hashlib.sha256(text).hexdigest(),
                "gzip": {
                    "level": GZIP_LEVEL,
                    "mtime": 0,
                    "sha256": hashlib.sha256(bundle).hexdigest(),
                    "python": platform.python_version(),
                    "zlib": zlib.ZLIB_RUNTIME_VERSION,
                },
            },
            indent=2,
            sort_keys=True,
        )
        + "\n"
    )
    print(f"wrote {BUNDLE.relative_to(DATA.parent.parent.parent)} ({len(bundle)} bytes, {len(domains)} domains)")
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv))
