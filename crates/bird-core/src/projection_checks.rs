use super::borrowed::posts;
use super::*;
use serde::Serialize;
use serde_json::json;
use std::hint::black_box;
use std::time::Instant;

fn user(i: usize) -> Value {
    let mut value = json!({"__typename":"User","rest_id":i.to_string(),
        "core":{"screen_name":"   core  ","name":"Θ","created_at":"date"},
        "legacy":{"screen_name":"\u{2003}alex\u{00a0}","description":"","name":"  Δ β ",
        "followers_count":u64::MAX,"friends_count":42,"profile_image_url_https":"\t  "},
        "avatar":{"image_url":"local-🪐"},"is_blue_verified":false});
    if i.is_multiple_of(3) {
        value["legacy"]["screen_name"] = json!("\u{b}");
    }
    if i.is_multiple_of(5) {
        value["legacy"]["name"] = Value::Null;
    }
    if i.is_multiple_of(7) {
        value["legacy"]["friends_count"] = json!(-1);
    }
    if i.is_multiple_of(11) {
        value["legacy"]["followers_count"] = json!(1.0);
    }
    value
}

fn post(i: usize) -> Value {
    let mut value = json!({"rest_id":i.to_string(),"core":{"user_results":{"result":user(i)}},
        "legacy":{"full_text":"\u{00a0}hello\u{2009}","created_at":"",
        "favorite_count":0,"reply_count":2,"retweet_count":u64::MAX,
        "in_reply_to_status_id_str":"parent","conversation_id_str":""}});
    match i % 6 {
        0 => {
            value["article"] = json!({"article_results":{"result":{"title":" 📓 ","preview_text":" abstract ",
        "body":[{"text":" x "},{"title":"📓"},{"text":"y"},{"text":"x"}]}},"text":"trailer"})
        }
        1 => {
            value["note_tweet"] = json!({"note_tweet_results":{"result":{"text":" \u{b}","rich_text":{"text":" hi\u{2000}"}}}})
        }
        2 => {
            value["legacy"]["entities"] = json!({"media":[null,{"type":"video","media_url_https":"test",
            "sizes":{"medium":{"w":20,"h":10},"small":null},"video_info":{"duration_millis":800,
            "variants":[{"content_type":"video/mp4","bitrate":15,"url":"first"},
            {"content_type":"other","bitrate":48},{"content_type":"video/mp4","bitrate":15,"url":"last"}]}},
            {"type":"photo","media_url_https":"","sizes":{"large":null,"medium":{"w":2}}}]})
        }
        3 => {
            value["article"] =
                json!({"title":" heading ","plain_text":" Heading with \"quotes\" and\nlines "})
        }
        4 => value["legacy"]["reply_count"] = json!("7"),
        _ => {}
    }
    value
}

fn item(v: Value) -> Value {
    json!({"itemContent":{"tweet_results":{"result":v}}})
}
fn page(n: usize) -> Vec<Value> {
    let mut entries = Vec::new();
    for i in 0..n {
        let p = post(i);
        let mut p = if i % 2 == 0 { json!({"tweet":p}) } else { p };
        if i % 7 == 0 {
            p = json!({"tweet":{"rest_id":i.to_string()}});
        }
        let v = item(p);
        let content = match i % 5 {
            0 => v,
            1 => json!({"item":v}),
            2 => json!({"items":[{"item":v},{"content":v}]}),
            3 => json!({"items":[v]}),
            _ => json!({"items":[{"content":v}]}),
        };
        entries.push(json!({"content":content}));
    }
    entries.push(json!({"content":item(post(0))}));
    vec![Value::Null, json!({"entries":entries})]
}

fn equal(a: impl Serialize, b: impl Serialize) {
    assert_eq!(
        serde_json::to_value(a).expect("candidate"),
        serde_json::to_value(b).expect("reference")
    );
}

