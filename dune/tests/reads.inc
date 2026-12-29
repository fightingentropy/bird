mod fixture {
    use super::*;
    use serde_json::{Value, json};
    use std::cell::RefCell;
    #[derive(Default)]
    struct Script {
        codes: [usize; 3],
        calls: usize,
        fresh: bool,
        discover: u8,
        trace: Vec<(String, String, Vec<u8>)>,
        samples: Vec<(u32, Vec<u8>)>,
    }
    thread_local! {static CASE:RefCell<Script>=RefCell::new(Script::default());}
    pub fn start(codes: [usize; 3], discover: u8) {
        CASE.with_borrow_mut(|s| {
            s.codes = codes;
            s.discover = discover;
            s.calls = 0;
            s.fresh = false;
            s.trace.clear();
            if s.samples.is_empty() {
                s.samples = samples()
            }
        })
    }
    pub fn trace() -> Vec<(String, String, Vec<u8>)> {
        CASE.with_borrow_mut(|s| std::mem::take(&mut s.trace))
    }
    pub fn id() -> String {
        CASE.with_borrow(|s| if s.fresh { "updated" } else { "initial" })
            .into()
    }
    pub fn refresh(required: bool) -> anyhow::Result<QueryIdSnapshot> {
        let discover = CASE.with_borrow_mut(|s| {
            s.trace
                .push(("refresh".into(), required.to_string(), Vec::new()));
            s.fresh = s.discover == 0;
            s.discover
        });
        if discover == 1 {
            anyhow::bail!("fixture refresh failed")
        }
        let mut answer = RuntimeQueryIdStore::default().snapshot();
        answer.ids.clear();
        if discover == 0 {
            answer.ids.insert("Bookmarks".into(), id());
        }
        Ok(answer)
    }
    pub fn response(
        method: &str,
        url: &str,
        body: Option<Vec<u8>>,
    ) -> anyhow::Result<HttpResponse> {
        CASE.with_borrow_mut(|s| {
            s.trace
                .push((method.into(), url.into(), body.unwrap_or_default()));
            assert!(s.calls < 30, "runaway read");
            let code = s.codes[s.calls.min(2)];
            s.calls += 1;
            let (status, bytes) = &s.samples[code];
            if *status == 0 {
                anyhow::bail!("offline")
            }
            Ok(HttpResponse {
                status: *status,
                body: bytes.clone(),
                ..Default::default()
            })
        })
    }
    fn page(cursor: Option<&str>, row: bool, warning: bool) -> Value {
        let mut entries = Vec::new();
        if let Some(cursor) = cursor {
            entries.push(json!({"content":{"cursorType":"Bottom","value":cursor}}))
        }
        if row {
            let post = json!({"rest_id":"98","legacy":{"full_text":"Test","conversation_id_str":"98"},"core":{"user_results":{"result":{"rest_id":"3","legacy":{"screen_name":"test","name":"Tester"}}}}});
            entries.push(json!({"entryId":"tweet-98","content":{"itemContent":{"tweet_results":{"result":post}}}}));
        }
        let stream = json!({"instructions":[{"entries": entries}]});
        let mut root = json!({"data":{
            "user":{"result":{"timeline":{"timeline":stream}}},
            "user_result_by_screen_name":{"result":{"about_profile":{"location_accurate":false,"source":"iOS","account_based_in":"☀"}}},
            "home":{"home_timeline_urt":stream},
            "list":{"tweets_timeline":{"timeline":stream}},
            "bookmark_timeline_v2":{"timeline":stream},
            "bookmark_collection_timeline":{"timeline":stream},
            "search_by_raw_query":{"search_timeline":{"timeline":stream}},
            "threaded_conversation_with_injections_v2":stream
        }});
        if warning {
            root["errors"] = json!([{"message":"Query: Unspecified","code":18}])
        }
        root
    }
    fn samples() -> Vec<(u32, Vec<u8>)> {
        let mut v = vec![
            (200, page(None, true, false).to_string().into_bytes()),
            (404, b"ignored".to_vec()),
            (0, vec![]),
            (401, b"denied".to_vec()),
            (400, b"rawQuery".to_vec()),
            (400, b"Query: Unspecified".to_vec()),
            (400, b"GRAPHQL_VALIDATION_FAILED".to_vec()),
            (200, b"{".to_vec()),
            (403, "☀".repeat(210).into_bytes()),
        ];
        for value in [
            json!({}),
            json!({"errors":[]}),
            page(None, false, false),
            page(Some("resume"), false, false),
            page(Some("advanced"), false, false),
            page(None, true, true),
            json!({"data":{"tweetResult":{"result":null}},"errors":[{"message":"bad"}]}),
            json!({"data":{"bookmark_timeline_v2":{"timeline":{"instructions":{}}}}}),
            json!({"data":{"threaded_conversation_with_injections_v2":{"instructions":null}},"errors":[]}),
        ] {
            v.push((200, value.to_string().into_bytes()));
        }
        for m in [
            "Query: Unspecified",
            "query: unspecified",
            "must be defined",
            "rawQuery",
            "GRAPHQL_VALIDATION_FAILED",
            "Variable \"$count\"",
            "Variable \"$cursor\"",
            "ordinary",
        ] {
            v.push((
                200,
                json!({"errors":[{"message":m,"code":-1},{"unknown":true},{"message":"more"}]})
                    .to_string()
                    .into_bytes(),
            ))
        }
        assert_eq!(v.len(), 26);
        v
    }
}

