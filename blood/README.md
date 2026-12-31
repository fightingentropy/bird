# Bird for this Mac

The standalone commands use direct ARM64. Generating C headers and static libraries still requires LLVM.

The build retries with LLVM only if Blood reports an unsupported ARM64 feature. Set `BLOOD_BACKEND=arm64` to prevent a retry or `BLOOD_BACKEND=llvm` to request LLVM at optimization level 3.

The local command uses Blood for argument handling and a small native adapter for the two configured SSH aliases. It replaces the local shell wrapper. The mini runs the separate service-side command. Its Apple Silicon build links Blood to the Rust service, which also provides API integration for X. Installing the local launcher leaves that service unchanged. No browser or X profile is required on this Mac.

Use an Apple silicon Mac with Xcode tools. The build resolves `blood` on `PATH` with `~/.local/bin` as a fallback. It uses the SDK at `~/.local/share/blood` and sources in its `src` directory. Set `BLOOD_ROOT` and `BLOOD_SOURCE` to choose another matching pair.

The launcher, fixture, domain library and provider each stage their sources under `~/Library/Caches/org.erlin.bird.blood`. Set `BIRD_BLOOD_CACHE` to move those workspaces. They share the SDK’s `std-store` and the compiler object cache at `${XDG_CACHE_HOME:-$HOME/.cache}/blood/objs`. Cargo tracks the resolved launcher, compiler, standard library and sources for the linked builds.

Run these commands from the repository root.

    blood/scripts/build.sh fixture
    blood/scripts/build.sh release
    python3 -IB blood/tests/launcher.py
    python3 -IB blood/tests/cache.py
    python3 -IB blood/scripts/install.py --install

The installer only replaces the recognized original launcher or a prior Blood client at $HOME/.local/bin/bird. The Apple iCloud process of the same name is unrelated. Omitting --install verifies the staged executable without changing the installed command.

The client tests reachability on the configured LAN, then runs SSH once with m4mini or m4mini-ts. Output and exit status pass through. A failed invocation is never retried. The fixture build has no network implementation. The tests exercise both route choices with local stubs and quote-preserving argument round trips. No test runs a command on the mini.

## Embedding the provider in X

Bird's default Cargo feature `client` includes TwitterClient, its high-level response models, projections, read plans and page collection. A consumer that already owns those parts can depend on just the provider.

    bird-core = { path = "../bird/crates/bird-core", default-features = false, features = ["blood"] }

This build exposes the transport, credentials, redaction, transaction and query stores and feature builders. It compiles a separate Blood package containing just shared helpers, settings, profile builders and query handling. It skips the page runtime and the Blood service commands. The provider has its own workspace under `BIRD_BLOOD_CACHE`. Cargo combines features across packages in one build, so exercise the reduced variant without selecting the CLI.

    cargo test --locked --offline --release -p bird-core --no-default-features --features blood
    BIRD_PORTABLE=1 cargo test --locked --offline --release -p bird-core --no-default-features --features blood

## Service-side command

On Apple Silicon, Blood plans all 24 commands and the trending alias. It handles inline and repeated options, typed defaults, credential switches and project trust flags. An option after the command overrides the same global field before it. Superseded values are still checked. The parser receives only public option names, command names and opaque markers. The Rust host validates and reads values at the selected positions and owns all credential input, project files, service calls and JSON output. It never dispatches a fallback command when Blood rejects an invocation. Clap preserves syntax diagnostics, spelling suggestions, unusual help forms and invalid OS argument handling. Accidental values attached to the stdin switch and nonnumeric credential descriptor text are redacted before those diagnostics. The portable build uses Clap throughout.

Blood renders the command help screens, version, result confirmations, post counters, transport, identity, query cache and credential check panels. The host preserves terminal color detection and exit codes. A credential check sends only two presence flags, a source label and redacted warnings. Run `cargo test -p bird-cli --locked --offline` for argument and panel comparisons. The tests check accepted and rejected forms against the portable parser, including superseded options, long values and literal flags after `--`.

