#![allow(unused, unexpected_cfgs)]
use anyhow::Context;
use bird_core::{
    AboutProfile, CurrentUser, NewsItem, TweetData, TweetsPage, TwitterList, TwitterUser, UsersPage,
};
use clap::{ArgAction, Parser, Subcommand, ValueEnum};
use serde::Deserialize;
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    time::{Duration, Instant},
};

thread_local! {
    static MODE:Cell<u8>=const{Cell::new(0)};
    static TRACE:RefCell<Vec<String>>=const{RefCell::new(vec![])};
}
fn mode() -> u8 {
    MODE.get()
}
fn event(s: &str) {
    TRACE.with_borrow_mut(|v| v.push(s.to_owned()))
}
macro_rules! print { ($($v:tt)*)=>{event(&format!("out {}",format_args!($($v)*)))} }
macro_rules! println { ($($v:tt)*)=>{event(&format!("out {}\n",format_args!($($v)*)))} }
macro_rules! eprintln { ($($v:tt)*)=>{event(&format!("err {}\n",format_args!($($v)*)))} }
mod current;
mod prior;
struct TwitterClient;
fn tweet() -> TweetData {
    serde_json::from_value(json!({"id":"321","text":"hello 🐦","author":{"name":"A","username":"a"},"conversationId":"123","inReplyToStatusId":"222"})).unwrap()
}
fn rows<T>(row: T) -> Vec<T> {
    if mode() == 0 { vec![] } else { vec![row] }
}
fn posts() -> TweetsPage {
    TweetsPage {
        tweets: rows(tweet()),
        next_cursor: Some("opaque-next".into()),
    }
}
fn users() -> UsersPage {
    UsersPage {
        users: rows(
            serde_json::from_value(json!({"id":"11","username":"a","name":"Demo"})).unwrap(),
        ),
        next_cursor: Some("next".into()),
    }
}
macro_rules! stub{
 ($name:ident($($arg:ident:$ty:ty),* $(,)? ) -> $ret:ty, $result:expr $(,)? )=>{
    fn $name(&self,$($arg:$ty),*)->anyhow::Result<$ret>{
        event(&format!("{} {:?}",stringify!($name),($($arg,)*)));
        if mode()==3{anyhow::bail!("test failure")}
        Ok($result)
    }
 };
}
type Cursor = Option<String>;
type Pages = Option<usize>;
impl TwitterClient {
    stub!(get_current_user()->CurrentUser,CurrentUser{id:"007".into(),username:"bob".into(),name:"B".into()});
    stub!(
        get_user_id_by_username(name: &str) -> (String, String, Option<String>),
        ("009".into(), "bob".into(), None)
    );
    stub!(
        get_user_about_account(name: &str) -> AboutProfile,
        AboutProfile::default()
    );
    stub!(get_tweet(id: &str, full: bool) -> TweetData, tweet());
    stub!(
        get_home_timeline(n: usize, full: bool) -> Vec<TweetData>,
        rows(tweet())
    );
    stub!(
        get_home_latest_timeline(n: usize, full: bool) -> Vec<TweetData>,
        rows(tweet())
    );
    stub!(
        get_likes(n: usize, full: bool, c: Cursor, p: Pages) -> TweetsPage,
        posts()
    );
    stub!(
        get_following(id: &str, n: usize, c: Cursor, p: Pages) -> UsersPage,
        users()
    );
    stub!(
        get_followers(id: &str, n: usize, c: Cursor, p: Pages) -> UsersPage,
        users()
    );
    stub!(
        get_bookmarks(n: usize, full: bool, c: Cursor, p: Pages) -> TweetsPage,
        posts()
    );
    stub!(
        get_bookmark_folder_timeline(
            id: &str,
            n: usize,
            full: bool,
            c: Cursor,
            p: Pages,
        ) -> TweetsPage,
        posts()
    );
    stub!(
        get_list_timeline(id: &str, n: usize, full: bool, c: Cursor, p: Pages) -> TweetsPage,
        posts()
    );
    stub!(
        get_thread(id: &str, full: bool, c: Cursor, p: Pages, d: Duration) -> TweetsPage,
        posts()
    );
    stub!(
        get_replies(id: &str, full: bool, c: Cursor, p: Pages, d: Duration) -> TweetsPage,
        posts()
    );
    stub!(
        get_user_tweets(
            id: &str,
            n: usize,
            full: bool,
            c: Cursor,
            p: Pages,
            d: Duration,
        ) -> TweetsPage,
        posts()
    );
    stub!(
        search(q: &str, n: usize, full: bool, c: Cursor, p: Pages) -> TweetsPage,
        posts()
    );
    stub!(
        get_owned_lists(n: usize) -> Vec<TwitterList>,
        rows(serde_json::from_value(json!({"id":"42","name":"Items"})).unwrap())
    );
    stub!(
        get_news(
            n: usize,
            full: bool,
            with: bool,
            related: usize,
            ai: bool,
            tabs: Option<Vec<String>>,
        ) -> Vec<NewsItem>,
        rows(
            serde_json::from_value(json!({"id":"3","headline":"test","tweets":[tweet()]})).unwrap()
        )
    );
}

