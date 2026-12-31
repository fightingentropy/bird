use super::{TweetData, domain as new, portable as old};
use serde_json::json;

fn node(id: usize, parent: Option<usize>, author: &str) -> TweetData {
    serde_json::from_value(json!({
        "id":id.to_string(),"text":"👍 the quick brown fox\n東京","author":{"username":author,"name":"Mr. \u{1b}[0mFox"},
        "conversationId":"0","inReplyToStatusId":parent.map(|i|i.to_string())
    })).unwrap()
}
fn ids(rows: Vec<TweetData>) -> Vec<String> {
    rows.into_iter().map(|t| t.id).collect()
}

#[test]
fn threads_match_portable_on_shuffled_forests() {
    for seed in 1..21 {
        let mut rows = (0..45)
            .map(|i| {
                node(
                    i,
                    if i < 2 {
                        None
                    } else {
                        Some((seed * 7 + i / 2) % i)
                    },
                    if (i + seed) % 4 == 0 { "a" } else { "b" },
                )
            })
            .collect::<Vec<_>>();
        rows.rotate_left(seed);
        if seed % 2 == 0 {
            rows.reverse()
        }
        rows.push(rows[1].clone());
        let root = &rows[seed];
        assert_eq!(
            ids(new::filter_author_chain(&rows, root)),
            ids(old::filter_author_chain(&rows, root))
        );
        assert_eq!(
            ids(new::filter_author_only(&rows, root)),
            ids(old::filter_author_only(&rows, root))
        );
        for all in [true, false] {
            assert_eq!(
                ids(new::filter_full_chain(&rows, root, all)),
                ids(old::filter_full_chain(&rows, root, all))
            );
        }
        assert_eq!(
            ids(new::unique_tweets(rows.clone())),
            ids(old::unique_tweets(rows.clone()))
        );
        for item in &rows[..5] {
            assert_eq!(
                json!(new::add_thread_metadata(item.clone(), &rows)),
                json!(old::add_thread_metadata(item.clone(), &rows))
            );
        }
    }
}
#[test]
fn cycles_terminate_and_long_chains_stay_complete() {
    let cycle = [node(1, Some(2), "user"), node(2, Some(1), "user")];
    assert_eq!(ids(new::filter_author_chain(&cycle, &cycle[0])), ["1", "2"]);
    assert_eq!(
        ids(new::filter_full_chain(&cycle, &cycle[0], true)),
        ["1", "2"]
    );
    let rows = (0usize..10_000)
        .map(|i| node(i, i.checked_sub(1), "a"))
        .collect::<Vec<_>>();
    assert_eq!(new::filter_author_chain(&rows, &rows[0]).len(), rows.len());
}
#[test]
fn terminal_output_matches_for_unicode_articles_media_and_quotes() {
    let hostile = (0..=160).filter_map(char::from_u32).collect::<String>() + "ט 🎈 abc";
    assert_eq!(new::clean_text(&hostile), old::clean_text(&hostile));
    for limit in [0, 1, 10, 100, 256] {
        assert_eq!(
            new::truncate_text(&hostile, limit),
            old::truncate_text(&hostile, limit)
        );
    }
    let mut rows = vec![node(1, None, "author")];
    for i in 0..130 {
        let mut row = json!(node(i, Some(1), "author"));
        row["media"] = json!([{"type":"video","url":"v"},{"type":"animated_gif","url":"\u{9b}gif"},{"type":"photo","url":"📸"}]);
        row["createdAt"] = json!("Fri Jan 27 00:00:00 +0000 2023");
        if i % 3 == 1 {
            row["article"] = json!({"title":"abc","previewText":hostile})
        }
        if i % 3 == 2 {
            row["article"] = json!({"title":"👍"})
        }
        let mut quote = row.clone();
        quote["text"] = json!(if i % 2 == 1 {
            "line\n\r2\n3\n4\n5\n".to_string()
        } else {
            "🐦".repeat(600)
        });
        row["quotedTweet"] = quote;
        rows.push(serde_json::from_value(row).unwrap());
    }
    let mut plain = node(4, None, &hostile);
    plain.created_at = Some("".into());
    plain.text = hostile;
    rows.extend(std::iter::repeat_n(plain, 130));
    for separator in [false, true] {
        let (mut a, mut b) = (String::new(), String::new());
        new::write_tweets(&mut a, &rows, separator).unwrap();
        old::write_tweets(&mut b, &rows, separator).unwrap();
        assert!(
            a == b,
            "first mismatch at byte {:?}",
            a.bytes().zip(b.bytes()).position(|(a, b)| a != b)
        );
    }
}

