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
    for (label, mut times) in ["portable chain", "dune chain", "portable text", "dune text"]
        .into_iter()
        .zip(samples)
    {
        times.sort_unstable();
        println!("{label} 1000 posts median {} ns", times[4]);
    }
}
