#!/usr/bin/env bash

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"
for script in scripts/*.sh blood/scripts/*.sh blood/tests/*.sh; do bash -n "$script"; done
bash scripts/test-installer.sh
bash blood/tests/sdk.sh
exec bash blood/tests/offline.sh
