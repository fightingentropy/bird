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
| rejected | `bird home -n 20` | the session has expired, so bird exits with an error |
| rejected-cold | `bird home -n 20` | the same without a cache |
| read | `bird read ID` | one tweet with its replies |
| user-tweets | `bird user-tweets NAME -n 20` | needs two requests in a row |
| bookmarks | `bird bookmarks --all --max-pages 20 --json` | 20 pages, 400 tweets |
| query-ids | `bird query-ids --fresh --json` | finds X's current GraphQL ids in its scripts |

home-expired, home-cold and rejected-cold include a shell that prepares the cache file, the same in
both builds. bird exits after every command, so there is no idle cost to measure.

## Results

Release builds, native arm64, on a MacBook Pro with M4 Pro (10 performance and 4 efficiency cores,
48 GB), macOS 27.2.1 (26B131), rustc 1.93.1, on mains power. The baseline is `ca421b0`, the other
build is `9320077`. Later commits only touch comments, indentation, tests, the benchmark and this
file. Both were built from clean checkouts. Values are the median ± interquartile range of
interleaved runs: 25 at 0 ms (15 for query-ids), 15 at 40 ms (6 for query-ids). "noise" means the
difference is no larger than the spread between runs. The baseline compared with itself showed no
difference larger than that (home, home-expired, home-cold, bookmarks and query-ids at 0 ms, home and
bookmarks at 40 ms). The spread of the figures without one is in the output of these commands.

```bash
scripts/bench/run.sh --baseline BASELINE --runs 25 version home home-expired home-cold home-json read user-tweets bookmarks
scripts/bench/run.sh --baseline BASELINE --runs 15 query-ids
scripts/bench/run.sh --baseline BASELINE --runs 15 --rtt 40 home home-expired home-cold read user-tweets bookmarks rejected rejected-cold
scripts/bench/run.sh --baseline BASELINE --runs 6 --rtt 40 query-ids
```

What a person waits for, with a 40 ms round trip:

| Scenario | Before, ms | After, ms | Change |
| --- | --- | --- | --- |
| home | 288 ± 17.2 | 154 ± 12.5 | −47% |
| home-expired | 479 ± 19.1 | 193 ± 8.8 | −60% |
| home-cold | 482 ± 20.1 | 341 ± 13.1 | −29% |
| read | 282 ± 8.2 | 147 ± 5.5 | −48% |
| user-tweets | 317 ± 1.8 | 183 ± 2.9 | −42% |
| bookmarks | 1161 ± 20.4 | 1019 ± 7.8 | −12% |
| query-ids | 2733 ± 29.6 | 699 ± 9.2 | −74% |
| rejected | 150 ± 14.1 | 155 ± 11.0 | noise |
| rejected-cold | 161 ± 15.4 | 345 ± 11.1 | **+114%** |

bird's own work, without network delay:

| Scenario | Time, ms | CPU time, ms | Instructions, M | Peak memory, MB |
| --- | --- | --- | --- | --- |
| version | 4.75 → 4.72 (noise) | 3.32 → 3.28 (noise) | 47.7 → 47.8 (noise) | 3.36 → 3.41 (+1%) |
| home | 15.6 → 11.1 (−29%) | 10.5 → 7.80 (−26%) | 159 → 112 (−30%) | 7.89 → 6.73 (−15%) |
| home-expired | 29.0 → 17.1 (−41%) | 15.3 → 11.3 (−27%) | 212 → 146 (−31%) | 10.3 → 7.19 (−30%) |
| home-cold | 35.0 → 25.6 (−27%) | 15.3 → 11.7 (−24%) | 211 → 149 (−29%) | 10.3 → 7.27 (−29%) |
| home-json | 15.8 → 11.4 (−28%) | 10.8 → 8.16 (−25%) | 165 → 119 (−28%) | 8.86 → 7.80 (−12%) |
| read | 15.9 → 11.7 (−26%) | 10.5 → 8.07 (−23%) | 163 → 115 (−30%) | 9.03 → 7.34 (−19%) |
| user-tweets | 15.8 → 11.3 (−29%) | 10.6 → 7.95 (−25%) | 160 → 113 (−30%) | 7.92 → 6.77 (−15%) |
| bookmarks | 27.8 → 23.3 (−16%) | 20.6 → 18.1 (−12%) | 340 → 297 (−13%) | 8.67 → 9.22 (noise) |
| query-ids | 71.9 → 35.8 (−50%) | 50.8 → 19.4 (−62%) | 1086 → 290 (−73%) | 36.9 → 14.6 (−60%) |

Network use and size are exact counts, not medians:

