"""Run python3 tools/make_installer.py DIST after packaging the three binaries.
Upload DIST/get.sh alongside those archives in the same GitHub release.
"""
import hashlib
import sys
import tomllib
from pathlib import Path

tools = Path(__file__).resolve().parent
version = tomllib.loads((tools.parent / "Cargo.toml").read_text())["package"]["version"]
dist = Path(sys.argv[1])
script = (tools / "get.sh.in").read_text().replace("@version@", version)
for key, target in {
    "mac": "aarch64-apple-darwin",
    "linux": "x86_64-unknown-linux-gnu",
    "el8": "x86_64-unknown-linux-gnu-glibc2.28",
}.items():
    with (dist / f"ql-{version}-{target}.tar.gz").open("rb") as archive:
        digest = hashlib.file_digest(archive, "sha256").hexdigest()
    script = script.replace(f"@{key}@", digest)
(dist / "get.sh").write_text(script)
