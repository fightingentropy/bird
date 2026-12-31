//! A single append-only JSON buffer for GraphQL request fields. The caller
//! retains all opaque values and serde handles escaping, including NULs.
#[derive(Clone, Copy, Debug)]
#[repr(u64)]
pub(super) enum Fields {
    Likes = 1,
    List,
    Bookmarks,
    Folder,
    Owners,
    People,
    About,
    Home,
    Detail,
    Search,
    User,
    News,
    ShortFolder,
    Handle,
    #[cfg(bird_blood)]
    Friendship,
    #[cfg(bird_blood)]
    DeleteBookmark,
    #[cfg(bird_blood)]
    CreateTweet,
}

#[cfg(bird_blood)]
mod linked {
    use super::Fields;
    use serde_json::Value;
    use std::ffi::c_void;
    struct Output<'a> {
        subject: &'a str,
        count: usize,
        cursor: Option<&'a str>,
        post: Option<(&'a Value, &'a Value)>,
        bytes: Vec<u8>,
        failed: bool,
    }
    unsafe extern "C" {
        fn bird_variables(s: *mut c_void, kind: u64, resume: u64) -> u64;
        fn birdlogic_last_trap_code() -> i32;
    }
    #[unsafe(no_mangle)]
    unsafe extern "C" fn bird_variable(out: &mut Output<'_>, p: *const u8, n: usize, slot: u64) {
        // SAFETY: the only caller supplies a static, non-empty literal
        // and a live Output from the current synchronous render.
        if out.failed || p.is_null() || n == 0 || n > 512 {
            out.failed = true;
            return;
        }
        out.bytes
            .extend_from_slice(unsafe { std::slice::from_raw_parts(p, n) });
        out.failed = match slot {
            0 => false,
            1 => serde_json::to_writer(&mut out.bytes, &out.count).is_err(),
            2 => serde_json::to_writer(&mut out.bytes, out.subject).is_err(),
            3 => serde_json::to_writer(&mut out.bytes, &out.cursor).is_err(),
            4 | 5 => {
                let Some((variables, features)) = out.post else {
                    out.failed = true;
                    return;
                };
                serde_json::to_writer(&mut out.bytes, if slot == 4 { features } else { variables })
                    .is_err()
            }
            _ => true,
        };
    }
    pub(super) fn render(
        kind: Fields,
        subject: &str,
        count: usize,
        cursor: Option<&str>,
        post: Option<(&Value, &Value)>,
    ) -> anyhow::Result<Vec<u8>> {
        let mut out = Output {
            subject,
            count,
            cursor,
            post,
            bytes: Vec::with_capacity(if post.is_some() { 2048 } else { 256 }),
            failed: false,
        };
        // SAFETY: no callback outlives out or holds a reference after returning.
        let code =
            unsafe { bird_variables((&raw mut out).cast(), kind as u64, cursor.is_some().into()) };
        anyhow::ensure!(
            code == 1 && unsafe { birdlogic_last_trap_code() } == 0 && !out.failed,
            "Could not build read variables"
        );
        Ok(out.bytes)
    }
}
#[cfg(any(not(bird_blood), test))]
fn portable(kind: Fields, s: &str, n: usize, c: Option<&str>) -> anyhow::Result<String> {
    use Fields::*;
    use serde_json::json;
    let v = match kind {
        Likes => {
            json!({"count":n,"cursor":c,"userId":s,"includePromotedContent":false,"withClientEventToken":false,"withBirdwatchNotes":false,"withVoice":true})
        }
        List => json!({"count":n,"cursor":c,"listId":s}),
        Bookmarks => super::bookmarks_variables(n, c),
        Folder => {
            json!({"count":n,"cursor":c,"bookmark_collection_id":s,"includePromotedContent":true})
        }
        ShortFolder => json!({"cursor":c,"bookmark_collection_id":s,"includePromotedContent":true}),
        Owners => {
            json!({"count":n,"userId":s,"isListMembershipShown":true,"isListMemberTargetUserId":s})
        }
        People => json!({"count":n,"cursor":c,"userId":s,"includePromotedContent":false}),
        About => json!({"screenName":s}),
        Handle => json!({"screen_name":s,"withSafetyModeUserFields":true}),
        #[cfg(bird_blood)]
        Friendship => json!({"queryId":c,"variables":{"user_id":s}}),
        #[cfg(bird_blood)]
        DeleteBookmark => json!({"queryId":c,"variables":{"tweet_id":s}}),
        #[cfg(bird_blood)]
        CreateTweet => anyhow::bail!("Post variables require a feature profile"),
        Home => {
            json!({"count":n,"cursor":c,"includePromotedContent":true,"latestControlAvailable":true,"requestContext":"launch","withCommunity":true})
        }
        Detail => {
            json!({"focalTweetId":s,"cursor":c,"with_rux_injections":false,"rankingMode":"Relevance","includePromotedContent":true,"withCommunity":true,"withQuickPromoteEligibilityTweetFields":true,"withBirdwatchNotes":true,"withVoice":true})
        }
        Search => {
            json!({"count":n,"cursor":c,"rawQuery":s,"querySource":"typed_query","product":"Latest"})
        }
        User => {
            json!({"count":n,"cursor":c,"userId":s,"includePromotedContent":false,"withQuickPromoteEligibilityTweetFields":true,"withVoice":true})
        }
        News => json!({"count":n,"timelineId":s,"includePromotedContent":false}),
    };
    Ok(serde_json::to_string(&v)?)
}

pub(super) fn variables(
    kind: Fields,
    subject: &str,
    count: usize,
    cursor: Option<&str>,
) -> anyhow::Result<String> {
    #[cfg(bird_blood)]
    return Ok(String::from_utf8(linked::render(
        kind, subject, count, cursor, None,
    )?)?);
    #[cfg(not(bird_blood))]
    portable(kind, subject, count, cursor)
}

#[cfg(bird_blood)]
pub(super) fn post_body(
    query_id: &str,
    variables: &serde_json::Value,
    features: &serde_json::Value,
) -> anyhow::Result<Vec<u8>> {
    linked::render(
        Fields::CreateTweet,
        "",
        0,
        Some(query_id),
        Some((variables, features)),
    )
}

#[test]
#[cfg(bird_blood)]
fn matches_json_for_opaque_values() {
    use Fields::*;
    for kind in [
        Likes,
        List,
        Bookmarks,
        Folder,
        ShortFolder,
        Handle,
        Friendship,
        DeleteBookmark,
        Owners,
        People,
        About,
        Home,
        Detail,
        Search,
        User,
        News,
    ] {
        for n in [0, 1, 20, usize::MAX] {
            for s in ["", "1", "a\\\"b\0\n", "β👍", "$count", &"🇦🇱".repeat(200)] {
                for cursor in [None, Some(""), Some(s)] {
                    assert_eq!(
                        variables(kind, s, n, cursor).unwrap(),
                        portable(kind, s, n, cursor).unwrap(),
                        "{kind:?}"
                    );
                }
            }
        }
    }
}