| What | Before | After |
| --- | --- | --- |
| home-expired, requests / connections / bytes received | 4 / 3 / 20,573 | 3 / 2 / 15,865 |
| query-ids, requests / connections / bytes received | 54 / 3 / 366,876 | 61 / 3 / 407,517 |
| rejected, requests before the error | 1 | 2 |
| rejected after 30 minutes, requests before the error | 1 | 3 |
| rejected-cold, requests before the error | 1 | 4 |
| binary, bytes | 8,053,136 | 8,102,736 |

home, read, user-tweets, bookmarks and home-cold make the same requests as before.

**Worse than before:**

- An expired session is reported later when the 30-minute cache is missing: 345 instead of 161 ms.
  bird fetches the x.com page, a script and the timeline at the same time as the session check, and
  only looks at the check afterwards. That is three more requests, or four if X refuses the page
  itself, which the mock does not do. With the cache in place the time is the same, for one more
  request and 7% more instructions.
- query-ids downloads 7 more small scripts.
- bookmarks probably needs a little more memory at 40 ms. The medians of four comparisons were 8.95
  to 9.20 MB before and 9.26 to 9.66 MB after, but only one difference was larger than the spread.
- The binary is 0.6% larger.

## What made the difference

Each change is one commit, measured against the commit before it.

1. **One transport for the session check and the client.** Each used to load the 123 trusted root
   certificates on its own, which takes about 40 M instructions. home at 0 ms: 16.0 → 14.0 ms,
   159 → 118 M instructions. The cost: peak memory of bookmarks 8.61 → 9.31 MB.
2. **The session check overlaps with the first read.** Commands that only read used to wait for the
   check before sending anything. They still print nothing until X has accepted the session.
   Commands that change something still wait. home at 40 ms: 285 → 153 ms. The cost: more requests
   and possibly a later error with an expired session, see above. Linux builds now need libcurl 7.68
   or newer.
3. **Lazy chunks download eight at a time.** query-ids at 40 ms: 2744 → 744 ms. The cost: the
   scripts already under way when the last id turns up are downloaded for nothing, and peak memory
   rose by 1.5 MB, which change 9 more than makes up for.
4. **What the ondemand script said is kept for as long as X serves the same script.** Its file name
   contains a hash of its content. home-expired at 40 ms: 343 → 205 ms. The cache holds one entry in
   the existing file.
5. **The x.com document is parsed once instead of four times.** home-expired: 162 → 158 M
   instructions. Too small to show in time.
6. **The 30-minute transaction cache is written without a full flush to the drive.** home-expired at
   0 ms: 22.2 → 17.8 ms. The cost: a power failure at that moment can lose this cache, which bird
   then fetches again.
7. **Response data is moved out of its envelope instead of cloned.** read: 121 → 115 M instructions,
   peak memory 9.09 → 7.62 MB. Too small to show in time.
8. **Tweets are printed with one write instead of one per line.** Listing 400 tweets in a
   pseudo-terminal (`script -q /dev/null bird bookmarks --all --max-pages 20`, 30 runs): 26.1 →
   21.7 ms CPU time. The time is within noise.
9. **Operation names are paired with query ids without a counted gap in the pattern.** The regex
   crate turned `.{0,4000}?` into thousands of states and fell back to its slowest engine. A test
   compares the replacement with the old pattern. query-ids at 0 ms: 66.3 → 36.3 ms, peak memory
   38.6 → 14.7 MB.
10. **The patterns compiled at startup are ASCII only.** The Unicode versions of `\d`, `\w` and `\s`
    are large tables. home-cold: 161 → 149 M instructions, peak memory 9.52 → 7.29 MB. Too small to
    show in time.

## Tried and not kept

- **Reading downloaded scripts without copying them.** query-ids: 292 → 290 M instructions, time and
  memory within noise. Measured once and not repeated for the results above.
- **Dropping unused system libraries** (`-dead_strip_dylibs`). `--version`: 47.45 → 46.69 M
  instructions, time within noise. It needs a build script for one library. Measured once and not
  repeated for the results above.
- **Chained fixups in the linker** (`-Wl,-fixup_chains`). `--version`: 47.5 → 43.1 M instructions,
  3.41 → 2.89 MB, time within noise. The linker only does this by default from macOS 12, and bird
  supports macOS 11.

## Where the time goes now

At 40 ms, almost all of a command is waiting: one connection setup and one request. Of the 112 M
instructions of home, 47.8 M are process start and about 40 M are reading the trusted root
certificates in BoringSSL. The rest was not broken down.

Process start is not bird's own code either. An empty program takes 9 M instructions, loading the
system frameworks that curl needs 12 M, curl asking macOS for its proxy settings 6 M, and fixing up
pointers in the binary about 4 M. The remaining 16 M come with loading an 8 MB binary and were not
broken down further.

## Ideas that need a decision

- **Require macOS 12.** Allows chained fixups, see above.
- **Change the vendored curl and BoringSSL.** curl reads the system's proxy settings at every start
  and discards them (6 M instructions), only to reach IPv4 addresses on IPv6-only networks.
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
