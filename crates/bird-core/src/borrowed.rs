//! Synchronous view of an immutable response. The only pointer visible to
//! Blood is an opaque context supplied by posts(). Node IDs never address
//! memory. The host checks them before every read and owns all output.
use crate::types::{
    NewsItem, TweetArticle, TweetAuthor, TweetData, TweetMedia, TwitterList, TwitterListOwner,
    TwitterUser,
};
use serde_json::Value;
use std::{ffi::c_void, slice, str};

unsafe extern "C" {
    fn bird_media_next(
        scope: *mut c_void,
        phase: u64,
        total: usize,
        describe: u64,
        frame: *mut usize,
        len: usize,
    ) -> u64;
    fn bird_contact(
        scope: *mut c_void,
        lookup: u64,
        route: u64,
        status: u64,
        count: usize,
        frame: *mut usize,
        len: usize,
    ) -> u64;
    fn bird_rest_users(scope: *mut c_void) -> usize;
    fn bird_bulletin(scope: *mut c_void, src: *const u8, n: usize, max: usize, filter: u64) -> u64;
    fn bird_locate(scope: *mut c_void, mode: u64, n: usize, target: *const u8, len: usize)
    -> usize;
    fn bird_directory(scope: *mut c_void, mode: u64, n: usize) -> u64;
    fn bird_project(scope: *mut c_void, mode: u64, depth: usize, n: usize) -> u64;
}

#[derive(Default)]
struct Scope<'a> {
    nodes: Vec<&'a Value>,
    original: usize,
    literal_users: bool,
    raw: bool,
    strings: Vec<String>,
    media: Vec<TweetMedia>,
    pending: Vec<TweetData>,
    rows: Vec<TweetData>,
    cursor: Option<String>,
    users: Vec<TwitterUser>,
    lists: Vec<TwitterList>,
    news: Vec<NewsItem>,
}

const GENERATED: usize = 1 << 63;

impl<'a> Scope<'a> {
    fn new(input: &'a [Value]) -> Self {
        // Every visit rewinds to the containing item. Most items need only
        // a few dozen temporary node handles, even on long pages.
        let mut nodes = Vec::with_capacity(input.len() + 48);
        nodes.extend(input);
        Self {
            nodes,
            original: input.len(),
            ..Self::default()
        }
    }
    fn reply(data: &'a Value) -> Self {
        // Start, transport failure and empty acknowledgments have no
        // fields to traverse and need no backing handle table.
        if !data.is_object() {
            return Self::default();
        }
        let mut nodes = Vec::with_capacity(12);
        nodes.push(data);
        Self {
            nodes,
            original: 1,
            ..Self::default()
        }
    }