To check service binaries, run `python3 -IB blood/tests/arguments.py --before /path/to/previous/bird --after /path/to/new/bird`. The macOS sandbox denies network access and subprocesses. It compares help and error output and exit codes on pipes and pseudo-terminals, tests the new credential redaction separately and times repeated help invocations. Run `python3 -IB blood/tests/commands.py --previous` to compare read traces with `6fa4579` using an in-process recording client without external requests.

Blood also dispatches the fifteen timeline, thread, search, profile, list and news read commands. It validates identifiers, selects the route and pagination, decides when to resolve the signed-in user, and returns warnings and empty-result messages. Search text, cursor values and global credentials stay in the host. The portable build keeps a Rust implementation. Run `python3 -IB blood/tests/commands.py` with commit `6767fa4` in the local history and the Cargo dependencies cached. It compiles both command handlers with a recording client and compares arguments, output and failures offline.

On Apple Silicon the service build now uses Blood for bookmark author and branch selection, self-reply metadata, de-duplication, stable date sorting, safe Unicode truncation and terminal formatting of posts, profiles, users, lists and news. Blood plans the root and reply selections once per command. For thread metadata it indexes cached reply edges once per page using conversation, post ID and author. The service borrows cached conversations and keeps post bodies and attachments outside this projection. Sorting sends only the date and ID and returns a checked permutation. The host still owns the network client, identity, JSON transport and OS arguments. Blood extracts post, list and bookmark folder IDs, distinguishes numeric IDs from handles and validates media extensions and attachment combinations. The local SSH launcher remains separate.

The CLI also enables the optional `blood` feature in bird-core. Blood selects posts, nested quotes, article text, note text, media variants, lists, accounts and news items from the response. The flat user endpoint preserves duplicate rows, numeric labels and untrimmed strings. The news reader processes grouped items and singleton entries in source order. It reserves a headline before applying the AI filter. Host regex primitives handle numeric post counts. On a timeline, Blood borrows the parsed tree for one synchronous call and uses checked indices into the host's table. An iterative walk handles deeply nested article bodies directly. The host builds the public model from the selected fields and keeps the original values for raw output. The timeline and GraphQL user readers collect the first usable bottom cursor during the same traversal, even if an entry also contains a post. A projection failure returns an error without retrying the request. The Apple Silicon service build omits the Rust response parser and page collectors. Clients that use bird-core separately keep the portable implementation by default.

Blood also selects the shorthand read command when the first positional argument is a post identifier or URL. The host preserves the original OS argument vector and skips global option values on request. The tests compare 25,846 argument sequences with the portable parser, including invalid UTF-8 and literal arguments after the end-of-options marker.

The CLI asks Blood to validate count and page limits before any read, choose the effective page cap and decide whether the JSON response includes a cursor. Blood also orders the requested Explore tabs. The plan receives only counts and switches. The original implementation on portable hosts remains a test reference for 2,376 combinations including missing limits, zero and the largest unsigned value. The response projector follows nested objects one field at a time in Blood. The native adapter looks up a single key in the existing parsed response.

Blood controls paging for likes, bookmarks, folders, lists, users, user posts, search, home, conversations and Explore tabs. A failed news tab does not erase earlier results. When none of the tabs provide a result, the last error is reported. It selects the page size, tracks repeated cursors and duplicate rows, and determines which rows to keep and which cursor can resume. The host keeps the actual cursor strings, handles authenticated requests, sleeps between pages and returns typed rows by index. A separate Blood runtime for the page collector lets the request callback use the response parser on the same thread.

The offline stream replay uses the original Rust loops from commit 895697e and replaces the requests with generated pages. It requires that commit in local Git history and locally cached dependencies.

    python3 -IB blood/tests/streams.py
    cargo test -p bird-core --features blood --offline --locked -- pages::checks parser::projection_checks
    cargo test -p bird-core --features blood --offline --locked --release -- pages::checks parser::projection_checks --include-ignored --nocapture --test-threads=1
    cargo test -p bird-cli --offline --locked
    cargo test -p bird-cli --offline --locked --release benchmark -- --ignored --nocapture
    cargo build -p bird-cli --offline --locked --release

