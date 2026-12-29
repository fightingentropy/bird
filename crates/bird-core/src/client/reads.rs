//! Synchronous adapter for the read controller. No retry can enter the write path.
//! One controller per page, including calls nested inside the Dune page collector.
use super::*;
use crate::transport::HttpResponse;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u64)]
pub(super) enum Mode {
    Likes = 1,
    ListFeed,
    Bookmarks,
    Folder,
    Owners,
    People,
    About,
    Strict,
    Detail,
}
use Mode::*;

const OPEN: u64 = 0;
const OFFLINE: u64 = 1;
const HTTP_ERROR: u64 = 2;
const DECODE_ERROR: u64 = 3;
const CONTENT: u64 = 4;
const WARNINGS: u64 = 5;
const EMPTY_PAGE: u64 = 6;

const SEND: u64 = 1;
const SEND_RETRY: u64 = 2;
const REFRESH: u64 = 3;
const VERIFY: u64 = 4;
const PROJECT: u64 = 5;
const USE_SAVED: u64 = 6;
const FAIL: u64 = 7;
const REJECT_CURSOR: u64 = 8;
const UNRESOLVED: u64 = 9;

#[cfg(any(not(bird_dune), test))]
mod portable;

#[cfg(bird_dune)]
unsafe extern "C" {
    fn bird_read_next(
        args: *const u64,
        argc: usize,
        msg: *const u8,
        n: usize,
        words: *mut u64,
        len: usize,
    ) -> u64;
    fn birdlogic_last_trap_code() -> i32;
}

#[cfg(bird_dune)]
fn decide(args: [u64; 7], message: &str, state: &mut [u64; 5]) -> u64 {
    // SAFETY: disjoint slices, borrowed synchronously. All host lookups
    // below check the index returned by the controller.
    unsafe {
        let action = bird_read_next(
            args.as_ptr(),
            args.len(),
            message.as_ptr(),
            message.len(),
            state.as_mut_ptr(),
            state.len(),
        );
        if birdlogic_last_trap_code() != 0 {
            0
        } else {
            action
        }
    }
}

#[cfg(not(bird_dune))]
use portable::decide;

pub(super) struct Query<'a> {
    pub mode: Mode,
    pub operation: &'a str,
    pub ids: &'a [String],
    pub params: &'a str,
    pub cursor: Option<&'a str>,
    pub first: bool,
    pub raw: bool,
    pub alternate: Option<&'a str>,
    pub search: Option<&'a ReadProfile>,
    pub detail: Option<(&'a str, &'a str)>,
}

