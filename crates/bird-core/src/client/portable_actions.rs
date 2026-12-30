//! Compatibility implementation for hosts without the Blood SDK.
use super::*;

impl TwitterClient {
    pub fn unbookmark(&self, tweet_id: &str) -> BookmarkMutationResult {
        self.perform_engagement_mutation("DeleteBookmark", tweet_id, false)
    }

    pub fn follow(&self, user_id: &str) -> FollowMutationResult {
        let result: anyhow::Result<FollowMutationResult> = (|| {
            self.ensure_client_user_id()?;
            let rest = self.follow_via_rest(user_id, "create")?;
            if rest.success {
                return Ok(rest);
            }
            self.follow_via_graphql(user_id, true)
        })();
        result.unwrap_or_else(|error| FollowMutationResult {
            success: false,
            user_id: None,
            username: None,
            error: Some(error.to_string()),
        })
    }

    pub fn unfollow(&self, user_id: &str) -> FollowMutationResult {
        let result: anyhow::Result<FollowMutationResult> = (|| {
            self.ensure_client_user_id()?;
            let rest = self.follow_via_rest(user_id, "destroy")?;
            if rest.success {
                return Ok(rest);
            }
            self.follow_via_graphql(user_id, false)
        })();
        result.unwrap_or_else(|error| FollowMutationResult {
            success: false,
            user_id: None,
            username: None,
            error: Some(error.to_string()),
        })
    }

    pub(super) fn create_tweet(&self, variables: Value, features: Value) -> TweetMutationResult {
        let result: anyhow::Result<TweetMutationResult> = (|| {
            self.ensure_client_user_id()?;
            let mut query_id = self.query_id("CreateTweet");
            let body_for = |query_id: &str| {
                serde_json::to_vec(&json!({
                    "variables": variables.clone(),
                    "features": features.clone(),
                    "queryId": query_id
                }))
            };
            let send_create = |url: &str, body: Vec<u8>| {
                self.send_request(
                    "POST",
                    url,
                    self.headers_json_with_referer("https://x.com/compose/post"),
                    Some(body),
                )
            };

            let mut operation_url = format!("{TWITTER_API_BASE}/{query_id}/CreateTweet");
            let mut response = send_create(&operation_url, body_for(&query_id)?)?;

            if response.status == 404 {
                let _ = self.refresh_query_ids();
                query_id = self.query_id("CreateTweet");
                operation_url = format!("{TWITTER_API_BASE}/{query_id}/CreateTweet");
                response = send_create(&operation_url, body_for(&query_id)?)?;

                if response.status == 404 {
                    response = send_create(TWITTER_GRAPHQL_POST_URL, body_for(&query_id)?)?;
                }
            }

            self.parse_create_tweet_response(response, &variables)
        })();

        match result {
            Ok(result) => result,
            Err(error) => TweetMutationResult {
                success: false,
                tweet_id: None,
                error: Some(error.to_string()),
            },
        }
    }

    fn perform_engagement_mutation(
        &self,
        operation_name: &str,
        tweet_id: &str,
        ensure_user_id: bool,
    ) -> BookmarkMutationResult {
        let result: anyhow::Result<BookmarkMutationResult> = (|| {
            if ensure_user_id {
                self.ensure_client_user_id()?;
            }
            let variables = if operation_name == "DeleteRetweet" {
                json!({
                    "tweet_id": tweet_id,
                    "source_tweet_id": tweet_id
                })
            } else {
                json!({
                    "tweet_id": tweet_id
                })
            };
            let body_for = |query_id: &str| {
                serde_json::to_vec(&json!({
                    "variables": variables.clone(),
                    "queryId": query_id
                }))
            };
            let headers =
                self.headers_json_with_referer(&format!("https://x.com/i/status/{tweet_id}"));

            let mut query_id = self.query_id(operation_name);
            let mut operation_url = format!("{TWITTER_API_BASE}/{query_id}/{operation_name}");
            let mut response = self.send_request(
                "POST",
                &operation_url,
                headers.clone(),
                Some(body_for(&query_id)?),
            )?;
            if response.status == 404 {
                let _ = self.refresh_query_ids();
                query_id = self.query_id(operation_name);
                operation_url = format!("{TWITTER_API_BASE}/{query_id}/{operation_name}");
                response = self.send_request(
                    "POST",
                    &operation_url,
                    headers.clone(),
                    Some(body_for(&query_id)?),
                )?;
                if response.status == 404 {
                    response = self.send_request(
                        "POST",
                        TWITTER_GRAPHQL_POST_URL,
                        headers,
                        Some(body_for(&query_id)?),
                    )?;
                }
            }

            parse_bookmark_mutation_response(response)
        })();

        result.unwrap_or_else(|error| BookmarkMutationResult {
            success: false,
            error: Some(error.to_string()),
        })
    }