Use BIRD_PORTABLE=1 to build for machines without the Blood SDK. Other targets automatically select the portable implementation. The Apple Silicon tests compare both implementations without opening a network connection. The benchmark times a reversed reply chain of 1,000 synthetic posts and rendering those posts in the terminal. A separate case sorts 2,048 mixed timestamps including ties, malformed dates and Unicode whitespace. Pass --test-threads=1 after --nocapture to run the benchmarks serially. The metadata benchmark uses 16, 256 and 1,000 posts in one cached conversation. It includes the original command’s per-post copies and compares against one Blood projection, including serialization and applying the positions. A warm-up pair is excluded from seven alternating samples. The tests exercise all 256 combinations of bookmark options for roots and replies.

The parser benchmark starts from the same in-memory JSON tree for each engine. It alternates 100 projections at a time, discards one warm-up pair and reports the median of eleven measured pairs for each 40-entry page. The mixed page includes articles, duplicate IDs, nested items, omitted fields and video variants. Another 40-entry page covers news, including numeric labels, grouped entries, metadata and non-ASCII whitespace. The news tests also compare 3,125 combinations of tab results and limits against the original collector. No login, HTTP calls or SSH connection are required.


### Request settings

The domain library builds request profiles in Blood. The build uses Python 3 to turn the checked-in boolean table in `crates/bird-core/src/feature_profiles.json` into Blood initializers. Only the requested profile and any inherited fields are constructed. The portable resolver reads the same defaults. It is also the recovery path on a Blood trap or invalid output. Two builds using the same workspace can wait up to 30 seconds for each other. Build-time generation reads no user settings.

The host reads both settings sources on every lookup. In the linked build, `domain/settings.blood` validates each source independently, drops unknown fields and emits checked boolean maps. Duplicate top-level fields reject the source. Repeated flag and operation keys keep their last value. An exact byte match with a checked document skips reparsing that document when both inputs match. Separate byte ranges keep a malformed file from imitating two inputs. Syntax outside the Blood parser's limits is checked with the portable decoder to preserve the treatment of ignored fields.

The environment wins for the same flag within a scope. The specific operation overrides global flags. Home and Likes inherit Search, Tweet Detail inherits Article, and Bookmarks accepts only known fields. The process keeps the most recent validated overrides and their resolved profiles in memory. Replacing a settings file at the same path invalidates affected results immediately.

These offline tests compare the public builders and the bytes written during refresh to commit `bed4bc1`. With `--previous` they compare the previous Blood input validation and cache from `05ce16f`, sharing the same final profile builder. They require that revision locally, the cached Cargo dependencies and temporary directories. The timing section reports first lookups after changing the file and repeated lookups.

    python3 -IB blood/tests/profiles.py
    python3 -IB blood/tests/profiles.py --previous
    BIRD_PORTABLE=1 python3 -IB blood/tests/profiles.py

### Timeline reads

For each page, `domain/reads.blood` chooses the next candidate, an alternate request, one refresh, projection or a terminal error. An empty initial bookmark page requires verification before it can be reported. A separate controller instance handles each nested read. The Rust adapter owns the transport, candidate IDs and typed results. The portable build runs the same events through its Rust controller.

`domain/variables.blood` writes request variables. Each validated feature profile keeps reusable JSON and form fragments in memory. A changed set of source overrides clears these fragments. A request always supplies its own query ID, cursor, input and count. Search builds the body for the actual candidate, including retries after a failed ID.

Run `python3 -IB blood/tests/reads.py` with the local history and cached Cargo dependencies. It drives 16 public operations against `2a69c02` using a scripted transport and isolated state. It compares each attempt, byte payload, result and error. The one intentional change is covered separately. A fallback search now uses the same ID in its URL and POST body. Timing includes the scripted response and decoding and excludes the network.

### Query ID discovery and cache freshness

The 28 built-in operation profiles live in `crates/bird-core/src/query_ids/profiles.json`. Each row starts with the public fallback. Subsequent IDs are tried only for that operation. The host loads this table once and supplies the current ID before each list of retry candidates.

