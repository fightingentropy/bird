//! Dune presentation and bookmark projections. Only selected post data is
//! passed to Blood. No clients, authenticated handles or process state cross.
use super::{AboutProfile, NewsItem, TweetData, TwitterList, TwitterUser};
use serde::Serialize;
use std::fmt;

type Export = unsafe extern "C" fn(u64, *const u8, usize, *mut u8, usize) -> u64;
unsafe extern "C" {
    fn bird_panels(mode: u64, ptr: *const u8, len: usize, dst: *mut u8, cap: usize) -> u64;
    fn bird_chronology(mode: u64, ptr: *const u8, len: usize, dst: *mut u8, cap: usize) -> u64;
    fn bird_plain(mode: u64, ptr: *const u8, len: usize, dst: *mut u8, cap: usize) -> u64;
    fn birdlogic_last_trap_code() -> i32;
    fn bird_threads(mode: u64, ptr: *const u8, len: usize, dst: *mut u8, cap: usize) -> u64;
    fn bird_output(mode: u64, ptr: *const u8, len: usize, dst: *mut u8, cap: usize) -> u64;
}

fn call(func: Export, mode: u64, data: &[u8], capacity: usize) -> Option<Vec<u8>> {
    let mut out = vec![0; capacity.max(32)];
    for _ in 0..2 {
        // SAFETY: Borrowed immutable input and exclusive output stay live
        // for this synchronous call. The ABI never retains their pointers.
        let len =
            unsafe { func(mode, data.as_ptr(), data.len(), out.as_mut_ptr(), out.len()) } as usize;
        if unsafe { birdlogic_last_trap_code() } != 0 {
            return None;
        }
        if len <= out.len() {
            out.truncate(len);
            return Some(out);
        }
        out.try_reserve_exact(len - out.len()).ok()?;
        out.resize(len, 0);
    }
    None
}

#[derive(Serialize)]
struct Node<'a> {
    id: &'a str,
    author: &'a str,
    parent: Option<&'a str>,
}
fn node(t: &TweetData) -> Node<'_> {
    Node {
        id: &t.id,
        author: &t.author.username,
        parent: t.in_reply_to_status_id.as_deref(),
    }
}

#[derive(Serialize)]
struct Selection<'a> {
    root: Node<'a>,
    rows: Vec<Node<'a>>,
}
fn query<T: serde::de::DeserializeOwned>(
    mode: u64,
    rows: &[TweetData],
    root: &TweetData,
) -> Option<T> {
    let args = Selection {
        root: node(root),
        rows: rows.iter().map(node).collect(),
    };
    let input = serde_json::to_vec(&args).ok()?;
    let bytes = call(bird_threads, mode, &input, rows.len() * 6 + 96)?;
    serde_json::from_slice(&bytes).ok()
}

fn select(rows: &[TweetData], root: &TweetData, mode: u64) -> Vec<TweetData> {
    let Some(indices) = query::<Vec<usize>>(mode, rows, root) else {
        return vec![root.clone()];
    };
    let mut selected = indices
        .into_iter()
        .filter_map(|i| rows.get(i).cloned())
        .collect::<Vec<_>>();
    if mode > 1 {
        sort_tweets(&mut selected);
    }
    selected
}

pub(super) fn filter_author_chain(rows: &[TweetData], root: &TweetData) -> Vec<TweetData> {
    select(rows, root, 2)
}
pub(super) fn filter_author_only(rows: &[TweetData], root: &TweetData) -> Vec<TweetData> {
    select(rows, root, 1)
}
pub(super) fn filter_full_chain(
    rows: &[TweetData],
    root: &TweetData,
    branches: bool,
) -> Vec<TweetData> {
    select(rows, root, if branches { 4 } else { 3 })
}
pub(super) fn unique_tweets(mut rows: Vec<TweetData>) -> Vec<TweetData> {
    let Some(root) = rows.first() else {
        return rows;
    };
    if let Some(indices) = query::<Vec<usize>>(0, &rows, root) {
        let mut keep = indices.into_iter().peekable();
        let mut index = 0;
        rows.retain(|_| {
            let selected = keep.next_if_eq(&index).is_some();
            index += 1;
            selected
        });
    }
    rows
}

#[derive(serde::Deserialize)]
struct Position {
    threaded: bool,
    replies: bool,
    position: String,
}
pub(super) fn add_thread_metadata(mut tweet: TweetData, rows: &[TweetData]) -> TweetData {
    if let Some(position) = query::<Position>(5, rows, &tweet) {
        tweet.is_thread = Some(position.threaded);
        tweet.has_self_replies = Some(position.replies);
        tweet.thread_position = Some(position.position);
        tweet.thread_root_id = Some(
            tweet
                .conversation_id
                .clone()
                .unwrap_or_else(|| tweet.id.clone()),
        );
    }
    tweet
}