    fn follow_via_rest(&self, user_id: &str, action: &str) -> anyhow::Result<FollowMutationResult> {
        let urls = [
            format!("https://x.com/i/api/1.1/friendships/{action}.json"),
            format!("https://api.twitter.com/1.1/friendships/{action}.json"),
        ];
        let body = urlencoded_body(&[("user_id", user_id), ("skip_status", "true")]);
        let mut last_error = None;

        for url in urls {
            let response = self.send_request("POST", &url, self.headers_form(), Some(body.clone()));
            let Ok(response) = response else {
                last_error = Some(response.err().unwrap().to_string());
                continue;
            };

            if !response.is_success() {
                let text = response.text();
                if let Ok(data) = serde_json::from_str::<Value>(&text)
                    && let Some(error) = data
                        .get("errors")
                        .and_then(Value::as_array)
                        .and_then(|errors| errors.first())
                {
                    match error.get("code").and_then(Value::as_i64) {
                        Some(160) => {
                            return Ok(FollowMutationResult {
                                success: true,
                                user_id: None,
                                username: None,
                                error: None,
                            });
                        }
                        Some(162) => {
                            return Ok(FollowMutationResult {
                                success: false,
                                user_id: None,
                                username: None,
                                error: Some(
                                    "You have been blocked from following this account".to_owned(),
                                ),
                            });
                        }
                        Some(108) => {
                            return Ok(FollowMutationResult {
                                success: false,
                                user_id: None,
                                username: None,
                                error: Some("User not found".to_owned()),
                            });
                        }
                        _ => {
                            let message = error
                                .get("message")
                                .and_then(Value::as_str)
                                .unwrap_or("Unknown error");
                            let code = error
                                .get("code")
                                .and_then(Value::as_i64)
                                .map(|code| format!(" (code {code})"))
                                .unwrap_or_default();
                            last_error = Some(format!("{message}{code}"));
                            continue;
                        }
                    }
                }
                last_error = Some(format!(
                    "HTTP {}: {}",
                    response.status,
                    truncate(&text, 200)
                ));
                continue;
            }

            let data = response.json()?;
            if let Some(errors) = data.get("errors").and_then(Value::as_array) {
                last_error = Some(format_errors(errors));
                continue;
            }
            let result = FollowMutationResult {
                success: true,
                user_id: first_string(&[data.get("id_str"), data.get("id")]),
                username: first_string(&[data.get("screen_name")]),
                error: None,
            };
            return Ok(result);
        }

        Ok(FollowMutationResult {
            success: false,
            user_id: None,
            username: None,
            error: Some(last_error.unwrap_or_else(|| format!("Unknown error during {action}"))),
        })
    }

    fn follow_via_graphql(
        &self,
        user_id: &str,
        follow: bool,
    ) -> anyhow::Result<FollowMutationResult> {
        let operation_name = if follow {
            "CreateFriendship"
        } else {
            "DestroyFriendship"
        };
        let variables = json!({ "user_id": user_id });

        let try_once = || -> anyhow::Result<(FollowMutationResult, bool)> {
            let mut had_404 = false;
            let mut last_error = None;
            for query_id in self.candidates(operation_name)? {
                let url = format!("{TWITTER_API_BASE}/{query_id}/{operation_name}");
                let response = self.send_request(
                    "POST",
                    &url,
                    self.headers_json(),
                    Some(serde_json::to_vec(&json!({
                        "variables": variables,
                        "queryId": query_id
                    }))?),
                )?;
                if response.status == 404 {
                    had_404 = true;
                    last_error = Some("HTTP 404".to_owned());
                    continue;
                }
                if !response.is_success() {
                    last_error = Some(format!(
                        "HTTP {}: {}",
                        response.status,
                        truncate(&response.text(), 200)
                    ));
                    continue;
                }
                let data = response.json()?;
                if let Some(errors) = data.get("errors").and_then(Value::as_array) {
                    last_error = Some(format_errors(errors));
                    continue;
                }
                let result = data
                    .get("data")
                    .and_then(|value| value.get("user"))
                    .and_then(|value| value.get("result"));
                return Ok((
                    FollowMutationResult {
                        success: true,
                        user_id: result
                            .and_then(|value| value.get("rest_id"))
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        username: result
                            .and_then(|value| value.get("legacy"))
                            .and_then(|value| value.get("screen_name"))
                            .and_then(Value::as_str)
                            .map(ToOwned::to_owned),
                        error: None,
                    },
                    had_404,
                ));
            }
            Ok((
                FollowMutationResult {
                    success: false,
                    user_id: None,
                    username: None,
                    error: Some(
                        last_error
                            .unwrap_or_else(|| format!("Unknown error during {operation_name}")),
                    ),
                },
                had_404,
            ))
        };

        let (first_attempt, had_404) = try_once()?;
        if first_attempt.success {
            return Ok(first_attempt);
        }
        if had_404 {
            let _ = self.refresh_query_ids();
            let (second_attempt, _) = try_once()?;
            return Ok(second_attempt);
        }
        Ok(first_attempt)
    }

