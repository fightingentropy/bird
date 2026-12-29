//! Apple Silicon services use the Blood reader. The portable parser is
//! compiled only for the test oracle or when the Dune feature is disabled.
#[cfg(any(not(bird_dune), test))]
use crate::portable_parser as portable;
use crate::types::{NewsItem, TweetData, TwitterList, TwitterUser};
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

#[cfg(bird_dune)]
unsafe extern "C" {
    fn birdlogic_last_trap_code() -> i32;
}
#[cfg(bird_dune)]
#[path = "borrowed.rs"]
mod borrowed;

#[cfg(bird_dune)]
mod apple {
    use super::borrowed::posts;
    use super::*;
    pub const TIMELINE: u64 = 0;
    pub const SINGLE: u64 = 1;

    pub fn normalize_quote_depth(value: Option<usize>) -> usize {
        value.unwrap_or(1)
    }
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
    pub fn parse_users_from_instructions(input: Option<&[Value]>) -> Result<Vec<TwitterUser>> {
        Ok(borrowed::directory(2, input.unwrap_or_default())
            .ok_or(ProjectionError)?
            .0)
    }
    pub fn parse_lists_from_instructions(input: Option<&[Value]>) -> Result<Vec<TwitterList>> {
        Ok(borrowed::directory(3, input.unwrap_or_default())
            .ok_or(ProjectionError)?
            .1)
    }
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

#[cfg(not(bird_dune))]
mod other {
    use super::*;
    pub use portable::normalize_quote_depth;
    pub fn parse_tweets_from_instructions(
        input: Option<&[Value]>,
        depth: usize,
        raw: bool,
    ) -> Result<Vec<TweetData>> {
        Ok(portable::parse_tweets_from_instructions(input, depth, raw))
    }
    pub fn map_tweet_result(row: &Value, depth: usize, raw: bool) -> Result<Option<TweetData>> {
        Ok(portable::map_tweet_result(row, depth, raw))
    }
    pub fn parse_users_from_instructions(input: Option<&[Value]>) -> Result<Vec<TwitterUser>> {
        Ok(portable::parse_users_from_instructions(input))
    }
    pub fn parse_lists_from_instructions(input: Option<&[Value]>) -> Result<Vec<TwitterList>> {
        Ok(portable::parse_lists_from_instructions(input))
    }
    pub fn extract_cursor_from_instructions(
        input: Option<&[Value]>,
        kind: &str,
    ) -> Result<Option<String>> {
        Ok(portable::extract_cursor_from_instructions(input, kind))
    }
    pub fn find_tweet_in_instructions(input: Option<&[Value]>, id: &str) -> Result<Option<Value>> {
        Ok(portable::find_tweet_in_instructions(input, id))
    }
}
#[cfg(bird_dune)]
pub use apple::*;
#[cfg(not(bird_dune))]
pub use other::*;
#[cfg(all(test, bird_dune))]
#[path = "projection_checks.rs"]
mod projection_checks;

#[cfg(any(not(bird_dune), test))]
#[path = "portable_news.rs"]
mod portable_news;

pub fn news(
    timeline: Option<&Value>,
    source: &str,
    max: usize,
    ai_only: bool,
    raw: bool,
) -> Result<Vec<NewsItem>> {
    #[cfg(bird_dune)]
    {
        borrowed::news(timeline, source, max, ai_only, raw).ok_or(ProjectionError)
    }
    #[cfg(not(bird_dune))]
    {
        Ok(portable_news::parse_news_items_from_timeline(
            timeline, source, max, ai_only, raw,
        ))
    }
}

pub fn rest_users(data: &Value) -> Result<crate::types::UsersPage> {
    #[cfg(bird_dune)]
    {
        borrowed::rest_users(data).ok_or(ProjectionError)
    }
    #[cfg(not(bird_dune))]
    {
        Ok(portable::rest_users(data))
    }
}
