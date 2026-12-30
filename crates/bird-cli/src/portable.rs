//! Portable implementation for hosts without the Apple Silicon Blood SDK.
//! Compiled as the differential reference in Mac tests.
use super::{AboutProfile, NewsItem, TweetData, TwitterList, TwitterUser};
use std::collections::{BTreeSet, HashMap};
use std::fmt::{self, Write as _};

pub(super) fn filter_author_chain(
    tweets: &[TweetData],
    bookmarked_tweet: &TweetData,
) -> Vec<TweetData> {
    let author = bookmarked_tweet.author.username.as_str();
    let by_id = tweets
        .iter()
        .cloned()
        .map(|tweet| (tweet.id.clone(), tweet))
        .collect::<HashMap<_, _>>();
    let mut chain_ids = BTreeSet::new();
    let mut current = Some(bookmarked_tweet);
    while let Some(tweet) = current {
        if tweet.author.username != author {
            break;
        }
        chain_ids.insert(tweet.id.clone());
        let Some(parent_id) = tweet.in_reply_to_status_id.as_deref() else {
            break;
        };
        let Some(parent) = by_id.get(parent_id) else {
            break;
        };
        if parent.author.username != author {
            break;
        }
        current = Some(parent);
    }

    let mut changed = true;
    while changed {
        changed = false;
        for tweet in tweets {
            if tweet.author.username != author || chain_ids.contains(&tweet.id) {
                continue;
            }
            if tweet
                .in_reply_to_status_id
                .as_deref()
                .is_some_and(|parent_id| chain_ids.contains(parent_id))
            {
                chain_ids.insert(tweet.id.clone());
                changed = true;
            }
        }
    }

    let mut filtered = tweets
        .iter()
        .filter(|tweet| chain_ids.contains(&tweet.id))
        .cloned()
        .collect::<Vec<_>>();
    filtered.sort_by_key(tweet_sort_key);
    filtered
}

pub(super) fn filter_author_only(
    tweets: &[TweetData],
    bookmarked_tweet: &TweetData,
) -> Vec<TweetData> {
    let author = bookmarked_tweet.author.username.as_str();
    tweets
        .iter()
        .filter(|tweet| tweet.author.username == author)
        .cloned()
        .collect()
}

pub(super) fn filter_full_chain(
    tweets: &[TweetData],
    bookmarked_tweet: &TweetData,
    include_ancestor_branches: bool,
) -> Vec<TweetData> {
    let by_id = tweets
        .iter()
        .cloned()
        .map(|tweet| (tweet.id.clone(), tweet))
        .collect::<HashMap<_, _>>();
    let mut replies_by_parent: HashMap<String, Vec<TweetData>> = HashMap::new();
    for tweet in tweets {
        let Some(parent_id) = tweet.in_reply_to_status_id.as_deref() else {
            continue;
        };
        replies_by_parent
            .entry(parent_id.to_owned())
            .or_default()
            .push(tweet.clone());
    }

    let mut chain_ids = BTreeSet::new();
    let mut ancestor_ids = Vec::new();
    chain_ids.insert(bookmarked_tweet.id.clone());
    let mut current = bookmarked_tweet.clone();
    while let Some(parent_id) = current.in_reply_to_status_id.as_deref() {
        let Some(parent) = by_id.get(parent_id) else {
            break;
        };
        if chain_ids.insert(parent.id.clone()) {
            ancestor_ids.push(parent.id.clone());
        }
        current = parent.clone();
    }

    add_descendants(
        &mut chain_ids,
        &replies_by_parent,
        std::slice::from_ref(&bookmarked_tweet.id),
    );
    if include_ancestor_branches {
        for ancestor_id in ancestor_ids {
            add_descendants(&mut chain_ids, &replies_by_parent, &[ancestor_id]);
        }
    }

    let mut filtered = tweets
        .iter()
        .filter(|tweet| chain_ids.contains(&tweet.id))
        .cloned()
        .collect::<Vec<_>>();
    filtered.sort_by_key(tweet_sort_key);
    filtered
}

fn add_descendants(
    chain_ids: &mut BTreeSet<String>,
    replies_by_parent: &HashMap<String, Vec<TweetData>>,
    start_ids: &[String],
) {
    let mut queue = start_ids.to_vec();
    while let Some(current_id) = queue.pop() {
        chain_ids.insert(current_id.clone());
        if let Some(replies) = replies_by_parent.get(&current_id) {
            for reply in replies {
                if chain_ids.insert(reply.id.clone()) {
                    queue.push(reply.id.clone());
                }
            }
        }
    }
}

