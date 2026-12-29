//! Dune presentation and bookmark projections. Only selected post data is
//! passed to Blood. No clients, authenticated handles or process state cross.
use super::{TweetData, tweet_sort_key};
use serde::Serialize;
use std::fmt;

type Export = unsafe extern "C" fn(u64, *const u8, usize, *mut u8, usize) -> u64;
unsafe extern "C" {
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
        selected.sort_by_key(tweet_sort_key);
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
