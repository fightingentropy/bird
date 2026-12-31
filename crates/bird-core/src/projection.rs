//! Apple Silicon services use the Blood reader. The portable parser is
//! compiled only for the test oracle or when the `blood` feature is disabled.
#[cfg(any(not(bird_blood), test))]
use crate::portable_parser as portable;
use crate::types::{NewsItem, TweetData, TweetsPage, TwitterList, UsersPage};
use serde_json::Value;

#[derive(Debug)]
pub(crate) struct ProjectionError;
impl std::fmt::Display for ProjectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Could not read the response")
    }
}
impl std::error::Error for ProjectionError {}
type Result<T> = std::result::Result<T, ProjectionError>;

#[cfg(bird_blood)]
unsafe extern "C" {
    fn birdlogic_last_trap_code() -> i32;
}
#[cfg(bird_blood)]
#[path = "borrowed.rs"]
mod borrowed;
#[cfg(bird_blood)]
pub(crate) use borrowed::{contact, media_next};

#[cfg(bird_blood)]
mod apple {
    use super::borrowed::posts;
    use super::*;
    #[cfg(test)]
    pub const TIMELINE: u64 = 0;
    pub const SINGLE: u64 = 1;
    pub fn read_payload(mode: u64, input: &Value) -> Result<Option<&Value>> {
        borrowed::locate(100 + mode, std::slice::from_ref(input), "")
    }

    pub fn normalize_quote_depth(value: Option<usize>) -> usize {
        value.unwrap_or(1)
    }
    pub fn tweet_page(input: Option<&[Value]>, depth: usize, raw: bool) -> Result<TweetsPage> {
        borrowed::project(2, input.unwrap_or_default(), depth, raw).ok_or(ProjectionError)
    }
    #[cfg(test)]
    pub fn parse_tweets_from_instructions(
        input: Option<&[Value]>,
        depth: usize,
        raw: bool,
    ) -> Result<Vec<TweetData>> {
        posts(TIMELINE, input.unwrap_or_default(), depth, raw).ok_or(ProjectionError)
    }
    pub fn map_tweet_result(row: &Value, depth: usize, raw: bool) -> Result<Option<TweetData>> {
        Ok(posts(SINGLE, std::slice::from_ref(row), depth, raw)
            .ok_or(ProjectionError)?
            .pop())
    }
    pub fn user_page(input: Option<&[Value]>) -> Result<UsersPage> {
        Ok(borrowed::directory(2, input.unwrap_or_default())
            .ok_or(ProjectionError)?
            .0)
    }
    pub fn parse_lists_from_instructions(input: Option<&[Value]>) -> Result<Vec<TwitterList>> {
        Ok(borrowed::directory(3, input.unwrap_or_default())
            .ok_or(ProjectionError)?
            .1)
    }
    #[cfg(test)]
    pub fn extract_cursor_from_instructions(
        input: Option<&[Value]>,
        kind: &str,
    ) -> Result<Option<String>> {
        Ok(borrowed::locate(0, input.unwrap_or_default(), kind)?
            .and_then(Value::as_str)
            .map(str::to_owned))
    }
    pub fn find_tweet_in_instructions(input: Option<&[Value]>, id: &str) -> Result<Option<Value>> {
        Ok(borrowed::locate(1, input.unwrap_or_default(), id)?.cloned())
    }
}

#[cfg(not(bird_blood))]
mod other {
    use super::*;
    pub use portable::normalize_quote_depth;
    pub fn tweet_page(input: Option<&[Value]>, depth: usize, raw: bool) -> Result<TweetsPage> {
        Ok(TweetsPage {
            tweets: portable::parse_tweets_from_instructions(input, depth, raw),
            next_cursor: portable::extract_cursor_from_instructions(input, "Bottom"),
        })
    }
    pub fn map_tweet_result(row: &Value, depth: usize, raw: bool) -> Result<Option<TweetData>> {
        Ok(portable::map_tweet_result(row, depth, raw))
    }
    pub fn user_page(input: Option<&[Value]>) -> Result<UsersPage> {
        Ok(UsersPage {
            users: portable::parse_users_from_instructions(input),
            next_cursor: portable::extract_cursor_from_instructions(input, "Bottom"),
        })
    }
    pub fn parse_lists_from_instructions(input: Option<&[Value]>) -> Result<Vec<TwitterList>> {
        Ok(portable::parse_lists_from_instructions(input))
    }
    pub fn find_tweet_in_instructions(input: Option<&[Value]>, id: &str) -> Result<Option<Value>> {
        Ok(portable::find_tweet_in_instructions(input, id))
    }
}
#[cfg(bird_blood)]
pub use apple::*;
#[cfg(not(bird_blood))]
pub use other::*;
#[cfg(any(not(bird_blood), test))]
#[path = "portable_news.rs"]
mod portable_news;

pub fn news(
    timeline: Option<&Value>,
    source: &str,
    max: usize,
    ai_only: bool,
    raw: bool,
) -> Result<Vec<NewsItem>> {
    #[cfg(bird_blood)]
    {
        borrowed::news(timeline, source, max, ai_only, raw).ok_or(ProjectionError)
    }
    #[cfg(not(bird_blood))]
    {
        Ok(portable_news::parse_news_items_from_timeline(
            timeline, source, max, ai_only, raw,
        ))
    }
}

pub fn rest_users(data: &Value) -> Result<crate::types::UsersPage> {
    #[cfg(bird_blood)]
    {
        borrowed::rest_users(data).ok_or(ProjectionError)
    }
    #[cfg(not(bird_blood))]
    {
        Ok(portable::rest_users(data))
    }
}

#[cfg(all(test, bird_blood))]
#[path = "projection_checks.rs"]
mod projection_checks;
