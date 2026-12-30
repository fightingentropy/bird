//! Blood argument, presentation and bookmark projections. No clients,
//! authenticated handles or process state cross.
use super::{AboutProfile, NewsItem, TweetData, TwitterList, TwitterUser};
use serde::Serialize;
use std::fmt;

type Export = unsafe extern "C" fn(u64, *const u8, usize, *mut u8, usize) -> u64;
unsafe extern "C" {
    fn bird_cli_word(mode: u64, bytes: *const u8, len: usize) -> u64;
    fn bird_receipt(mode: u64, ptr: *const u8, len: usize, dst: *mut u8, cap: usize) -> u64;
    fn bird_cli_help(mode: u64, ptr: *const u8, len: usize, dst: *mut u8, cap: usize) -> u64;
    fn bird_cli_parse(mode: u64, ptr: *const u8, len: usize, dst: *mut u8, cap: usize) -> u64;
    fn bird_command(mode: u64, ptr: *const u8, len: usize, dst: *mut u8, cap: usize) -> u64;
    #[cfg(test)]
    fn bird_read_plan(kind: u64, args: *const u64, n: usize, dst: *mut u8, cap: usize) -> u64;
    fn bird_argument(mode: u64, ptr: *const u8, len: usize, dst: *mut u8, cap: usize) -> u64;
    fn bird_bookmark_steps(mode: u64, ptr: *const u8, len: usize, dst: *mut u8, cap: usize) -> u64;
    fn bird_placements(mode: u64, ptr: *const u8, len: usize, dst: *mut u8, cap: usize) -> u64;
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

pub(super) fn bookmark_steps(
    args: super::BookmarkArgs,
) -> super::CliResult<[super::BookmarkStep; 2]> {
    let data = serde_json::to_vec(&args).map_err(anyhow::Error::from)?;
    call(bird_bookmark_steps, 0, &data, 128)
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(|| super::CliError::runtime("Could not plan bookmark expansion"))
}

pub(super) fn expand_bookmark(
    rows: &[TweetData],
    root: &TweetData,
    mode: super::SelectionMode,
) -> Vec<TweetData> {
    use super::SelectionMode::*;
    match mode {
        Original => vec![root.clone()],
        All => rows.to_vec(),
        SameAuthor => select(rows, root, 1),
        AuthorChain => select(rows, root, 2),
        Linear => select(rows, root, 3),
        Branched => select(rows, root, 4),
        LinearAuthor => select(rows, root, 6),
        BranchedAuthor => select(rows, root, 7),
    }
}

#[cfg(test)]
pub(super) fn filter_author_chain(rows: &[TweetData], root: &TweetData) -> Vec<TweetData> {
    select(rows, root, 2)
}
#[cfg(test)]
pub(super) fn filter_author_only(rows: &[TweetData], root: &TweetData) -> Vec<TweetData> {
    select(rows, root, 1)
}
#[cfg(test)]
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
fn apply_position(tweet: &mut TweetData, position: Position) {
    tweet.is_thread = Some(position.threaded);
    tweet.has_self_replies = Some(position.replies);
    tweet.thread_position = Some(position.position);
    tweet.thread_root_id = Some(tweet.conversation_id.as_ref().unwrap_or(&tweet.id).clone());
}

#[cfg(test)]
pub(super) fn add_thread_metadata(mut tweet: TweetData, rows: &[TweetData]) -> TweetData {
    let info = query::<Position>(5, rows, &tweet).unwrap();
    apply_position(&mut tweet, info);
    tweet
}

#[derive(Serialize)]
struct Bookmark<'a> {
    node: Node<'a>,
    conversation: Option<&'a str>,
}

#[derive(Serialize)]
struct Conversation<'a> {
    key: &'a str,
    rows: Vec<Node<'a>>,
}

#[derive(Serialize)]
struct PageContext<'a> {
    items: Vec<Bookmark<'a>>,
    conversations: Vec<Conversation<'a>>,
}

#[derive(serde::Deserialize)]
struct Placement {
    index: usize,
    info: Position,
}

