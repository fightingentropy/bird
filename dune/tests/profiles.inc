#![recursion_limit = "256"]
#[allow(dead_code)]
mod features;
#[allow(dead_code)]
mod fs_util;
use bird_core as current;
use serde_json::{Value, json};
use std::{fs, hint::black_box, time::Instant};

type Profile = fn() -> Value;
macro_rules! profiles {
    ($($operation:ident),+) => {
        [$( (stringify!($operation), features::$operation as Profile, current::$operation as Profile), )+]
    }
}

fn time(f: Profile, calls: u32) -> u128 {
    let start = Instant::now();
    for _ in 0..calls {
        black_box(f());
    }
    start.elapsed().as_nanos() / calls as u128
}

fn timed(name: &str, a: Profile, b: Profile) {
    let mut samples = [vec![], vec![]];
    for i in 0..12 {
        for j in [i % 2, 1 - i % 2] {
            let t = time([a, b][j], 200);
            if i > 0 {
                samples[j].push(t)
            }
        }
    }
    for row in &mut samples {
        row.sort_unstable()
    }
    println!(
        "{name} (ns) original {} current {}",
        samples[0][5], samples[1][5]
    );
}

fn main() {
    let path = current::features_path();
    assert_eq!(path, features::features_path());
    assert_eq!(
        path.parent(),
        Some(std::env::current_dir().unwrap().as_path())
    );
    let functions = profiles!(
        build_article_field_toggles,
        build_bookmarks_features,
        build_explore_features,
        build_following_features,
        build_home_timeline_features,
        build_likes_features,
        build_lists_features,
        build_search_features,
        build_tweet_create_features,
        build_article_features,
        build_tweet_detail_features,
        build_user_tweets_features,
        features_snapshot
    );
    let bench = std::env::args().nth(1).as_deref() == Some("bench");
    if bench {
        // Alternate versions and replace the file outside the timer. Each
        // sample changes an override, invalidating the whole profile cache.
        let mut samples = [vec![], vec![]];
        for n in 0..52 {
            let flags = json!({"global":{"enabled":n%2==1}});
            fs::write(&path, flags.to_string()).unwrap();
            for j in [n % 2, 1 - n % 2] {
                let start = Instant::now();
                for (_, a, b) in functions {
                    black_box([a, b][j]());
                }
                if n > 0 {
                    samples[j].push(start.elapsed().as_nanos());
                }
            }
        }
        for row in &mut samples {
            row.sort_unstable()
        }
        println!(
            "changed file, all 13 (ns) original {} current {}",
            samples[0][25], samples[1][25]
        );
        fs::remove_file(&path).unwrap();
    }
    let mut tests = 0;
    let mut check = || {
        for (name, a, b) in functions {
            let previous = a();
            let new = b();
            assert_eq!(previous, new, "{name}");
            assert_eq!(previous.to_string(), new.to_string(), "{name}");
            tests += 1;
        }
    };
    check();
    if bench {
        timed(
            "no file, home",
            features::build_home_timeline_features,
            current::build_home_timeline_features,
        );
    }
    for invalid in [
        b"".as_slice(),
        b"\xff",
        b"{",
        br#"{"global":{"x":5}}"#,
        br#"{"sets":[]}"#,
    ] {
        fs::write(&path, invalid).unwrap();
        check();
    }
    for n in 0..32 {
        let flags = json!({
            "global":{"post_ctas_fetch_enabled":n&1!=0,"new":n&2!=0,"responsive_web_grok_annotations_enabled":n&4!=0},
            "sets":{"search":{"interactive_text_enabled":n&1!=0,"x":true},
                "homeTimeline":{"x":n&2!=0},"likes":{"x":n&4!=0},
                "article":{"responsive_web_twitter_article_plain_text_enabled":false},
                "tweetDetail":{"responsive_web_twitter_article_plain_text_enabled":n&8!=0},
                "bookmarks":{"unlisted":true,"responsive_web_grok_annotations_enabled":n&16!=0},
                "unknown":{"a\u{0000}b":false,"🥁":true}}
        });
        fs::write(&path, flags.to_string()).unwrap();
        check();
    }
    if bench {
        timed(
            "with overrides, bookmarks",
            features::build_bookmarks_features,
            current::build_bookmarks_features,
        );
    }
    fs::write(
        &path,
        json!({"global":{"長".repeat(3000):true}}).to_string(),
    )
    .unwrap();
    check();
    let raw = fs::read(&path).unwrap();
    let reference = features::refresh_features_cache().unwrap();
    let saved = fs::read(&path).unwrap();
    fs::write(&path, raw).unwrap();
    assert_eq!(reference, current::refresh_features_cache().unwrap());
    assert_eq!(saved, fs::read(&path).unwrap());
    check();
    fs::remove_file(&path).unwrap();
    check();
    println!("{tests} profile outputs and atomic refresh matched");
}