pub(super) fn add_thread_metadata(
    mut tweet: TweetData,
    all_conversation_tweets: &[TweetData],
) -> TweetData {
    let author = tweet.author.username.clone();
    let has_self_replies = all_conversation_tweets.iter().any(|candidate| {
        candidate.in_reply_to_status_id.as_deref() == Some(tweet.id.as_str())
            && candidate.author.username == author
    });
    let is_root = tweet.in_reply_to_status_id.is_none();
    let thread_position = if is_root && !has_self_replies {
        "standalone"
    } else if is_root {
        "root"
    } else if has_self_replies {
        "middle"
    } else {
        "end"
    };

    tweet.is_thread = Some(has_self_replies || !is_root);
    tweet.thread_position = Some(thread_position.to_owned());
    tweet.has_self_replies = Some(has_self_replies);
    tweet.thread_root_id = Some(
        tweet
            .conversation_id
            .clone()
            .unwrap_or_else(|| tweet.id.clone()),
    );
    tweet
}

pub(super) fn unique_tweets(tweets: Vec<TweetData>) -> Vec<TweetData> {
    let mut seen = BTreeSet::new();
    let mut unique = Vec::new();
    for tweet in tweets {
        if seen.insert(tweet.id.clone()) {
            unique.push(tweet);
        }
    }
    unique
}

pub(super) fn write_tweets(
    out: &mut String,
    tweets: &[TweetData],
    show_separator: bool,
) -> fmt::Result {
    for tweet in tweets {
        writeln!(
            out,
            "\n@{} ({}):",
            clean_text(&tweet.author.username),
            clean_text(&tweet.author.name)
        )?;
        if let Some(article) = tweet.article.as_ref() {
            if tweet.text.starts_with(&article.title) {
                writeln!(out, "Article: {}", clean_text(&tweet.text))?;
            } else {
                writeln!(out, "Article: {}", clean_text(&article.title))?;
                if let Some(preview) = article.preview_text.as_deref() {
                    writeln!(out, "   {}", clean_text(preview))?;
                }
            }
        } else {
            writeln!(out, "{}", clean_text(&tweet.text))?;
        }
        if let Some(media) = tweet.media.as_ref() {
            for item in media {
                writeln!(
                    out,
                    "{} {}",
                    media_label(&item.media_type),
                    clean_text(&item.url)
                )?;
            }
        }
        if let Some(quoted) = tweet.quoted_tweet.as_deref() {
            writeln!(out, "> QT @{}:", clean_text(&quoted.author.username))?;
            let quoted_text = quoted
                .article
                .as_ref()
                .map(|article| format!("Article: {}", article.title))
                .unwrap_or_else(|| quoted.text.clone());
            for line in truncate_text(&quoted_text, 280).lines().take(4) {
                writeln!(out, "> {line}")?;
            }
            if let Some(media) = quoted.media.as_ref() {
                for item in media {
                    writeln!(
                        out,
                        "> {} {}",
                        media_label(&item.media_type),
                        clean_text(&item.url)
                    )?;
                }
            }
            writeln!(
                out,
                "> https://x.com/{}/status/{}",
                clean_text(&quoted.author.username),
                clean_text(&quoted.id)
            )?;
        }
        if let Some(created_at) = tweet.created_at.as_deref() {
            writeln!(out, "date: {}", clean_text(created_at))?;
        }
        writeln!(
            out,
            "url: https://x.com/{}/status/{}",
            clean_text(&tweet.author.username),
            clean_text(&tweet.id)
        )?;
        if show_separator {
            writeln!(out, "{}", "─".repeat(50))?;
        }
    }
    Ok(())
}

fn media_label(media_type: &str) -> &'static str {
    match media_type {
        "video" => "VIDEO:",
        "animated_gif" => "GIF:",
        _ => "PHOTO:",
    }
}

/// Removes control characters (C0, DEL and C1, including ESC) from text that
/// came from a remote account so it cannot drive the terminal. Newline and tab
/// are kept; carriage return is dropped because it can overwrite earlier output.
pub(super) fn clean_text(value: &str) -> String {
    value
        .chars()
        .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\t'))
        .collect()
}

pub(super) fn truncate_text(value: &str, max_len: usize) -> String {
    let mut truncated = clean_text(value)
        .chars()
        .take(max_len + 1)
        .collect::<String>();
    if truncated.chars().count() > max_len {
        truncated = truncated.chars().take(max_len).collect::<String>();
        truncated.push_str("...");
    }
    truncated
}

