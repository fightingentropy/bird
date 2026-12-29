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