    fn get(&self, id: usize) -> Option<&'a Value> {
        self.nodes.get(id.wrapping_sub(1)).copied()
    }
    fn save(&mut self, v: &'a Value) -> usize {
        self.nodes.push(v);
        self.nodes.len()
    }
    fn keep(&mut self, value: String) -> usize {
        let handle = GENERATED | self.strings.len();
        self.strings.push(value);
        handle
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
        }) && let Some(parent) = self.rows.last_mut()
        {
            parent.quoted_tweet = Some(Box::new(item));
        }
    }

    // All choices of field and priority come from borrowed.blood. Materialize
    // only the chosen fields, without a second JSON parser or output codec.
    fn put(&mut self, words: &[usize]) -> Option<()> {
        match *words {
            [id] if self.cursor.is_none() => self.cursor = Some(self.owned(id)?),
            [
                id,
                login,
                name,
                description,
                followers,
                following,
                verified,
                image,
                date,
            ] => {
                let label = |id| {
                    if self.literal_users {
                        self.owned(id)
                    } else {
                        self.clean(id)
                    }
                };
                self.users.push(TwitterUser {
                    id: self.owned(id)?,
                    username: label(login)?,
                    name: label(name)?,
                    description: self.owned(description),
                    followers_count: self.count(followers),
                    following_count: self.count(following),
                    is_blue_verified: self.get(verified).and_then(Value::as_bool),
                    profile_image_url: label(image),
                    created_at: label(date),
                });
            }
            [
                id,
                name,
                description,
                members,
                subscribers,
                privacy,
                date,
                owner,
                login,
                label,
            ] => {
                self.lists.push(TwitterList {
                    id: self.owned(id)?,
                    name: self.owned(name)?,
                    description: self.owned(description),
                    member_count: self.count(members),
                    subscriber_count: self.count(subscribers),
                    is_private: match privacy {
                        0 => None,
                        1 => Some(false),
                        2 => Some(true),
                        _ => return None,
                    },
                    created_at: self.owned(date),
                    owner: if owner == 0 {
                        None
                    } else {
                        Some(TwitterListOwner {
                            id: self.owned(owner)?,
                            username: self.owned(login)?,
                            name: self.owned(label)?,
                        })
                    },
                });
            }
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
                // The common unquoted post goes straight to the result.
                // Keep only nested quotes on the temporary stack.
                if level == 0 {
                    if !self.pending.is_empty() {
                        self.flush();
                    }
                } else if self.rows.is_empty() || level != 1 + self.pending.len() {
                    return None;
                };
                let row = TweetData {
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
                };
                if level == 0 {
                    self.rows.push(row);
                } else {
                    self.pending.push(row);
                }
            }
            _ => return None,
        }
        Some(())
    }
}

pub(super) fn posts(mode: u64, input: &[Value], depth: usize, raw: bool) -> Option<Vec<TweetData>> {
    Some(project(mode, input, depth, raw)?.tweets)
}

pub(super) fn project(
    mode: u64,
    input: &[Value],
    depth: usize,
    raw: bool,
) -> Option<crate::types::TweetsPage> {
    let mut scope = Scope {
        raw,
        ..Scope::new(input)
    };
    // SAFETY: The context remains live until the Blood function returns.
    // Its callbacks are synchronous, non-reentrant and on this thread.
    // No host field or buffer is lent to Blood across a callback boundary.
    let ok = unsafe { bird_project((&raw mut scope).cast(), mode, depth, input.len()) };
    if ok != 1 || unsafe { super::birdlogic_last_trap_code() } != 0 || !scope.media.is_empty() {
        return None;
    }
    scope.flush();
    Some(crate::types::TweetsPage {
        tweets: scope.rows,
        next_cursor: scope.cursor,
    })
}

pub(super) fn directory(
    mode: u64,
    input: &[Value],
) -> Option<(crate::types::UsersPage, Vec<TwitterList>)> {
    let mut scope = Scope::new(input);
    // SAFETY: The synchronous callbacks only borrow this scope and never keep
    // the handles or the input beyond the call.
    let ok = unsafe { bird_directory((&raw mut scope).cast(), mode, input.len()) };
    if ok != 1 || unsafe { super::birdlogic_last_trap_code() } != 0 {
        return None;
    }
    Some((
        crate::types::UsersPage {
            users: scope.users,
            next_cursor: scope.cursor,
        },
        scope.lists,
    ))
}

/// Copy terminal fields before discarding the response handles. Only
/// the first three integer slots of the frame are retained between calls.
pub(crate) fn contact(
    data: &Value,
    lookup: bool,
    route: u64,
    status: u32,
    count: usize,
    state: &mut [usize; 3],
) -> Result<(u64, [Option<String>; 3]), super::ProjectionError> {
    let mut scope = Scope::reply(data);
    let mut frame = [0; 6];
    frame[..3].copy_from_slice(state);
    // SAFETY: the projection borrows the scope and disjoint frame only for
    // this synchronous call. No handle or borrowed string leaves the scope.
    let next = unsafe {
        bird_contact(
            (&raw mut scope).cast(),
            lookup.into(),
            route,
            status.into(),
            count,
            frame.as_mut_ptr(),
            frame.len(),
        )
    };
    if next == 0 || unsafe { super::birdlogic_last_trap_code() } != 0 {
        return Err(super::ProjectionError);
    }
    state.copy_from_slice(&frame[..3]);
    Ok((next, std::array::from_fn(|i| scope.owned(frame[i + 3]))))
}