fn options() -> TwitterClientOptions {
    TwitterClientOptions {
        cookies: TwitterCookies {
            auth_token: Some("fixture".into()),
            ct0: Some("fixture".into()),
            ..Default::default()
        },
        user_agent: Some("fixture".into()),
        timeout: None,
        quote_depth: None,
    }
}
fn encode<T: serde::Serialize>(r: anyhow::Result<T>) -> String {
    match r {
        Ok(v) => serde_json::to_string(&v).unwrap(),
        Err(e) => format!("error {e:#}"),
    }
}
macro_rules! run {
    ($c:expr,$n:expr,$resume:expr) => {{
        let cursor = $resume.then(|| String::from("resume"));
        let q = "quo\"te & %/\n中文";
        match $n {
            0 => encode($c.get_bookmarks(3, true, cursor, Some(2))),
            1 => encode($c.get_bookmark_folder_timeline(q, 4, true, cursor, Some(2))),
            2 => encode($c.get_likes(4, true, cursor, Some(2))),
            3 => encode($c.get_list_timeline(q, 4, true, cursor, Some(2))),
            4 => encode($c.get_owned_lists(18)),
            5 => encode($c.get_following(q, 4, cursor, Some(2))),
            6 => encode($c.get_followers(q, 4, cursor, Some(2))),
            7 => encode($c.get_user_about_account("@name")),
            8 => encode($c.get_home_timeline(3, true)),
            9 => encode($c.get_home_latest_timeline(3, false)),
            10 => encode($c.search(q, 4, true, cursor, Some(2))),
            11 => encode($c.get_tweet("98", false)),
            12 => encode($c.get_replies("98", true, cursor, Some(2), std::time::Duration::ZERO)),
            13 => encode($c.get_thread("98", true, cursor, Some(2), std::time::Duration::ZERO)),
            14 => {
                encode($c.get_user_tweets(q, 3, false, cursor, Some(2), std::time::Duration::ZERO))
            }
            15 => encode($c.get_news(2, false, false, 0, false, Some(vec!["news".into()]))),
            _ => unreachable!(),
        }
    }};
}

fn main() {
    let a = prior::TwitterClient::new(options()).unwrap();
    let b = TwitterClient::new(options()).unwrap();
    // The old SearchTimeline client reused its initial POST body across
    // retries. Check both the fallback and the corrected body explicitly.
    fixture::start([1, 0, 0], 0);
    let result = run!(b, 10, false);
    assert!(!result.starts_with("error"), "{result}");
    let trace = fixture::trace();
    let posts: Vec<_> = trace.iter().filter(|t| t.0 == "POST").collect();
    assert_eq!(posts.len(), 2);
    assert_ne!(posts[0].1, posts[1].1);
    for (_, url, body) in posts {
        let json: serde_json::Value = serde_json::from_slice(body).unwrap();
        let id = json["queryId"].as_str().unwrap();
        assert!(url.contains(&format!("/{id}/SearchTimeline?")));
    }
    let mut n = 0;
    for op in 0..16 {
        for resume in [false, true] {
            for x in 0..26 {
                for y in 0..26 {
                    for (codes, discovery) in [([x, y, y], 0), ([x, y, 0], ((x + y) % 3) as u8)] {
                        fixture::start(codes, discovery);
                        let before = run!(a, op, resume);
                        let mut orig = fixture::trace();
                        // Correct only the historical stale query ID. Preserve
                        // original JSON bytes, URL, method and feature order.
                        if op == 10 {
                            for (method, url, body) in &mut orig {
                                if method == "POST" {
                                    let base = url.split_once("/SearchTimeline?").unwrap().0;
                                    let id = base.rsplit('/').next().unwrap();
                                    let template = std::str::from_utf8(body).unwrap();
                                    *body = template
                                        .replace(
                                            r#""queryId":"initial""#,
                                            &format!(r#""queryId":"{id}""#),
                                        )
                                        .into_bytes();
                                }
                            }
                        }
                        fixture::start(codes, discovery);
                        let after = run!(b, op, resume);
                        let actual = fixture::trace();
                        assert_eq!(
                            before, after,
                            "op {op} resume {resume} sequence {codes:?} discovery {discovery}"
                        );
                        assert!(
                            orig == actual,
                            "request differs for {op} {resume} {codes:?} discovery {discovery}, lengths {} / {}, first difference {:?}",
                            orig.len(),
                            actual.len(),
                            orig.iter().zip(&actual).position(|(i, j)| i != j)
                        );
                        n += 1;
                    }
                }
            }
        }
    }
    println!(
        "PASS {n} read scenarios across 16 public entry points against 2a69c02, including requests (corrected search retry IDs), ordering, responses and errors"
    );
    for (name, codes) in [
        ("success", [0, 0, 0]),
        ("missing then success", [1, 0, 0]),
        ("errors", [25, 25, 25]),
    ] {
        let mut samples = [Vec::new(), Vec::new()];
        for r in 0..12 {
            for v in [r % 2, 1 - r % 2] {
                let start = std::time::Instant::now();
                for _ in 0..45 {
                    for op in 0..16 {
                        fixture::start(codes, 0);
                        std::hint::black_box(if v == 0 {
                            run!(a, op, false)
                        } else {
                            run!(b, op, false)
                        });
                    }
                }
                let ns = start.elapsed().as_nanos() / 720;
                if r > 0 {
                    samples[v].push(ns)
                }
            }
        }
        for x in &mut samples {
            x.sort_unstable()
        }
        println!(
            "{} ns/read (720 calls x 11 pairs): {} -> {} {:?}",
            name, samples[0][5], samples[1][5], samples
        );
    }
}