pub(super) fn clean_text(value: &str) -> String {
    truncate_text(value, value.len())
}
pub(super) fn truncate_text(value: &str, max: usize) -> String {
    call(
        bird_output,
        2 + max.min(value.len()) as u64,
        value.as_bytes(),
        value.len() + 3,
    )
    .and_then(|bytes| String::from_utf8(bytes).ok())
    .unwrap_or_default()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Post<'a> {
    id: &'a str,
    text: &'a str,
    author: &'a bird_core::TweetAuthor,
    #[serde(skip_serializing_if = "Option::is_none")]
    created_at: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    article: Option<&'a bird_core::TweetArticle>,
    #[serde(skip_serializing_if = "Option::is_none")]
    media: Option<&'a [bird_core::TweetMedia]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    quoted_tweet: Option<Box<Post<'a>>>,
}
fn post(t: &TweetData, quote: bool) -> Post<'_> {
    Post {
        id: &t.id,
        text: &t.text,
        author: &t.author,
        created_at: t.created_at.as_deref(),
        article: t.article.as_ref(),
        media: t.media.as_deref(),
        quoted_tweet: if quote {
            t.quoted_tweet.as_deref().map(|q| Box::new(post(q, false)))
        } else {
            None
        },
    }
}
fn field(data: &mut Vec<u8>, value: &str) {
    data.extend_from_slice(value.as_bytes());
    data.push(0xff);
}
fn plain_batch(rows: &[TweetData]) -> Vec<u8> {
    let mut data = Vec::with_capacity(rows.len() * 128);
    for row in rows {
        field(&mut data, &row.author.username);
        field(&mut data, &row.author.name);
        field(&mut data, &row.text);
        if let Some(date) = &row.created_at {
            field(&mut data, date)
        } else {
            data.push(0xfe)
        }
        field(&mut data, &row.id);
    }
    data
}
fn simple(t: &TweetData) -> bool {
    t.article.is_none() && t.quoted_tweet.is_none() && t.media.is_none()
}
pub(super) fn write_tweets(out: &mut String, tweets: &[TweetData], separate: bool) -> fmt::Result {
    for group in tweets.chunk_by(|a, b| simple(a) == simple(b)) {
        for batch in group.chunks(128) {
            let (encode, input): (Export, Vec<u8>) = if simple(&batch[0]) {
                (bird_plain, plain_batch(batch))
            } else {
                (
                    bird_output,
                    serde_json::to_vec(&batch.iter().map(|t| post(t, true)).collect::<Vec<_>>())
                        .map_err(|_| fmt::Error)?,
                )
            };
            let data = call(
                encode,
                u64::from(separate),
                &input,
                input.len() + batch.len() * if separate { 220 } else { 72 },
            )
            .ok_or(fmt::Error)?;
            if data.is_empty() {
                return Err(fmt::Error);
            }
            out.push_str(std::str::from_utf8(&data).map_err(|_| fmt::Error)?);
        }
    }
    Ok(())
}

// A permutation keeps full posts and their optional raw captures host-side.
pub(super) fn sort_tweets(rows: &mut [TweetData]) {
    if rows.len() < 2 {
        return;
    }
    let mut input = Vec::with_capacity(rows.len() * 48);
    for t in rows.iter() {
        field(&mut input, &t.id);
        field(&mut input, t.created_at.as_deref().unwrap_or_default());
    }
    let Some(order) = call(bird_chronology, rows.len() as u64, &input, rows.len() * 6)
        .and_then(|raw| serde_json::from_slice::<Vec<usize>>(&raw).ok())
        .filter(|v| v.len() == rows.len())
    else {
        return;
    };
    let mut dest = vec![usize::MAX; rows.len()];
    for (to, from) in order.into_iter().enumerate() {
        if from >= rows.len() || dest[from] != usize::MAX {
            return;
        }
        dest[from] = to;
    }
    for i in 0..dest.len() {
        while dest[i] != i {
            let j = dest[i];
            rows.swap(i, j);
            dest.swap(i, j);
        }
    }
}

fn panel(op: u64, data: &(impl Serialize + ?Sized), n: usize) -> Option<String> {
    if n == 0 {
        return Some(String::new());
    }
    let input = serde_json::to_vec(data).ok()?;
    let out = call(bird_panels, op, &input, input.len() + n * 180)?;
    if out.is_empty() {
        return None;
    }
    String::from_utf8(out).ok()
}

pub(super) fn users_text(users: &[TwitterUser]) -> Option<String> {
    panel(0, users, users.len())
}

pub(super) fn lists_text(lists: &[TwitterList]) -> Option<String> {
    panel(1, lists, lists.len())
}

pub(super) fn about_profile_text(profile: &AboutProfile, handle: &str) -> Option<String> {
    #[derive(Serialize)]
    struct Account<'a> {
        profile: &'a AboutProfile,
        handle: &'a str,
    }
    panel(2, &Account { profile, handle }, 1)
}

pub(super) fn news_items_text(items: &[NewsItem], tweet_limit: Option<usize>) -> Option<String> {
    #[derive(Serialize)]
    struct Related<'a> {
        username: &'a str,
        text: &'a str,
    }
    #[derive(Serialize)]
    struct Story<'a> {
        category: Option<&'a str>,
        headline: &'a str,
        description: Option<&'a str>,
        time: Option<&'a str>,
        count: Option<u64>,
        url: Option<&'a str>,
        related: Option<Vec<Related<'a>>>,
    }
    let rows: Vec<_> = items
        .iter()
        .map(|item| Story {
            category: item.category.as_deref(),
            headline: &item.headline,
            description: item.description.as_deref(),
            time: item.time_ago.as_deref(),
            count: item.post_count,
            url: item.url.as_deref(),
            related: item
                .tweets
                .as_deref()
                .filter(|tweets| !tweets.is_empty())
                .map(|tweets| {
                    tweets
                        .iter()
                        .take(tweet_limit.unwrap_or(usize::MAX))
                        .map(|t| Related {
                            username: &t.author.username,
                            text: &t.text,
                        })
                        .collect()
                }),
        })
        .collect();
    panel(3, &rows, rows.len())
}
