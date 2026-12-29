//! Portable implementation for hosts without the Apple Silicon Dune SDK.
//! Compiled as the differential reference in Mac tests.
use super::{TweetData, tweet_sort_key};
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
