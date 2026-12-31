# bird

Bird is a Blood command-line client for timelines, tweets, profiles, lists, bookmarks and account actions. It supports JSON output and media attachments.

> Unofficial and unaffiliated with X Corp. Automated use of your account may breach X's terms of service.

| Release | CLI | Account access |
| --- | --- | --- |
| Apple Silicon | Blood `bird` with system libcurl and Keychain | Direct, using supplied credentials or an existing Bird session |
| Linux x64 | Blood `bird` with system libcurl | Direct, using supplied credentials |

The separate [Mac SSH client](blood/README.md#local-client) forwards commands to a configured account host. It shares the name `bird` with the standalone release. Only install one of them at a given path.

## Install

Tag `v0.1.5` predates the Blood port. Until a newer release is published, [build from source](#from-source) or install a locally built package.

### One-command install

```bash
curl -fsSL https://raw.githubusercontent.com/fightingentropy/bird/main/scripts/install.sh | bash
```

The installer selects the platform and verifies the archive checksum and version. It installs a single command in `~/.local/bin/bird`. On macOS it also checks the executable's ad hoc signature and identifier. These identify the command type. Use the GitHub attestation to verify provenance.

The installer rejects the older archive layout on both platforms. The Mac installer also protects existing forwarding clients, symlinks and unrecognized binaries. To keep a local SSH client, set `BIRD_INSTALL_DIR="$HOME/.local/bird-standalone/bin"` and run the direct command by its full path.

With the GitHub CLI installed, require the build-provenance attestation during installation.

```bash
curl -fsSL https://raw.githubusercontent.com/fightingentropy/bird/main/scripts/install.sh \
  | BIRD_VERIFY_ATTESTATION=1 bash
```

The installer supports these overrides.

- `BIRD_INSTALL_DIR=/usr/local/bin`
- `BIRD_VERSION=vX.Y.Z` for a compatible published release
- `BIRD_GITHUB_REPO=fightingentropy/bird`

### From a local release archive

Keep the versioned archive and its `.sha256` file together in `dist/`. From a matching checkout, the installer can read both directly from disk.

```bash
BIRD_RELEASE_BASE_URL="file://$PWD/dist" BIRD_VERSION="$(cat VERSION)" \
  BIRD_INSTALL_DIR="$HOME/.local/bird-standalone/bin" bash scripts/install.sh
```

### From source

Use `blood` on PATH with a matching SDK, Python 3 and rsync. On Apple Silicon, use the [optimized Blood fork](https://github.com/fightingentropy/blood) and Xcode command line tools. Linux x86_64 needs a native Blood SDK with static archive and C header support, Clang, binutils and the system libcurl development package. The Linux port has been cross-compiled with a replay adapter. Native Linux testing requires the Linux SDK.

The direct command builds as `bird-service` so it can coexist with the Mac SSH launcher. The release installs it as `bin/bird`.

```bash
bash blood/scripts/build.sh service
blood/dist/bird-service --version
blood/dist/bird-service transport --json
```

## Authentication

The standalone CLI checks credentials in this order.

1. JSON supplied over `--credentials-stdin` or an inherited `--credentials-fd`
2. `AUTH_TOKEN` / `TWITTER_AUTH_TOKEN` and `CT0` / `TWITTER_CT0`
3. a valid, unexpired Bird session in Keychain on macOS

Session values are intentionally not accepted as command-line arguments. For automation, pass
this shape through stdin or a private inherited descriptor.

```json
{"authToken":"...","ct0":"..."}
```

```bash
credential-helper-that-prints-json | bird --credentials-stdin whoami

exec 9<"$XDG_RUNTIME_DIR/bird-credentials.json"
bird --credentials-fd 9 whoami
exec 9<&-
```

`check` tests whether a usable pair is available locally. `whoami` makes an authenticated request. The standalone CLI does not import browser cookies or read plaintext credential caches. On Linux, supply a pair explicitly. There is no Secret Service fallback.

```bash
bird transport
bird check
bird whoami
```

## Usage

### Read commands

```bash
bird home -n 5
bird home --following -n 5
bird search "from:elonmusk" -n 10
bird read 1234567890123456789
bird replies 1234567890123456789
bird thread 1234567890123456789
bird mentions -n 10
bird user-tweets jack -n 20
bird likes -n 20 --json
bird bookmarks -n 20
bird bookmarks --all --max-pages 20 --json
bird about nasa --json
bird lists
bird list-timeline 123456789012345678 -n 20
bird news -n 10
bird query-ids --fresh --json
```

`bird <tweet-id-or-url>` also works as shorthand for `bird read ...`.

### Write commands

```bash
bird tweet "hello from bird"
bird reply 1234567890123456789 "reply from bird"
bird tweet "photo post" --media ./photo.jpg --alt "alt text"
bird follow MoonOverlord
bird unfollow MoonOverlord
bird unbookmark 1234567890123456789
```

## Output modes

- Default output is human-readable terminal output
- `--json` prints structured JSON
- `--json-full` requests richer API payloads on supported read commands
- `--plain`, `--no-emoji`, and `--no-color` reduce formatting

## Config

The standalone service reads `~/.config/bird/config.json5`. Pass `--trust-project-config` only for a repository you have reviewed to enable its `./.birdrc.json5`. The Blood client uses decimal `timeoutMs` and `quoteDepth` settings. It accepts comments and quoted or unquoted keys.

```json5
{
  timeoutMs: 30000,
  quoteDepth: 3
}
```

Set `--timeout <ms>` and `--quote-depth <n>` for one invocation. Explicit flags override trusted project config, then user config, then `BIRD_TIMEOUT_MS` and `BIRD_QUOTE_DEPTH`. Browser cookie and profile flags are rejected before dispatch.

If set, `TWITTER_PROXY` routes requests through the specified proxy. Use a proxy you trust.

## Transport

Both releases use system libcurl. The Blood transport restricts requests to preconfigured hosts and disables redirects. The standalone command reports its active transport without making a network request.

```bash
bird transport
bird transport --json
```

## Build a release

Run the checks and build the package on the target operating system.

```bash
bash scripts/check.sh
bash scripts/package-release.sh
bash scripts/test-release.sh
```

The installer tests run in a temporary home against local files. Each `dist/bird-v<VERSION>-<target>.tar.gz` contains one standalone command, build information, license notices and an SPDX inventory. The accompanying `.sha256` file covers the archive. Set `VERSION` to an unused release number before tagging.

Hosted builds use an HTTPS URL and a 64-character SHA-256 digest for each native SDK.

| Host | SDK archive | Pinned digest |
| --- | --- | --- |
| Apple Silicon | `BLOOD_SDK_URL` | `BLOOD_SDK_SHA256` |
| Linux x64 | `BLOOD_LINUX_SDK_URL` | `BLOOD_LINUX_SDK_SHA256` |

The gzip archive must contain executable `blood`, `src/std/package.blood`, `std-store/sysroot.k2` and matching SDK sources and runtime files at its root. Include the SDK license and third-party notices. `scripts/ci-sdk.sh` verifies the digest before extraction.

If both variables for a host are missing, regular CI runs only installer, SDK selection and native adapter checks on that host. Partial or invalid configuration fails. Tagged releases require both SDKs and both sets of tests before publication. The release workflow attests both archives and checksums.

```bash
gh attestation verify "dist/bird-v$(cat VERSION)-aarch64-apple-darwin.tar.gz" \
  --repo fightingentropy/bird
```

## Credits

The command set, aliases and many flags follow Peter Steinberger's [@steipete/bird](https://www.npmjs.com/package/@steipete/bird). See [NOTICE](NOTICE) for its MIT license.