#[test]
fn wrapped_records_quotes_and_raw_match() {
    for i in 0..60 {
        let mut outer = post(i);
        let mut quoted = post(i + 1);
        quoted["quoted_status_result"] = json!({"result":post(i+2)});
        outer["quoted_status_result"] = json!({"result":{"tweet":quoted}});
        if i % 7 == 0 {
            outer["legacy"]["full_text"] = json!(" \n ");
        }
        if i % 13 == 0 {
            outer["core"] = Value::Null;
        }
        for depth in [0, 1, 2, usize::MAX] {
            for raw in [false, true] {
                let expected = portable::map_tweet_result(&outer, depth, raw);
                let actual = posts(SINGLE, std::slice::from_ref(&outer), depth, raw)
                    .expect("single result did not use the Blood codec");
                equal(actual, expected.into_iter().collect::<Vec<_>>());
            }
        }
    }
}
#[test]
fn entries_match_without_fallback() {
    for n in [0, 1, 6, 17, 79, 1000] {
        let rows = page(n);
        for raw in [false, true] {
            equal(
                posts(TIMELINE, &rows, 3, raw).expect("timeline codec"),
                portable::parse_tweets_from_instructions(Some(&rows), 3, raw),
            );
        }
    }
}
#[test]
fn accounts_and_lists_match_without_fallback() {
    let entries:Vec<_>=(0..425).map(|i| {
        let mut u=user(i%257);
        if i%7==0 {u["__typename"]=json!("Blocked");}
        let view=if i%2==0 {json!({"__typename":"UserWithVisibilityResults","user":u})} else {u.clone()};
        json!({"content":{"itemContent":{"user_results":{"result":view},"list":{
            "id_str":(i%256).to_string(),"name":" l ","member_count":i,"mode":if i%3==0{"PriVaTe"}else{"PUBLIC"},
            "subscriber_count":u64::MAX,"user_results":{"result":u}}}}})
    }).collect();
    let rows = vec![json!({"entries":entries})];
    equal(
        user_page(Some(&rows)).expect("person codec").users,
        portable::parse_users_from_instructions(Some(&rows)),
    );
    equal(
        parse_lists_from_instructions(Some(&rows)).expect("list codec"),
        portable::parse_lists_from_instructions(Some(&rows)),
    );
}

#[test]
fn parallel_parser_matches() {
    std::thread::scope(|scope| {
        for i in 0..8 {
            scope.spawn(move || {
                let rows = page(16 + i);
                for j in 0..16 {
                    let raw = j % 3 == 0;
                    equal(
                        posts(TIMELINE, &rows, 0, raw).expect("concurrent codec"),
                        portable::parse_tweets_from_instructions(Some(&rows), 0, raw),
                    );
                }
            });
        }
    })
}

#[test]
fn oversized_fields_and_bad_variants() {
    let mut v = post(2);
    v["rest_id"] = json!("🪐".repeat(1300));
    v["article"] =
        json!({"article_results":{"result":{"title":"article","plain_text":"🧭".repeat(2300)}}});
    let first = &mut v["legacy"]["entities"]["media"][1];
    first["video_info"]["variants"][2]["url"] = Value::Null;
    first["sizes"]["large"] = json!({});
    let expected = portable::map_tweet_result(&v, 0, true);
    equal(
        posts(SINGLE, std::slice::from_ref(&v), 0, true)
            .expect("large fields")
            .pop(),
        expected,
    );
    v["legacy"]["extended_entities"] = json!({"media":null});
    equal(
        posts(SINGLE, std::slice::from_ref(&v), 1, false)
            .expect("null fields")
            .pop(),
        portable::map_tweet_result(&v, 1, false),
    );
}

#[test]
fn unusual_article_depth_uses_the_same_borrowed_reader() {
    let mut nested = json!({"text":"survives"});
    for _ in 0..142 {
        nested = Value::Array(vec![nested]);
    }
    let mut v = post(1);
    v["article"] = nested;
    let rows = vec![
        json!({"entries":[{"content":item(post(0))},{"content":item(v)},{"content":item(post(2))}]}),
    ];
    assert!(posts(TIMELINE, &rows, 0, false).is_some());
    equal(
        parse_tweets_from_instructions(Some(&rows), 0, false).unwrap(),
        portable::parse_tweets_from_instructions(Some(&rows), 0, false),
    );
    let valid = page(5);
    assert!(posts(TIMELINE, &valid, 1, true).is_some());
}

