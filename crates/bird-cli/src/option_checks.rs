//! No command in this module is dispatched. Compare even fields deliberately
//! excluded from the public serialization (cursor, query, profile and media).
use super::{Cli, options};
use clap::Parser;
use std::ffi::OsString;

const CASES: &[&str] = &[
    "check",
    "transport --json",
    "whoami",
    "tweet text",
    "reply 123 text",
    "unbookmark 1 2 3",
    "follow name",
    "unfollow name",
    "likes",
    "following",
    "followers --user hidden",
    "about @name",
    "bookmarks --include-parent --author-only --expand-root-only --thread-meta --sort-chronological",
    "lists",
    "list-timeline 123",
    "news --ai-only --with-tweets --for-you --news-only --sports --entertainment --trending-only",
    "trending",
    "query-ids --fresh",
    "home --following",
    "read 123",
    "replies 123",
    "thread 123",
    "search needle",
    "mentions -uuser",
    "user-tweets @user",
];

fn compare<'a>(args: impl IntoIterator<Item = &'a str>) -> bool {
    let argv: Vec<OsString> = std::iter::once("bird")
        .chain(args)
        .map(OsString::from)
        .collect();
    let actual = options::parse(&argv);
    if let Some(found) = actual {
        let expected =
            Cli::try_parse_from(&argv).unwrap_or_else(|e| panic!("accepted {argv:?} {e}"));
        assert_eq!(format!("{found:?}"), format!("{expected:?}"), "{argv:?}");
        true
    } else {
        assert!(
            Cli::try_parse_from(&argv).is_err(),
            "rejected valid {argv:?}"
        );
        false
    }
}

#[test]
fn all_commands_use_blood_and_preserve_global_values() {
    for case in CASES {
        for flags in [
            "",
            "--no-color --plain --no-emoji --timeout 21 --quote-depth=3",
            "--cookie-source chrome --cookie-source=safari --cookie-timeout=9 --chrome-profile=sample --chrome-profile-dir fixtures --firefox-profile α",
            "--media foo --alt=caption --media=x.y --alt ''",
        ] {
            assert!(
                compare(flags.split_whitespace().chain(case.split_whitespace())),
                "{flags} {case}"
            );
            assert!(
                compare(case.split_whitespace().chain(flags.split_whitespace())),
                "{case} {flags}"
            );
        }
    }
    for case in [
        "--alt=before --media=one tweet text --alt=after --alt=second",
        "--cookie-source safari check --cookie-source=chrome",
        "--media=one --media two unbookmark 1 --media=three 2",
        "read -- --json",
        "likes --cursor= -n=5",
        "search -n0 needle --all",
        "user-tweets @name --delay=18446744073709551615 --cursor token",
        "thread --delay=0 123 --cursor=-nword --all --max-pages 11",
        "mentions -u=foo -n 5",
        "news --tweets-per-item=0 -n201",
        "tweet -- --not-an-option",
        "reply 42 -- --media=path",
        "unbookmark 1 --plain 2 --no-emoji 3",
        "unbookmark -- -n-foo --media",
        "bookmarks --author-chain --full-chain-only --include-ancestor-branches --folder-id=123",
        "following --user= --count=0",
        "followers --all --max-pages=0 --cursor hidden",
    ] {
        assert!(compare(case.split_whitespace()), "{case}");
    }
    assert!(!compare(["search", "two words\n🙂", ".", "--json"]));
}

