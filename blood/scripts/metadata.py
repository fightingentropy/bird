"""Describe the shipped executable and its system dependencies."""
from datetime import datetime, timezone
from pathlib import Path
import hashlib
import json
import sys

# Python's isolated mode excludes the script directory from sys.path.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from audit import dependencies

package = Path(sys.argv[1])
target, cpu = sys.argv[2:]
binary = package / "bin/bird"
version = (Path(__file__).resolve().parents[2] / "VERSION").read_text().strip()
name = package.name
created = datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
digest = hashlib.sha256(binary.read_bytes()).hexdigest()
links = ", ".join(sorted(dependencies(binary)))
(package / "BUILD-INFO.txt").write_text(
    f"version: {version}\ntarget: {target}\ncpu: {cpu}\n"
    f"built_at_utc: {created}\ncompiler: Blood\nsha256: {digest}\nsystem: {links}\n"
)
document = {
    "spdxVersion": "SPDX-2.3",
    "dataLicense": "CC0-1.0",
    "SPDXID": "SPDXRef-DOCUMENT",
    "name": name,
    "documentNamespace": f"https://github.com/fightingentropy/bird/spdx/{name}/{digest}/{created}",
    "creationInfo": {"created": created, "creators": ["Tool: bird-package"]},
    "documentDescribes": ["SPDXRef-Bird"],
    "packages": [{
        "name": "bird", "SPDXID": "SPDXRef-Bird", "versionInfo": version,
        "primaryPackagePurpose": "APPLICATION", "packageFileName": "./bin/bird",
        "downloadLocation": "NOASSERTION", "filesAnalyzed": False,
        "licenseDeclared": "MIT", "licenseConcluded": "NOASSERTION",
        "copyrightText": "NOASSERTION",
        "checksums": [{"algorithm": "SHA256", "checksumValue": digest}],
        "comment": f"Blood CLI and embedded provider. The host supplies {links}.",
    }],
}
(package / "SBOM.spdx.json").write_text(json.dumps(document, indent=2) + "\n")