    pub fn get_user_id_by_username(
        &self,
        username: &str,
    ) -> anyhow::Result<(String, String, Option<String>)> {
        let clean = normalize_handle(username).context("Invalid username")?;
        let params = lookup_params(&clean)?;
        let mut last_failure: Option<String> = None;
        let mut fatal = false;
        for query_id in LOOKUP_IDS {
            let url = format!("{TWITTER_API_BASE}/{query_id}/UserByScreenName?{params}");
            let response = self.send_request("GET", &url, self.headers_json(), None)?;
            if response.status == 404 {
                continue;
            }
            if !response.is_success() {
                last_failure = Some(user_lookup_failure(&response));
                if user_lookup_status_is_fatal(response.status) {
                    fatal = true;
                    break;
                }
                continue;
            }
            let data = response.json()?;
            if data
                .get("data")
                .and_then(|value| value.get("user"))
                .and_then(|value| value.get("result"))
                .and_then(|value| value.get("__typename"))
                .and_then(Value::as_str)
                == Some("UserUnavailable")
            {
                anyhow::bail!("User @{clean} not found or unavailable");
            }
            let user_result = data
                .get("data")
                .and_then(|value| value.get("user"))
                .and_then(|value| value.get("result"));
            let user_id = user_result
                .and_then(|value| value.get("rest_id"))
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
            let username = first_string(&[
                user_result
                    .and_then(|value| value.get("legacy"))
                    .and_then(|value| value.get("screen_name")),
                user_result
                    .and_then(|value| value.get("core"))
                    .and_then(|value| value.get("screen_name")),
            ]);
            let name = first_string(&[
                user_result
                    .and_then(|value| value.get("legacy"))
                    .and_then(|value| value.get("name")),
                user_result
                    .and_then(|value| value.get("core"))
                    .and_then(|value| value.get("name")),
            ]);
            if let (Some(user_id), Some(username)) = (user_id, username) {
                return Ok((user_id, username, name));
            }
        }

        let urls = [
            format!(
                "https://x.com/i/api/1.1/users/show.json?screen_name={}",
                urlencoding(&clean)
            ),
            format!(
                "https://api.twitter.com/1.1/users/show.json?screen_name={}",
                urlencoding(&clean)
            ),
        ];
        for url in urls {
            if fatal {
                break;
            }
            let response = self.send_request("GET", &url, self.headers_json(), None)?;
            if response.status == 404 {
                anyhow::bail!("User @{clean} not found");
            }
            if !response.is_success() {
                last_failure = Some(user_lookup_failure(&response));
                if user_lookup_status_is_fatal(response.status) {
                    break;
                }
                continue;
            }
            let data = response.json()?;
            let user_id = first_string(&[data.get("id_str"), data.get("id")])
                .context("Could not parse user ID from response")?;
            return Ok((
                user_id,
                first_string(&[data.get("screen_name")]).unwrap_or(clean),
                first_string(&[data.get("name")]),
            ));
        }
        match last_failure {
            Some(failure) => anyhow::bail!("User lookup failed: {failure}"),
            None => anyhow::bail!("Unknown error looking up user"),
        }
    }
}

fn parse_bookmark_mutation_response(
    response: crate::transport::HttpResponse,
) -> anyhow::Result<BookmarkMutationResult> {
    if !response.is_success() {
        return Ok(BookmarkMutationResult {
            success: false,
            error: Some(format!(
                "HTTP {}: {}",
                response.status,
                truncate(&response.text(), 200)
            )),
        });
    }

    let data = response.json()?;
    if let Some(errors) = data.get("errors").and_then(Value::as_array) {
        return Ok(BookmarkMutationResult {
            success: false,
            error: Some(format_errors(errors)),
        });
    }

    Ok(BookmarkMutationResult {
        success: true,
        error: None,
    })
}

fn urlencoding(value: &str) -> String {
    let mut serializer = Serializer::new(String::new());
    serializer.append_pair("value", value);
    serializer.finish().trim_start_matches("value=").to_owned()
}
