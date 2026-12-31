//! Entirely synthetic. No HTTP transport or profile is constructed.
use super::{
    Batch, Item,
    Kind::{self, *},
    Plan, blood, portable,
};
use std::{hint::black_box, time::Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    id: String,
    parent: Option<String>,
    group: Option<String>,
    sequence: usize,
}
impl Item for Row {
    fn item_key(&self) -> &str {
        &self.id
    }
    fn parent(&self) -> Option<&str> {
        self.parent.as_deref()
    }
    fn conversation(&self) -> Option<&str> {
        self.group.as_deref()
    }
}
fn row(id: &str, seq: usize) -> Row {
    Row {
        id: id.into(),
        sequence: seq,
        parent: None,
        group: None,
    }
}
type Trace = Vec<(usize, Option<String>, usize)>;
type Record = (Trace, Result<(Vec<Row>, Option<String>), String>);
fn replay(
    native: bool,
    kind: Kind,
    count: usize,
    cap: Option<usize>,
    seed: usize,
    resume: bool,
) -> Record {
    let mut trace = vec![];
    let mut plan = Plan::new(kind, count, resume.then(|| "c0".into()), cap);
    plan.focus = "1";
    let mut read = |amount: usize, cursor: Option<String>, index: usize| -> Batch<Row> {
        trace.push((amount, cursor.clone(), index));
        let k = seed + index * 13;
        if index > 16 || k % 23 == 6 {
            anyhow::bail!("fixture rejected page {index}");
        }
        let next = match k % 11 {
            0 => None,
            1 => cursor,
            2 => Some("c0".into()),
            3 => Some("".into()),
            _ => Some(format!("c{}", index + 1)),
        };
        let rows = (0..(k % 12))
            .map(|i| {
                let mut r = row(&format!("{}", (k + i) % 15), index * 100 + i);
                if !(k + i).is_multiple_of(4) {
                    r.group = Some(if i % 3 == 0 { "1" } else { "9" }.into());
                }
                if i % 3 > 0 {
                    r.parent = Some("1".into());
                }
                r
            })
            .collect();
        Ok((rows, next))
    };
    let page = if native {
        blood::collect(plan, &mut read)
    } else {
        portable::collect(plan, &mut read)
    };
    (trace, page.map_err(|e| e.to_string()))
}