fn tweet_sort_key(tweet: &TweetData) -> (i32, u32, u32, u32, u32, u32, String) {
    let (year, month, day, hour, minute, second) =
        parse_created_at(tweet.created_at.as_deref()).unwrap_or((0, 0, 0, 0, 0, 0));
    (year, month, day, hour, minute, second, tweet.id.clone())
}

fn parse_created_at(value: Option<&str>) -> Option<(i32, u32, u32, u32, u32, u32)> {
    let value = value?;
    let mut parts = value.split_whitespace();
    let _weekday = parts.next()?;
    let month = month_number(parts.next()?)?;
    let day = parts.next()?.parse::<u32>().ok()?;
    let time = parts.next()?;
    let _offset = parts.next()?;
    let year = parts.next()?.parse::<i32>().ok()?;
    let mut time_parts = time.split(':');
    let hour = time_parts.next()?.parse::<u32>().ok()?;
    let minute = time_parts.next()?.parse::<u32>().ok()?;
    let second = time_parts.next()?.parse::<u32>().ok()?;
    Some((year, month, day, hour, minute, second))
}

fn month_number(value: &str) -> Option<u32> {
    match value {
        "Jan" => Some(1),
        "Feb" => Some(2),
        "Mar" => Some(3),
        "Apr" => Some(4),
        "May" => Some(5),
        "Jun" => Some(6),
        "Jul" => Some(7),
        "Aug" => Some(8),
        "Sep" => Some(9),
        "Oct" => Some(10),
        "Nov" => Some(11),
        "Dec" => Some(12),
        _ => None,
    }
}

pub(super) fn sort_tweets(rows: &mut [TweetData]) {
    rows.sort_by_key(tweet_sort_key);
}

macro_rules! line {
    ($buffer:expr, $($tokens:tt)*) => { writeln!($buffer, $($tokens)*).ok()? };
}

pub(super) fn about_profile_text(profile: &AboutProfile, handle: &str) -> Option<String> {
    let mut out = String::new();

    line!(out, "[info] Account information for @{handle}:");
    if let Some(value) = profile.account_based_in.as_deref() {
        line!(out, "  Account based in: {}", clean_text(value));
    }
    if let Some(value) = profile.created_country_accurate {
        line!(
            out,
            "  Creation country accurate: {}",
            if value { "Yes" } else { "No" }
        );
    }
    if let Some(value) = profile.location_accurate {
        line!(
            out,
            "  Location accurate: {}",
            if value { "Yes" } else { "No" }
        );
    }
    if let Some(value) = profile.source.as_deref() {
        line!(out, "source: {}", clean_text(value));
    }
    if let Some(value) = profile.learn_more_url.as_deref() {
        line!(out, "  Learn more: {}", clean_text(value));
    }
    Some(out)
}
pub(super) fn users_text(users: &[TwitterUser]) -> Option<String> {
    let mut out = String::new();

    for user in users {
        line!(
            out,
            "@{} ({})",
            clean_text(&user.username),
            clean_text(&user.name)
        );
        if let Some(description) = user.description.as_deref() {
            line!(out, "  {}", truncate_text(description, 100));
        }
        if let Some(followers) = user.followers_count {
            line!(out, "  [info] {} followers", followers);
        }
        line!(out, "{}", "─".repeat(50));
    }
    Some(out)
}
pub(super) fn lists_text(lists: &[TwitterList]) -> Option<String> {
    let mut out = String::new();

    for list in lists {
        let visibility = if list.is_private == Some(true) {
            "[private]"
        } else {
            "[public]"
        };
        line!(out, "{} {}", clean_text(&list.name), visibility);
        if let Some(description) = list.description.as_deref() {
            line!(out, "  {}", truncate_text(description, 100));
        }
        line!(out, "  [info] {} members", list.member_count.unwrap_or(0));
        if let Some(owner) = list.owner.as_ref() {
            line!(out, "  Owner: @{}", clean_text(&owner.username));
        }
        line!(out, "  https://x.com/i/lists/{}", clean_text(&list.id));
        line!(out, "{}", "─".repeat(50));
    }
    Some(out)
}
pub(super) fn news_items_text(items: &[NewsItem], tweet_limit: Option<usize>) -> Option<String> {
    let mut out = String::new();

    for item in items {
        let category = item
            .category
            .as_deref()
            .map(|value| format!("[{value}]"))
            .unwrap_or_default();
        line!(
            out,
            "\n{} {}",
            clean_text(&category),
            clean_text(&item.headline)
        );
        if let Some(description) = item.description.as_deref() {
            line!(out, "  {}", clean_text(description));
        }
        let mut meta = Vec::new();
        if let Some(time_ago) = item.time_ago.as_deref() {
            meta.push(clean_text(time_ago));
        }
        if let Some(post_count) = item.post_count {
            meta.push(format!("{} posts", format_post_count(post_count)));
        }
        if !meta.is_empty() {
            line!(out, "  {}", meta.join(" | "));
        }
        if let Some(url) = item.url.as_deref() {
            line!(out, "  url: {}", clean_text(url));
        }
        if let Some(tweets) = item.tweets.as_ref()
            && !tweets.is_empty()
        {
            line!(out, "  Related tweets:");
            let limit = tweet_limit.unwrap_or(tweets.len());
            for tweet in tweets.iter().take(limit) {
                line!(
                    out,
                    "    @{}: {}",
                    clean_text(&tweet.author.username),
                    truncate_text(&tweet.text, 100)
                );
            }
        }
        line!(out, "{}", "─".repeat(50));
    }
    Some(out)
}
fn format_post_count(count: u64) -> String {
    if count >= 1_000_000 {
        return format!("{:.1}M", count as f64 / 1_000_000f64);
    }
    if count >= 1_000 {
        return format!("{:.1}K", count as f64 / 1_000f64);
    }
    count.to_string()
}

