//! Portable host and independent differential reference. Excluded from
//! Blood releases.
use super::*;

pub(super) fn selected(mode: Mode, root: &Value) -> Option<&Value> {
    let data = root.get("data")?;
    let rows = match mode {
        Likes | Owners | People => data.get("user")?.get("result")?.get("timeline")?,
        Folder => data.get("bookmark_collection_timeline")?,
        Bookmarks => data.get("bookmark_timeline_v2")?,
        ListFeed => data.get("list")?.get("tweets_timeline")?,
        About => {
            return data
                .get("user_result_by_screen_name")?
                .get("result")?
                .get("about_profile");
        }
        Detail => {
            return data
                .get("tweetResult")
                .and_then(|x| x.get("result"))
                .or_else(|| {
                    data.get("threaded_conversation_with_injections_v2")?
                        .get("instructions")
                });
        }
        Strict => return None,
    };
    rows.get("timeline")?
        .get("instructions")
        .filter(|x| x.is_array())
}

pub(crate) fn decide(args: [u64; 7], message: &str, state: &mut [u64; 5]) -> u64 {
    let [kind, event, status, has, cursor, first, count] = args;
    let Some(&mode) = [
        Likes, ListFeed, Bookmarks, Folder, Owners, People, About, Strict, Detail,
    ]
    .get(kind.wrapping_sub(1) as usize) else {
        return 0;
    };
    let [attempt, stale, empty, remember, pass] = state;
    *remember = 1;
    let strict_miss = || {
        message.contains("query: unspecified")
            || message.contains("GRAPHQL_VALIDATION_FAILED")
            || message.contains("must be defined")
    };
    let verify = mode == Bookmarks && *pass == 0;
    match event {
        OPEN => {}
        DECODE_ERROR => return if verify { VERIFY } else { FAIL },
        OFFLINE if matches!(mode, Detail | Strict) => return FAIL,
        OFFLINE => {}
        HTTP_ERROR if status == 404 => {
            if !matches!(mode, Folder | Bookmarks) {
                *stale = 1
            }
        }
        HTTP_ERROR if mode == Strict => {
            if status != 400 || (!strict_miss() && !message.contains("rawQuery")) {
                return FAIL;
            }
            *stale = 1;
        }
        HTTP_ERROR if mode == Detail => return FAIL,
        HTTP_ERROR => {
            if matches!(mode, Owners | About | People) && message_suggests_stale_query_id(message) {
                *stale = 1
            }
        }
        EMPTY_PAGE if mode == Bookmarks => {
            if *empty == 0 {
                *empty = 1 + u64::from(has != 0)
            }
        }
        CONTENT if mode == Bookmarks && has == 0 => {}
        CONTENT => return PROJECT,
        WARNINGS
            if has != 0
                && matches!(
                    mode,
                    Likes | ListFeed | Bookmarks | Folder | Owners | Detail
                ) =>
        {
            return PROJECT;
        }
        WARNINGS => match mode {
            Detail => return FAIL,
            Folder => {
                if message.contains("Variable \"$count\"") {
                    *remember = 0
                } else if cursor != 0 && message.contains("Variable \"$cursor\"") {
                    return REJECT_CURSOR;
                }
            }
            Strict if strict_miss() => *stale = 1,
            Strict => return FAIL,
            Bookmarks | ListFeed => {}
            _ => {
                if message_suggests_stale_query_id(message) {
                    *stale = 1
                }
            }
        },
        _ => return 0,
    }
    if event != OPEN {
        *attempt += 1
    }
    let index = if matches!(mode, Folder | Detail) {
        *attempt / 2
    } else {
        *attempt
    };
    if index < count {
        return if matches!(mode, Folder | Bookmarks) {
            SEND_RETRY
        } else {
            SEND
        };
    }
    if verify && (*empty == 0 || (*empty == 1 && first != 0)) {
        return VERIFY;
    }
    if mode == Bookmarks && *empty != 0 {
        return USE_SAVED;
    }
    if *pass == 0 && (*stale != 0 || matches!(mode, Folder | Detail)) {
        return REFRESH;
    }
    if matches!(mode, Detail | Strict) {
        UNRESOLVED
    } else {
        FAIL
    }
}
