//! The Mac CLI projects a selected response subtree in one Dune call.
//! Access to the raw response, cursor and credentials remains in the host.
use crate::portable_parser as portable;
use crate::types::{TweetData, TwitterList, TwitterUser};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;

pub use portable::{
    extract_cursor_from_instructions, find_tweet_in_instructions, normalize_quote_depth,
};

unsafe extern "C" {
    fn bird_instructions(flags: u64, data: *const u8, size: usize, dst: *mut u8, cap: usize)
    -> u64;
    fn birdlogic_last_trap_code() -> i32;
}

const TIMELINE: u64 = 0;
const SINGLE: u64 = 1;
const USERS: u64 = 2;
const LISTS: u64 = 3;

fn project<T: DeserializeOwned>(mode: u64, value: &(impl Serialize + ?Sized)) -> Option<T> {
    let input = serde_json::to_vec(value).ok()?;
    let mut output = vec![0u8; input.len().saturating_add(256)];
    for _ in 0..2 {
        // SAFETY: Both buffers are exclusive to this thread and remain live
        // through the synchronous call. Blood retains neither slice.
        let n = unsafe {
            bird_instructions(
                mode,
                input.as_ptr(),
                input.len(),
                output.as_mut_ptr(),
                output.len(),
            )
        } as usize;
        if n == 0 || unsafe { birdlogic_last_trap_code() } != 0 {
            return None;
        }
        if n <= output.len() {
            return serde_json::from_slice(&output[..n]).ok();
        }
        output.try_reserve_exact(n - output.len()).ok()?;
        output.resize(n, 0);
    }
    None
}

#[path = "borrowed.rs"]
mod borrowed;
use borrowed::posts;

pub fn parse_tweets_from_instructions(
    instructions: Option<&[Value]>,
    depth: usize,
    raw: bool,
) -> Vec<TweetData> {
    let Some(rows) = instructions else {
        return Vec::new();
    };
    posts(TIMELINE, rows, depth, raw)
        .unwrap_or_else(|| portable::parse_tweets_from_instructions(instructions, depth, raw))
}

pub fn map_tweet_result(result: &Value, depth: usize, raw: bool) -> Option<TweetData> {
    match posts(SINGLE, std::slice::from_ref(result), depth, raw) {
        Some(mut rows) => rows.pop(),
        None => portable::map_tweet_result(result, depth, raw),
    }
}
pub fn parse_users_from_instructions(instructions: Option<&[Value]>) -> Vec<TwitterUser> {
    let Some(rows) = instructions else {
        return Vec::new();
    };
    project(USERS, rows).unwrap_or_else(|| portable::parse_users_from_instructions(instructions))
}
pub fn parse_lists_from_instructions(instructions: Option<&[Value]>) -> Vec<TwitterList> {
    let Some(rows) = instructions else {
        return Vec::new();
    };
    project(LISTS, rows).unwrap_or_else(|| portable::parse_lists_from_instructions(instructions))
}
#[cfg(test)]
#[path = "projection_checks.rs"]
mod projection_checks;
