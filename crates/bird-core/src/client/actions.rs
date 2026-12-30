//! Typed host for Blood's contact and submission controllers. A decision
//! never owns the transport, a header, an endpoint or a client capability.
use super::*;
use crate::parser::contact;
use crate::transport::HttpResponse;

const LOOKUP_GRAPH: u64 = 1;
const LOOKUP_WEB: u64 = 2;
const LOOKUP_API: u64 = 3;
const FRIEND_WEB: u64 = 4;
const FRIEND_API: u64 = 5;
const LOAD_IDS: u64 = 6;
const FRIEND_GRAPH: u64 = 7;
const RELOAD_IDS: u64 = 8;
const ACCEPT: u64 = 9;
const UNAVAILABLE: u64 = 10;
const MISSING_USER: u64 = 11;
const MISSING_ID: u64 = 12;
const FAILED: u64 = 13;

const WEB: &str = "https://x.com/i/api/1.1";
const API: &str = "https://api.twitter.com/1.1";

unsafe extern "C" {
    fn bird_submission_next(attempt: u64, status: u64) -> u64;
    fn birdlogic_last_trap_code() -> i32;
}

impl TwitterClient {
    pub fn get_user_id_by_username(
        &self,
        username: &str,
    ) -> anyhow::Result<(String, String, Option<String>)> {
        let name = normalize_handle(username).context("Invalid username")?;
        let params = lookup_params(&name)?;
        let mut frame = [0; 3];
        let mut route = 0;
        let mut status = 0;
        let mut data = Value::Null;
        let mut failure = None;
        loop {
            let (next, [id, login, label]) =
                contact(&data, true, route, status, LOOKUP_IDS.len(), &mut frame)?;
            route = next;
            let url = match route {
                LOOKUP_GRAPH => {
                    let id = LOOKUP_IDS.get(frame[0]).context("Invalid user query")?;
                    format!("{TWITTER_API_BASE}/{id}/UserByScreenName?{params}")
                }
                LOOKUP_WEB | LOOKUP_API => {
                    let base = if route == LOOKUP_WEB { WEB } else { API };
                    let query = encode_params(&[("screen_name", name.clone())]);
                    format!("{base}/users/show.json?{query}")
                }
                ACCEPT => {
                    return Ok((id.context("Missing user ID")?, login.unwrap_or(name), label));
                }
                UNAVAILABLE => anyhow::bail!("User @{name} not found or unavailable"),
                MISSING_USER => anyhow::bail!("User @{name} not found"),
                MISSING_ID => anyhow::bail!("Could not parse user ID from response"),
                FAILED => match failure {
                    Some(message) => anyhow::bail!("User lookup failed: {message}"),
                    None => anyhow::bail!("Unknown error looking up user"),
                },
                _ => anyhow::bail!("Invalid lookup action"),
            };
            let response = self.send_request("GET", &url, self.headers_json(), None)?;
            status = response.status;
            data = if response.is_success() {
                response.json()?
            } else {
                if status != 404 {
                    failure = Some(user_lookup_failure(&response));
                }
                Value::Null
            };
        }
    }

    pub fn follow(&self, user_id: &str) -> FollowMutationResult {
        self.relationship(user_id, "create", "CreateFriendship")
    }
    pub fn unfollow(&self, user_id: &str) -> FollowMutationResult {
        self.relationship(user_id, "destroy", "DestroyFriendship")
    }
    fn relationship(&self, user: &str, action: &str, operation: &str) -> FollowMutationResult {
        self.change_relationship(user, action, operation)
            .unwrap_or_else(|error| FollowMutationResult {
                error: Some(error.to_string()),
                ..Default::default()
            })
    }
    fn change_relationship(
        &self,
        user: &str,
        action: &str,
        operation: &str,
    ) -> anyhow::Result<FollowMutationResult> {
        self.ensure_client_user_id()?;
        let mut ids: Vec<String> = Vec::new();
        let mut frame = [0; 3];
        let mut route = 0;
        let mut status = 0;
        let mut data = Value::Null;
        let mut failure = None;
        loop {
            let (next, [user_id, username, _]) =
                contact(&data, false, route, status, ids.len(), &mut frame)?;
            route = next;
            let response = match route {
                FRIEND_WEB | FRIEND_API => {
                    let base = if route == FRIEND_WEB { WEB } else { API };
                    let url = format!("{base}/friendships/{action}.json");
                    let body = urlencoded_body(&[("user_id", user), ("skip_status", "true")]);
                    // Only the two form endpoints may advance after a transport
                    // failure. A failed GraphQL send or decode terminates.
                    let Ok(response) =
                        self.send_request("POST", &url, self.headers_form(), Some(body))
                    else {
                        status = 0;
                        data = Value::Null;
                        continue;
                    };
                    response
                }
                LOAD_IDS | RELOAD_IDS => {
                    if route == RELOAD_IDS {
                        let _ = self.refresh_query_ids();
                    }
                    ids = self.candidates(operation)?;
                    failure = None;
                    continue;
                }
                FRIEND_GRAPH => {
                    let id = ids.get(frame[0]).context("Invalid friendship query")?;
                    let url = format!("{TWITTER_API_BASE}/{id}/{operation}");
                    let body = variables(Fields::Friendship, user, 0, Some(id))?.into_bytes();
                    self.send_request("POST", &url, self.headers_json(), Some(body))?
                }
                ACCEPT => {
                    return Ok(FollowMutationResult {
                        success: true,
                        user_id,
                        username,
                        error: None,
                    });
                }
                FAILED => {
                    return Ok(FollowMutationResult {
                        error: Some(
                            failure.unwrap_or_else(|| format!("Unknown error during {operation}")),
                        ),
                        ..Default::default()
                    });
                }
                _ => anyhow::bail!("Invalid relationship action"),
            };
            status = response.status;
            data = if response.is_success() {
                response.json()?
            } else if route == FRIEND_GRAPH {
                Value::Null
            } else {
                serde_json::from_str(&response.text()).unwrap_or(Value::Null)
            };
            if route == FRIEND_GRAPH {
                failure = if status == 404 {
                    Some("HTTP 404".to_owned())
                } else if !response.is_success() {
                    Some(http_failure(&response))
                } else {
                    data.get("errors")
                        .and_then(Value::as_array)
                        .map(|e| format_errors(e))
                };
            }
        }
    }

