# Bird for this Mac

The local command uses Blood Dune for argument handling and a small native adapter for the two configured SSH aliases. It replaces the local shell wrapper. The mini runs the separate service-side command. Its Apple Silicon build links Dune to the Rust service, which also provides API integration for X. Installing the local launcher leaves that service unchanged. No browser or X profile is required on this Mac.

Use the shared Blood Dune SDK in $HOME/.local/share/blood-dune on an Apple silicon Mac with Xcode tools. From the repository root run the following.

    dune/scripts/build.sh fixture
    dune/scripts/build.sh release
    python3 -IB dune/tests/launcher.py
    python3 -IB dune/scripts/install.py --install

The installer only replaces the recognized original launcher or a prior Dune client at $HOME/.local/bin/bird. The Apple iCloud process of the same name is unrelated. Omitting --install verifies the staged executable without changing the installed command.

The client tests reachability on the configured LAN, then runs SSH once with m4mini or m4mini-ts. Output and exit status pass through. A failed invocation is never retried. The fixture build has no network implementation. The tests exercise both route choices with local stubs and quote-preserving argument round trips. No test runs a command on the mini.

## Service-side command

On Apple Silicon the service build now uses Blood for bookmark author and branch selection, self-reply metadata, de-duplication, stable date sorting, safe Unicode truncation and terminal formatting of posts, profiles, users, lists and news. Dune plans the root and reply selections once per command. For thread metadata it indexes cached reply edges once per page using conversation, post ID and author. The service borrows cached conversations and keeps post bodies and attachments outside this projection. Sorting sends only the date and ID and returns a checked permutation. The host still owns the network client, identity, JSON transport, cursor extraction and command-line parser. The local SSH launcher remains separate.

The CLI also enables the optional `dune` feature in bird-core. Blood selects posts, nested quotes, article text, note text, media variants, lists and accounts from the response. On a timeline, Blood borrows the parsed tree for one synchronous call and uses checked indices into the host's table. Only article subtrees need a JSON copy. The host builds the public model from the selected fields and keeps the original values for raw output. If projection fails, it retries the whole page using the portable parser. Clients that use bird-core separately keep the portable implementation by default.

    cargo test -p bird-core --features dune --offline --locked projection_checks
    cargo test -p bird-core --features dune --offline --locked --release projection_checks -- --include-ignored --nocapture --test-threads=1
    cargo test -p bird-cli --offline --locked
    cargo test -p bird-cli --offline --locked --release benchmark -- --ignored --nocapture
    cargo build -p bird-cli --offline --locked --release

Use BIRD_PORTABLE=1 to build for machines without the Dune SDK. Other targets automatically select the portable implementation. The Apple Silicon tests compare both implementations without opening a network connection. The benchmark times a reversed reply chain of 1,000 synthetic posts and rendering those posts in the terminal. A separate case sorts 2,048 mixed timestamps including ties, malformed dates and Unicode whitespace. Pass --test-threads=1 after --nocapture to run the benchmarks serially. The metadata benchmark uses 16, 256 and 1,000 posts in one cached conversation. It includes the original command’s per-post copies and compares against one Dune projection, including serialization and applying the positions. A warm-up pair is excluded from seven alternating samples. The tests exercise all 256 combinations of bookmark options for roots and replies.

The parser benchmark starts from the same in-memory JSON tree for each engine. It alternates 100 projections at a time, discards one warm-up pair and reports the median of eleven measured pairs for each 40-entry page. The mixed page includes articles, duplicate IDs, nested items, omitted fields and video variants. No login, HTTP calls or SSH connection are required.