/// The final slot borrows a media ID, error or timeout state. It
/// is cleared before returning control to the transport.
pub(crate) fn media_next(
    data: &Value,
    phase: u64,
    total: usize,
    describe: bool,
    state: &mut [usize; 6],
) -> Result<(u64, Option<String>), super::ProjectionError> {
    let mut scope = Scope::reply(data);
    // SAFETY: the host owns both values for the duration of this call.
    let next = unsafe {
        bird_media_next(
            (&raw mut scope).cast(),
            phase,
            total,
            describe.into(),
            state.as_mut_ptr(),
            state.len(),
        )
    };
    if next == 0 || unsafe { super::birdlogic_last_trap_code() } != 0 {
        return Err(super::ProjectionError);
    }
    let value = scope.owned(std::mem::take(&mut state[5]));
    Ok((next, value))
}

pub(super) fn locate<'a>(
    mode: u64,
    input: &'a [Value],
    key: &str,
) -> Result<Option<&'a Value>, super::ProjectionError> {
    let mut scope = Scope::new(input);
    // SAFETY: Values in the table belong to input. The requested key and
    // stack scope are valid until the synchronous call completes.
    let index = unsafe {
        bird_locate(
            (&raw mut scope).cast(),
            mode,
            input.len(),
            key.as_ptr(),
            key.len(),
        )
    };
    if unsafe { super::birdlogic_last_trap_code() } != 0 {
        return Err(super::ProjectionError);
    }
    if index == 0 {
        return Ok(None);
    }
    scope.get(index).map(Some).ok_or(super::ProjectionError)
}