// Original service-side algorithm, also used as the Mac regression oracle.
pub(super) fn finish_bookmarks(
    expanded_results: Vec<TweetData>,
    thread_cache: &HashMap<String, Vec<TweetData>>,
    thread_meta: bool,
    sort_chronological: bool,
) -> super::CliResult<Vec<TweetData>> {
    let mut final_results = if thread_meta {
        expanded_results
            .iter()
            .cloned()
            .map(|tweet| {
                let cache_key = tweet
                    .conversation_id
                    .clone()
                    .unwrap_or_else(|| tweet.id.clone());
                let conversation_tweets = thread_cache
                    .get(&cache_key)
                    .cloned()
                    .unwrap_or_else(|| vec![tweet.clone()]);
                add_thread_metadata(tweet, &conversation_tweets)
            })
            .collect::<Vec<_>>()
    } else {
        expanded_results
    };

    final_results = unique_tweets(final_results);
    if sort_chronological {
        sort_tweets(&mut final_results);
    }

    Ok(final_results)
}

pub(super) fn bookmark_steps(
    args: super::BookmarkArgs,
) -> super::CliResult<[super::BookmarkStep; 2]> {
    use super::SelectionMode::*;
    let expand =
        args.expand_root_only || args.author_chain || args.author_only || args.full_chain_only;
    Ok([true, false].map(|is_root| {
        let load =
            (expand || args.thread_meta) && (!args.expand_root_only || is_root || args.thread_meta);
        let selection = if !expand || (args.expand_root_only && !is_root) {
            Original
        } else if args.author_chain {
            AuthorChain
        } else {
            match (
                args.full_chain_only,
                args.include_ancestor_branches,
                args.author_only,
            ) {
                (false, _, false) => All,
                (false, _, true) => SameAuthor,
                (true, false, false) => Linear,
                (true, true, false) => Branched,
                (true, false, true) => LinearAuthor,
                (true, true, true) => BranchedAuthor,
            }
        };
        super::BookmarkStep { load, selection }
    }))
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
        SameAuthor => filter_author_only(rows, root),
        AuthorChain => filter_author_chain(rows, root),
        _ => {
            let result = filter_full_chain(rows, root, matches!(mode, Branched | BranchedAuthor));
            if matches!(mode, LinearAuthor | BranchedAuthor) {
                filter_author_only(&result, root)
            } else {
                result
            }
        }
    }
}

pub(super) fn extract_tweet_id(input: &str) -> String {
    for needle in ["twitter.com/", "x.com/"] {
        if let Some(index) = input.find(needle) {
            let tail = &input[index + needle.len()..];
            if let Some(status_index) = tail.find("/status/") {
                let id = tail[status_index + "/status/".len()..]
                    .chars()
                    .take_while(|ch| ch.is_ascii_digit())
                    .collect::<String>();
                if !id.is_empty() {
                    return id;
                }
            }
            if let Some(status_index) = tail.find("/web/status/") {
                let id = tail[status_index + "/web/status/".len()..]
                    .chars()
                    .take_while(|ch| ch.is_ascii_digit())
                    .collect::<String>();
                if !id.is_empty() {
                    return id;
                }
            }
        }
    }
    input.to_owned()
}

