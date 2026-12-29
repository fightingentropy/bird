//! Reference for portable builds and the offline parity tests.
use super::{Batch, Item, Kind, Plan};
use std::collections::BTreeSet;

pub(crate) fn collect<T: Item>(
    plan: Plan<'_>,
    mut read: impl FnMut(usize, Option<String>, usize) -> Batch<T>,
) -> Batch<T> {
    use Kind::*;
    let Plan {
        kind,
        count,
        cursor: initial,
        max,
        delay,
        focus,
    } = plan;
    let unlimited = match kind {
        Thread | Replies => true,
        UserPosts => false,
        Bookmarks | Folder => max.is_some() || initial.is_some(),
        _ => max.is_some(),
    };
    let max = if kind == UserPosts {
        Some(max.unwrap_or(count.div_ceil(20).max(1)).min(10))
    } else {
        max
    };
    let mut output = Vec::new();
    let mut seen = BTreeSet::new();
    let mut visited: BTreeSet<_> = initial.iter().cloned().collect();
    let mut cursor = initial;
    let mut next_cursor = None;
    let mut pages = 0;
    let mut root = None;
    while unlimited || output.len() < count {
        if pages > 0 && !delay.is_zero() {
            std::thread::sleep(delay);
        }
        let amount = if unlimited {
            20
        } else if kind == Users {
            count - output.len()
        } else {
            20.min(count - output.len())
        };
        let (mut rows, next) = read(amount, cursor.clone(), pages)?;
        if kind == Replies {
            rows.retain(|row| row.parent() == Some(focus));
        } else if kind == Thread {
            let key = root.get_or_insert_with(|| {
                rows.iter()
                    .find(|row| row.item_key() == focus)
                    .and_then(Item::conversation)
                    .unwrap_or(focus)
                    .to_owned()
            });
            rows.retain(|row| row.conversation() == Some(key.as_str()));
            rows.sort_by_key(|row| crate::client::tweet_id_sort_key(row.item_key()));
        }
        let start = output.len();
        let mut rows = rows.into_iter();
        for row in rows.by_ref() {
            if seen.insert(row.item_key().to_owned()) {
                output.push(row);
                if !unlimited && output.len() >= count {
                    break;
                }
            }
        }
        pages += 1;
        let limit = max.is_some_and(|m| pages >= m);
        if kind == Bookmarks {
            let repeated = next.as_ref().is_some_and(|s| !visited.insert(s.clone()));
            if let Some(stop) =
                crate::client::bookmark_stop_cursor(next.as_deref(), repeated, limit)
            {
                next_cursor = stop;
                break;
            }
        } else if kind == UserPosts && output.len() >= count {
            if rows.next().is_none() && next != cursor {
                next_cursor = next;
            }
            break;
        } else if next.is_none() || next == cursor || output.len() == start || limit {
            next_cursor = if kind == Folder && !limit { None } else { next };
            break;
        }
        cursor = next;
        next_cursor = cursor.clone();
    }
    Ok((output, next_cursor))
}
