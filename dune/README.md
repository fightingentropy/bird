# Bird for this Mac

The local command uses Blood Dune for argument handling and a small native adapter for the two configured SSH aliases. It replaces the local shell wrapper. The mini still runs the Rust service-side command and supplies its API integration to X. No browser or X profile is required on this Mac.

Use the shared Blood Dune SDK in $HOME/.local/share/blood-dune on an Apple silicon Mac with Xcode tools. From the repository root run the following.

    dune/scripts/build.sh fixture
    dune/scripts/build.sh release
    python3 -IB dune/tests/launcher.py
    python3 -IB dune/scripts/install.py --install

The installer only replaces the recognized original launcher or a prior Dune client at $HOME/.local/bin/bird. The Apple iCloud process of the same name is unrelated. Omitting --install verifies the staged executable without changing the installed command.

The client tests reachability on the configured LAN, then runs SSH once with m4mini or m4mini-ts. Output and exit status pass through. A failed invocation is never retried. The fixture build has no network implementation. The tests exercise both route choices with local stubs and quote-preserving argument round trips. No test runs a command on the mini.

## Service-side command

On Apple Silicon the service build now uses Blood for bookmark author and branch selection, self-reply metadata, de-duplication, stable date sorting, safe Unicode truncation and terminal formatting of posts, profiles, users, lists and news. Sorting sends only the date and ID and returns a checked permutation. The host still owns the network client, identity, JSON transport and command-line parser. The local SSH launcher remains separate.

    cargo test -p bird-cli --offline --locked
    cargo test -p bird-cli --offline --locked --release benchmark -- --ignored --nocapture
    cargo build -p bird-cli --offline --locked --release

Use BIRD_PORTABLE=1 to build for machines without the Dune SDK. Other targets automatically select the portable implementation. The Apple Silicon tests compare both implementations without opening a network connection. The benchmark times a reversed reply chain of 1,000 synthetic posts and rendering those posts in the terminal. A separate case sorts 2,048 mixed timestamps including ties, malformed dates and Unicode whitespace. Pass --test-threads=1 after --nocapture to run the two benchmarks serially.
