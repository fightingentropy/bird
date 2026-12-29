//! Synchronous view of an immutable response. The only pointer visible to
//! Blood is an opaque context supplied by posts(). Node IDs never address
//! memory. The host checks them before every read and owns all output.
use crate::types::{TweetArticle, TweetAuthor, TweetData, TweetMedia};
use serde_json::Value;
use std::{ffi::c_void, slice, str};

unsafe extern "C" {
    fn bird_project(scope: *mut c_void, mode: u64, depth: usize, n: usize) -> u64;
}

#[derive(Default)]
struct Scope<'a> {
    nodes: Vec<&'a Value>,
    original: usize,
    raw: bool,
    strings: Vec<String>,
    media: Vec<TweetMedia>,
    pending: Vec<TweetData>,
    rows: Vec<TweetData>,
}

const GENERATED: usize = 1 << 63;

impl<'a> Scope<'a> {
    fn get(&self, id: usize) -> Option<&'a Value> {
        self.nodes.get(id.wrapping_sub(1)).copied()
    }
    fn save(&mut self, v: &'a Value) -> usize {
        self.nodes.push(v);
        self.nodes.len()
    }
    fn text(&self, id: usize) -> Option<&str> {
        if id & GENERATED != 0 {
            self.strings.get(id ^ GENERATED).map(String::as_str)
        } else {
            self.get(id)?.as_str()
        }
    }
    fn owned(&self, id: usize) -> Option<String> {
        self.text(id).map(str::to_owned)
    }
    fn clean(&self, id: usize) -> Option<String> {
        self.text(id).map(|s| s.trim().to_owned())
    }
    fn count(&self, id: usize) -> Option<u64> {
        self.get(id)?.as_u64()
    }
    fn flush(&mut self) {
        if let Some(item) = self.pending.drain(..).rev().reduce(|child, mut parent| {
            parent.quoted_tweet = Some(Box::new(child));
            parent
        }) {
            self.rows.push(item);
        }
    }

    // All choices of field and priority come from borrowed.blood. Materialize
    // only the chosen fields, without a second JSON parser or output codec.
    fn put(&mut self, words: &[usize]) -> Option<()> {
        match *words {
            [kind, url, w, h, small, video, duration] => {
                let url = self.owned(url)?;
                self.media.push(TweetMedia {
                    media_type: self.owned(kind)?,
                    preview_url: (small != 0).then(|| format!("{url}:small")),
                    url,
                    width: self.count(w),
                    height: self.count(h),
                    video_url: self.owned(video),
                    duration_ms: self.count(duration),
                });
            }
            [
                level,
                source,
                id,
                user,
                name,
                author,
                text,
                title,
                preview,
                date,
                replies,
                reposts,
                likes,
                thread,
                parent,
            ] => {
                if level == 0 {
                    self.flush();
                }
                if level != self.pending.len() {
                    return None;
                }
                self.pending.push(TweetData {
                    id: self.owned(id)?,
                    author: TweetAuthor {
                        username: self.clean(user)?,
                        name: self.clean(name)?,
                    },
                    author_id: self.owned(author),
                    text: self.clean(text)?,
                    article: self.owned(title).map(|title| TweetArticle {
                        title,
                        preview_text: self.owned(preview),
                    }),
                    media: (!self.media.is_empty()).then(|| std::mem::take(&mut self.media)),
                    created_at: self.owned(date),
                    reply_count: self.count(replies),
                    retweet_count: self.count(reposts),
                    like_count: self.count(likes),
                    conversation_id: self.owned(thread),
                    in_reply_to_status_id: self.owned(parent),
                    raw: if self.raw {
                        Some(self.get(source)?.clone())
                    } else {
                        None
                    },
                    quoted_tweet: None,
                    is_thread: None,
                    thread_position: None,
                    has_self_replies: None,
                    thread_root_id: None,
                });
            }
            _ => return None,
        }
        Some(())
    }
}