#[test]
fn switches_and_unusual_values_never_turn_usage_errors_into_actions() {
    let mut n = 0;
    for case in CASES {
        for option in [
            "-n",
            "-u",
            "--count",
            "--all",
            "--max-pages",
            "--cursor",
            "--user",
            "--delay",
            "--json",
            "--json-full",
            "--with-tweets",
            "--ai-only",
            "--fresh",
            "--folder-id",
            "--following",
            "--cookie-source",
            "--alt",
            "--media",
            "--chrome-profile",
            "--timeout",
            "--plain",
            "--trust-project-config",
            "--credentials-fd",
            "--credentials-stdin",
            "--auth-token",
            "--unknown",
            "--",
            "--help",
        ] {
            for value in [
                "",
                "\0",
                "α β",
                "home",
                "0",
                "+4",
                "18446744073709551615",
                "-1",
                "--",
                "--json",
                "safari",
                "0x1",
                "18446744073709551616",
            ] {
                let attached = format!("{option}={value}");
                for extra in [
                    vec![option, value],
                    vec![&attached],
                    vec![option, value, option, value],
                ] {
                    n += usize::from(compare(
                        case.split_whitespace().chain(extra.iter().copied()),
                    ));
                    n += usize::from(compare(extra.into_iter().chain(case.split_whitespace())));
                }
            }
        }
    }
    println!("{n} Blood parses matched Clap");
    assert!(n > 1000);
}

#[test]
fn opaque_values_and_host_controls() {
    for text in [
        "two words\n🙂",
        "x=y",
        "--looks-like-a-flag",
        "",
        "αβ",
        "-n=100",
    ] {
        assert!(compare(["search", "--", text]));
        assert!(compare(["reply", "name", "--", text]));
    }
    for case in [
        "--credentials-fd 10 home",
        "--credentials-stdin whoami",
        "--trust-project-config lists",
        "--credentials-fd 7 home --credentials-fd=9",
        "--trust-project-config lists --trust-project-config",
        "--plain --no-color --no-emoji search q --plain --no-color --no-emoji",
        "--credentials-stdin check --credentials-fd=2",
        "--credentials-fd=2 check --credentials-stdin",
        "--cookie-source chrome --chrome-profile=old read id --cookie-source=safari --chrome-profile=new",
        "--timeout=1 search q --timeout=99",
    ] {
        assert!(compare(case.split_whitespace()), "{case}");
    }
    for case in [
        "--credentials-fd=2 --credentials-stdin check",
        "check --credentials-stdin --credentials-fd=7",
        "--credentials-fd 4294967296 check --credentials-fd=7",
        "--timeout x home --timeout 9",
        "--cookie-source bad check --cookie-source=safari",
        "search --help",
        "--version",
        "--help",
        "help tweet",
        "tweet --alt",
        "follow --unknown",
        "reply a",
        "home --json --json",
        "search q --cursor one --cursor two",
    ] {
        assert!(!compare(case.split_whitespace()), "{case}");
    }
    use std::os::unix::ffi::OsStringExt;
    assert!(
        options::parse(&[
            "bird".into(),
            "tweet".into(),
            OsString::from_vec(vec![0xff])
        ])
        .is_none()
    );
}

#[test]
fn interleaved_arguments_match_the_original_parser() {
    let tokens = [
        "--",
        "--",
        "--",
        "--json",
        "--all",
        "--media",
        "--alt=a=b",
        "--timeout=9",
        "--cookie-source=safari",
        "--credentials-fd=2",
        "--credentials-stdin",
        "--trust-project-config",
        "--media=--",
        "--plain",
        "--no-emoji",
        "--no-color",
        "--unknown",
        "--cookie-timeout",
        "--max-pages",
        "-n5",
        "-u",
        "-u=abc",
        "--user",
        "--cursor",
        "--count",
        "+1",
        "0",
        "18446744073709551616",
        "0x10",
        "a",
        "search",
        "read",
        "tweet",
        "1",
        "-",
        "=",
        "",
        "💫",
        "--help",
        "help",
    ];
    let mut seed = 74562715usize;
    let mut pick = |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        (seed >> 32) % n
    };
    let mut n = 0;
    for sample in 0..24000 {
        let mut words = CASES[pick(CASES.len())]
            .split_whitespace()
            .collect::<Vec<_>>();
        for _ in 0..1 + sample % 6 {
            let index = pick(words.len() + 1);
            words.insert(index, tokens[pick(tokens.len())]);
        }
        n += usize::from(compare(words));
    }
    println!("{n} mixed parses matched Clap");
    assert!(n > 1000);
}

