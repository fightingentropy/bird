# Building Bird with Blood

On Apple silicon the launcher and standalone service use direct ARM64. Linux x86_64 uses LLVM. Generating C headers and static libraries requires LLVM on both hosts. The service calls domain functions directly, so its staging step omits the C export annotations used by the optional domain archive.

The build retries with LLVM only if Blood reports an unsupported ARM64 feature. Set `BLOOD_BACKEND=arm64` to prevent a retry or `BLOOD_BACKEND=llvm` to request LLVM at optimization level 3.

In `blood/dist`, `bird` is the Blood SSH client. `bird-service` runs commands directly on the machine that hosts the account. Building either command leaves the installed client and mini untouched.

From the repository root with the [prerequisites](../README.md#from-source) installed, run

    bash scripts/check.sh
    bash scripts/package-release.sh
    bash scripts/test-release.sh

The [versioned release](../README.md#build-a-release) in `dist/` ships only the standalone Blood service, named `bin/bird`. The public installer protects SSH clients. It can install the standalone command into a separate `BIRD_INSTALL_DIR`. Hosted Apple Silicon releases require the pinned `BLOOD_SDK_URL` and `BLOOD_SDK_SHA256` repository variables.

On macOS, package both local commands together with

    bash blood/scripts/package.sh

The resulting `blood/dist/bird-blood-macos-arm64.tar.gz` contains the two signed commands under distinct names. To build just the launcher use `bash blood/scripts/build.sh release` on the Mac. Build the direct command with `bash blood/scripts/build.sh service` on either platform.

The offline checks build in a temporary directory with only the Blood source, native adapters, JSON tables, test inputs and release metadata. They reject unexpected compiler invocations and dependencies, replay synthetic responses and test the public installer in a temporary home. No account or network access is needed.

## Local client

The launcher's native adapter probes the configured LAN, selects `m4mini` or `m4mini-ts`, then invokes SSH once. The remote command's output and exit status pass through. A failed command is never retried. A service upgrade is a separate deployment. The launcher continues to invoke the existing remote command at `~/.local/bin/bird`.

    python3 -IB blood/scripts/install.py
    python3 -IB blood/scripts/install.py --install

The first command verifies a staged client. The second installs it at `~/.local/bin/bird` on the current Mac and only replaces a recognized client or the original wrapper. Never install the SSH client on the mini in place of its service. The Apple iCloud process of the same name is unrelated.

## Service and embedded provider

Blood parses the arguments, builds requests, selects query IDs and profiles, projects responses, paginates feeds, expands bookmarks, formats output and processes media. `native/Provider.c` supplies the system libcurl, Keychain and descriptor operations. The only non-system library in the service is the statically linked Blood provider.

The service accepts a JSON pair with `authToken` and `ct0` via `--credentials-stdin` or `--credentials-fd`, the existing environment variables, or a fresh Bird Keychain record on macOS. Linux requires explicit credentials. The service never reads a browser profile or a plaintext cookie cache. `check` tests the availability of the local pair. `whoami` requires a provider response. The old browser flags are rejected before dispatch, so they cannot silently select another account. The native transport uses fixed origins with redirects disabled. It avoids retrying writes after ambiguous failures.

Timeout and quote depth come from flags, a trusted `.birdrc.json5`, user `~/.config/bird/config.json5` or environment, in that order. The local configuration reader accepts decimal fields `timeoutMs` and `quoteDepth` with comments and quoted or unquoted keys. Project configuration requires `--trust-project-config`. Read responses are bounded to 16 MiB and each media file to 512 MiB. To refresh query metadata, use `bird-service query-ids --fresh`. The service retrieves only fixed-host public scripts without account headers. A refresh with no valid operation IDs preserves the prior cache. A successful fixture replay does not establish provider acceptance or live login status.

X can build `libbird_provider.a` and its generated header with `BIRD_DOMAIN_OUT=/absolute/directory bash blood/scripts/build.sh provider`. Compile `blood/native/Provider.c` with Clang and link libcurl, CoreFoundation and Security. The C ABI is declared in `blood/native/Provider.h`. Blood loads the configured X and Bird ID caches, filters invalid IDs and removes duplicates before trying its built-ins. The settings resolver applies user and environment overrides independently. The two checked-in JSON tables live under `crates/bird-core/src` for compatibility with existing clients.

The build resolves `blood` on PATH with `~/.local/bin` as a fallback. It uses the SDK at `~/.local/share/blood`. Set `BLOOD_ROOT` and `BLOOD_SOURCE` to choose a matching SDK and source tree. The per-target source workspaces are under `~/Library/Caches/org.erlin.bird.blood` on macOS and `${XDG_CACHE_HOME:-$HOME/.cache}/bird` on Linux. Set `BIRD_BLOOD_CACHE` to move them. All targets share the SDK's `std-store` and the compiler cache at `${XDG_CACHE_HOME:-$HOME/.cache}/blood/objs`.