#[test]
#[ignore = "release measurement"]
fn benchmark_page() {
    let entries:Vec<_>=(0..40).map(|i| {
        let v=json!({"rest_id":i.to_string(),"core":{"user_results":{"result":{"rest_id":"1592","legacy":{"screen_name":"alex","name":"Alex R."}}}},
        "legacy":{"full_text":"A single short message","created_at":"Tue Dec 29 08:00:00 +0000 2026",
        "favorite_count":7,"reply_count":2,"retweet_count":3,"conversation_id_str":i.to_string()}});
        json!({"content":item(v)})
    }).collect();
    measure("plain", vec![json!({"entries":entries})]);
    measure("mixed", page(40));
}

fn measure(label: &str, rows: Vec<Value>) {
    let reference = || portable::parse_tweets_from_instructions(Some(black_box(&rows)), 1, false);
    let current = || posts(TIMELINE, black_box(&rows), 1, false).expect("timeline codec");
    compare_times(label, &reference, &current);
}

fn compare_times<T: Serialize>(
    label: &str,
    reference: &dyn Fn() -> Vec<T>,
    current: &dyn Fn() -> Vec<T>,
) {
    equal(reference(), current());
    let mut median = [Vec::new(), Vec::new()];
    let operations = [reference, current];
    for round in 0..12 {
        for j in 0..2 {
            let k = (j + round) % 2;
            let start = Instant::now();
            for _ in 0..100 {
                black_box(operations[k]());
            }
            if round > 0 {
                median[k].push(start.elapsed().as_nanos() / 100);
            }
        }
    }
    for m in &mut median {
        m.sort_unstable();
    }
    println!(
        "40 {label} entries in ns Rust {} Blood {}",
        median[0][5], median[1][5]
    );
}

#[test]
fn direct_and_wrapped_results_and_cursors_match() {
    for depth in [None, Some(0), Some(12), Some(usize::MAX)] {
        assert_eq!(
            normalize_quote_depth(depth),
            portable::normalize_quote_depth(depth)
        );
    }
    let mut entries = vec![
        Value::Null,
        json!({"content":{"cursorType":"Bottom","value":""}}),
    ];
    for i in 0..96 {
        let id = if i == 0 {
            String::new()
        } else {
            format!("{i}-🧭\0")
        };
        let value = json!({"rest_id":id,"marker":i});
        let result = if i % 2 == 1 {
            json!({"tweet":value})
        } else {
            value
        };
        entries.push(json!({"content":{"itemContent":{"tweet_results":{"result":result}}}}));
    }
    entries.extend([
        json!({"content":{"cursorType":"Bottom","value":"  "}}),
        json!({"content":{"cursorType":"Bottom","value":"second"}}),
        json!({"content":{"cursorType":"","value":"zero"}}),
    ]);
    let data = [json!({"entries":null}), json!({"entries":entries})];
    let rows = Some(data.as_slice());
    for i in 0..110 {
        let id = if i == 0 {
            String::new()
        } else {
            format!("{i}-🧭\0")
        };
        assert_eq!(
            find_tweet_in_instructions(rows, &id).unwrap(),
            portable::find_tweet_in_instructions(rows, &id)
        );
    }
    for key in ["Bottom", "Top", "", "absent"] {
        assert_eq!(
            extract_cursor_from_instructions(rows, key).unwrap(),
            portable::extract_cursor_from_instructions(rows, key)
        );
    }
}
#[test]
fn article_order_and_large_object_and_array_fanout() {
    let mut v = post(7);
    let fragments:Vec<_>=(0..280).map(|n|json!({"ignored":"ignore","text":format!("\u{b}piece {n}\u{b}"),"a":{"title":"subtitle"}})).collect();
    v["article"] = json!({"article_results":{"result":{"title":" Title ","body":{"blocks":fragments},"preview_text":" Preview "}},"extra":{"text":"tail"}});
    let expected = portable::map_tweet_result(&v, 0, true).unwrap();
    let actual = map_tweet_result(&v, 0, true).unwrap().unwrap();
    assert!(actual.text.ends_with("tail"));
    equal(actual, expected);
}