#[test]
fn usage_matches_every_help_screen_including_color() {
    fn help(binary: &str, args: &[&str]) {
        let argv: Vec<OsString> = std::iter::once(binary)
            .chain(args.iter().copied())
            .map(OsString::from)
            .collect();
        assert!(options::parse(&argv).is_none());
        let text = options::help(&argv).expect("Blood help");
        let reference = Cli::try_parse_from(&argv).expect_err("not a command");
        let expected = reference.render().ansi().to_string();
        assert_eq!(String::from_utf8(text).unwrap(), expected, "{argv:?}");
        assert_eq!(reference.use_stderr(), args.is_empty());
        assert_eq!(reference.exit_code(), if args.is_empty() { 2 } else { 0 });
    }
    for binary in ["bird", "/tmp/工具/bird-demo"] {
        for args in [
            &[][..],
            &["help"],
            &["-h"],
            &["--help"],
            &["-V"],
            &["--version"],
            &["help", "help"],
        ] {
            help(binary, args);
        }
        for command in CASES {
            let name = command.split_whitespace().next().unwrap();
            help(binary, &[name, "-h"]);
            help(binary, &[name, "--help"]);
            help(binary, &["help", name]);
        }
    }
    for args in [
        "help unknown",
        "help home extra",
        "home --help=bad",
        "search -- --help",
        "read --version",
        "home --unknown",
        "read --",
        "help --help",
    ] {
        let argv = std::iter::once("bird")
            .chain(args.split_whitespace())
            .map(OsString::from)
            .collect::<Vec<_>>();
        assert!(options::help(&argv).is_none(), "{argv:?}");
    }
}

#[test]
fn large_valid_invocations_do_not_need_a_parser_fallback() {
    assert!(compare(
        std::iter::once("unbookmark").chain(std::iter::repeat_n("1", 1024))
    ));
}

#[test]
fn literal_flags_and_cross_scope_values_match_clap() {
    for first in [
        "--",
        "--plain",
        "--credentials-stdin",
        "--credentials-fd=2",
        "--credentials-fd",
        "--credentials-fd=4294967296",
        "--trust-project-config",
        "--timeout=2",
        "--chrome-profile=name",
        "--cookie-source=firefox",
    ] {
        for second in [
            "--credentials-stdin",
            "--credentials-fd=10",
            "--trust-project-config",
            "--timeout=3",
            "--chrome-profile=other",
            "--cookie-source=chrome",
            "--",
            "-n=1",
        ] {
            compare([first, "home", second]);
            compare([first, second, "check"]);
            compare(["check", first, second]);
            assert!(compare(["search", "--", first]));
            assert!(compare(["unbookmark", "--", first, second]));
        }
    }
}

#[test]
fn long_values_stay_in_the_host_and_sensitive_errors_are_redacted() {
    let long = "東京🐦=value".repeat(8192);
    let profile = format!("--chrome-profile-dir={long}");
    let cursor = format!("--cursor={long}");
    assert!(compare([profile.as_str(), "search", &long, &cursor]));
    assert!(compare(["reply", "123", "--", &long]));
    for words in [
        vec!["--credentials-stdin=private-canary", "check"],
        vec!["--credentials-fd=private-canary", "check"],
        vec!["--credentials-fd", "private-canary", "check"],
        vec!["--ct0=private-canary", "check"],
        vec!["--auth-token=private-canary", "check"],
    ] {
        let mut args = std::iter::once("bird")
            .chain(words)
            .map(OsString::from)
            .collect::<Vec<_>>();
        assert!(options::parse(&args).is_none());
        options::protect_diagnostics(&mut args);
        let message = Cli::try_parse_from(args).unwrap_err().to_string();
        assert!(!message.contains("private-canary"));
    }
}