impl<'a> Query<'a> {
    pub fn new(mode: Mode, operation: &'a str, ids: &'a [String], params: &'a str) -> Self {
        Self {
            mode,
            operation,
            ids,
            params,
            cursor: None,
            first: false,
            raw: false,
            alternate: None,
            search: None,
            detail: None,
        }
    }
    fn ids(&self, client: &TwitterClient, verify: bool) -> anyhow::Result<Vec<String>> {
        if verify {
            anyhow::ensure!(self.mode == Bookmarks, "Invalid discovery request");
            client.session().ensure_not_rejected()?;
            let snapshot = client.query_ids.refresh_required_with_cookies(
                client.transport.as_ref(),
                &target_query_id_operations(),
                "Bookmarks",
                Some(&client.cookie_header()),
            )?;
            let id=snapshot.ids.get("Bookmarks").context(
                "Could not discover the current Bookmarks query; refusing to report an unverified empty timeline"
            )?;
            return Ok(client.current_query_ids(self.operation, std::slice::from_ref(id)));
        }
        Ok(match self.mode {
            Detail => client.tweet_detail_query_ids(),
            About => client.about_account_query_ids(),
            Folder => client.bookmark_folder_query_ids(),
            _ => client.current_query_ids(self.operation, self.ids),
        })
    }
    fn fetch(
        &self,
        client: &TwitterClient,
        ids: &[String],
        index: u64,
        retry: bool,
    ) -> anyhow::Result<HttpResponse> {
        let pair = matches!(self.mode, Folder | Detail);
        let alt = pair && index % 2 == 1;
        let id = ids
            .get(if pair { index / 2 } else { index } as usize)
            .context("Invalid read candidate")?;
        let op = self.operation;
        if alt && let Some((variables, features)) = self.detail {
            let url = format!("{TWITTER_API_BASE}/{id}/{op}");
            // JSON fragments come exclusively from the checked variable
            // writer and serialized feature map, the ID is escaped here.
            let key = serde_json::to_string(id)?;
            let body =
                format!(r#"{{"features":{features},"queryId":{key},"variables":{variables}}}"#)
                    .into_bytes();
            return client.send_request("POST", &url, client.headers_json(), Some(body));
        }
        let params = if alt {
            self.alternate.context("Missing read variant")?
        } else {
            self.params
        };
        let url = format!("{TWITTER_API_BASE}/{id}/{op}?{params}");
        if retry {
            client.fetch_with_retry("GET", &url, client.headers_json(), None)
        } else {
            // A fallback or rediscovery may change the candidate between attempts.
            if let Some(profile) = self.search {
                return client.send_request(
                    "POST",
                    &url,
                    client.headers_json(),
                    Some(profile.search_body(id)?),
                );
            }
            client.send_request("GET", &url, client.headers_json(), None)
        }
    }
    fn failed(&self, last: Option<anyhow::Error>) -> anyhow::Error {
        if matches!(self.mode, Strict | Detail) {
            return last.unwrap_or_else(|| {
                anyhow::anyhow!(
                    "Unable to resolve a working query id for {}",
                    self.operation
                )
            });
        }
        if let Some(e) = last {
            return anyhow::Error::msg(e.to_string());
        }
        let target = match self.mode {
            Folder => "bookmark folder",
            About => "account details",
            _ => self.operation,
        };
        anyhow::anyhow!("Unknown error fetching {target}")
    }
}

// The decoder borrows each selected sub-tree just for projection. A detail
// or strict read moves the data field instead of cloning a full document.
pub(super) struct Reply {
    data: Value,
    page: Option<TweetsPage>,
}
impl Reply {
    pub fn data(mut self) -> Value {
        self.data
            .get_mut("data")
            .map(Value::take)
            .unwrap_or_default()
    }
    pub fn tweets(self) -> anyhow::Result<TweetsPage> {
        self.page.context("Missing projected timeline")
    }
    pub fn lists(&self) -> anyhow::Result<Vec<TwitterList>> {
        Ok(parse_lists_from_instructions(instructions(
            Owners, &self.data,
        )?)?)
    }
    pub fn users(&self) -> anyhow::Result<UsersPage> {
        Ok(user_page(instructions(People, &self.data)?)?)
    }
    pub fn about(&self) -> anyhow::Result<AboutProfile> {
        let value = selected(About, &self.data)?.context("Missing about_profile in response")?;
        let string = |k: &str| value.get(k).and_then(Value::as_str).map(ToOwned::to_owned);
        Ok(AboutProfile {
            account_based_in: string("account_based_in"),
            source: string("source"),
            created_country_accurate: value
                .get("created_country_accurate")
                .and_then(Value::as_bool),
            location_accurate: value.get("location_accurate").and_then(Value::as_bool),
            learn_more_url: string("learn_more_url"),
        })
    }
}

fn selected(mode: Mode, data: &Value) -> anyhow::Result<Option<&Value>> {
    #[cfg(bird_dune)]
    {
        Ok(crate::parser::read_payload(mode as u64, data)?)
    }
    #[cfg(not(bird_dune))]
    {
        Ok(portable::selected(mode, data))
    }
}

fn instructions(mode: Mode, data: &Value) -> anyhow::Result<Option<&[Value]>> {
    Ok(selected(mode, data)?
        .and_then(Value::as_array)
        .map(Vec::as_slice))
}

impl TwitterClient {
    pub(super) fn read(&self, q: Query<'_>) -> anyhow::Result<Reply> {
        let mut ids = q.ids(self, false)?;
        let mode = q.mode;
        let mut state = [0; 5];
        let mut args = [
            mode as u64,
            OPEN,
            0,
            0,
            q.cursor.is_some().into(),
            q.first.into(),
            ids.len() as u64,
        ];
        let mut action = decide(args, "", &mut state);
        let mut last = None;
        let mut saved = None;
        loop {
            match action {
                SEND | SEND_RETRY => {}
                VERIFY | REFRESH => {
                    anyhow::ensure!(state[4] == 0, "Repeated read refresh");
                    if action == REFRESH {
                        let _ = self.refresh_query_ids();
                    }
                    ids = q.ids(self, action == VERIFY)?;
                    last = None;
                    saved = None;
                    state = [0, 0, 0, 0, 1];
                    args[1] = OPEN;
                    args[6] = ids.len() as u64;
                    action = decide(args, "", &mut state);
                    continue;
                }
                REJECT_CURSOR => {
                    anyhow::bail!("Bookmark folder pagination rejected the cursor parameter")
                }
                USE_SAVED => return saved.context("Missing saved bookmark page"),
                FAIL => return Err(q.failed(last)),
                UNRESOLVED => return Err(q.failed(None)),
                _ => anyhow::bail!("Read controller failed"),
            }
            let response = q.fetch(self, &ids, state[0], action == SEND_RETRY);
            let mut data = Value::Null;
            let mut message = String::new();
            let mut error = None;
            args[2] = 0;
            args[3] = 0;
            match response {
                Err(e) => {
                    args[1] = OFFLINE;
                    error = Some(e)
                }
                Ok(r) if !r.is_success() => {
                    args[1] = HTTP_ERROR;
                    args[2] = r.status.into();
                    error = Some(if r.status == 404 {
                        anyhow::anyhow!("HTTP 404")
                    } else {
                        message = r.text();
                        anyhow::anyhow!("HTTP {}: {}", r.status, truncate(&message, 200))
                    });
                }
                Ok(r) => match r.json() {
                    Err(e) => {
                        args[1] = DECODE_ERROR;
                        error = Some(e)
                    }
                    Ok(root) => {
                        data = root;
                        let errors = data.get("errors").and_then(Value::as_array);
                        if errors.is_some() || mode == Bookmarks {
                            args[3] = selected(mode, &data)?.is_some().into();
                        }
                        if let Some(errors) = errors {
                            args[1] = WARNINGS;
                            message = if matches!(mode, Strict | Detail) {
                                errors
                                    .iter()
                                    .filter_map(|e| e.get("message").and_then(Value::as_str))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            } else {
                                format_errors(errors)
                            };
                        } else {
                            args[1] = CONTENT
                        }
                    }
                },
            }
            action = decide(args, &message, &mut state);
            if action == PROJECT {
                if !matches!(mode, Likes | ListFeed | Bookmarks | Folder) {
                    return Ok(Reply { data, page: None });
                }
                let page = match tweet_page(instructions(mode, &data)?, self.quote_depth, q.raw) {
                    Ok(page) => page,
                    Err(e) => {
                        args[1] = DECODE_ERROR;
                        action = decide(args, "", &mut state);
                        last = Some(e.into());
                        continue;
                    }
                };
                if mode != Bookmarks || !page.tweets.is_empty() {
                    return Ok(Reply {
                        data: Value::Null,
                        page: Some(page),
                    });
                }
                args[1] = EMPTY_PAGE;
                args[3] =
                    (page.next_cursor.is_some() && page.next_cursor.as_deref() != q.cursor).into();
                saved.get_or_insert(Reply {
                    data: Value::Null,
                    page: Some(page),
                });
                action = decide(args, "", &mut state);
            } else if state[3] != 0 {
                last = Some(error.unwrap_or_else(|| {
                    if args[1] == CONTENT {
                        anyhow::anyhow!(
                            "{} response did not contain timeline instructions",
                            q.operation
                        )
                    } else {
                        anyhow::Error::msg(message)
                    }
                }));
            }
        }
    }
}

#[cfg(all(test, bird_dune))]
mod tests {
    use super::*;