fn story_page(seed: usize, n: usize) -> Value {
    let mut entries = Vec::new();
    for i in 0..n {
        let c = i + seed;
        let context = [
            "AI · 3.55K posts · 2 hours ago",
            "2h ago · News · 0 posts",
            "News · World · 2.51m posts · 3B posts · 2 days ago",
            "·· News\u{b}·  .25K POSTS · 1 day ago · 1 hour ago",
            "\u{3000}Trending\u{a0}· Новости · 2.56K posts",
            "News",
            "   · · \u{a0} · … · 215POST · 0.5 posts",
            "Some hours ago · 3..5k posts",
            "",
            "News · 999999999999999999999999B posts",
            "News · 00.5K Posts · ٢ posts",
        ][c % 11];
        let headline = match c % 9 {
            0 => json!(""),
            1 => json!(u64::MAX - i as u64),
            2 => Value::Null,
            3 => json!(format!("Unicode\u{b}東京\u{2003}three four {i}")),
            4 => json!(format!("four words only {i}")),
            5 => json!(false),
            6 => json!("duplicate"),
            _ => json!(format!("A sample of news {i}")),
        };
        let mut story = json!({
            "name":headline,"title":format!("alternate {i}"),
            "social_context":{"text":context},"is_ai_trend":c.is_multiple_of(7),
            "trend_metadata":{"meta_description":"1.5M posts","domain_context":"test"},
            "description":u64::MAX,
        });
        match c % 8 {
            1 => story["trend_url"] = json!({"url":""}),
            2 => story["trend_metadata"]["url"] = json!({"url":42}),
            3 => story["trend_metadata"]["domain_context"] = json!(""),
            4 => story["trend_metadata"] = Value::Null,
            5 => story["description"] = json!({"absent":true}),
            6 => story["social_context"] = Value::Null,
            _ => {}
        }
        let content = match c % 4 {
            0 => json!({"itemContent":story}),
            1 => json!({"items":[{"item":{"itemContent":story}},null]}),
            2 => json!({"items":[{"itemContent":story}]}),
            _ => json!({"items":[{},{"itemContent":story}],"itemContent":story}),
        };
        entries.push(json!({"entryId":(!c.is_multiple_of(5)).then(||format!("record-{i}")),"content":content}));
    }
    json!({"instructions":[{"entries":entries}]})
}

#[test]
fn news_items_match_portable_including_empty_fields_and_repeated_headlines() {
    let nested = json!({"content":{"itemContent":{"title":"duplicate"},
        "items":[{"itemContent":{"title":"duplicate","is_ai_trend":true}},
                 {"item":{"itemContent":{"title":"other","is_ai_trend":true}}}]}});
    let large = json!({"content":{"itemContent":{"title":"東京".repeat(1567),
        "social_context":{"text":format!("{} · 3 hours ago","💡".repeat(1000))}}}});
    let mut tables = vec![
        json!({}),
        Value::Null,
        json!({"instructions":[
        {"entries":[],"entry":large},{"entries":false,"entry":nested},{"entry":large}]}),
    ];
    tables.extend((0..21).map(|seed| story_page(seed, 24)));
    for row in &tables {
        for max in [0, 1, 4, 10, usize::MAX] {
            for (filter, raw) in [(false, false), (true, false), (false, true), (true, true)] {
                let old = portable_news::parse_news_items_from_timeline(
                    Some(row),
                    "東京",
                    max,
                    filter,
                    raw,
                );
                let new = news(Some(row), "東京", max, filter, raw).unwrap();
                equal(old, new);
            }
        }
    }
}

#[test]
#[ignore = "paired synthetic page measurement"]
fn benchmark_news() {
    let rows = story_page(1, 40);
    compare_times(
        "news",
        &|| {
            portable_news::parse_news_items_from_timeline(
                Some(black_box(&rows)),
                "test",
                40,
                false,
                false,
            )
        },
        &|| news(Some(black_box(&rows)), "test", 40, false, false).unwrap(),
    );
}