// All service calls below are private to the response projection. Blood passes the
// original scope and valid, non-overlapping slices for the current call.
#[unsafe(no_mangle)]
unsafe extern "C" fn bird_member(
    s: &mut Scope<'_>,
    id: usize,
    p: *const u8,
    n: usize,
    kind: u64,
) -> usize {
    let Some(parent) = s.get(id) else { return 0 };
    // SAFETY: one nonempty field name, borrowed only for this call.
    let Ok(key) = str::from_utf8(unsafe { slice::from_raw_parts(p, n) }) else {
        return 0;
    };
    let Some(v) = parent.get(key) else { return 0 };
    match kind {
        0 => s.save(v),
        1 if v.is_string() => s.save(v),
        2 if v.as_str().is_some_and(|x| !x.trim().is_empty()) => s.save(v),
        3 => v.as_u64().unwrap_or(0) as usize,
        4 if v.is_string() => s.save(v),
        4 => v.as_u64().map_or(0, |n| s.keep(n.to_string())),
        5 => usize::from(v.as_bool() == Some(true)),
        6 if v.is_array() => s.save(v),
        7 => usize::from(v.is_u64()),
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
    // SAFETY: A literal, or a lookup key borrowed for this call.
    let bytes = if n == 0 {
        &[]
    } else {
        unsafe { slice::from_raw_parts(p, n) }
    };
    u64::from(s.text(id).is_some_and(|x| x.as_bytes() == bytes))
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bird_copy(
    s: &Scope<'_>,
    id: usize,
    style: u64,
    p: *mut u8,
    n: usize,
) -> usize {
    let text = s.text(id).unwrap_or_default();
    let bytes = if style == 2 {
        text.trim().as_bytes()
    } else {
        text.as_bytes()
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
    s.keep(value.to_owned())
}
#[unsafe(no_mangle)]
unsafe extern "C" fn bird_put(s: &mut Scope<'_>, p: *const usize, n: usize) -> u64 {
    if !matches!(n, 1 | 7 | 9 | 10 | 15) {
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

// Lend the children of one node in its original iteration order. The caller
// chooses the two property names that mark text leaves. It decides whether
// to visit, skip, or emit each node.
#[unsafe(no_mangle)]
unsafe extern "C" fn bird_children(
    s: &mut Scope<'_>,
    id: usize,
    a: *const u8,
    alen: usize,
    b: *const u8,
    blen: usize,
    out: *mut usize,
    capacity: usize,
) -> usize {
    let Some(parent) = s.get(id) else {
        return 0;
    };
    let count = match parent {
        Value::Object(o) => o.len(),
        Value::Array(v) => v.len(),
        _ => return 0,
    };
    if count > capacity || count == 0 {
        return count;
    }
    // SAFETY: Fixed non-empty property names, with a separate exclusive
    // aligned output buffer borrowed for this call. Capacity checked above.
    let (a, b, words) = unsafe {
        (
            slice::from_raw_parts(a, alen),
            slice::from_raw_parts(b, blen),
            slice::from_raw_parts_mut(out, count),
        )
    };
    match parent {
        Value::Array(v) => {
            for (w, child) in words.iter_mut().zip(v) {
                *w = s.save(child) * 2;
            }
        }
        Value::Object(v) => {
            for (w, (k, child)) in words.iter_mut().zip(v) {
                let matched = k.as_bytes() == a || k.as_bytes() == b;
                *w = s.save(child) * 2 + usize::from(matched);
            }
        }
        _ => return 0,
    }
    count
}

pub(super) fn news(
    timeline: Option<&Value>,
    source: &str,
    max: usize,
    filter: bool,
    raw: bool,
) -> Option<Vec<NewsItem>> {
    let Some(timeline) = timeline else {
        return Some(Vec::new());
    };
    let mut scope = Scope::new(std::slice::from_ref(timeline));
    scope.raw = raw;
    // SAFETY: the same synchronous scope and input lifetimes as posts().
    let ok = unsafe {
        bird_bulletin(
            (&raw mut scope).cast(),
            source.as_ptr(),
            source.len(),
            max,
            u64::from(filter),
        )
    };
    if ok != 1 || unsafe { super::birdlogic_last_trap_code() } != 0 {
        return None;
    }
    Some(scope.news)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bird_amount(p: *const u8, n: usize, out: *mut u64, cap: usize) -> u64 {
    if n == 0 || cap != 1 {
        return 0;
    }
    // SAFETY: News.amount lends a separate input and one writable count.
    let Ok(text) = str::from_utf8(unsafe { slice::from_raw_parts(p, n) }) else {
        return 0;
    };
    let Some(value) = crate::client::parse_post_count(text) else {
        return 0;
    };
    unsafe { out.write(value) };
    1
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bird_story(s: &mut Scope<'_>, p: *const usize, n: usize) -> u64 {
    if n != 9 {
        return 0;
    }
    // SAFETY: News.publish passes nine u64 words, aligned on Apple Silicon.
    let [item, id, head, category, age, has_count, count, desc, url] =
        unsafe { p.cast::<[usize; 9]>().read() };
    let (Some(id), Some(headline), Some(original)) = (s.owned(id), s.owned(head), s.get(item))
    else {
        return 0;
    };
    s.news.push(NewsItem {
        id,
        headline,
        category: Some(s.owned(category).unwrap_or_default()),
        time_ago: s.owned(age),
        post_count: (has_count != 0).then_some(count as u64),
        description: s.owned(desc),
        url: s.owned(url),
        tweets: None,
        raw: s.raw.then(|| original.clone()),
    });
    1
}

pub(super) fn rest_users(data: &Value) -> Option<crate::types::UsersPage> {
    let mut scope = Scope::new(std::slice::from_ref(data));
    scope.literal_users = true;
    // SAFETY: the response and all output slots live for this synchronous call.
    // A nonzero cursor must be a checked string handle in this scope.
    let index = unsafe { bird_rest_users((&raw mut scope).cast()) };
    if unsafe { super::birdlogic_last_trap_code() } != 0 {
        return None;
    }
    let next_cursor = if index == 0 {
        None
    } else {
        Some(scope.owned(index)?)
    };
    Some(crate::types::UsersPage {
        users: scope.users,
        next_cursor,
    })
}