pub(super) fn extract_list_id(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.len() >= 5 && trimmed.chars().all(|ch| ch.is_ascii_digit()) {
        return Some(trimmed.to_owned());
    }

    for needle in ["twitter.com/i/lists/", "x.com/i/lists/"] {
        if let Some(index) = trimmed.find(needle) {
            let id = trimmed[index + needle.len()..]
                .chars()
                .take_while(|ch| ch.is_ascii_digit())
                .collect::<String>();
            if id.len() >= 5 {
                return Some(id);
            }
        }
    }

    None
}

pub(super) fn extract_bookmark_folder_id(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.len() >= 5 && trimmed.chars().all(|ch| ch.is_ascii_digit()) {
        return Some(trimmed.to_owned());
    }

    for needle in ["twitter.com/i/bookmarks/", "x.com/i/bookmarks/"] {
        if let Some(index) = trimmed.find(needle) {
            let id = trimmed[index + needle.len()..]
                .chars()
                .take_while(|ch| ch.is_ascii_digit())
                .collect::<String>();
            if id.len() >= 5 {
                return Some(id);
            }
        }
    }

    None
}

pub(super) fn normalize_handle(input: &str) -> Option<String> {
    let trimmed = input.trim().trim_start_matches('@');
    if trimmed.is_empty() || trimmed.len() > 15 {
        return None;
    }
    if trimmed
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

pub(super) fn is_bare_numeric_id(raw: &str) -> bool {
    !raw.is_empty() && raw.chars().all(|ch| ch.is_ascii_digit())
}

pub(super) fn detect_mime(path: &str) -> Option<String> {
    let path = path.to_ascii_lowercase();
    if path.ends_with(".jpg") || path.ends_with(".jpeg") {
        return Some("image/jpeg".to_owned());
    }
    if path.ends_with(".png") {
        return Some("image/png".to_owned());
    }
    if path.ends_with(".webp") {
        return Some("image/webp".to_owned());
    }
    if path.ends_with(".gif") {
        return Some("image/gif".to_owned());
    }
    if path.ends_with(".mp4") || path.ends_with(".m4v") {
        return Some("video/mp4".to_owned());
    }
    if path.ends_with(".mov") {
        return Some("video/quicktime".to_owned());
    }
    None
}

pub(super) fn validate_attachments(specs: &[super::MediaSpec]) -> super::CliResult<()> {
    let video_count = specs
        .iter()
        .filter(|media| media.mime.starts_with("video/"))
        .count();
    if video_count > 1 {
        return Err(super::CliError::usage("Only one video can be attached"));
    }
    if video_count == 1 && specs.len() > 1 {
        return Err(super::CliError::usage(
            "Video cannot be combined with other media",
        ));
    }
    if specs.len() > 4 {
        return Err(super::CliError::usage("Maximum 4 media attachments"));
    }

    Ok(())
}

pub(super) fn read_plan(
    kind: super::ReadKind,
    count: usize,
    all: bool,
    cursor: bool,
    max_pages: Option<usize>,
) -> super::CliResult<super::ReadPlan> {
    use super::{CliError, ReadKind::*, ReadPlan};
    let mut plan = ReadPlan {
        limit: count,
        ..Default::default()
    };
    if let News(args) = kind {
        if count == 0 {
            return Err(CliError::usage("--count must be a positive number"));
        }
        if args.tweets_per_item == 0 {
            return Err(CliError::usage(
                "--tweets-per-item must be a positive number",
            ));
        }
        for (on, name) in [
            (args.for_you, "forYou"),
            (args.news_only, "news"),
            (args.sports, "sports"),
            (args.entertainment, "entertainment"),
            (args.trending_only, "trending"),
        ] {
            if on {
                plan.tabs.push(name.to_owned());
            }
        }
        return Ok(plan);
    }
    if max_pages == Some(0) {
        return Err(CliError::usage(
            "Invalid --max-pages. Expected a positive integer.",
        ));
    }
    let positive = || {
        if count == 0 {
            Err(CliError::usage(
                "Invalid --count. Expected a positive integer.",
            ))
        } else {
            Ok(())
        }
    };
    plan.pages = max_pages;
    plan.paged = all || cursor;
    match kind {
        Feed | List => {
            if matches!(kind, List) {
                plan.paged |= max_pages.is_some();
            }
            if max_pages.is_some() && !plan.paged {
                return Err(CliError::usage("--max-pages requires --all or --cursor."));
            }
            if plan.paged {
                plan.limit = usize::MAX / 4;
            } else {
                positive()?;
            }
        }
        Users => {
            if max_pages.is_some() && !all {
                return Err(CliError::usage("--max-pages requires --all."));
            }
            positive()?;
            plan.pages = all.then_some(max_pages.unwrap_or(usize::MAX));
        }
        InvalidList => {
            return Err(CliError::usage(
                "Invalid list ID or URL. Expected numeric ID or https://x.com/i/lists/<id>.",
            ));
        }
        Thread => {
            plan.paged |= max_pages.is_some();
            if !plan.paged {
                plan.pages = Some(1);
            }
        }
        Profile => {
            positive()?;
            if count > 200 {
                return Err(CliError::usage(
                    "Invalid --count. Max 200 tweets per run (safety cap: 10 pages). Use --cursor to continue.",
                ));
            }
            if max_pages.is_some_and(|n| n > 10) {
                return Err(CliError::usage(
                    "Invalid --max-pages. Expected a positive integer (max: 10).",
                ));
            }
            plan.paged = cursor || max_pages.is_some() || count > 20;
        }
        Simple => positive()?,
        News(_) => unreachable!(),
    }
    Ok(plan)
}

use std::ffi::OsString;
const KNOWN_COMMANDS: &[&str] = &[
    "check",
    "transport",
    "whoami",
    "query-ids",
    "tweet",
    "reply",
    "unbookmark",
    "follow",
    "unfollow",
    "likes",
    "following",
    "followers",
    "about",
    "bookmarks",
    "lists",
    "list-timeline",
    "news",
    "trending",
    "home",
    "read",
    "replies",
    "thread",
    "search",
    "mentions",
    "user-tweets",
    "help",
];

pub(super) fn normalize_args(
    args: impl IntoIterator<Item = OsString>,
) -> super::CliResult<Vec<OsString>> {
    let args = args.into_iter().collect::<Vec<_>>();
    let mut normalized = Vec::with_capacity(args.len() + 1);
    let mut iter = args.into_iter();
    if let Some(program) = iter.next() {
        normalized.push(program);
    }

    let remaining = iter.collect::<Vec<_>>();
    let first_positional = first_positional_index(&remaining);
    if let Some(index) = first_positional
        && let Some(value) = remaining[index].to_str()
        && !KNOWN_COMMANDS.contains(&value)
        && !value.starts_with('-')
    {
        normalized.extend_from_slice(&remaining[..index]);
        normalized.push(OsString::from("read"));
        normalized.extend_from_slice(&remaining[index..]);
        return Ok(normalized);
    }

    normalized.extend(remaining);
    Ok(normalized)
}

fn first_positional_index(args: &[OsString]) -> Option<usize> {
    let mut index = 0usize;
    while index < args.len() {
        let Some(value) = args[index].to_str() else {
            index += 1;
            continue;
        };
        if value == "--" {
            return (index + 1 < args.len()).then_some(index + 1);
        }
        if consumes_next_global_option(value) {
            index += 2;
            continue;
        }
        if value.starts_with("--") {
            index += 1;
            continue;
        }
        if value.starts_with('-') && value.len() > 1 {
            index += 1;
            continue;
        }
        return Some(index);
    }
    None
}

fn consumes_next_global_option(value: &str) -> bool {
    matches!(
        value,
        "--credentials-fd"
            | "--chrome-profile"
            | "--chrome-profile-dir"
            | "--firefox-profile"
            | "--cookie-timeout"
            | "--cookie-source"
            | "--media"
            | "--alt"
            | "--timeout"
            | "--quote-depth"
    )
}

// Same wire format as the native Blood planner. This also serves as a
// differential reference on Apple Silicon.
pub(super) fn command(input: &[u8]) -> super::CliResult<super::reads::Route> {
    use super::{CliError, ReadKind::*, reads::Route};
    let v: serde_json::Value = serde_json::from_slice(input).map_err(anyhow::Error::from)?;
    let flag = |key: &str| v[key] == true;
    let name = v["operation"].as_str().unwrap_or_default();
    let raw = v["subject"].as_str();
    let subject = raw.unwrap_or_default();
    let mut route = Route {
        json: flag("json") || flag("json_full"),
        ..Default::default()
    };
    let count = v["count"]
        .as_u64()
        .unwrap_or(if matches!(name, "Thread" | "Replies") {
            0
        } else {
            1
        }) as usize;
    let kind = match name {
        "News" => News(serde_json::from_value(v.clone()).map_err(anyhow::Error::from)?),
        "ListTimeline" => match extract_list_id(subject) {
            Some(id) => {
                route.target = id;
                List
            }
            None => InvalidList,
        },
        "Search" | "Likes" | "Bookmarks" => Feed,
        "Following" | "Followers" => Users,
        "Thread" | "Replies" => Thread,
        "UserTweets" => Profile,
        _ => Simple,
    };
    let plan = read_plan(
        kind,
        count,
        flag("all"),
        flag("cursor"),
        v["max_pages"].as_u64().map(|n| n as usize),
    );
    match plan {
        Ok(p) => route.plan = p,
        Err(e) => {
            route.plan.issue = e.message;
            return Ok(route);
        }
    }
    route.empty=match name {
        "Likes"=>"No liked tweets found.",
        "Search"=>"No tweets found.",
        "Lists"=>"You do not own any lists.",
        "Following"|"Followers"=>{route.following=name=="Following";""}
        "Home"=>{
            route.following=flag("following");
            if route.following {"No tweets found in Following timeline."} else {"No tweets found in For You timeline."}
        }
        "ListTimeline"=>"No tweets found in this list.",
        "News"=>{
            if flag("with_tweets"){route.related=v["tweets_per_item"].as_u64().map(|n|n as usize);}
            ""
        }
        "Read"|"Replies"|"Thread"=>{
            route.target=extract_tweet_id(subject);
            match name {"Read"=>"Tweet not found.","Thread"=>"No thread tweets found.",_=>"No replies found."}
        }
        "UserTweets"|"About"=>{
            if let Some(handle)=normalize_handle(subject){
                if name=="UserTweets"{route.empty=format!("No tweets found for @{handle}.");}
                route.target=handle;
            }else{
                let field=if name=="About"{"username"}else{"handle"};
                route.plan.issue=format!("Invalid {field}: {subject}");
            }
            return Ok(route);
        }
        "Mentions"=>{
            if let Some(user)=raw{
                if let Some(handle)=normalize_handle(user){route.target=format!("@{handle}");}
                else{route.deferred="Invalid --user handle. Expected something like @erlinhoxha (letters, digits, underscore; max 15).".into();}
            } else {route.lookup=true;}
            "No mentions found."
        }
        "Bookmarks"=>{
            if let Some(folder)=raw {
                if let Some(id)=extract_bookmark_folder_id(folder){route.target=id;}
                else{
                    route.plan.issue="Invalid --folder-id. Expected numeric ID or https://x.com/i/bookmarks/<id>.".into();
                    return Ok(route)
                }
            }
            if flag("author_chain") && (flag("author_only") || flag("full_chain_only")){
                route.warnings.push("[warn] --author-chain already limits to the connected self-reply chain; other chain filters are redundant.".into());
            }
            if flag("include_ancestor_branches")&&!flag("full_chain_only"){
                route.warnings.push("[warn] --include-ancestor-branches only applies with --full-chain-only.".into());
            }
            if raw.is_some(){"No bookmarks found in folder."}else{"No bookmarks found."}
        }
        _=>return Err(CliError::runtime("Unexpected read command")),
    }.to_owned();
    Ok(route)
}

pub(super) fn transport_text(info: &bird_core::TransportInfo) -> Option<String> {
    let mut out = String::new();
    writeln!(out, "backend: {}", info.backend).ok()?;
    writeln!(out, "mode: {}", info.mode).ok()?;
    writeln!(out, "platform: {}", info.platform).ok()?;
    if let Some(profile) = &info.profile {
        writeln!(out, "profile: {profile}").ok()?;
    }
    if let Some(profile_source) = info.profile_source {
        writeln!(out, "profile_source: {profile_source}").ok()?;
    }
    writeln!(out, "scope: {}", info.scope).ok()?;
    writeln!(out, "valid: {}", info.valid).ok()?;
    if let Some(error) = &info.error {
        writeln!(out, "error: {}", clean_text(error)).ok()?;
    }
    Some(out)
}

pub(super) fn identity_text(
    user: &bird_core::CurrentUser,
    credential_source: &str,
) -> Option<String> {
    let mut out = String::new();
    writeln!(
        out,
        "user: @{} ({})",
        clean_text(&user.username),
        clean_text(&user.name)
    )
    .ok()?;
    writeln!(out, "user_id: {}", clean_text(&user.id)).ok()?;
    writeln!(out, "engine: graphql").ok()?;
    writeln!(out, "credentials: {credential_source}").ok()?;
    Some(out)
}

pub(super) fn query_text(snapshot: &bird_core::QueryIdSnapshot) -> Option<String> {
    let mut out = String::new();
    if !snapshot.cached {
        writeln!(out, "[warn] No cached query IDs yet.").ok()?;
        writeln!(out, "[info] Run: bird query-ids --fresh").ok()?;
        writeln!(out, "features_path: {}", snapshot.features_path.display()).ok()?;
        return Some(out);
    }
    writeln!(out, "[ok] GraphQL query IDs cached").ok()?;
    writeln!(out, "path: {}", snapshot.cache_path.display()).ok()?;
    if let Some(fetched_at) = snapshot.fetched_at.as_deref() {
        writeln!(out, "fetched_at: {fetched_at}").ok()?;
    }
    if let Some(is_fresh) = snapshot.is_fresh {
        writeln!(out, "fresh: {}", if is_fresh { "yes" } else { "no" }).ok()?;
    }
    writeln!(out, "ops: {}", snapshot.ids.len()).ok()?;
    writeln!(out, "features_path: {}", snapshot.features_path.display()).ok()?;
    writeln!(
        out,
        "features: {}",
        count_feature_overrides(&snapshot.features)
    )
    .ok()?;
    Some(out)
}

pub(super) fn check_text(
    auth: bool,
    csrf: bool,
    source: Option<&str>,
    warnings: &[String],
) -> Option<String> {
    let mut out = String::new();
    writeln!(out, "[info] Credential check").ok()?;
    writeln!(out, "{}", "-".repeat(40)).ok()?;
    if auth {
        writeln!(out, "[ok] auth_token: [REDACTED]").ok()?;
    } else {
        writeln!(out, "[err] auth_token: not found").ok()?;
    }
    if csrf {
        writeln!(out, "[ok] ct0: [REDACTED]").ok()?;
    } else {
        writeln!(out, "[err] ct0: not found").ok()?;
    }
    if let Some(source) = source {
        writeln!(out, "source: {}", clean_text(source)).ok()?;
    }
    if !warnings.is_empty() {
        writeln!(out, "\n[warn] Warnings:").ok()?;
        for warning in warnings {
            writeln!(out, "  - {}", warning).ok()?;
        }
    }
    if auth && csrf {
        writeln!(out, "\n[ok] Ready to tweet!").ok()?;
    } else {
        writeln!(out, "\n[err] Missing credentials. Options:").ok()?;
        writeln!(out, "  1. Login to x.com in Safari/Chrome/Firefox").ok()?;
        writeln!(out, "  2. Set AUTH_TOKEN and CT0 environment variables").ok()?;
        writeln!(
            out,
            "  3. Pass JSON through --credentials-stdin or an inherited --credentials-fd"
        )
        .ok()?;
    }
    Some(out)
}

fn count_feature_overrides(value: &serde_json::Value) -> usize {
    let mut count = 0usize;
    if let Some(global) = value.get("global").and_then(serde_json::Value::as_object) {
        count += global.len();
    }
    if let Some(sets) = value.get("sets").and_then(serde_json::Value::as_object) {
        for overrides in sets.values() {
            if let Some(map) = overrides.as_object() {
                count += map.len();
            }
        }
    }
    count
}

pub(super) fn format_stats_line(tweet: &TweetData) -> String {
    format!(
        "likes: {}  retweets: {}  replies: {}",
        tweet.like_count.unwrap_or(0),
        tweet.retweet_count.unwrap_or(0),
        tweet.reply_count.unwrap_or(0)
    )
}

pub(super) fn receipt(action: super::Receipt, identifier: &str) -> String {
    use super::Receipt::*;
    let name = clean_text(identifier);
    match action {
        Tweet => format!("[ok] Tweet posted successfully!\nurl: https://x.com/i/status/{name}"),
        Reply => format!("[ok] Reply posted successfully!\nurl: https://x.com/i/status/{name}"),
        Unbookmark => format!("[ok] Removed bookmark for {name}"),
        Follow => format!("[ok] Now following {name}"),
        Unfollow => format!("[ok] Unfollowed {name}"),
    }
}
