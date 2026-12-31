//! Paged collections. Opaque rows and cursors never leave the host. On an
//! Apple Silicon service the Blood controller drives all requests and selects
//! rows by index. Other hosts use a portable collector.
use crate::types::{TweetData, TwitterUser};
use std::time::Duration;

#[cfg(bird_blood)]
mod blood;
#[cfg(any(not(bird_blood), test))]
mod portable;

#[cfg(bird_blood)]
pub(crate) use blood::collect;
#[cfg(not(bird_blood))]
pub(crate) use portable::collect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub(crate) enum Kind {
    Timeline = 0,
    Bookmarks = 1,
    Folder = 2,
    Users = 3,
    UserPosts = 4,
    Thread = 5,
    Replies = 6,
    #[cfg(bird_blood)]
    News = 7,
}

pub(crate) struct Plan<'a> {
    pub kind: Kind,
    pub count: usize,
    pub cursor: Option<String>,
    pub max: Option<usize>,
    pub delay: Duration,
    pub focus: &'a str,
}

impl<'a> Plan<'a> {
    pub fn new(kind: Kind, count: usize, cursor: Option<String>, max: Option<usize>) -> Self {
        Self {
            kind,
            count,
            cursor,
            max,
            delay: Duration::ZERO,
            focus: "",
        }
    }
}

pub(crate) trait Item {
    fn item_key(&self) -> &str;
    fn conversation(&self) -> Option<&str> {
        None
    }
    fn parent(&self) -> Option<&str> {
        None
    }
}
impl Item for TweetData {
    fn item_key(&self) -> &str {
        &self.id
    }
    fn conversation(&self) -> Option<&str> {
        self.conversation_id.as_deref()
    }
    fn parent(&self) -> Option<&str> {
        self.in_reply_to_status_id.as_deref()
    }
}
impl Item for TwitterUser {
    fn item_key(&self) -> &str {
        &self.id
    }
}
pub(crate) type Batch<T> = anyhow::Result<(Vec<T>, Option<String>)>;
#[cfg(all(test, bird_blood))]
mod checks;
