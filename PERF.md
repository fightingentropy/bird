# Performance

How fast bird is on Apple silicon, how to measure it, and what has been tried.

## Measuring

```bash
scripts/bench/run.sh                              # this checkout
scripts/bench/run.sh --baseline path/to/old/bird  # against another build, interleaved
scripts/bench/run.sh --rtt 40 home bookmarks      # with a 40 ms round trip, two scenarios
scripts/bench/same-output.sh path/to/old/bird     # same output and exit codes as another build?
```

It needs macOS, node and swiftc, and nothing that has to be installed for it. bird talks to
`mock-x.mjs`, a local stand-in for X with synthetic responses of realistic size. No request leaves
the machine, and the real keychain, browser cookies and home folder are not read.

`--rtt` delays every byte the mock sends and receives by that round trip. 0 ms shows bird's own
work. 40 ms is closer to what a person waits for, but X's real latency and response sizes were not
measured.

| Scenario | Command | Situation |
| --- | --- | --- |
| version | `bird --version` | process start only |
| home | `bird home -n 20` | shortly after another command |
| home-expired | `bird home -n 20` | first command after a break of more than 30 minutes |
| home-cold | `bird home -n 20` | first command ever, no cache |
| home-json | `bird home -n 20 --json-full` | as home |
| read | `bird read ID` | one tweet with its replies |
| user-tweets | `bird user-tweets NAME -n 20` | needs two requests in a row |
| bookmarks | `bird bookmarks --all --max-pages 20 --json` | 20 pages, 400 tweets |
| query-ids | `bird query-ids --fresh --json` | finds X's current GraphQL ids in its scripts |

home-expired and home-cold include a shell that prepares the cache file, the same in both builds.
bird exits after every command, so there is no idle cost to measure.

## Results

Release builds, native arm64, on a MacBook Pro with M4 Pro (10 performance and 4 efficiency cores,
48 GB), macOS 27.2.1 (26B131), rustc 1.93.1, on mains power. The baseline is `ca421b0`. Values are
the median ± interquartile range of interleaved runs: 25 at 0 ms (15 for query-ids), 15 at 40 ms
(6 for query-ids). "noise" means the difference is no larger than the spread between runs. A build
compared with itself showed no difference in any metric. The spread of the 0 ms figures is in the
output of the commands below.

```bash
scripts/bench/run.sh --baseline BASELINE --runs 25 version home home-expired home-cold home-json read user-tweets bookmarks
scripts/bench/run.sh --baseline BASELINE --runs 15 query-ids
scripts/bench/run.sh --baseline BASELINE --runs 15 --rtt 40 home home-expired home-cold read user-tweets bookmarks
scripts/bench/run.sh --baseline BASELINE --runs 6 --rtt 40 query-ids
```

What a person waits for, with a 40 ms round trip:

| Scenario | Before, ms | After, ms | Change |
| --- | --- | --- | --- |
| home | 276 ± 5.2 | 142 ± 4.2 | −48% |
| home-expired | 475 ± 13.2 | 193 ± 6.8 | −59% |
| home-cold | 477 ± 4.8 | 335 ± 8.8 | −30% |
| read | 290 ± 15.9 | 144 ± 7.0 | −50% |
| user-tweets | 331 ± 15.4 | 196 ± 12.7 | −41% |
| bookmarks | 1153 ± 22.5 | 1017 ± 11.0 | −12% |
| query-ids | 2726 ± 21.1 | 692 ± 9.9 | −75% |

bird's own work, without network delay:

| Scenario | Time, ms | CPU time, ms | Instructions, M | Peak memory, MB |
| --- | --- | --- | --- | --- |
| version | 6.61 → 6.57 (noise) | 4.66 → 4.60 (noise) | 47.9 → 47.9 (noise) | 3.44 → 3.45 (noise) |
| home | 19.1 → 14.2 (−26%) | 12.9 → 9.83 (−24%) | 159 → 112 (−30%) | 7.94 → 6.70 (−16%) |
| home-expired | 33.2 → 20.4 (−38%) | 18.0 → 13.1 (−27%) | 212 → 146 (−31%) | 10.2 → 7.14 (−30%) |
| home-cold | 40.0 → 29.1 (−27%) | 17.7 → 13.5 (−24%) | 211 → 150 (−29%) | 10.2 → 7.28 (−29%) |
| home-json | 18.8 → 13.8 (−27%) | 12.9 → 9.87 (−23%) | 165 → 119 (−28%) | 8.86 → 7.77 (−12%) |
| read | 18.2 → 13.4 (−27%) | 12.5 → 9.56 (−23%) | 163 → 115 (−30%) | 9.00 → 7.34 (−18%) |
| user-tweets | 17.9 → 13.3 (−26%) | 12.1 → 9.33 (−23%) | 160 → 113 (−30%) | 7.98 → 6.69 (−16%) |
| bookmarks | 32.0 → 27.1 (−15%) | 23.6 → 20.7 (−12%) | 342 → 298 (−13%) | 9.39 → 9.13 (−3%) |
| query-ids | 77.1 → 38.8 (−50%) | 55.7 → 21.8 (−61%) | 1089 → 292 (−73%) | 37.0 → 14.8 (−60%) |