#[test]
#[ignore = "release microbenchmark using only synthetic post data"]
fn benchmark() {
    use std::{hint::black_box, time::Instant};
    let mut rows: Vec<_> = (0usize..1000)
        .map(|i| node(i, i.checked_sub(1), "a"))
        .collect();
    rows.reverse();
    let mut samples = [[0u128; 9]; 4];
    for round in 0..10 {
        for k in 0..4 {
            let case = if round % 2 == 0 { k } else { 3 - k };
            let start = Instant::now();
            match case {
                0 => {
                    black_box(old::filter_author_chain(&rows, rows.last().unwrap()));
                }
                1 => {
                    black_box(new::filter_author_chain(&rows, rows.last().unwrap()));
                }
                _ => {
                    let mut s = String::new();
                    let f = if case == 2 {
                        old::write_tweets
                    } else {
                        new::write_tweets
                    };
                    f(&mut s, &rows, true).unwrap();
                    black_box(s);
                }
            }
            if round > 0 {
                samples[case][round - 1] = start.elapsed().as_nanos();
            }
        }
    }
    for (label, mut times) in ["portable chain", "blood chain", "portable text", "blood text"]
        .into_iter()
        .zip(samples)
    {
        times.sort_unstable();
        println!("{label} 1000 posts median {} ns", times[4]);
    }
}

fn dates(n: usize) -> Vec<TweetData> {
    let stamps = [
        "x Oct 15 03:04:06 +0000 2024",
        "x Oct 14 22:58:40 -0800 2024",
        "x Oct 16 02:59:06 +0700 2024",
        "x Jan 31 00:00:05 +0000 1970",
        "x Jun 2 00:00:00 +0000 2024",
        "x XXX 123 0:0:0 z 2025",
        "",
        "x Apr 1 0:0:0 x -35",
        "x Apr 1 0:0:0 x -2147483648",
        "x Dec +13 13:42:59 x +2026 trailing",
        "x Jun 11 25:0:4294967296 z 2026",
        "x\u{2003}Jun\t11 12:12:13 z 2025",
    ];
    (0..n)
        .map(|i| {
            let mut t = node(i % 103, None, "a");
            t.created_at = Some(stamps[i % stamps.len()].to_owned());
            t.text = i.to_string();
            t
        })
        .collect()
}

#[test]
fn stable_chronology_matches_with_invalid_dates_and_ties() {
    let mut a = dates(8192);
    let mut b = a.clone();
    old::sort_tweets(&mut a);
    new::sort_tweets(&mut b);
    for (i, (x, y)) in a.iter().zip(&b).enumerate() {
        assert_eq!(x.text, y.text, "mismatch at {i}");
    }
}

#[test]
fn profiles_lists_and_news_match_with_limits_and_control_characters() {
    let user=serde_json::from_value(json!({"id":"123","name":"N\u{1b}ame","username":"a","description":"👩🏽‍💻".repeat(50),"followersCount":u64::MAX})).unwrap();
    let users = [user];
    assert_eq!(new::users_text(&users), old::users_text(&users));
    let list=serde_json::from_value(json!({"id":"12","name":"Test","isPrivate":true,"owner":{"id":"1","name":"a","username":"a"},"memberCount":2,"description":"test"})).unwrap();
    let lists = [list];
    assert_eq!(new::lists_text(&lists), old::lists_text(&lists));
    let profile=serde_json::from_value(json!({"accountBasedIn":"Home","createdCountryAccurate":false,"locationAccurate":true,"source":"\nhi","learnMoreUrl":"local:help"})).unwrap();
    assert_eq!(
        new::about_profile_text(&profile, "name"),
        old::about_profile_text(&profile, "name")
    );
    for n in [
        0,
        999,
        1000,
        1049,
        1050,
        1150,
        1250,
        999_999,
        1_000_000,
        1_250_000,
        u64::MAX,
    ] {
        let news=serde_json::from_value(json!({"id":"a","category":"A","headline":"B\r\u{1b}","description":"fire","timeAgo":"2 hrs","postCount":n,"url":"local","tweets":[node(1,None,"a"),node(2,None,"b")],"raw":{"private":"never render"}})).unwrap();
        let other = serde_json::from_value(json!({"id":"b","headline":"Plain"})).unwrap();
        let items = [news, other];
        for limit in [None, Some(0), Some(1)] {
            assert_eq!(
                new::news_items_text(&items, limit),
                old::news_items_text(&items, limit),
                "{n} {limit:?}"
            );
        }
    }
}