type Run = fn(&[&str]) -> Result<(), (i32, String)>;
fn run(f: Run, args: &[&str], state: u8) -> (Result<(), (i32, String)>, Vec<String>) {
    MODE.set(state);
    let result = f(args);
    (result, TRACE.take())
}

fn main() {
    let mut sample = vec![];
    for input in [
        "home",
        "home --following",
        "about @a",
        "about @",
        "mentions",
        "mentions --user @a",
        "mentions --user bad!",
        "lists",
        "news",
        "trending --for-you --sports --ai-only --with-tweets --tweets-per-item 3",
        "news --tweets-per-item 0",
        "read 123",
        "read https://x.com/example/status/123?q=1",
        "likes",
        "search bird",
        "followers",
        "following --user 19",
        "list-timeline bad",
        "list-timeline https://x.com/i/lists/12345",
        "thread 123 --delay 0",
        "replies 321",
        "user-tweets @user --delay 17",
        "user-tweets @invalid!",
        "bookmarks --folder-id bad",
        "bookmarks --folder-id 12345 --include-parent --author-only --author-chain --include-ancestor-branches",
        "bookmarks --full-chain-only --include-ancestor-branches --thread-meta --sort-chronological",
        "bookmarks --expand-root-only",
    ] {
        let op = input.split_whitespace().next().unwrap();
        let full = !matches!(op, "about" | "lists" | "following" | "followers");
        let pages = matches!(
            op,
            "likes"
                | "search"
                | "followers"
                | "following"
                | "thread"
                | "replies"
                | "list-timeline"
                | "user-tweets"
                | "bookmarks"
        );
        for suffix in ["", " --json", " --json-full", " --json --json-full"] {
            if !full && suffix.contains("--json-full") {
                continue;
            }
            for paging in [
                "",
                " --cursor face",
                " --cursor=",
                " --max-pages 0",
                " --max-pages 3",
                " --all --max-pages 1",
                " --all",
            ] {
                if !paging.is_empty()
                    && (!pages || (op == "user-tweets" && paging.contains("--all")))
                {
                    continue;
                }
                for n in ["", " -n 0", " -n 23", " -n 201"] {
                    if !n.is_empty() && matches!(op, "about" | "read" | "thread" | "replies") {
                        continue;
                    }
                    sample.push(format!("bird {input}{suffix}{paging}{n}"));
                }
            }
        }
    }
    let args: Vec<Vec<&str>> = sample
        .iter()
        .map(|s| s.split_whitespace().collect())
        .collect();
    for argv in &args {
        for state in 0..4 {
            let a = run(prior::run, argv, state);
            let b = run(current::run, argv, state);
            assert_eq!(a, b, "{argv:?} state {state}");
        }
    }
    std::println!(
        "PASS {} command traces vs 6767fa4 including session retry, empty results, errors and output",
        args.len() * 4
    );
    let mut ns = [vec![], vec![]];
    for trial in 0..12 {
        for i in [trial % 2, 1 - trial % 2] {
            let f: Run = [prior::run, current::run][i];
            let start = Instant::now();
            for argv in &args {
                let _ = std::hint::black_box(run(f, argv, 1));
            }
            if trial > 0 {
                ns[i].push(start.elapsed().as_nanos() / args.len() as u128);
            }
        }
    }
    for row in &mut ns {
        row.sort_unstable();
    }
    std::println!(
        "Median ns per parsed command, mock dispatch and output {} -> {} {ns:?}",
        ns[0][5],
        ns[1][5]
    );
}