    #[test]
    fn borrowed_payload_distinguishes_absence_null_and_wrong_types() {
        for mode in [
            Likes, ListFeed, Bookmarks, Folder, Owners, People, About, Strict, Detail,
        ] {
            for value in [
                Value::Null,
                json!(false),
                json!({}),
                json!("str"),
                json!([]),
                json!([{}]),
            ] {
                for data in [
                    json!({}),
                    json!({"data":{"user":{"result":{"timeline":{"timeline":{"instructions":value}}}}}}),
                    json!({"data":{"bookmark_collection_timeline":{"timeline":{"instructions":value}}}}),
                    json!({"data":{"bookmark_timeline_v2":{"timeline":{"instructions":value}}}}),
                    json!({"data":{"list":{"tweets_timeline":{"timeline":{"instructions":value}}}}}),
                    json!({"data":{"tweetResult":{"result":value},"threaded_conversation_with_injections_v2":{"instructions":[1]}}}),
                    json!({"data":{"threaded_conversation_with_injections_v2":{"instructions":value}}}),
                    json!({"data":{"user_result_by_screen_name":{"result":{"about_profile":value}}}}),
                ] {
                    assert_eq!(
                        selected(mode, &data).unwrap(),
                        portable::selected(mode, &data),
                        "{mode:?} {data}"
                    );
                }
            }
        }
    }

    #[test]
    fn controller_matches_portable_for_every_event_and_candidate_boundary() {
        for mode in 1..=9 {
            for (event, status) in [
                (OPEN, 0),
                (OFFLINE, 0),
                (HTTP_ERROR, 400),
                (HTTP_ERROR, 404),
                (HTTP_ERROR, 403),
                (DECODE_ERROR, 0),
                (WARNINGS, 0),
                (CONTENT, 0),
                (EMPTY_PAGE, 0),
            ] {
                if event == EMPTY_PAGE && mode != Bookmarks as u64 {
                    continue;
                }
                for bits in 0..32 {
                    for attempt in [0, 1, 2, 3, 4, 5] {
                        let args = [
                            mode,
                            event,
                            status,
                            bits & 1,
                            bits >> 1 & 1,
                            bits >> 2 & 1,
                            3,
                        ];
                        for message in [
                            "",
                            "Query: Unspecified",
                            "query: unspecified",
                            "rawQuery",
                            "x must be defined",
                            "GRAPHQL_VALIDATION_FAILED",
                            "Variable \"$cursor\"",
                            "Variable \"$count\"",
                            "Variable \"$count\" Variable \"$cursor\"",
                        ] {
                            for empty in 0..=if mode == Bookmarks as u64 { 2 } else { 0 } {
                                let mut state = [attempt, bits >> 3 & 1, empty, 0, bits >> 4 & 1];
                                let mut reference = state;
                                let result = decide(args, message, &mut state);
                                let expected = portable::decide(args, message, &mut reference);
                                assert_eq!(
                                    (result, state),
                                    (expected, reference),
                                    "{args:?} {message}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}