#[test]
#[ignore = "release microbenchmark using only synthetic civil dates"]
fn benchmark_dates() {
    use std::{hint::black_box, time::Instant};
    let posts = dates(2048);
    let mut samples = [[0; 9]; 2];
    for round in 0..10 {
        for k in 0..2 {
            let i = (k + round) % 2;
            let mut input = posts.clone();
            let start = Instant::now();
            if i == 0 {
                old::sort_tweets(&mut input)
            } else {
                new::sort_tweets(&mut input)
            }
            let elapsed = start.elapsed().as_nanos();
            black_box(input);
            if round != 0 {
                samples[i][round - 1] = elapsed
            }
        }
    }
    for (name, mut times) in ["portable", "blood"].iter().zip(samples) {
        times.sort_unstable();
        println!("{name} 2048 timestamps median {} ns", times[4]);
    }
}

#[test]
fn bookmark_pages_match_with_partial_context_and_edits() {
    use std::collections::HashMap;
    for seed in 1usize..=24 {
        let mut rows = dates(48);
        let mut cache = HashMap::<String, Vec<TweetData>>::new();
        cache.insert("empty".into(), vec![]);
        for (i, row) in rows.iter_mut().enumerate() {
            row.id = i.to_string();
            row.author.username = if i % 5 == 0 { "a:\0猫" } else { "a" }.into();
            row.conversation_id = match (i + seed) % 8 {
                0 => None,
                1 => Some("empty".into()),
                2 => Some("missing".into()),
                3 => Some("z:3".into()),
                _ => Some("z".into()),
            };
            row.in_reply_to_status_id = match i % 6 {
                0 => None,
                1 => Some(row.id.clone()),
                _ => Some((i - 1).to_string()),
            };
            if !matches!(row.conversation_id.as_deref(), Some("empty" | "missing")) {
                cache
                    .entry(row.conversation_id.as_ref().unwrap_or(&row.id).clone())
                    .or_default()
                    .push(row.clone());
            }
        }
        rows.rotate_left(seed);
        let mut edit = rows[1].clone();
        edit.text = "A second copy of the same ID".into();
        edit.conversation_id = None;
        rows.push(edit);
        if seed % 2 == 1 {
            rows.reverse();
        }
        for meta in [false, true] {
            for sort in [false, true] {
                let actual = new::finish_bookmarks(rows.clone(), &cache, meta, sort).unwrap();
                let expected = old::finish_bookmarks(rows.clone(), &cache, meta, sort).unwrap();
                assert_eq!(json!(actual), json!(expected), "{seed} {meta} {sort}");
            }
        }
    }
    assert!(
        new::finish_bookmarks(vec![], &HashMap::new(), true, true)
            .unwrap()
            .is_empty()
    );
}

#[test]
#[ignore = "release microbenchmark, synthetic conversation with no I/O"]
fn benchmark_thread_metadata() {
    use std::{collections::HashMap, hint::black_box, time::Instant};
    for n in [16usize, 256, 1000] {
        let rows = (0..n)
            .map(|i| node(i, i.checked_sub(1), "A"))
            .collect::<Vec<_>>();
        let cache = HashMap::from([("0".to_owned(), rows.clone())]);
        let mut samples = [[0u128; 7]; 2];
        for turn in 0..=7 {
            for k in 0..2 {
                let i = (turn + k) % 2;
                let input = rows.clone();
                let start = Instant::now();
                let page = if i == 0 {
                    old::finish_bookmarks(input, &cache, true, false)
                } else {
                    new::finish_bookmarks(input, &cache, true, false)
                }
                .unwrap();
                let elapsed = start.elapsed().as_nanos();
                assert_eq!(black_box(&page).len(), n);
                assert_eq!(page[n - 1].thread_position.as_deref(), Some("end"));
                if turn != 0 {
                    samples[i][turn - 1] = elapsed;
                }
            }
        }
        for (label, mut times) in ["portable", "blood"].iter().zip(samples) {
            times.sort_unstable();
            println!("{label} {n} metadata rows median {} ns", times[3]);
        }
    }
}