    /// Rebuild the envelope using the ID actually sent. A trap or an
    /// unexpected transition stops the operation without another POST.
    fn submit(
        &self,
        operation: &str,
        referer: &str,
        body: impl Fn(&str) -> anyhow::Result<Vec<u8>>,
    ) -> anyhow::Result<HttpResponse> {
        let mut id = self.query_id(operation);
        for attempt in 0..=2 {
            let url = if attempt == 2 {
                TWITTER_GRAPHQL_POST_URL.to_owned()
            } else {
                format!("{TWITTER_API_BASE}/{id}/{operation}")
            };
            let response = self.send_request(
                "POST",
                &url,
                self.headers_json_with_referer(referer),
                Some(body(&id)?),
            )?;
            // SAFETY: the controller is a synchronous scalar transition.
            let next = unsafe { bird_submission_next(attempt, response.status.into()) };
            anyhow::ensure!(
                unsafe { birdlogic_last_trap_code() } == 0,
                "Submission controller failed"
            );
            match next {
                0 => return Ok(response),
                1 if attempt == 0 => {
                    let _ = self.refresh_query_ids();
                    id = self.query_id(operation);
                }
                2 if attempt == 1 => (),
                _ => anyhow::bail!("Invalid submission action"),
            }
        }
        anyhow::bail!("Submission controller exhausted")
    }

    pub(super) fn create_tweet(&self, variables: Value, features: Value) -> TweetMutationResult {
        self.ensure_client_user_id()
            .and_then(|_| {
                let response = self.submit("CreateTweet", "https://x.com/compose/post", |id| {
                    variables::post_body(id, &variables, &features)
                })?;
                self.parse_create_tweet_response(response, &variables)
            })
            .unwrap_or_else(|error| TweetMutationResult {
                error: Some(error.to_string()),
                ..Default::default()
            })
    }

    pub fn unbookmark(&self, tweet_id: &str) -> BookmarkMutationResult {
        let referer = format!("https://x.com/i/status/{tweet_id}");
        let result = self
            .submit("DeleteBookmark", &referer, |id| {
                Ok(variables(Fields::DeleteBookmark, tweet_id, 0, Some(id))?.into_bytes())
            })
            .and_then(|response| {
                if !response.is_success() {
                    return Ok(Some(http_failure(&response)));
                }
                Ok(response
                    .json()?
                    .get("errors")
                    .and_then(Value::as_array)
                    .map(|e| format_errors(e)))
            });
        let error = result.unwrap_or_else(|e| Some(e.to_string()));
        BookmarkMutationResult {
            success: error.is_none(),
            error,
        }
    }
}

fn http_failure(response: &HttpResponse) -> String {
    format!(
        "HTTP {}: {}",
        response.status,
        truncate(&response.text(), 200)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_submission_never_replays_a_non_missing_response() {
        for attempt in 0..=3 {
            for status in 0..=599 {
                let expected = if status == 404 && attempt < 2 {
                    attempt + 1
                } else {
                    0
                };
                assert_eq!(unsafe { bird_submission_next(attempt, status) }, expected);
                assert_eq!(unsafe { birdlogic_last_trap_code() }, 0);
            }
        }
    }

    #[test]
    fn user_lookup_stops_on_terminal_status_at_every_endpoint() {
        for route in [LOOKUP_GRAPH, LOOKUP_WEB, LOOKUP_API] {
            for status in [401, 403, 429] {
                let (action, fields) =
                    contact(&Value::Null, true, route, status, 3, &mut [0; 3]).unwrap();
                assert_eq!(action, FAILED);
                assert_eq!(fields, [None, None, None]);
            }
        }
    }

    #[test]
    fn the_refreshed_candidate_list_gets_one_pass() {
        let mut frame = [0; 3];
        let mut next = |route, status| {
            contact(&Value::Null, false, route, status, 2, &mut frame)
                .unwrap()
                .0
        };
        assert_eq!(next(LOAD_IDS, 0), FRIEND_GRAPH);
        assert_eq!(next(FRIEND_GRAPH, 404), FRIEND_GRAPH);
        assert_eq!(next(FRIEND_GRAPH, 500), RELOAD_IDS);
        assert_eq!(next(RELOAD_IDS, 0), FRIEND_GRAPH);
        assert_eq!(next(FRIEND_GRAPH, 404), FRIEND_GRAPH);
        assert_eq!(next(FRIEND_GRAPH, 404), FAILED);
    }
}