#[test]
fn flat_user_response_preserves_duplicates_numeric_fields_and_exact_whitespace() {
    let values = [
        Value::Null,
        json!(""),
        json!("0"),
        json!(0),
        json!(u64::MAX),
        json!(-1),
        json!(" user\t"),
        json!("✨"),
        json!({}),
        json!(false),
    ];
    let mut users = Vec::new();
    for (i, login) in values.iter().enumerate() {
        for (j, id) in values.iter().enumerate() {
            let field = |x| &values[(i + j + x) % values.len()];
            users.push(
                json!({"id_str":id,"id":field(2),"name":field(1),"screen_name":login,
                "description":field(0),"profile_image_url_https":field(3),"created_at":field(4),
                "followers_count":field(6),"friends_count":field(5),"verified":field(8)}),
            );
        }
    }
    for cursor in values {
        let data = json!({"users":users,"next_cursor_str":cursor});
        let old = portable::rest_users(&data);
        let new = rest_users(&data).unwrap();
        equal(old.users, new.users);
        assert_eq!(old.next_cursor, new.next_cursor);
    }
}

fn with_cursor(n: usize, position: usize, value: Value) -> Vec<Value> {
    let mut rows = page(n);
    let entries = rows[1]["entries"].as_array_mut().unwrap();
    let mut mixed = item(post(19));
    mixed["user_results"] = json!({"result":user(8)});
    mixed["cursorType"] = json!("Bottom");
    mixed["value"] = value;
    entries.insert(position, json!({"content":mixed}));
    entries.insert(
        0,
        json!({"content":{"cursorType":"Top","value":"wrong-end"}}),
    );
    entries.insert(1, json!({"content":{"cursorType":"Bottom","value":""}}));
    rows.push(json!({"entries":[{"content":{"cursorType":"Bottom","value":"last"}}]}));
    rows
}

#[test]
fn fused_post_and_user_pages_match_both_reference_traversals() {
    let mut pages = vec![vec![], page(5)];
    for i in 0..=10 {
        for value in [
            Value::Null,
            json!(2),
            json!(""),
            json!("0"),
            json!(" "),
            json!("💾".repeat(400)),
        ] {
            pages.push(with_cursor(10, i, value));
        }
    }
    for rows in &pages {
        let input = Some(rows.as_slice());
        let expected = portable::extract_cursor_from_instructions(input, "Bottom");
        let people = user_page(input).unwrap();
        assert_eq!(people.next_cursor, expected);
        equal(people.users, portable::parse_users_from_instructions(input));
        for (depth, raw) in [(0, false), (1, false), (2, true)] {
            let page = tweet_page(input, depth, raw).unwrap();
            assert_eq!(page.next_cursor, expected);
            equal(
                page.tweets,
                portable::parse_tweets_from_instructions(input, depth, raw),
            );
        }
    }
}

#[test]
#[ignore = "time single and separate projection passes"]
fn benchmark_fused_page() {
    for (name, position) in [("first", 0), ("middle", 20), ("last", 40)] {
        let data = with_cursor(40, position, json!("resume"));
        let input = Some(data.as_slice());
        let split = || TweetsPage {
            tweets: parse_tweets_from_instructions(black_box(input), 1, false).unwrap(),
            next_cursor: extract_cursor_from_instructions(black_box(input), "Bottom").unwrap(),
        };
        let fused = || tweet_page(black_box(input), 1, false).unwrap();
        equal(split(), fused());
        let mut times = [Vec::new(), Vec::new()];
        let funcs: [&dyn Fn() -> TweetsPage; 2] = [&split, &fused];
        for round in 0..12 {
            for j in 0..2 {
                let k = (j + round) % 2;
                let start = Instant::now();
                for _ in 0..100 {
                    black_box(funcs[k]());
                }
                if round > 0 {
                    times[k].push(start.elapsed().as_nanos() / 100)
                }
            }
        }
        for v in &mut times {
            v.sort_unstable();
        }
        println!(
            "Bottom cursor {name} in ns split {} joined {}",
            times[0][5], times[1][5]
        );
    }
}