pub(super) fn finish_bookmarks(
    mut rows: Vec<TweetData>,
    cache: &std::collections::HashMap<String, Vec<TweetData>>,
    thread_meta: bool,
    chronological: bool,
) -> super::CliResult<Vec<TweetData>> {
    if thread_meta && !rows.is_empty() {
        // Send only the relation graph. No text, media or raw JSON is cloned.
        let page = PageContext {
            items: rows
                .iter()
                .map(|row| Bookmark {
                    node: node(row),
                    conversation: row.conversation_id.as_deref(),
                })
                .collect(),
            conversations: cache
                .iter()
                .map(|(key, thread)| Conversation {
                    key,
                    rows: thread.iter().map(node).collect(),
                })
                .collect(),
        };
        let data = serde_json::to_vec(&page).map_err(anyhow::Error::from)?;
        let invalid = || anyhow::anyhow!("Could not determine bookmark thread positions");
        let selected = call(bird_placements, rows.len() as u64, &data, rows.len() * 96)
            .and_then(|bytes| serde_json::from_slice::<Vec<Placement>>(&bytes).ok())
            .filter(|v| {
                v.first().is_some_and(|r| r.index == 0)
                    && v.last().is_some_and(|r| r.index < rows.len())
                    && v.windows(2).all(|pair| pair[0].index < pair[1].index)
            })
            .ok_or_else(invalid)?;
        let mut keep = selected.into_iter().peekable();
        let mut index = 0;
        rows.retain_mut(|row| {
            let current = keep.next_if(|p| p.index == index);
            index += 1;
            if let Some(item) = current {
                apply_position(row, item.info);
                true
            } else {
                false
            }
        });
    } else {
        rows = unique_tweets(rows);
    }
    if chronological {
        sort_tweets(&mut rows);
    }
    Ok(rows)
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

fn argument(mode: u64, input: &str) -> Option<String> {
    let bytes = call(bird_argument, mode, input.as_bytes(), 64)?;
    String::from_utf8(bytes).ok().filter(|s| !s.is_empty())
}
pub(super) fn extract_tweet_id(input: &str) -> String {
    argument(0, input).unwrap_or_else(|| input.to_owned())
}
#[cfg(test)]
pub(super) fn extract_list_id(input: &str) -> Option<String> {
    argument(1, input)
}
#[cfg(test)]
pub(super) fn extract_bookmark_folder_id(input: &str) -> Option<String> {
    argument(2, input)
}
pub(super) fn normalize_handle(input: &str) -> Option<String> {
    argument(3, input)
}
pub(super) fn is_bare_numeric_id(input: &str) -> bool {
    argument(4, input).is_some()
}
pub(super) fn detect_mime(input: &str) -> Option<String> {
    argument(5, input)
}
pub(super) fn validate_attachments(specs: &[super::MediaSpec]) -> super::CliResult<()> {
    let kinds: Vec<_> = specs
        .iter()
        .map(|item| u8::from(item.mime.starts_with("video/")))
        .collect();
    let message = call(bird_argument, 6, &kinds, 64)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .ok_or_else(|| super::CliError::runtime("Could not validate attachments"))?;
    if message.is_empty() {
        Ok(())
    } else {
        Err(super::CliError::usage(message))
    }
}

pub(super) fn vocabulary() -> Option<String> {
    String::from_utf8(call(bird_cli_help, 1, &[], 2048)?).ok()
}

pub(super) fn usage(bytes: &[u8]) -> Option<Vec<u8>> {
    call(bird_cli_help, 0, bytes, 3072).filter(|text| !text.is_empty())
}

pub(super) fn invocation<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Option<T> {
    let reply = call(bird_cli_parse, 0, bytes, 1024)?;
    serde_json::from_slice(&reply).ok()
}

pub(super) fn command(input: &[u8]) -> super::CliResult<super::reads::Route> {
    let out = call(bird_command, 0, input, 512)
        .ok_or_else(|| super::CliError::runtime("Could not plan a read"))?;
    serde_json::from_slice(&out).map_err(|_| super::CliError::runtime("Invalid read plan"))
}

#[cfg(test)]
pub(super) fn read_plan(
    kind: super::ReadKind,
    count: usize,
    all: bool,
    cursor: bool,
    pages: Option<usize>,
) -> super::CliResult<super::ReadPlan> {
    use super::{CliError, ReadKind::*};
    let mut args = [
        count as u64,
        all as u64,
        cursor as u64,
        pages.is_some() as u64,
        pages.unwrap_or_default() as u64,
        usize::MAX as u64,
        0,
    ];
    let tag = match kind {
        Simple => 0,
        Feed => 1,
        Users => 2,
        List => 3,
        Thread => 4,
        Profile => 5,
        InvalidList => 6,
        News(options) => {
            args = [
                count as u64,
                options.tweets_per_item as u64,
                options.for_you as u64,
                options.news_only as u64,
                options.sports as u64,
                options.entertainment as u64,
                options.trending_only as u64,
            ];
            7
        }
    };
    let mut output = [0u8; 512];
    // SAFETY: both stack buffers outlive the synchronous call and do not alias.
    let (size, trap) = unsafe {
        let size = bird_read_plan(
            tag,
            args.as_ptr(),
            args.len(),
            output.as_mut_ptr(),
            output.len(),
        );
        (size as usize, birdlogic_last_trap_code())
    };
    let error = || CliError::runtime("Could not plan a read");
    if trap != 0 {
        return Err(error());
    }
    let plan: super::ReadPlan =
        serde_json::from_slice(output.get(..size).ok_or_else(error)?).map_err(|_| error())?;
    if plan.issue.is_empty() {
        Ok(plan)
    } else {
        Err(CliError::usage(plan.issue))
    }
}

pub(super) fn normalize_args(
    args: impl IntoIterator<Item = std::ffi::OsString>,
) -> super::CliResult<Vec<std::ffi::OsString>> {
    let mut args: Vec<_> = args.into_iter().collect();
    let mut index = 1;
    let mut literal = false;
    while let Some(word) = args.get(index) {
        // Never pass a global option's argument or inline value. Keep the
        // actual positional, including any non-UTF-8 bytes, in the OS vector.
        let (mode, token) = match word.to_str() {
            None => (2, ""),
            Some(value) if value.starts_with('-') && value.contains('=') => (0, "--="),
            Some(value) if value.len() > 32 => {
                (0, if value.starts_with('-') { "--?" } else { "?" })
            }
            Some(value) => (0, value),
        };
        // SAFETY: token is borrowed only until this call returns.
        let (op, trap) = unsafe {
            let op = bird_cli_word(mode | literal as u64, token.as_ptr(), token.len());
            (op, birdlogic_last_trap_code())
        };
        match (trap, op) {
            (0, 1) => break,
            (0, 2) => index += 1,
            (0, 3) => index += 2,
            (0, 4) => {
                literal = true;
                index += 1;
            }
            (0, 5) => {
                args.insert(index, "read".into());
                break;
            }
            _ => {
                return Err(super::CliError::runtime(
                    "Could not interpret command arguments",
                ));
            }
        }
    }
    Ok(args)
}

pub(super) fn transport_text(info: &bird_core::TransportInfo) -> Option<String> {
    panel(4, info, 1)
}

pub(super) fn identity_text(user: &bird_core::CurrentUser, source: &str) -> Option<String> {
    panel(5, &serde_json::json!({"user":user,"source":source}), 1)
}

pub(super) fn query_text(snapshot: &bird_core::QueryIdSnapshot) -> Option<String> {
    // Retain Path::display for non-UTF8 paths. Exclude all discovery data.
    panel(
        6,
        &serde_json::json!({
            "cached":snapshot.cached,"path":snapshot.cache_path.display().to_string(),
            "time":snapshot.fetched_at,"fresh":snapshot.is_fresh,"ops":snapshot.ids.len(),
            "feature_path":snapshot.features_path.display().to_string(),
            "features":snapshot.features,
        }),
        1,
    )
}

pub(super) fn check_text(
    auth: bool,
    csrf: bool,
    source: Option<&str>,
    warnings: &[String],
) -> Option<String> {
    panel(
        7,
        &serde_json::json!({"has_auth":auth,"has_ct0":csrf,"source":source,"warnings":warnings}),
        2,
    )
}

pub(super) fn receipt(action: super::Receipt, identifier: &str) -> String {
    // The action has already succeeded. A renderer failure can never turn
    // that into a reported failure and prompt a duplicate submission.
    call(
        bird_receipt,
        action as u64,
        identifier.as_bytes(),
        identifier.len() + 96,
    )
    .filter(|bytes| !bytes.is_empty())
    .and_then(|bytes| String::from_utf8(bytes).ok())
    .unwrap_or_else(|| "[ok] Operation completed successfully.".to_owned())
}

pub(super) fn format_stats_line(tweet: &TweetData) -> String {
    panel(
        8,
        &[
            tweet.like_count.unwrap_or(0),
            tweet.retweet_count.unwrap_or(0),
            tweet.reply_count.unwrap_or(0),
        ],
        1,
    )
    .unwrap_or_default()
}