#[test]
fn bookmark_expansion_preserves_all_option_combinations() {
    let rows = [
        node(1, None, "a"),
        node(3, Some(1), "b"),
        node(4, Some(3), "a"),
        node(2, Some(1), "a"),
        node(5, Some(2), "a"),
    ];
    for f in 0u16..=255 {
        let args = super::BookmarkArgs {
            expand_root_only: f & 1 != 0,
            author_chain: f & 2 != 0,
            author_only: f & 4 != 0,
            full_chain_only: f & 8 != 0,
            include_ancestor_branches: f & 16 != 0,
            thread_meta: f & 32 != 0,
            include_parent: f & 64 != 0,
            sort_chronological: f & 128 != 0,
        };
        let plan = new::bookmark_steps(args).unwrap();
        assert_eq!(plan, old::bookmark_steps(args).unwrap(), "flags={f}");
        for (step, post) in plan.into_iter().zip([&rows[0], &rows[3]]) {
            assert_eq!(
                json!(new::expand_bookmark(&rows, post, step.selection)),
                json!(old::expand_bookmark(&rows, post, step.selection)),
                "flags={f}"
            );
        }
    }
}

#[test]
fn target_and_media_parsing_matches_portable_cli() {
    fn compare(input: &str) {
        assert_eq!(
            old::extract_tweet_id(input),
            new::extract_tweet_id(input),
            "{input:?}"
        );
        assert_eq!(
            old::extract_list_id(input),
            new::extract_list_id(input),
            "{input:?}"
        );
        assert_eq!(
            old::extract_bookmark_folder_id(input),
            new::extract_bookmark_folder_id(input),
            "{input:?}"
        );
        assert_eq!(
            old::normalize_handle(input),
            new::normalize_handle(input),
            "{input:?}"
        );
        assert_eq!(
            old::is_bare_numeric_id(input),
            new::is_bare_numeric_id(input),
            "{input:?}"
        );
        assert_eq!(
            old::detect_mime(input),
            new::detect_mime(input),
            "{input:?}"
        );
    }
    for prefix in [
        "",
        " @",
        "@@",
        "\u{b}\u{2002}@",
        "\u{85}",
        "\u{feff}",
        "x.com/a/status/11 twitter.com/a/status/",
    ] {
        for arg in [
            "",
            "_X",
            "a b",
            "a-b",
            "9",
            "a12345678901234",
            "a123456789012345",
            "0000",
            "00000",
            "０１２３４",
            "東京",
            "one\0two",
        ] {
            for suffix in [
                "",
                "\u{3000}\u{b}",
                "\n",
                "!",
                ".JpEg",
                ".pNg",
                ".gif",
                ".jpg",
                ".wEbP",
                ".mp4",
                ".m4V",
                ".mov",
                ".mov.",
                "💡.png/",
            ] {
                compare(&format!("{prefix}{arg}{suffix}"));
            }
        }
    }
    for host in ["twitter.com/", "x.com/", "X.COM/", "x.com/a/status/b/"] {
        for kind in [
            "i/lists/",
            "i/bookmarks/",
            "a/status/",
            "i/web/status/",
            "a/status/n/web/status/",
        ] {
            for id in ["", "000", "12345", "1234９", &"9".repeat(4096)] {
                compare(&format!("https://{host}{kind}{id}?a=2"));
                compare(&format!("{id}\t"));
            }
        }
    }
}

#[test]
fn attachment_combinations_match_original_errors() {
    for n in 0..=7 {
        for mask in 0..(1 << n) {
            let specs: Vec<_> = (0..n)
                .map(|i| super::MediaSpec {
                    mime: if mask & (1 << i) == 0 {
                        "image/jpeg"
                    } else {
                        "video/mp4"
                    }
                    .to_owned(),
                    data: vec![],
                    alt: None,
                })
                .collect();
            let outcome = |result: super::CliResult<()>| result.err().map(|e| (e.code, e.message));
            assert_eq!(
                outcome(old::validate_attachments(&specs)),
                outcome(new::validate_attachments(&specs))
            );
        }
    }
}