pub(super) fn posts(mode: u64, input: &[Value], depth: usize, raw: bool) -> Option<Vec<TweetData>> {
    let mut scope = Scope {
        nodes: input.iter().collect(),
        original: input.len(),
        raw,
        ..Scope::default()
    };
    // SAFETY: The context remains live until the Dune function returns.
    // Its callbacks are synchronous, non-reentrant and on this thread.
    // No host field or buffer is lent to Blood across a callback boundary.
    let ok = unsafe { bird_project((&raw mut scope).cast(), mode, depth, input.len()) };
    if ok != 1 || unsafe { super::birdlogic_last_trap_code() } != 0 || !scope.media.is_empty() {
        return None;
    }
    scope.flush();
    Some(scope.rows)
}

// All service calls below are private to bird_project. Blood passes the
// original scope and valid, non-overlapping slices for the current call.
#[unsafe(no_mangle)]
unsafe extern "C" fn bird_member(
    s: &mut Scope<'_>,
    id: usize,
    p: *const u8,
    n: usize,
    kind: u64,
) -> usize {
    let Some(mut v) = s.get(id) else { return 0 };
    // SAFETY: A nonempty literal path from borrowed.blood.
    let Ok(key) = str::from_utf8(unsafe { slice::from_raw_parts(p, n) }) else {
        return 0;
    };
    if key.as_bytes().contains(&b'/') {
        for name in key.split('/') {
            let Some(field) = v.get(name) else { return 0 };
            v = field;
        }
    } else {
        let Some(field) = v.get(key) else { return 0 };
        v = field;
    }
    match kind {
        0 => s.save(v),
        1 if v.is_string() => s.save(v),
        2 if v.as_str().is_some_and(|x| !x.trim().is_empty()) => s.save(v),
        3 => v.as_u64().unwrap_or(0) as usize,
        _ => 0,
    }
}
#[unsafe(no_mangle)]
extern "C" fn bird_item(s: &mut Scope<'_>, id: usize, i: usize) -> usize {
    let Some(v) = s.get(id).and_then(|v| v.get(i)) else {
        return 0;
    };
    s.save(v)
}
#[unsafe(no_mangle)]
extern "C" fn bird_size(s: &Scope<'_>, id: usize) -> usize {
    s.get(id).and_then(Value::as_array).map_or(0, Vec::len)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bird_matches(s: &Scope<'_>, id: usize, p: *const u8, n: usize) -> u64 {
    // SAFETY: A nonempty literal comparison string.
    let bytes = unsafe { slice::from_raw_parts(p, n) };
    u64::from(s.text(id).is_some_and(|x| x.as_bytes() == bytes))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bird_copy(s: &Scope<'_>, id: usize, json: u64, p: *mut u8, n: usize) -> usize {
    let encoded;
    let bytes = if json != 0 {
        let Some(v) = s.get(id) else { return 0 };
        let Ok(b) = serde_json::to_vec(v) else {
            return 0;
        };
        encoded = b;
        &encoded[..]
    } else {
        s.text(id).unwrap_or_default().as_bytes()
    };
    if bytes.len() <= n && !bytes.is_empty() {
        // SAFETY: The destination is a fresh arena buffer of capacity n.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len()) };
    }
    bytes.len()
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bird_store(s: &mut Scope<'_>, p: *const u8, n: usize) -> usize {
    if n == 0 {
        return 0;
    }
    // SAFETY: The service provides valid text for this call.
    let Ok(value) = str::from_utf8(unsafe { slice::from_raw_parts(p, n) }) else {
        return 0;
    };
    let handle = GENERATED | s.strings.len();
    s.strings.push(value.to_owned());
    handle
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bird_put(s: &mut Scope<'_>, p: *const usize, n: usize) -> u64 {
    if !matches!(n, 7 | 15) {
        return 0;
    }
    // SAFETY: Both fixed-length word slices are aligned u64 on Apple Silicon.
    u64::from(s.put(unsafe { slice::from_raw_parts(p, n) }).is_some())
}
#[unsafe(no_mangle)]
extern "C" fn bird_rewind(s: &mut Scope<'_>, id: usize) {
    if id > s.original {
        s.nodes.truncate(id - 1);
    }
    s.strings.clear();
}
