mod fixture {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Script {
        cases: Vec<(u32, Vec<u8>)>,
        sequence: Vec<usize>,
        calls: usize,
        rejected: bool,
        refreshed: bool,
        trace: Vec<(String, Vec<u8>)>,
    }
    thread_local! {static CASE: RefCell<Script>=RefCell::new(Script::default());}

    pub fn start(codes: &[usize], rejected: bool) {
        CASE.with_borrow_mut(|s| {
            if s.cases.is_empty() {
                s.cases = samples();
            }
            s.sequence.clear();
            s.sequence.extend_from_slice(codes);
            s.calls = 0;
            s.rejected = rejected;
            s.refreshed = false;
            s.trace.clear();
        })
    }
    pub fn trace() -> Vec<(String, Vec<u8>)> {
        CASE.with_borrow_mut(|s| std::mem::take(&mut s.trace))
    }
    pub fn ensure() -> anyhow::Result<()> {
        CASE.with_borrow_mut(|s| {
            s.trace.push(("ensure".into(), vec![]));
            anyhow::ensure!(!s.rejected, "fixture user unavailable");
            Ok(())
        })
    }
    pub fn id() -> String {
        CASE.with_borrow(|s| {
            if s.refreshed && s.sequence.last() == Some(&0) {
                "updated"
            } else {
                "initial"
            }
        })
        .into()
    }
    pub fn refresh(_: bool) -> anyhow::Result<QueryIdSnapshot> {
        CASE.with_borrow_mut(|s| {
            assert!(!s.refreshed, "unexpected second refresh");
            s.trace.push(("refresh".into(), vec![]));
            s.refreshed = true;
        });
        anyhow::ensure!(id() == "updated", "fixture refresh failed");
        Ok(QueryIdSnapshot {
            cached: false,
            cache_path: "fixture".into(),
            fetched_at: None,
            is_fresh: Some(true),
            age_ms: Some(0),
            ids: Default::default(),
            discovery: None,
            features_path: "fixture".into(),
            features: serde_json::Value::Null,
        })
    }
    pub fn delay(wait: std::time::Duration) {
        CASE.with_borrow_mut(|s| s.trace.push((format!("delay {}", wait.as_secs()), vec![])));
    }
    pub fn response(
        method: &str,
        url: &str,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
    ) -> anyhow::Result<HttpResponse> {
        CASE.with_borrow_mut(|s| {
            let fields: Vec<_> = headers
                .into_iter()
                .filter(|(k, _)| {
                    k.eq_ignore_ascii_case("Content-Type") || k.eq_ignore_ascii_case("Referer")
                })
                .collect();
            s.trace.push((
                format!("{method} {url} {fields:?}"),
                body.unwrap_or_default(),
            ));
            assert!(s.calls < 310, "unexpected retry");
            let (status, bytes) = &s.cases[s.sequence[s.calls.min(s.sequence.len() - 1)]];
            s.calls += 1;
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
    pub fn samples() -> Vec<(u32, Vec<u8>)> {
        let complete = json!({
            "data":{"user":{"result":{"rest_id":"77","legacy":{"screen_name":"jo","name":"Naïve"}}},
            "create_tweet":{"tweet_results":{"result":{"rest_id":"88"}}}},
            "id":55,"screen_name":"rest","media_id_string":"77 z&é","name":"rest name"
        });
        let mut cases = vec![
            (200, complete.to_string().into_bytes()),
            (404, b"missing".to_vec()),
            (0, vec![]),
            (200, b"{".to_vec()),
            (401, b"denied".to_vec()),
            (403, "\u{1b}☀\n".repeat(250).into_bytes()),
            (429, b"limited".to_vec()),
            (500, b"unavailable".to_vec()),
            (204, vec![]),
        ];
        for (status, body) in [
            (200, json!({})),
            (200, json!({"errors":[]})),
            (
                200,
                json!({"errors":[{"message":"wrong","code":-2},{"message":"next"}]}),
            ),
            (400, json!({"errors":[{"code":160}]})),
            (400, json!({"errors":[{"code":162}]})),
            (400, json!({"errors":[{"code":108}]})),
            (400, json!({"errors":[{"code":"160"}]})),
            (
                200,
                json!({"data":{"user":{"result":{"__typename":"UserUnavailable"}}}}),
            ),
            (
                200,
                json!({"data":{"user":{"result":{"rest_id":"1","core":{"screen_name":45,"name":0}}}}}),
            ),
            (
                200,
                json!({"id":u64::MAX,"screen_name":0,"name":2,"media_id":u64::MAX}),
            ),
            (200, json!({"errors":{},"id_str":"22"})),
            (
                200,
                json!({"media_id_string":0,"id":"0","data":{"user":{"result":{"rest_id":0}}}}),
            ),
            (
                200,
                json!({"processing_info":{"state":"pending","check_after_secs":0}}),
            ),
            (
                200,
                json!({"processing_info":{"state":"pending","check_after_secs":300}}),
            ),
            (
                200,
                json!({"processing_info":{"state":"working","check_after_secs":301}}),
            ),
            (200, json!({"processing_info":{"state":"succeeded"}})),
            (
                200,
                json!({"processing_info":{"state":"failed","error":{"message":"bad","name":"other"}}}),
            ),
            (
                200,
                json!({"processing_info":{"state":"failed","error":{"name":"other"}}}),
            ),
            (200, json!({"processing_info":{"state":"failed"}})),
            (
                200,
                json!({"processing_info":{"state":"processing","check_after_secs":false}}),
            ),
            (200, json!({"processing_info":{"state":1}})),
        ] {
            cases.push((status, body.to_string().into_bytes()));
        }
        cases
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

macro_rules! run {
    ($client:expr,$op:expr,$subject:expr,$data:expr) => {{
        let subject: &str = $subject;
        let media = ["1".to_owned(), "2/☀".to_owned()];
        let ids = (!subject.is_empty()).then_some(media.as_slice());
        let result = match $op {
            0 => match $client.get_user_id_by_username(subject) {
                Ok(value) => serde_json::to_string(&value),
                Err(e) => Ok(format!("error {e:#}")),
            },
            1 => serde_json::to_string(&$client.follow(subject)),
            2 => serde_json::to_string(&$client.unfollow(subject)),
            3 => serde_json::to_string(&$client.unbookmark(subject)),
            4 => serde_json::to_string(&$client.tweet(subject, ids)),
            5 => serde_json::to_string(&$client.reply(subject, "44", ids)),
            6 => serde_json::to_string(&$client.upload_media($data, "image/png", Some(subject))),
            7 => serde_json::to_string(&$client.upload_media($data, "image/gif", None)),
            8 => serde_json::to_string(&$client.upload_media($data, "video/mp4", Some(subject))),
            9 => serde_json::to_string(&$client.upload_media($data, "text/plain", Some(subject))),
            _ => unreachable!(),
        };
        result.unwrap()
    }};
}

fn main() {
    let a = prior::TwitterClient::new(options()).unwrap();
    let b = TwitterClient::new(options()).unwrap();
    let raw = b"\0\xff\r\n\x01\x80";
    let label = " @Zoë\"\n+%&/☀\0 ";
    let mut n = 0;
    let mut compare = |op, subject: &str, codes: &[usize], reject, data: &[u8]| {
        fixture::start(codes, reject);
        let prior = run!(a, op, subject, data);
        let expected = fixture::trace();
        fixture::start(codes, reject);
        let current = run!(b, op, subject, data);
        let actual = fixture::trace();
        assert_eq!(prior, current, "op={op}, codes={codes:?}");
        assert!(
            expected == actual,
            "op={op}, codes={codes:?}, requests {} vs {}, first mismatch {:?}",
            expected.len(),
            actual.len(),
            expected.iter().zip(&actual).position(|(x, y)| x != y)
        );
        n += 1;
    };
    let count = fixture::samples().len();
    for op in 0..=9 {
        for subject in ["", label, "@@", "100"] {
            compare(op, subject, &[0], true, raw);
            for x in 0..count {
                for y in 0..count {
                    compare(op, subject, &[x, y, 0], false, raw);
                }
                for sequence in [
                    &[1, 1, 1, x, x][..],
                    &[7, 7, x, x, x, x, x],
                    &[0, 0, x, 0],
                    &[x, x, x, x, x],
                ] {
                    compare(op, subject, sequence, false, raw);
                }
            }
        }
    }
    for op in 6..=8 {
        for x in 0..count {
            for y in 0..count {
                compare(op, label, &[0, 0, x, y, 0], false, raw);
            }
        }
    }
    let chunk = 5 * 1024 * 1024;
    let bytes: Vec<u8> = (0..chunk * 2 + 1).map(|i| (i % 251) as u8).collect();
    for size in [0, 1, chunk - 1, chunk, chunk + 1, 2 * chunk, 2 * chunk + 1] {
        compare(6, label, &[0], false, &bytes[..size]);
    }
    println!(
        "PASS {n} user, relationship, post, reply, bookmark and upload scenarios vs 7a5b36c across seven public operations"
    );
    for (name, op, codes, data, runs) in [
        ("lookup", 0, &[0][..], &raw[..], 1500),
        ("follow", 1, &[0], raw, 1500),
        ("unfollow after misses", 2, &[7, 7, 1, 0], raw, 500),
        ("bookmark removal", 3, &[0], raw, 1500),
        ("post", 4, &[0], raw, 500),
        ("reply after missing ID", 5, &[1, 0], raw, 400),
        ("5 MiB media", 6, &[0], &bytes[..chunk], 8),
    ] {
        let subject = match op {
            0 => "@sample",
            1..=3 => "1234567890123456",
            _ => "A sample photo ☀",
        };
        let mut timings = [Vec::new(), Vec::new()];
        for round in 0..12 {
            for side in [round % 2, 1 - round % 2] {
                let start = std::time::Instant::now();
                for _ in 0..runs {
                    fixture::start(codes, false);
                    std::hint::black_box(if side == 0 {
                        run!(a, op, subject, data)
                    } else {
                        run!(b, op, subject, data)
                    });
                }
                if round > 0 {
                    timings[side].push(start.elapsed().as_nanos() / runs);
                }
            }
        }
        for t in &mut timings {
            t.sort_unstable()
        }
        println!(
            "{name} ns/op ({runs} x 11 pairs): {} -> {}",
            timings[0][5], timings[1][5]
        );
    }
}