#[test]
fn command_plan_preserves_limits_tabs_and_usage_errors() {
    use super::{NewsArgs, ReadKind::*};
    let check = |kind, count, all, cursor, pages| {
        let previous =
            old::read_plan(kind, count, all, cursor, pages).map_err(|e| (e.code, e.message));
        let actual =
            new::read_plan(kind, count, all, cursor, pages).map_err(|e| (e.code, e.message));
        assert_eq!(
            actual, previous,
            "{kind:?} {count} {all} {cursor} {pages:?}"
        );
    };
    for count in [0, 1, 19, 20, 21, 199, 200, 201, usize::MAX] {
        for pages in [None, Some(0), Some(1), Some(10), Some(11), Some(usize::MAX)] {
            for all in [false, true] {
                for cursor in [false, true] {
                    for kind in [Simple, Feed, Users, List, Thread, Profile, InvalidList] {
                        check(kind, count, all, cursor, pages);
                    }
                }
            }
        }
        for mask in 0u32..32 {
            for tweets_per_item in [0, 1, usize::MAX] {
                let args = NewsArgs {
                    ai_only: false,
                    with_tweets: true,
                    tweets_per_item,
                    for_you: mask & 1 != 0,
                    news_only: mask & 2 != 0,
                    sports: mask & 4 != 0,
                    entertainment: mask & 8 != 0,
                    trending_only: mask & 16 != 0,
                };
                check(News(args), count, false, false, None);
            }
        }
    }
}

#[test]
fn shorthand_preserves_original_os_arguments() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let mut inputs: Vec<OsString> = [
        "check",
        "transport",
        "whoami",
        "query-ids",
        "tweet",
        "reply",
        "unbookmark",
        "follow",
        "unfollow",
        "likes",
        "following",
        "followers",
        "about",
        "bookmarks",
        "lists",
        "list-timeline",
        "news",
        "trending",
        "home",
        "read",
        "replies",
        "thread",
        "search",
        "mentions",
        "user-tweets",
        "help",
        "123",
        "--",
        "-",
        "--foo",
        "--media",
        "--timeout=4",
        "--chrome-profile-dir",
        "-f",
        "-x=5",
        "",
        "é",
        "url",
        "https://example.invalid/path/to/post/123",
        "--this-is-a-very-long-option-for-a-test",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    inputs.push(OsString::from_vec(vec![0xff]));
    let mut cases = 0;
    let mut check = |args: Vec<OsString>| {
        assert_eq!(
            old::normalize_args(args.clone()).unwrap(),
            new::normalize_args(args.clone()).unwrap(),
            "{args:?}"
        );
        cases += 1;
    };
    check(Vec::new());
    for option in [
        "--credentials-fd",
        "--chrome-profile",
        "--chrome-profile-dir",
        "--firefox-profile",
        "--cookie-timeout",
        "--cookie-source",
        "--media",
        "--alt",
        "--timeout",
        "--quote-depth",
        "--json",
        "--",
        "-",
        "-v",
        "--timeout=3",
    ] {
        check(vec!["bird".into(), option.into()]);
        for a in &inputs {
            check(vec!["bird".into(), a.clone()]);
            for b in &inputs {
                check(vec![
                    "bird".into(),
                    option.into(),
                    a.clone(),
                    b.clone(),
                    "tail".into(),
                ]);
            }
        }
    }
    println!("{cases} argument comparisons");
}

