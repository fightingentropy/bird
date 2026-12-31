mod fs_util;
mod prior;
mod transport {
    pub use bird_core::{HttpRequest, HttpTransport};
}
mod features {
    pub use bird_core::{features_path, features_snapshot};
}
mod types {
    pub use bird_core::QueryIdSnapshot;
}

use bird_core::{HttpRequest, HttpResponse, HttpTransport, QueryIdSnapshot};
use serde_json::Value;
use std::{fs, hint::black_box, path::Path, sync::Mutex, time::Instant};

#[derive(Default)]
struct Synthetic {
    trace: Mutex<Vec<(String, bool)>>,
    seed: usize,
    html: String,
    script: String,
}
const BASE: &str = "https://abs.twimg.com/responsive-web/client-web";

impl Synthetic {
    fn make(seed: usize, n: usize, filler: usize) -> Self {
        let mut html = format!(
            "<script src='{BASE}/first.123.js'></script>\n<script src='{BASE}-legacy/page.bcd.js'></script>"
        );
        for i in 0..n {
            let group = match i {
                0 => "shared~bundle.UserLists",
                1 => "bundle.BookmarkFolders",
                2 => "loader.Spare",
                _ => "bundle.Extra",
            };
            html.push_str(&format!(r#",{i}:"{group}{i}",{i}:"{i:07x}""#));
        }
        html.push_str(r#",9e3:"bundle.Bookmarks",9e3:"abcdeff",9e3:"ffffff9"})[e]+"a.js""#);
        let mut script = String::with_capacity(filler + 1000);
        while script.len() < filler {
            script
                .push_str("function sequence(i){return {id:'opaque',operation:i,name:'unknown'}};");
        }
        script.push_str(
            "operationName:'A',queryId:'old'\ne.exports={queryId:'newA',operationName:'A'}",
        );
        Self {
            seed,
            html,
            script,
            ..Default::default()
        }
    }

    fn take(&self) -> Vec<(String, bool)> {
        std::mem::take(&mut *self.trace.lock().unwrap())
    }
}

impl HttpTransport for Synthetic {
    fn send(&self, request: &HttpRequest) -> anyhow::Result<HttpResponse> {
        let script = request.url.starts_with(BASE);
        let signed = request.headers.iter().any(|(key, _)| key == "Cookie");
        assert_eq!(request.method, "GET");
        assert!(request.body.is_none());
        assert!(request.timeout.unwrap().as_secs() <= 20);
        if script {
            assert!(request.headers.is_empty())
        }
        let mut trace = self.trace.lock().unwrap();
        trace.push((request.url.clone(), signed));
        let step = trace.len();
        drop(trace);
        let seed = self.seed;
        if (seed & 1 != 0 && step == 1) || (seed & 2 != 0 && script && (step + seed) % 6 < 3) {
            anyhow::bail!("offline")
        }
        let status = if seed & 4 != 0 && (step + seed) % 5 == 1 {
            404
        } else {
            200
        };
        let body = if !script {
            if (seed & 8 != 0 && signed) || (seed & 16 != 0 && !signed) {
                ""
            } else {
                &self.html
            }
        } else if request.url.contains("first.") {
            if seed & 32 == 0 {
                &self.script
            } else {
                "operationName : 'B' , queryId='one'"
            }
        } else if request.url.contains("bundle.Bookmarks.") {
            "e.exports={operationName:'A',queryId:'alsoA'}"
        } else if request.url.contains("BookmarkFolders") {
            "operationName='B' queryId='two'"
        } else if request.url.contains("UserLists") {
            "queryId:'three' operationName:'C'"
        } else if request.url.contains("loader.") {
            "queryId:'four' operationName:'D'"
        } else {
            ""
        };
        Ok(HttpResponse {
            status,
            body: body.as_bytes().to_vec(),
            ..Default::default()
        })
    }
}

// Ignore clock jitter only. Both stores must write the same JSON bytes,
// including the full URL history, TTL, old unrelated IDs and key order.
fn normalized(mut result: QueryIdSnapshot) -> Value {
    if result.cached {
        assert!(result.age_ms.is_some());
        assert!(result.fetched_at.take().unwrap().ends_with(".000Z"));
        result.age_ms = None;
    }
    serde_json::to_value(result).unwrap()
}

fn recorded(path: &Path) -> Option<String> {
    let body = fs::read_to_string(path).ok()?;
    if let Ok(v) = serde_json::from_str::<Value>(&body) {
        let stamp = v["fetched_at"].as_str().unwrap();
        assert_eq!(stamp.len(), 24);
        Some(body.replacen(stamp, "<clock>", 1))
    } else {
        Some(body)
    }
}

fn reset(path: &Path, seed: usize) {
    if path.is_file() {
        fs::remove_file(path).unwrap();
    }
    if seed & 64 != 0 {
        let stale = br#"{"fetched_at":"2001-02-03T00:00:00.000Z","ttl_ms":1,"ids":{"unrelated":"keep","A":"stale"},"discovery":{"pages":[],"bundles":[]}}"#;
        fs_util::write_atomic_unsynced(path, stale).unwrap();
    } else if seed & 128 != 0 {
        fs::write(path, "{").unwrap();
    }
}

macro_rules! scenario {
    ($store:path, $path:expr, $source:expr, $seed:expr) => {{
        let path = $path;
        reset(path, $seed);
        let cache = <$store>::new(Some(path.to_path_buf()), None);
        let mut trace = vec![];
        let mut ops = ["A", "B", "B", "CreateFriendship", "C"]
            .map(str::to_owned)
            .to_vec();
        let wanted = [None, Some("A"), Some("B"), Some("missing")][($seed / 5) % 4];
        for step in 0..4 {
            if step == 3 {
                ops.push("D".into());
            }
            let required = if step < 2 { wanted } else { None };
            let signed = $seed % 2 == 0 || step >= 2;
            let reply = match (required, signed) {
                (Some(op), true) => {
                    cache.refresh_required_with_cookies($source, &ops, op, Some("fixture"))
                }
                (Some(op), false) => cache.refresh_required($source, &ops, op),
                (None, true) => cache.refresh_with_cookies($source, &ops, Some("fixture")),
                (None, false) => cache.refresh($source, &ops),
            }
            .map(normalized)
            .map_err(|error| format!("{error:#}"));
            let keys = ["A", "B", "C", "D", "unrelated", "HomeTimeline"]
                .map(|key| cache.get_query_id(key));
            trace.push((
                reply,
                keys,
                $source.take(),
                recorded(path),
                normalized(cache.snapshot()),
            ));
        }
        trace
    }};
}

fn benchmark<T>(label: &str, calls: usize, mut pair: impl FnMut(bool) -> T) {
    let mut samples = [vec![], vec![]];
    for round in 0..12 {
        for i in [round % 2, 1 - round % 2] {
            let start = Instant::now();
            for _ in 0..calls {
                black_box(pair(i == 1));
            }
            let ns = start.elapsed().as_nanos() / calls as u128;
            if round != 0 {
                samples[i].push(ns);
            }
        }
    }
    for group in &mut samples {
        group.sort_unstable()
    }
    println!(
        "{label} ns per call ({calls} x 11 pairs) {} -> {} {samples:?}",
        samples[0][5], samples[1][5]
    );
}

fn main() {
    assert_eq!(prior::fallback_query_ids(), bird_core::fallback_query_ids());
    assert_eq!(
        prior::target_query_id_operations(),
        bird_core::target_query_id_operations()
    );
    let path = Path::new("sample.json");
    for seed in 0..256 {
        let source = Synthetic::make(seed, seed % 11, seed % 4 * 128);
        let before = scenario!(prior::RuntimeQueryIdStore, path, &source, seed);
        let after = scenario!(bird_core::RuntimeQueryIdStore, path, &source, seed);
        assert_eq!(before, after, "seed={seed}");
    }
    println!(
        "PASS 28 profiles and 1024 public query-ID requests vs 78c60d8, including cache bytes, transport order, lookups, metadata and failures"
    );
    let unused = Path::new("absent");
    let old = prior::RuntimeQueryIdStore::new(Some(unused.to_owned()), None);
    let current = bird_core::RuntimeQueryIdStore::new(Some(unused.to_owned()), None);
    benchmark("uncached ID lookup", 10000, |new| {
        if new {
            current.get_query_id(black_box("HomeTimeline"))
        } else {
            old.get_query_id(black_box("HomeTimeline"))
        }
    });
    let ops = ["A", "B", "C", "D"].map(str::to_owned);
    for (label, count, bytes) in [
        ("manifest with 600 chunks", 600, 0),
        ("script with 256 KiB filler", 8, 262144),
    ] {
        let source = Synthetic::make(0, count, bytes);
        benchmark(label, 8, |new| {
            let result =
                if new {
                    bird_core::RuntimeQueryIdStore::new(Some(path.to_owned()), None)
                        .refresh_with_cookies(&source, &ops, Some("fixture"))
                } else {
                    prior::RuntimeQueryIdStore::new(Some(path.to_owned()), None)
                        .refresh_with_cookies(&source, &ops, Some("fixture"))
                }
                .unwrap();
            assert!(ops.iter().all(|key| result.ids.contains_key(key)));
            source.take();
            result
        });
    }
}