#[test]
fn identical_rows_requests_limits_resumes_and_errors() {
    for kind in [
        Timeline, Bookmarks, Folder, Users, UserPosts, Thread, Replies,
    ] {
        for seed in 0..48 {
            for count in [0, 1, 7, 21, 100, usize::MAX] {
                for cap in [None, Some(0), Some(1), Some(3), Some(14)] {
                    for resume in [false, true] {
                        assert_eq!(
                            replay(true, kind, count, cap, seed, resume),
                            replay(false, kind, count, cap, seed, resume),
                            "kind={kind:?} seed={seed} count={count} cap={cap:?} resume={resume}"
                        );
                    }
                }
            }
        }
    }
}
#[test]
fn empty_and_repeated_bookmarks_are_not_early_eof() {
    let (items, cursor) = blood::collect(
        Plan::new(Bookmarks, 0, Some("resume".into()), None),
        |_, _, i| {
            Ok(match i {
                0 => (vec![], Some("b".into())),
                1 => (vec![row("1", 1)], Some("c".into())),
                2 => (vec![row("1", 2)], Some("d".into())),
                3 => (vec![row("2", 3)], Some("b".into())),
                _ => anyhow::bail!("loop should have stopped"),
            })
        },
    )
    .unwrap();
    assert!(cursor.is_none());
    assert_eq!(items, [row("1", 1), row("2", 3)]);
}
#[test]
fn user_posts_retain_last_safe_cursor_and_the_ten_page_cap() {
    let mut calls = vec![];
    let (posts, next) = blood::collect(
        Plan::new(UserPosts, 3, None, Some(5)),
        |amount, cursor, i| {
            calls.push((amount, cursor));
            Ok((
                vec![
                    row(&(2 * i).to_string(), 0),
                    row(&(2 * i + 1).to_string(), 1),
                ],
                Some(format!("c{i}")),
            ))
        },
    )
    .unwrap();
    assert_eq!(calls, [(3, None), (1, Some("c0".to_owned()))]);
    assert_eq!(posts.len(), 3);
    assert_eq!(next.as_deref(), Some("c0"));
    let (posts, next) = blood::collect(Plan::new(UserPosts, usize::MAX, None, None), |_, _, i| {
        anyhow::ensure!(i < 10);
        Ok((vec![row(&i.to_string(), i)], Some(i.to_string())))
    })
    .unwrap();
    assert_eq!(posts.len(), 10);
    assert_eq!(next.as_deref(), Some("9"));
}
#[test]
fn thread_keeps_page_order_ties_raw_ids_and_initial_group() {
    let long = "🧭\0a".repeat(75);
    let mut plan = Plan::new(Thread, 0, None, None);
    plan.focus = "4";
    let (items, next) = blood::collect(plan, |_, _, p| {
        let ids: &[&str] = if p == 0 {
            &["03", "4", "003", "0", "03", "12", &long]
        } else {
            &["12", "000", "1"]
        };
        let mut rows: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                let mut v = row(id, i);
                v.group = Some(long.clone());
                v
            })
            .collect();
        rows.push(row("not a member", 80));
        Ok((rows, (p == 0).then(|| "next".into())))
    })
    .unwrap();
    assert_eq!(
        items.iter().map(Item::item_key).collect::<Vec<_>>(),
        vec!["0", "03", "003", "4", "12", &long, "000", "1"]
    );
    assert!(next.is_none());
}
#[test]
fn independent_streams_allow_nested_blood_projection() {
    std::thread::scope(|scope| {
        for t in 0..8 {
            scope.spawn(move || {
                for _ in 0..24 {
                    let plan = Plan::new(Timeline, 6, None, None);
                    let (posts, _) = blood::collect(plan, |_, _, i| {
                        anyhow::ensure!(i < 6);
                        let id = format!("{t}-{i}");
                        let actor = serde_json::json!({"screen_name":"demo","name":"Demo"});
                        let raw = serde_json::json!({
                            "rest_id": id,
                            "core":{"user_results":{"result":{"legacy":actor}}},
                            "legacy":{"full_text":"fixture"}
                        });
                        let entry = crate::parser::map_tweet_result(&raw, 0, true)?.unwrap();
                        Ok((vec![entry], Some(i.to_string())))
                    })
                    .unwrap();
                    for (i, post) in posts.iter().enumerate() {
                        assert_eq!(post.id, format!("{t}-{i}"));
                    }
                    assert_eq!(posts.len(), 6);
                }
            });
        }
    });
}
#[test]
#[ignore = "paired release measurements on synthetic pages"]
fn benchmark_collections() {
    for (kind, pages) in [
        (Timeline, 1),
        (Bookmarks, 50),
        (UserPosts, 10),
        (Thread, 10),
    ] {
        let fixture = (0..pages)
            .map(|p| {
                (0..20)
                    .map(|k| {
                        let n = p * 17 + 19 - k;
                        let mut v = row(&(1_000_000_000_000_000usize + n).to_string(), n);
                        if kind == Thread {
                            v.group = Some("topic".into());
                        }
                        v
                    })
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>();
        let mut times = [[0u128; 11]; 2];
        for turn in 0..=11 {
            for offset in 0..2 {
                let engine = (turn + offset) % 2;
                let repetitions = 2000 / pages;
                let start = Instant::now();
                for _ in 0..repetitions {
                    let mut plan = Plan::new(kind, 20 * pages, None, Some(pages));
                    plan.focus = "topic";
                    let read = |_: usize, _: Option<String>, p: usize| {
                        Ok((fixture[p].clone(), Some(p.to_string())))
                    };
                    let result = if engine == 0 {
                        portable::collect(plan, read)
                    } else {
                        blood::collect(plan, read)
                    }
                    .unwrap();
                    assert_eq!(black_box(&result).0.len(), 17 * pages + 3);
                }
                let elapsed = start.elapsed().as_nanos() / repetitions as u128;
                if turn > 0 {
                    times[engine][turn - 1] = elapsed;
                }
            }
        }
        times[0].sort_unstable();
        times[1].sort_unstable();
        println!(
            "{kind:?} {pages} pages in ns Rust {} Blood {}",
            times[0][5], times[1][5]
        );
    }
}