#[test]
fn read_switches_and_diagnostics_match_portable() {
    use clap::Parser;
    let large = "ø".repeat(4096);
    let mut cases = vec![
        "likes --all --cursor hidden --json-full",
        "search hidden --cursor hidden --max-pages 23 --json",
        "following --user hidden --all --cursor hidden",
        "followers --user hidden --cursor hidden --max-pages 1",
        "about @name",
        "about @@☀",
        "about @",
        "bookmarks --author-chain --author-only --include-ancestor-branches --folder-id 12345",
        "bookmarks --author-chain --full-chain-only --folder-id bad",
        "lists --count 0",
        "list-timeline bad --max-pages 0",
        "list-timeline 12345",
        "trending --trending-only --for-you --with-tweets --tweets-per-item 18446744073709551615",
        "news --sports --ai-only",
        "home --following --json-full",
        "home",
        "read 1288",
        "read x.com/u/status/701",
        "thread 123 --max-pages 1 --json",
        "replies 345 --all --cursor hidden",
        "mentions",
        "mentions --user @foo",
        "mentions --user @bad!",
        "user-tweets @ok --count 21",
        "user-tweets @bad!",
        "likes --cursor= --max-pages 18446744073709551615",
        "bookmarks --folder-id=",
        "news -n 0",
        "lists",
        "bookmarks --folder-id https://x.com/i/bookmarks/12345?ignored",
        "following --all",
        "followers",
        "search hidden",
        "likes --max-pages 0",
    ];
    let long = format!("user-tweets {large}");
    cases.push(&long);
    for row in cases {
        let parsed = super::Cli::try_parse_from(
            ["bird", "--chrome-profile", "hidden"]
                .into_iter()
                .chain(row.split_whitespace()),
        )
        .unwrap();
        let bytes = serde_json::to_vec(&parsed.command).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("hidden"));
        let a = old::command(&bytes).unwrap();
        let b = new::command(&bytes).unwrap_or_else(|e| panic!("{row}: {e:?}"));
        assert_eq!(a.plan.issue, b.plan.issue, "{row}");
        if a.plan.issue.is_empty() {
            assert_eq!(a, b, "{row}");
        }
    }
    for name in [
        "tweet",
        "reply",
        "check",
        "whoami",
        "query-ids",
        "transport",
        "unbookmark",
        "follow",
        "unfollow",
    ] {
        let mut args = vec!["bird", name];
        if matches!(
            name,
            "tweet" | "reply" | "unbookmark" | "follow" | "unfollow"
        ) {
            args.push("hidden");
        }
        if name == "reply" {
            args.push("hidden");
        }
        assert!(
            serde_json::to_vec(&super::Cli::try_parse_from(args).unwrap().command).is_err(),
            "{name}"
        );
    }
}

#[test]
fn status_panels_match_for_redacted_input_and_irregular_snapshots() {
    let user = bird_core::CurrentUser {
        id: "42\u{7}".into(),
        username: "a\tb".into(),
        name: "É 中文 \x1b[4m".into(),
    };
    assert_eq!(
        new::identity_text(&user, "fixture"),
        old::identity_text(&user, "fixture")
    );
    for valid in [true, false] {
        let info = bird_core::TransportInfo {
            backend: "test",
            mode: "test",
            platform: "darwin",
            profile: valid.then(|| "🪴".into()),
            profile_source: valid.then_some("profile"),
            scope: "https",
            valid,
            error: (!valid).then(|| "no\x1b[5m".into()),
        };
        assert_eq!(new::transport_text(&info), old::transport_text(&info));
        for second in [true, false] {
            for notes in [vec![], vec!["[REDACTED]".to_owned(), "warning".to_owned()]] {
                let source = valid.then_some("unit\x01 test");
                assert_eq!(
                    new::check_text(valid, second, source, &notes),
                    old::check_text(valid, second, source, &notes)
                );
            }
        }
        for fresh in [Some(false), Some(true), None] {
            for features in [
                json!(null),
                json!({}),
                json!({"global":[1,2],"sets":"x"}),
                json!({"global":{"g":1},"sets":{"a":1,"b":{"x":true,"y":false},"c":["one"]}}),
            ] {
                let mut snapshot:bird_core::QueryIdSnapshot=serde_json::from_value(json!({
                    "cached":valid,"cachePath":"fixture/cache","featuresPath":"features","ids":{"a":"b"},"features":features,"isFresh":fresh,"fetchedAt":fresh.map(|_| "2024-01-01")
                })).unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::ffi::OsStringExt;
                    snapshot.cache_path = std::ffi::OsString::from_vec(vec![0xff, b'c']).into();
                }
                assert_eq!(new::query_text(&snapshot), old::query_text(&snapshot));
            }
        }
    }
}

#[test]
fn result_text_matches_the_portable_formatter_without_dispatch() {
    use super::Receipt::*;
    for action in [Tweet, Reply, Unbookmark, Follow, Unfollow] {
        for id in ["", "00123", "@one", "ユーザー", "a\u{1b}b\r\u{9b}c"] {
            assert_eq!(new::receipt(action, id), old::receipt(action, id));
        }
    }
    let mut row = node(1, None, "test");
    for counts in [
        [None; 3],
        [Some(15), Some(2), None],
        [Some(u64::MAX), None, Some(123)],
    ] {
        [row.like_count, row.retweet_count, row.reply_count] = counts;
        assert_eq!(new::format_stats_line(&row), old::format_stats_line(&row));
    }
}
