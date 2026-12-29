//! Original timeline reader for the portable service and differential tests.
use crate::client::{first_string, parse_post_count};
use crate::types::NewsItem;
use serde_json::Value;

pub(super) fn parse_news_items_from_timeline(
    timeline: Option<&Value>,
    source: &str,
    max_count: usize,
    ai_only: bool,
    include_raw: bool,
) -> Vec<NewsItem> {
    let instructions = timeline
        .and_then(|value| value.get("instructions"))
        .and_then(Value::as_array);
    let mut items = Vec::new();
    let mut seen = std::collections::BTreeSet::new();

    for instruction in instructions.unwrap_or(&Vec::new()) {
        let entries = instruction
            .get("entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_else(|| {
                instruction
                    .get("entry")
                    .cloned()
                    .map(|entry| vec![entry])
                    .unwrap_or_default()
            });
        for entry in entries {
            if items.len() >= max_count {
                break;
            }
            let entry_id = entry.get("entryId").and_then(Value::as_str);
            let Some(content) = entry.get("content") else {
                continue;
            };
            if let Some(item_content) = content.get("itemContent")
                && let Some(item) = parse_news_item_from_content(
                    item_content,
                    entry_id,
                    source,
                    &mut seen,
                    ai_only,
                    include_raw,
                )
            {
                items.push(item);
            }
            if let Some(content_items) = content.get("items").and_then(Value::as_array) {
                for item in content_items {
                    if items.len() >= max_count {
                        break;
                    }
                    let item_content = item
                        .get("itemContent")
                        .or_else(|| item.get("item").and_then(|value| value.get("itemContent")));
                    if let Some(item_content) = item_content
                        && let Some(item) = parse_news_item_from_content(
                            item_content,
                            entry_id,
                            source,
                            &mut seen,
                            ai_only,
                            include_raw,
                        )
                    {
                        items.push(item);
                    }
                }
            }
        }
        if items.len() >= max_count {
            break;
        }
    }

    items
}

fn parse_news_item_from_content(
    item_content: &Value,
    entry_id: Option<&str>,
    source: &str,
    seen_headlines: &mut std::collections::BTreeSet<String>,
    ai_only: bool,
    include_raw: bool,
) -> Option<NewsItem> {
    let headline = first_string(&[item_content.get("name"), item_content.get("title")])?;
    if !seen_headlines.insert(headline.clone()) {
        return None;
    }

    let social_context = item_content
        .get("social_context")
        .and_then(|value| value.get("text"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let has_news_category = social_context.contains("News") || social_context.contains("hours ago");
    let is_full_sentence = headline.split_whitespace().count() >= 5;
    let is_explicit_ai = item_content
        .get("is_ai_trend")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_ai_news = is_explicit_ai || (is_full_sentence && has_news_category);
    if ai_only && !is_ai_news {
        return None;
    }

    let trend_metadata = item_content.get("trend_metadata");
    let url = first_string(&[
        item_content
            .get("trend_url")
            .and_then(|value| value.get("url")),
        trend_metadata
            .and_then(|value| value.get("url"))
            .and_then(|value| value.get("url")),
    ]);

    let mut category = Some("Trending".to_owned());
    let mut time_ago = None;
    let mut post_count = None;

    for part in social_context
        .split('·')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        if part.contains("ago") {
            time_ago = Some(part.to_owned());
        } else if let Some(count) = parse_post_count(part) {
            post_count = Some(count);
        } else {
            category = Some(part.to_owned());
        }
    }

    if post_count.is_none() {
        post_count = trend_metadata
            .and_then(|value| value.get("meta_description"))
            .and_then(Value::as_str)
            .and_then(parse_post_count);
    }

    if let Some(domain_context) = trend_metadata
        .and_then(|value| value.get("domain_context"))
        .and_then(Value::as_str)
        && matches!(category.as_deref(), Some("Trending") | Some("News"))
    {
        category = Some(domain_context.to_owned());
    }
    if is_ai_news {
        category = Some(match category {
            Some(value) => format!("AI · {value}"),
            None => "AI".to_owned(),
        });
    }

    Some(NewsItem {
        id: url
            .clone()
            .or_else(|| entry_id.map(|entry_id| format!("{entry_id}-{headline}")))
            .unwrap_or_else(|| format!("{source}-{headline}")),
        headline,
        category,
        time_ago,
        post_count,
        description: first_string(&[item_content.get("description")]),
        url,
        tweets: None,
        raw: include_raw.then(|| item_content.clone()),
    })
}