On Apple Silicon, `domain/catalog.blood` matches script paths, pairs each page's chunk names with its own content hashes and orders the URLs across pages. `domain/operations.blood` scans assignment markers once. It keeps the four historical matching passes in priority order, counts the gap in Unicode characters and returns checked byte ranges for newly found IDs. `domain/discovery.blood` selects unique candidates, controls completion and lazy request limits, and decides when a previous attempt covers a new request. `domain/query_clock.blood` formats the cache timestamp and checks age against the TTL.

After a successful refresh, `domain/query_cache.blood` merges the sorted previous and newly discovered IDs. Unrelated operations keep their cached IDs. Blood extracts script names, combines the entry scripts and contributing lazy chunks in discovery order, and writes the timestamped JSON with the existing indentation and trailing newline. The host decodes the result before publishing it. The tests compare exact bytes against the portable writer, including partial updates, Unicode, empty segments, a maximum TTL and a 2,600-ID input that requires a larger output buffer.

The host keeps the refresh lock, wall and monotonic clocks, transport, credentials, request deadlines, typed snapshots and atomic file replacement. The Blood runtime never calls the provider. In the portable build and as a test reference, `query_ids/portable.rs` supplies the regex implementation.

Run the following from the checkout with the SDK, cached Cargo dependencies and local history.

    cargo test --locked --offline --release -p bird-core --features blood query_ids::
    cargo test --locked --offline --release -p bird-core --features blood benchmark_discovery -- --ignored --nocapture
    python3 -IB blood/tests/discovery.py

The unit tests compare generated manifests, Unicode IDs, assignment precedence, scan limits, retries, cooldown boundaries, leap dates and expiration. The isolated benchmark compares the portable and linked implementations in one process. The replay drives 1,024 requests through the public store and the service from `78c60d8` in a fresh home with networking disabled. It compares request order, failures, cache bytes and metadata, normalizing only the wall timestamp and elapsed age. Its refresh timings include reading and writing synthetic snapshots on disk. Both benchmarks alternate the order for 11 pairs after warm-up.

### User lookup, submissions and media

The Apple Silicon service runs these operations through the existing `bird-core` API. `domain/contacts.blood` selects user lookup and follow or unfollow requests, reads the response fields and decides whether another candidate is allowed. A lookup stops on an unavailable account, a rejected request or rate limiting. A missing GraphQL friendship query can trigger one refresh after the current list is exhausted. Each call owns its candidate index and refresh state. The only retained user fields are copies from the final response.

`domain/variables.blood` writes the GraphQL envelopes for follow, unfollow, bookmark removal, posts and replies. The host inserts JSON values directly into a single buffer without cloning nested feature maps. A 404 on a post, reply or bookmark removal allows one refreshed ID, then a final attempt on the generic endpoint. The controller never repeats a submission after a failed send or JSON decode. Existing session checks, post result handling, network transport and the alternate status submission stay in the host. Lookup uses the fixed flags in `crates/bird-core/src/client/lookup.json`, encoded once per process.

`domain/media.blood` classifies media, selects 5 MiB segments and writes multipart bodies directly from the original byte ranges. The host creates the boundary and checks each range before lending the bytes to Blood. After finalization, Blood schedules polling against a cumulative five-minute sleep budget and selects image metadata only when a description is present. An excessive delay ends polling even when adding it to elapsed time would overflow an integer. The host performs the actual waits and HTTP calls.

Run either of these comparisons with `7a5b36c` in local history and the Cargo dependencies cached.

    python3 -IB blood/tests/reads.py --actions
    BIRD_PORTABLE=1 python3 -IB blood/tests/reads.py --actions

Both clients run with scripted responses and a disposable home. The sandbox denies network access, writes and child processes. The fixture supplies an artificial user, fixes multipart delimiters, records requested delays and substitutes query refresh results. It compares the method, full URL, content type, referrer, body bytes, request order, waits, public result and errors across seven public operations. Cases include malformed data, missing and numeric user fields, successful and failed refreshes, empty uploads, exact segment boundaries, metadata and processing failures. Timings are medians of eleven alternating pairs after warm-up. They include request assembly, recording and decoding, with no provider latency or actual sleeps.
