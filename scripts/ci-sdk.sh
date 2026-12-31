#!/bin/bash
# Install a digest-pinned SDK in this job only. No repository or runner state is persisted.
set -euo pipefail
: "${BLOOD_SDK_URL:?Set the BLOOD_SDK_URL repository variable for the matching Blood SDK}"
: "${BLOOD_SDK_SHA256:?Set the BLOOD_SDK_SHA256 repository variable to its SHA-256 digest}"
: "${RUNNER_TEMP:?}" "${GITHUB_ENV:?}" "${GITHUB_PATH:?}"
[[ $BLOOD_SDK_URL == https://* && $BLOOD_SDK_SHA256 =~ ^[[:xdigit:]]{64}$ ]] || {
  echo "The Blood SDK requires an HTTPS URL and a 64-character SHA-256 digest." >&2
  exit 1
}
root=$(mktemp -d "$RUNNER_TEMP/bird-sdk.XXXXXXXX")
cd "$root"
curl --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
  --output sdk.tar.gz -- "$BLOOD_SDK_URL"
printf '%s  sdk.tar.gz\n' "$BLOOD_SDK_SHA256" | shasum -a 256 -c -
mkdir sdk
tar -xzf sdk.tar.gz -C sdk
[[ -x sdk/blood && -f sdk/src/std/package.blood && -s sdk/std-store/sysroot.k2 ]] || {
  echo "The pinned archive must contain blood, src/std and std-store at its root." >&2
  exit 1
}
printf '%s/sdk\n' "$root" >> "$GITHUB_PATH"
printf 'BLOOD_ROOT=%s/sdk\nBLOOD_SOURCE=%s/sdk/src\n' "$root" "$root" >> "$GITHUB_ENV"