Network use and size are exact counts, not medians:

| What | Before | After |
| --- | --- | --- |
| home-expired, requests / connections / bytes received | 4 / 3 / 20,573 | 3 / 2 / 15,865 |
| query-ids, requests / connections / bytes received | 54 / 3 / 366,876 | 61 / 3 / 407,517 |
| binary, bytes | 8,053,136 | 8,102,736 |

home, read, user-tweets, bookmarks and home-cold make the same requests as before.

**Worse than before:** query-ids downloads 7 more small scripts, a command with an expired session
sends one more request before it reports the error, and the binary is 0.6% larger. No measured time,
CPU time, instruction count or memory figure got worse in any scenario.

## What made the difference

Each change is one commit, measured against the commit before it.

1. **One transport for the session check and the client.** Each used to load the 123 trusted root
   certificates on its own, which takes about 40 M instructions. home at 0 ms: 17.95 → 15.58 ms,
   159 → 118 M instructions.
2. **The session check overlaps with the first read.** Commands that only read used to wait for the
   check before sending anything. They still print nothing until X has accepted the session.
   Commands that change something still wait. home at 40 ms: 273 → 142 ms. The cost: with an
   expired session, one more request is sent, and it is rejected too. Linux builds now need libcurl
   7.68 or newer.
3. **Lazy chunks download eight at a time.** query-ids at 40 ms: 2644 → 709 ms. The cost: the
   scripts already under way when the last id turns up are downloaded for nothing, and peak memory
   rose by 1.3 MB, which change 9 more than makes up for.
4. **What the ondemand script said is kept for as long as X serves the same script.** Its file name
   contains a hash of its content. home-expired at 40 ms: 319 → 192 ms. The cache holds one entry in
   the existing file.
5. **The x.com document is parsed once instead of twice.** home-expired: 162 → 159 M instructions.
   Too small to show in time.
6. **The 30-minute transaction cache is written without a full flush to the drive.** home-expired at
   0 ms: 24.36 → 20.00 ms. The cost: a power failure at that moment can lose this cache, which bird
   then fetches again.
7. **Response data is moved out of its envelope instead of cloned.** read: 121 → 116 M instructions,
   peak memory 9.03 → 7.55 MB.
8. **Tweets are printed with one write instead of one per line.** Listing 400 tweets in a terminal:
   29.25 → 24.34 ms CPU time, 33.80 → 32.17 ms.
9. **Operation names are paired with query ids without a counted gap in the pattern.** The regex
   crate turned `.{0,4000}?` into thousands of states and fell back to its slowest engine. A test
   compares the replacement with the old pattern. query-ids at 0 ms: 69.64 → 36.67 ms, peak memory
   39.83 → 14.86 MB.
10. **The patterns compiled at startup are ASCII only.** The Unicode versions of `\d`, `\w` and `\s`
    are large tables. home-cold: 161 → 149 M instructions, peak memory 9.34 → 7.25 MB. Too small to
    show in time.

## Tried and not kept

- **Reading downloaded scripts without copying them.** query-ids: 292 → 290 M instructions, time and
  memory within noise.
- **Dropping unused system libraries** (`-dead_strip_dylibs`). `--version`: 47.45 → 46.69 M
  instructions, time within noise. It needs a build script for one library.
- **Chained fixups in the linker** (`-Wl,-fixup_chains`). `--version`: 47.36 → 43.15 M instructions,
  3.41 → 2.91 MB, time within noise. The linker only does this by default from macOS 12, and bird
  supports macOS 11.

## Where the time goes now

With a real network, almost all of a command is waiting: one connection setup and one request. Of
the 112 M instructions of home, 47.9 M are process start and about 40 M are reading the trusted
root certificates in BoringSSL. The rest is spread over TLS, decompression, JSON and memory
allocation without a single large part.

Process start is not bird's own code either. An empty program takes 9 M instructions, loading the
system frameworks that curl needs 12 M, curl asking macOS for its proxy settings 6.5 M, and fixing up
pointers in the binary about 4 M. The remaining 15 M come with loading an 8 MB binary and were not
broken down further. Parsing the arguments takes 1 M.

## Ideas that need a decision

- **Require macOS 12.** Allows chained fixups, see above.
- **Change the vendored curl and BoringSSL.** curl reads the system's proxy settings at every start
  and discards them (6.5 M instructions), only to reach IPv4 addresses on IPv6-only networks.
  BoringSSL sorts the certificate list again for every root it adds.
- **Write the query id cache without a full flush.** Would save a few milliseconds of a discovery
  that takes most of a second. If a power failure lost the file, finding the ids again takes about 60
  requests.
- **Skip the separate session check when a read succeeds.** Saves a connection and a request per
  command, but changes how an expired session is noticed.
- **Fetch the news tabs at the same time.** They are requested one after the other. This sends more
  signed-in requests at once, which X may limit.
- **Remember user ids by name.** Saves one round trip in user-tweets, but a renamed account would be
  found under its old name until the entry expires.
