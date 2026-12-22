use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use anyhow::Context;
use rand::Rng;
use regex::Regex;
use serde_json::{Value, json};
use url::form_urlencoded::Serializer;
use uuid::Uuid;

use crate::credentials::{SessionCheck, default_user_agent};
use crate::features::{
    build_article_field_toggles, build_bookmarks_features, build_explore_features,
    build_following_features, build_home_timeline_features, build_likes_features,
    build_lists_features, build_search_features, build_tweet_create_features,
    build_tweet_detail_features, build_user_tweets_features,
};
use crate::parser::{
    extract_cursor_from_instructions, find_tweet_in_instructions, map_tweet_result,
    normalize_quote_depth, parse_lists_from_instructions, parse_tweets_from_instructions,
    parse_users_from_instructions,
};
use crate::query_ids::{RuntimeQueryIdStore, target_query_id_operations};
use crate::transaction_id::RuntimeTransactionIdStore;
use crate::transport::{CurlTransport, HttpRequest, HttpTransport};
use crate::types::{
    AboutProfile, BookmarkMutationResult, CurrentUser, FollowMutationResult, MediaUploadResult,
    NewsItem, QueryIdSnapshot, TweetData, TweetMutationResult, TweetsPage, TwitterClientOptions,
    TwitterCookies, TwitterList, TwitterUser, UsersPage,
};

const TWITTER_API_BASE: &str = "https://x.com/i/api/graphql";
const TWITTER_GRAPHQL_POST_URL: &str = "https://x.com/i/api/graphql";
const TWITTER_UPLOAD_URL: &str = "https://upload.twitter.com/i/media/upload.json";
const TWITTER_MEDIA_METADATA_URL: &str = "https://x.com/i/api/1.1/media/metadata/create.json";
const TWITTER_STATUS_UPDATE_URL: &str = "https://x.com/i/api/1.1/statuses/update.json";
const BEARER_TOKEN: &str = "AAAAAAAAAAAAAAAAAAAAANRILgAAAAAAnNwIzUejRCOuH5E6I8xnZz4puTs%3D1Zv7ttfk8LF81IUq16cHjhLTvJu4FA33AGWWjCpTnA";
const SETTINGS_SCREEN_NAME_REGEX: &str = r#""screen_name":"([^"]+)""#;
const SETTINGS_USER_ID_REGEX: &str = r#""user_id"\s*:\s*"(\d+)""#;
const SETTINGS_NAME_REGEX: &str = r#""name":"([^"\\]*(?:\\.[^"\\]*)*)""#;

static SETTINGS_SCREEN_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(SETTINGS_SCREEN_NAME_REGEX).expect("valid regex"));
static SETTINGS_USER_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(SETTINGS_USER_ID_REGEX).expect("valid regex"));
static SETTINGS_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(SETTINGS_NAME_REGEX).expect("valid regex"));
static CHROME_VERSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?-u)Chrome/(\d+)").expect("valid regex"));
static POST_COUNT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)([\d.]+)([KMB]?)\s*posts?").expect("valid regex"));
const EXPLORE_TAB_FOR_YOU: &str = "forYou";
const EXPLORE_TAB_TRENDING: &str = "trending";
const EXPLORE_TAB_NEWS: &str = "news";
const EXPLORE_TAB_SPORTS: &str = "sports";
const EXPLORE_TAB_ENTERTAINMENT: &str = "entertainment";
const EXPLORE_TIMELINE_FOR_YOU: &str = "VGltZWxpbmU6DAC2CwABAAAAB2Zvcl95b3UAAA==";
const EXPLORE_TIMELINE_TRENDING: &str = "VGltZWxpbmU6DAC2CwABAAAACHRyZW5kaW5nAAA=";
const EXPLORE_TIMELINE_NEWS: &str = "VGltZWxpbmU6DAC2CwABAAAABG5ld3MAAA==";
const EXPLORE_TIMELINE_SPORTS: &str = "VGltZWxpbmU6DAC2CwABAAAABnNwb3J0cwAA";
const EXPLORE_TIMELINE_ENTERTAINMENT: &str = "VGltZWxpbmU6DAC2CwABAAAADWVudGVydGFpbm1lbnQAAA==";

pub struct TwitterClient {
    cookies: TwitterCookies,
    user_agent: String,
    timeout: Option<Duration>,
    quote_depth: usize,
    transport: Arc<CurlTransport>,
    query_ids: RuntimeQueryIdStore,
    transaction_ids: RuntimeTransactionIdStore,
    client_uuid: String,
    client_device_id: String,
    client_user_id: Mutex<Option<String>>,
    session: Mutex<Session>,
}

/// What the client knows about the session it sends requests with.
enum Session {
    /// The caller has already checked it, or chose not to.
    Trusted,
    /// The first request may go out, along with the page and script its transaction id is
    /// made from, but nothing after it until the check has passed.
    Checking(SessionCheck),
    /// Why the check failed. No further request is sent.
    Rejected(String),
}

impl Session {
    fn ensure_not_rejected(&self) -> anyhow::Result<()> {
        match self {
            Self::Rejected(reason) => anyhow::bail!("{reason}"),
            Self::Trusted | Self::Checking(_) => Ok(()),
        }
    }
}

impl TwitterClient {
    pub fn new(options: TwitterClientOptions) -> anyhow::Result<Self> {
        let transport = CurlTransport::new(std::env::var("TWITTER_PROXY").ok());
        Self::with_transport(options, Arc::new(transport))
    }

    /// Like [`new`](Self::new), but sends through a transport the caller has already used,
    /// so its open connections and loaded trust roots are not set up a second time.
    pub fn with_transport(
        options: TwitterClientOptions,
        transport: Arc<CurlTransport>,
    ) -> anyhow::Result<Self> {
        if options.cookies.auth_token.is_none() || options.cookies.ct0.is_none() {
            anyhow::bail!("Both auth_token and ct0 cookies are required");
        }
        Ok(Self {
            cookies: options.cookies,
            user_agent: options
                .user_agent
                .unwrap_or_else(|| default_user_agent().to_owned()),
            timeout: options.timeout,
            quote_depth: normalize_quote_depth(options.quote_depth),
            transport,
            query_ids: RuntimeQueryIdStore::default(),
            transaction_ids: RuntimeTransactionIdStore::default(),
            client_uuid: Uuid::new_v4().to_string(),
            client_device_id: Uuid::new_v4().to_string(),
            client_user_id: Mutex::new(None),
            session: Mutex::new(Session::Trusted),
        })
    }

    /// Makes the client send its first request while `check` is still under way. The check
    /// must have been started on this client's transport. Only for reading: an answer is
    /// withheld until the check passes, but the request itself has already been sent.
    pub fn with_session_check(mut self, check: SessionCheck) -> Self {
        self.session = Mutex::new(Session::Checking(check));
        self
    }

    /// Waits for the session check, if one is still under way, and returns its result.
    pub fn finish_session_check(&self) -> anyhow::Result<()> {
        let mut session = self.session();
        *session = match std::mem::replace(&mut *session, Session::Trusted) {
            Session::Checking(check) => match check.finish(self.transport.as_ref()) {
                Ok(()) => Session::Trusted,
                Err(error) => Session::Rejected(format!("{error:#}")),
            },
            settled => settled,
        };
        session.ensure_not_rejected()
    }

    fn session(&self) -> MutexGuard<'_, Session> {
        self.session
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }

    /// Where the cookies this client uses came from.
    pub fn credential_source(&self) -> Option<&str> {
        self.cookies.source.as_deref()
    }

    pub fn query_ids_snapshot(&self) -> QueryIdSnapshot {
        self.query_ids.snapshot()
    }

    pub fn refresh_query_ids(&self) -> anyhow::Result<QueryIdSnapshot> {
        self.session().ensure_not_rejected()?;
        self.query_ids.refresh_with_cookies(
            self.transport.as_ref(),
            &target_query_id_operations(),
            Some(&self.cookie_header()),
        )
    }

    pub fn tweet(&self, text: &str, media_ids: Option<&[String]>) -> TweetMutationResult {
        let variables = json!({
            "tweet_text": text,
            "dark_request": false,
            "media": {
                "media_entities": media_entities(media_ids),
                "possibly_sensitive": false
            },
            "semantic_annotation_ids": []
        });
        self.create_tweet(variables, build_tweet_create_features())
    }

    pub fn reply(
        &self,
        text: &str,
        reply_to_tweet_id: &str,
        media_ids: Option<&[String]>,
    ) -> TweetMutationResult {
        let variables = json!({
            "tweet_text": text,
            "reply": {
                "in_reply_to_tweet_id": reply_to_tweet_id,
                "exclude_reply_user_ids": []
            },
            "dark_request": false,
            "media": {
                "media_entities": media_entities(media_ids),
                "possibly_sensitive": false
            },
            "semantic_annotation_ids": []
        });
        self.create_tweet(variables, build_tweet_create_features())
    }

    pub fn upload_media(
        &self,
        data: &[u8],
        mime_type: &str,
        alt: Option<&str>,
    ) -> MediaUploadResult {
        let Some(category) = media_category_for_mime(mime_type) else {
            return MediaUploadResult {
                success: false,
                media_id: None,
                error: Some(format!("Unsupported media type: {mime_type}")),
            };
        };

        match self.upload_media_impl(data, mime_type, category, alt) {
            Ok(media_id) => MediaUploadResult {
                success: true,
                media_id: Some(media_id),
                error: None,
            },
            Err(error) => MediaUploadResult {
                success: false,
                media_id: None,
                error: Some(error.to_string()),
            },
        }
    }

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

    pub fn get_current_user(&self) -> anyhow::Result<CurrentUser> {
        let urls = [
            "https://x.com/i/api/account/settings.json",
            "https://api.twitter.com/1.1/account/settings.json",
            "https://x.com/i/api/account/verify_credentials.json?skip_status=true&include_entities=false",
            "https://api.twitter.com/1.1/account/verify_credentials.json?skip_status=true&include_entities=false",
        ];
        let mut last_error = None;
        for url in urls {
            match self.send_request("GET", url, self.headers_json(), None) {
                Ok(response) if response.is_success() => {
                    let data = response.json()?;
                    let username = first_string(&[
                        data.get("screen_name"),
                        data.get("user").and_then(|value| value.get("screen_name")),
                    ]);
                    let name = first_string(&[
                        data.get("name"),
                        data.get("user").and_then(|value| value.get("name")),
                    ]);
                    let user_id = first_string(&[
                        data.get("user_id"),
                        data.get("user_id_str"),
                        data.get("user").and_then(|value| value.get("id_str")),
                        data.get("user").and_then(|value| value.get("id")),
                    ]);
                    if let (Some(username), Some(user_id)) = (username, user_id) {
                        let user = CurrentUser {
                            id: user_id.clone(),
                            username: username.clone(),
                            name: name.unwrap_or(username),
                        };
                        if let Ok(mut slot) = self.client_user_id.lock() {
                            *slot = Some(user_id);
                        }
                        return Ok(user);
                    }
                    last_error = Some(anyhow::anyhow!(
                        "Could not determine current user from response"
                    ));
                }
                Ok(response) => {
                    last_error = Some(anyhow::anyhow!(
                        "HTTP {}: {}",
                        response.status,
                        truncate(&response.text(), 200)
                    ));
                }
                Err(error) => last_error = Some(error),
            }
        }

        let screen_name_re = &*SETTINGS_SCREEN_NAME_RE;
        let user_id_re = &*SETTINGS_USER_ID_RE;
        let name_re = &*SETTINGS_NAME_RE;
        for url in [
            "https://x.com/settings/account",
            "https://twitter.com/settings/account",
        ] {
            match self.send_request(
                "GET",
                url,
                vec![
                    ("cookie".into(), self.cookie_header()),
                    ("user-agent".into(), self.user_agent.clone()),
                ],
                None,
            ) {
                Ok(response) if response.is_success() => {
                    let html = response.text();
                    let username = screen_name_re
                        .captures(&html)
                        .and_then(|capture| capture.get(1))
                        .map(|value| value.as_str().to_owned());
                    let user_id = user_id_re
                        .captures(&html)
                        .and_then(|capture| capture.get(1))
                        .map(|value| value.as_str().to_owned());
                    let name = name_re
                        .captures(&html)
                        .and_then(|capture| capture.get(1))
                        .map(|value| value.as_str().replace("\\\"", "\""));
                    if let (Some(username), Some(user_id)) = (username, user_id) {
                        if let Ok(mut slot) = self.client_user_id.lock() {
                            *slot = Some(user_id.clone());
                        }
                        return Ok(CurrentUser {
                            id: user_id,
                            username: username.clone(),
                            name: name.unwrap_or(username),
                        });
                    }
                }
                Ok(response) => {
                    last_error = Some(anyhow::anyhow!("HTTP {} (settings page)", response.status));
                }
                Err(error) => last_error = Some(error),
            }
        }
        Err(last_error.unwrap_or_else(|| anyhow::anyhow!("Unknown error fetching current user")))
    }

    pub fn get_likes(
        &self,
        count: usize,
        include_raw: bool,
        cursor: Option<String>,
        max_pages: Option<usize>,
    ) -> anyhow::Result<TweetsPage> {
        let user_id = self.client_user_id_value()?;
        let features = build_likes_features();
        let page_size = 20usize;
        let unlimited = max_pages.is_some();
        let mut seen = std::collections::BTreeSet::new();
        let mut tweets = Vec::new();
        let mut cursor = cursor;
        let mut next_cursor = None;
        let mut pages_fetched = 0usize;

        while unlimited || tweets.len() < count {
            let page_count = if unlimited {
                page_size
            } else {
                page_size.min(count.saturating_sub(tweets.len()))
            };
            let variables = json!({
                "userId": user_id,
                "count": page_count,
                "includePromotedContent": false,
                "withClientEventToken": false,
                "withBirdwatchNotes": false,
                "withVoice": true,
                "cursor": cursor
            });
            let params = encode_params(&[
                ("variables", serde_json::to_string(&variables)?),
                ("features", serde_json::to_string(&features)?),
            ]);
            let page = self.fetch_tweet_timeline_page(
                &self.likes_query_ids(),
                "Likes",
                &params,
                &[
                    "data",
                    "user",
                    "result",
                    "timeline",
                    "timeline",
                    "instructions",
                ],
                include_raw,
                true,
            )?;
            pages_fetched += 1;
            let mut added = 0usize;
            for tweet in page.tweets {
                if seen.insert(tweet.id.clone()) {
                    tweets.push(tweet);
                    added += 1;
                    if !unlimited && tweets.len() >= count {
                        break;
                    }
                }
            }
            if page.cursor.is_none()
                || page.cursor == cursor
                || added == 0
                || max_pages.map(|max| pages_fetched >= max).unwrap_or(false)
            {
                next_cursor = page.cursor;
                break;
            }
            cursor = page.cursor.clone();
            next_cursor = cursor.clone();
        }

        Ok(TweetsPage {
            tweets,
            next_cursor,
        })
    }

    pub fn get_bookmarks(
        &self,
        count: usize,
        include_raw: bool,
        cursor: Option<String>,
        max_pages: Option<usize>,
    ) -> anyhow::Result<TweetsPage> {
        let features = build_bookmarks_features();
        let page_size = 20usize;
        let unlimited = max_pages.is_some() || cursor.is_some();
        let mut seen = std::collections::BTreeSet::new();
        let mut tweets = Vec::new();
        let mut cursor = cursor;
        let mut seen_cursors = std::collections::BTreeSet::new();
        if let Some(cursor) = cursor.as_ref() {
            seen_cursors.insert(cursor.clone());
        }
        let mut next_cursor = None;
        let mut pages_fetched = 0usize;

        while unlimited || tweets.len() < count {
            let page_count = if unlimited {
                page_size
            } else {
                page_size.min(count.saturating_sub(tweets.len()))
            };
            let variables = bookmarks_variables(page_count, cursor.as_deref());
            let params = encode_params(&[
                ("variables", serde_json::to_string(&variables)?),
                ("features", serde_json::to_string(&features)?),
            ]);
            let initial_page = self.fetch_tweet_timeline_page_with_retry(
                &self.bookmarks_query_ids(),
                "Bookmarks",
                &params,
                &["data", "bookmark_timeline_v2", "timeline", "instructions"],
                include_raw,
                false,
            );
            let should_refresh = initial_page.is_err()
                || initial_page
                    .as_ref()
                    .map(|page| {
                        bookmark_page_needs_empty_verification(
                            pages_fetched,
                            cursor.as_deref(),
                            page,
                        )
                    })
                    .unwrap_or(false);
            let page = if should_refresh {
                self.session().ensure_not_rejected()?;
                let snapshot = self.query_ids.refresh_required_with_cookies(
                    self.transport.as_ref(),
                    &target_query_id_operations(),
                    "Bookmarks",
                    Some(&self.cookie_header()),
                )?;
                let refreshed_query_id =
                    snapshot.ids.get("Bookmarks").cloned().context(
                        "Could not discover the current Bookmarks query; refusing to report an unverified empty timeline"
                    )?;
                self.fetch_tweet_timeline_page_with_retry(
                    &[refreshed_query_id],
                    "Bookmarks",
                    &params,
                    &["data", "bookmark_timeline_v2", "timeline", "instructions"],
                    include_raw,
                    false,
                )?
            } else {
                initial_page?
            };
            pages_fetched += 1;
            for tweet in page.tweets {
                if seen.insert(tweet.id.clone()) {
                    tweets.push(tweet);
                    if !unlimited && tweets.len() >= count {
                        break;
                    }
                }
            }
            let repeated_cursor = page
                .cursor
                .as_ref()
                .map(|cursor| !seen_cursors.insert(cursor.clone()))
                .unwrap_or(false);
            let max_pages_reached = max_pages.map(|max| pages_fetched >= max).unwrap_or(false);
            if let Some(stop_cursor) =
                bookmark_stop_cursor(page.cursor.as_deref(), repeated_cursor, max_pages_reached)
            {
                next_cursor = stop_cursor;
                break;
            }
            cursor = page.cursor.clone();
            next_cursor = cursor.clone();
        }

        Ok(TweetsPage {
            tweets,
            next_cursor,
        })
    }

    pub fn get_bookmark_folder_timeline(
        &self,
        folder_id: &str,
        count: usize,
        include_raw: bool,
        cursor: Option<String>,
        max_pages: Option<usize>,
    ) -> anyhow::Result<TweetsPage> {
        let features = build_bookmarks_features();
        let page_size = 20usize;
        let unlimited = max_pages.is_some() || cursor.is_some();
        let mut seen = std::collections::BTreeSet::new();
        let mut tweets = Vec::new();
        let mut cursor = cursor;
        let mut next_cursor = None;
        let mut pages_fetched = 0usize;

        while unlimited || tweets.len() < count {
            let page_count = if unlimited {
                page_size
            } else {
                page_size.min(count.saturating_sub(tweets.len()))
            };
            let page = self.fetch_bookmark_folder_page(
                folder_id,
                page_count,
                cursor.clone(),
                &features,
                include_raw,
            )?;
            let page_was_empty = page.tweets.is_empty();
            pages_fetched += 1;
            let mut added = 0usize;
            for tweet in page.tweets {
                if seen.insert(tweet.id.clone()) {
                    tweets.push(tweet);
                    added += 1;
                    if !unlimited && tweets.len() >= count {
                        break;
                    }
                }
            }
            if page.cursor.is_none()
                || page.cursor == cursor
                || page_was_empty
                || added == 0
                || max_pages.map(|max| pages_fetched >= max).unwrap_or(false)
            {
                next_cursor = if max_pages.map(|max| pages_fetched >= max).unwrap_or(false) {
                    page.cursor
                } else {
                    None
                };
                break;
            }
            cursor = page.cursor.clone();
            next_cursor = cursor.clone();
        }

        Ok(TweetsPage {
            tweets,
            next_cursor,
        })
    }

    pub fn get_following(
        &self,
        user_id: &str,
        count: usize,
        cursor: Option<String>,
        max_pages: Option<usize>,
    ) -> anyhow::Result<UsersPage> {
        self.get_users_page(user_id, count, cursor, max_pages, true)
    }

    pub fn get_followers(
        &self,
        user_id: &str,
        count: usize,
        cursor: Option<String>,
        max_pages: Option<usize>,
    ) -> anyhow::Result<UsersPage> {
        self.get_users_page(user_id, count, cursor, max_pages, false)
    }

    pub fn get_user_about_account(&self, username: &str) -> anyhow::Result<AboutProfile> {
        let clean = normalize_handle(username).context("Invalid username")?;
        let variables = json!({
            "screenName": clean
        });
        let params = encode_params(&[("variables", serde_json::to_string(&variables)?)]);

        self.with_refreshed_query_ids_on_error(|| {
            let mut last_error = None;
            let mut needs_refresh = false;
            for query_id in self.about_account_query_ids() {
                let url = format!("{TWITTER_API_BASE}/{query_id}/AboutAccountQuery?{params}");
                let response = self.send_request("GET", &url, self.headers_json(), None);
                let Ok(response) = response else {
                    last_error = Some(response.err().unwrap().to_string());
                    continue;
                };
                if response.status == 404 {
                    needs_refresh = true;
                    last_error = Some("HTTP 404".to_owned());
                    continue;
                }
                if !response.is_success() {
                    let body = response.text();
                    needs_refresh |= message_suggests_stale_query_id(&body);
                    last_error = Some(format!(
                        "HTTP {}: {}",
                        response.status,
                        truncate(&body, 200)
                    ));
                    continue;
                }
                let data = response.json().map_err(|error| RefreshableError {
                    message: error.to_string(),
                    needs_refresh: false,
                })?;
                if let Some(errors) = data.get("errors").and_then(Value::as_array) {
                    let message = format_errors(errors);
                    needs_refresh |= message_suggests_stale_query_id(&message);
                    last_error = Some(message);
                    continue;
                }
                let about_profile = data
                    .get("data")
                    .and_then(|value| value.get("user_result_by_screen_name"))
                    .and_then(|value| value.get("result"))
                    .and_then(|value| value.get("about_profile"))
                    .ok_or_else(|| RefreshableError {
                        message: "Missing about_profile in response".to_owned(),
                        needs_refresh: false,
                    })?;

                return Ok(AboutProfile {
                    account_based_in: about_profile
                        .get("account_based_in")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    source: about_profile
                        .get("source")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                    created_country_accurate: about_profile
                        .get("created_country_accurate")
                        .and_then(Value::as_bool),
                    location_accurate: about_profile
                        .get("location_accurate")
                        .and_then(Value::as_bool),
                    learn_more_url: about_profile
                        .get("learn_more_url")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned),
                });
            }

            Err(RefreshableError {
                message: last_error
                    .unwrap_or_else(|| "Unknown error fetching account details".to_owned()),
                needs_refresh,
            })
        })
        .map_err(anyhow::Error::msg)
    }

    pub fn get_owned_lists(&self, count: usize) -> anyhow::Result<Vec<TwitterList>> {
        let user_id = self.client_user_id_value()?;
        self.get_lists_for_user(
            "ListOwnerships",
            &self.list_ownerships_query_ids(),
            &user_id,
            count,
        )
    }

    pub fn get_list_timeline(
        &self,
        list_id: &str,
        count: usize,
        include_raw: bool,
        cursor: Option<String>,
        max_pages: Option<usize>,
    ) -> anyhow::Result<TweetsPage> {
        let features = build_lists_features();
        let page_size = 20usize;
        let unlimited = max_pages.is_some();
        let mut seen = std::collections::BTreeSet::new();
        let mut tweets = Vec::new();
        let mut cursor = cursor;
        let mut next_cursor = None;
        let mut pages_fetched = 0usize;

        while unlimited || tweets.len() < count {
            let page_count = if unlimited {
                page_size
            } else {
                page_size.min(count.saturating_sub(tweets.len()))
            };
            let variables = json!({
                "listId": list_id,
                "count": page_count,
                "cursor": cursor
            });
            let params = encode_params(&[
                ("variables", serde_json::to_string(&variables)?),
                ("features", serde_json::to_string(&features)?),
            ]);
            let page = self.fetch_tweet_timeline_page(
                &self.list_timeline_query_ids(),
                "ListLatestTweetsTimeline",
                &params,
                &[
                    "data",
                    "list",
                    "tweets_timeline",
                    "timeline",
                    "instructions",
                ],
                include_raw,
                false,
            )?;
            pages_fetched += 1;
            let mut added = 0usize;
            for tweet in page.tweets {
                if seen.insert(tweet.id.clone()) {
                    tweets.push(tweet);
                    added += 1;
                    if !unlimited && tweets.len() >= count {
                        break;
                    }
                }
            }
            if page.cursor.is_none()
                || page.cursor == cursor
                || added == 0
                || max_pages.map(|max| pages_fetched >= max).unwrap_or(false)
            {
                next_cursor = page.cursor;
                break;
            }
            cursor = page.cursor.clone();
            next_cursor = cursor.clone();
        }

        Ok(TweetsPage {
            tweets,
            next_cursor,
        })
    }

    pub fn get_news(
        &self,
        count: usize,
        include_raw: bool,
        with_tweets: bool,
        tweets_per_item: usize,
        ai_only: bool,
        tabs: Option<Vec<String>>,
    ) -> anyhow::Result<Vec<NewsItem>> {
        let requested_tabs = tabs.unwrap_or_else(|| {
            vec![
                EXPLORE_TAB_FOR_YOU.to_owned(),
                EXPLORE_TAB_NEWS.to_owned(),
                EXPLORE_TAB_SPORTS.to_owned(),
                EXPLORE_TAB_ENTERTAINMENT.to_owned(),
            ]
        });
        let mut items = collect_news_items(requested_tabs, count, |tab, timeline_id| {
            self.fetch_news_tab(tab, timeline_id, count, ai_only, include_raw)
        })?;

        if with_tweets {
            attach_news_tweets(&mut items, |headline| {
                self.search(headline, tweets_per_item, include_raw, None, None)
                    .map(|page| page.tweets)
            });
        }

        Ok(items)
    }

    fn create_tweet(&self, variables: Value, features: Value) -> TweetMutationResult {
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

    fn parse_create_tweet_response(
        &self,
        response: crate::transport::HttpResponse,
        variables: &Value,
    ) -> anyhow::Result<TweetMutationResult> {
        if !response.is_success() {
            return Ok(TweetMutationResult {
                success: false,
                tweet_id: None,
                error: Some(format!(
                    "HTTP {}: {}",
                    response.status,
                    truncate(&response.text(), 200)
                )),
            });
        }

        let data = response.json()?;
        if let Some(errors) = data.get("errors").and_then(Value::as_array) {
            if let Some(fallback) = self.try_status_update_fallback(errors, variables)? {
                return Ok(fallback);
            }
            return Ok(TweetMutationResult {
                success: false,
                tweet_id: None,
                error: Some(format_errors(errors)),
            });
        }

        let tweet_id = data
            .get("data")
            .and_then(|value| value.get("create_tweet"))
            .and_then(|value| value.get("tweet_results"))
            .and_then(|value| value.get("result"))
            .and_then(|value| value.get("rest_id"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);

        Ok(match tweet_id {
            Some(tweet_id) => TweetMutationResult {
                success: true,
                tweet_id: Some(tweet_id),
                error: None,
            },
            None => TweetMutationResult {
                success: false,
                tweet_id: None,
                error: Some("Tweet created but no ID returned".to_owned()),
            },
        })
    }

    fn ensure_client_user_id(&self) -> anyhow::Result<()> {
        if let Ok(slot) = self.client_user_id.lock()
            && slot.is_some()
        {
            return Ok(());
        }
        let user = self.get_current_user()?;
        if let Ok(mut slot) = self.client_user_id.lock() {
            *slot = Some(user.id);
        }
        Ok(())
    }

    fn try_status_update_fallback(
        &self,
        errors: &[Value],
        variables: &Value,
    ) -> anyhow::Result<Option<TweetMutationResult>> {
        if !errors
            .iter()
            .any(|error| error.get("code").and_then(Value::as_i64) == Some(226))
        {
            return Ok(None);
        }
        let Some(input) = status_update_input_from_create_tweet_variables(variables) else {
            return Ok(None);
        };
        let fallback = self.post_status_update(input)?;
        if fallback.success {
            return Ok(Some(fallback));
        }
        Ok(Some(TweetMutationResult {
            success: false,
            tweet_id: None,
            error: Some(format!(
                "{} | fallback: {}",
                format_errors(errors),
                fallback.error.unwrap_or_else(|| "Unknown error".to_owned())
            )),
        }))
    }

    fn post_status_update(&self, input: StatusUpdateInput) -> anyhow::Result<TweetMutationResult> {
        let mut params = Serializer::new(String::new());
        params.append_pair("status", &input.text);
        if let Some(reply_id) = input.in_reply_to_tweet_id.as_deref() {
            params.append_pair("in_reply_to_status_id", reply_id);
            params.append_pair("auto_populate_reply_metadata", "true");
        }
        if !input.media_ids.is_empty() {
            params.append_pair("media_ids", &input.media_ids.join(","));
        }
        let response = self.send_request(
            "POST",
            TWITTER_STATUS_UPDATE_URL,
            self.headers_form_with_referer("https://x.com/compose/post"),
            Some(params.finish().into_bytes()),
        )?;
        if !response.is_success() {
            return Ok(TweetMutationResult {
                success: false,
                tweet_id: None,
                error: Some(format!(
                    "HTTP {}: {}",
                    response.status,
                    truncate(&response.text(), 200)
                )),
            });
        }
        let data = response.json()?;
        if let Some(errors) = data.get("errors").and_then(Value::as_array) {
            return Ok(TweetMutationResult {
                success: false,
                tweet_id: None,
                error: Some(format_errors(errors)),
            });
        }
        let tweet_id = first_string(&[data.get("id_str"), data.get("id")]);
        Ok(match tweet_id {
            Some(tweet_id) => TweetMutationResult {
                success: true,
                tweet_id: Some(tweet_id),
                error: None,
            },
            None => TweetMutationResult {
                success: false,
                tweet_id: None,
                error: Some("Tweet created but no ID returned".to_owned()),
            },
        })
    }

    fn upload_media_impl(
        &self,
        data: &[u8],
        mime_type: &str,
        category: &str,
        alt: Option<&str>,
    ) -> anyhow::Result<String> {
        let init_body = urlencoded_body(&[
            ("command", "INIT"),
            ("total_bytes", &data.len().to_string()),
            ("media_type", mime_type),
            ("media_category", category),
        ]);
        let init_response = self.send_request(
            "POST",
            TWITTER_UPLOAD_URL,
            self.headers_form(),
            Some(init_body),
        )?;
        if !init_response.is_success() {
            anyhow::bail!(
                "HTTP {}: {}",
                init_response.status,
                truncate(&init_response.text(), 200)
            );
        }
        let init_data = init_response.json()?;
        let media_id = first_string(&[init_data.get("media_id_string"), init_data.get("media_id")])
            .context("Media upload INIT did not return media_id")?;

        let chunk_size = 5 * 1024 * 1024;
        for (segment_index, chunk) in data.chunks(chunk_size).enumerate() {
            let (body, boundary) = multipart_form_data(&[
                MultipartField::Text {
                    name: "command",
                    value: "APPEND".to_owned(),
                },
                MultipartField::Text {
                    name: "media_id",
                    value: media_id.clone(),
                },
                MultipartField::Text {
                    name: "segment_index",
                    value: segment_index.to_string(),
                },
                MultipartField::File {
                    name: "media",
                    filename: "media".to_owned(),
                    content_type: mime_type.to_owned(),
                    data: chunk.to_vec(),
                },
            ]);
            let response = self.send_request(
                "POST",
                TWITTER_UPLOAD_URL,
                self.headers_multipart(&boundary),
                Some(body),
            )?;
            if !response.is_success() {
                anyhow::bail!(
                    "HTTP {}: {}",
                    response.status,
                    truncate(&response.text(), 200)
                );
            }
        }

        let finalize_body = urlencoded_body(&[("command", "FINALIZE"), ("media_id", &media_id)]);
        let finalize_response = self.send_request(
            "POST",
            TWITTER_UPLOAD_URL,
            self.headers_form(),
            Some(finalize_body),
        )?;
        if !finalize_response.is_success() {
            anyhow::bail!(
                "HTTP {}: {}",
                finalize_response.status,
                truncate(&finalize_response.text(), 200)
            );
        }
        let finalize_data = finalize_response.json()?;
        maybe_wait_for_media_processing(self, &media_id, finalize_data.get("processing_info"))?;

        if let Some(alt) = alt.filter(|alt| !alt.is_empty() && mime_type.starts_with("image/")) {
            let response = self.send_request(
                "POST",
                TWITTER_MEDIA_METADATA_URL,
                self.headers_json(),
                Some(serde_json::to_vec(&json!({
                    "media_id": media_id,
                    "alt_text": { "text": alt }
                }))?),
            )?;
            if !response.is_success() {
                anyhow::bail!(
                    "HTTP {}: {}",
                    response.status,
                    truncate(&response.text(), 200)
                );
            }
        }

        Ok(media_id)
    }

    fn get_users_page(
        &self,
        user_id: &str,
        count: usize,
        cursor: Option<String>,
        max_pages: Option<usize>,
        following: bool,
    ) -> anyhow::Result<UsersPage> {
        let operation_name = if following { "Following" } else { "Followers" };
        let query_ids = if following {
            self.following_query_ids()
        } else {
            self.followers_query_ids()
        };
        let rest_action = if following { "friends" } else { "followers" };
        let unlimited = max_pages.is_some();
        let page_size = if unlimited { 20usize } else { count.max(1) };
        let mut seen = std::collections::BTreeSet::new();
        let mut users = Vec::new();
        let mut cursor = cursor;
        let mut next_cursor = None;
        let mut pages_fetched = 0usize;

        while unlimited || users.len() < count {
            let page_count = if unlimited {
                page_size
            } else {
                page_size.min(count.saturating_sub(users.len()))
            };
            let page = self
                .fetch_users_page_graphql(
                    user_id,
                    page_count,
                    cursor.clone(),
                    operation_name,
                    &query_ids,
                )
                .or_else(|_| {
                    self.fetch_users_page_rest(user_id, page_count, cursor.clone(), rest_action)
                })?;
            pages_fetched += 1;
            let mut added = 0usize;
            for user in page.users {
                if seen.insert(user.id.clone()) {
                    users.push(user);
                    added += 1;
                    if !unlimited && users.len() >= count {
                        break;
                    }
                }
            }
            if page.next_cursor.is_none()
                || page.next_cursor == cursor
                || added == 0
                || max_pages.map(|max| pages_fetched >= max).unwrap_or(false)
            {
                next_cursor = page.next_cursor;
                break;
            }
            cursor = page.next_cursor.clone();
            next_cursor = cursor.clone();
        }

        Ok(UsersPage { users, next_cursor })
    }

    fn get_lists_for_user(
        &self,
        operation_name: &str,
        query_ids: &[String],
        user_id: &str,
        count: usize,
    ) -> anyhow::Result<Vec<TwitterList>> {
        let features = build_lists_features();
        let variables = json!({
            "userId": user_id,
            "count": count,
            "isListMembershipShown": true,
            "isListMemberTargetUserId": user_id
        });
        let params = encode_params(&[
            ("variables", serde_json::to_string(&variables)?),
            ("features", serde_json::to_string(&features)?),
        ]);

        self.with_refreshed_query_ids_on_error(|| {
            let mut last_error = None;
            let mut needs_refresh = false;
            for query_id in self.current_query_ids(operation_name, query_ids) {
                let url = format!("{TWITTER_API_BASE}/{query_id}/{operation_name}?{params}");
                let response = self.send_request("GET", &url, self.headers_json(), None);
                let Ok(response) = response else {
                    last_error = Some(response.err().unwrap().to_string());
                    continue;
                };
                if response.status == 404 {
                    needs_refresh = true;
                    last_error = Some("HTTP 404".to_owned());
                    continue;
                }
                if !response.is_success() {
                    let body = response.text();
                    needs_refresh |= message_suggests_stale_query_id(&body);
                    last_error = Some(format!(
                        "HTTP {}: {}",
                        response.status,
                        truncate(&body, 200)
                    ));
                    continue;
                }
                let data = response.json().map_err(|error| RefreshableError {
                    message: error.to_string(),
                    needs_refresh: false,
                })?;
                let instructions = data
                    .get("data")
                    .and_then(|value| value.get("user"))
                    .and_then(|value| value.get("result"))
                    .and_then(|value| value.get("timeline"))
                    .and_then(|value| value.get("timeline"))
                    .and_then(|value| value.get("instructions"))
                    .and_then(Value::as_array)
                    .map(Vec::as_slice);
                // X can return the lists alongside field-level errors (e.g. a banner that
                // fails to decode); only a response without the timeline is a failure.
                if instructions.is_none()
                    && let Some(errors) = data.get("errors").and_then(Value::as_array)
                {
                    let message = format_errors(errors);
                    needs_refresh |= message_suggests_stale_query_id(&message);
                    last_error = Some(message);
                    continue;
                }
                return Ok(parse_lists_from_instructions(instructions));
            }

            Err(RefreshableError {
                message: last_error
                    .unwrap_or_else(|| format!("Unknown error fetching {operation_name}")),
                needs_refresh,
            })
        })
        .map_err(anyhow::Error::msg)
    }

    fn fetch_tweet_timeline_page(
        &self,
        query_ids: &[String],
        operation_name: &str,
        params: &str,
        instructions_path: &[&str],
        include_raw: bool,
        refresh_on_query_error: bool,
    ) -> anyhow::Result<TweetTimelinePage> {
        self.with_refreshed_query_ids_on_error(|| {
            let mut last_error = None;
            let mut needs_refresh = false;

            for query_id in self.current_query_ids(operation_name, query_ids) {
                let url = format!("{TWITTER_API_BASE}/{query_id}/{operation_name}?{params}");
                let response = self.send_request("GET", &url, self.headers_json(), None);
                let Ok(response) = response else {
                    last_error = Some(response.err().unwrap().to_string());
                    continue;
                };
                if response.status == 404 {
                    needs_refresh = true;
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

                let data = response.json().map_err(|error| RefreshableError {
                    message: error.to_string(),
                    needs_refresh: false,
                })?;
                let instructions = vget_path(&data, instructions_path)
                    .and_then(Value::as_array)
                    .map(Vec::as_slice);

                if let Some(errors) = data.get("errors").and_then(Value::as_array)
                    && let Some(error) =
                        timeline_page_error(errors, instructions.is_some(), refresh_on_query_error)
                {
                    needs_refresh |= error.needs_refresh;
                    last_error = Some(error.message);
                    continue;
                }

                return Ok(TweetTimelinePage {
                    tweets: parse_tweets_from_instructions(
                        instructions,
                        self.quote_depth,
                        include_raw,
                    ),
                    cursor: extract_cursor_from_instructions(instructions, "Bottom"),
                });
            }

            Err(RefreshableError {
                message: last_error
                    .unwrap_or_else(|| format!("Unknown error fetching {operation_name}")),
                needs_refresh,
            })
        })
        .map_err(anyhow::Error::msg)
    }

    fn fetch_tweet_timeline_page_with_retry(
        &self,
        query_ids: &[String],
        operation_name: &str,
        params: &str,
        instructions_path: &[&str],
        include_raw: bool,
        refresh_on_query_error: bool,
    ) -> anyhow::Result<TweetTimelinePage> {
        self.with_refreshed_query_ids_on_error(|| {
            let mut last_error = None;
            let mut needs_refresh = false;
            let mut empty_page = None;

            for query_id in self.current_query_ids(operation_name, query_ids) {
                let url = format!("{TWITTER_API_BASE}/{query_id}/{operation_name}?{params}");
                let response = self.fetch_with_retry("GET", &url, self.headers_json(), None);
                let Ok(response) = response else {
                    last_error = Some(response.err().unwrap().to_string());
                    continue;
                };
                if response.status == 404 {
                    needs_refresh |= refresh_on_query_error;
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

                let data = response.json().map_err(|error| RefreshableError {
                    message: error.to_string(),
                    needs_refresh: false,
                })?;
                let instructions = vget_path(&data, instructions_path)
                    .and_then(Value::as_array)
                    .map(Vec::as_slice);

                if let Some(errors) = data.get("errors").and_then(Value::as_array)
                    && let Some(error) =
                        timeline_page_error(errors, instructions.is_some(), refresh_on_query_error)
                {
                    needs_refresh |= error.needs_refresh;
                    last_error = Some(error.message);
                    continue;
                }
                if instructions.is_none() {
                    needs_refresh |= refresh_on_query_error;
                    last_error = Some(format!(
                        "{operation_name} response did not contain timeline instructions"
                    ));
                    continue;
                }

                let page = TweetTimelinePage {
                    tweets: parse_tweets_from_instructions(
                        instructions,
                        self.quote_depth,
                        include_raw,
                    ),
                    cursor: extract_cursor_from_instructions(instructions, "Bottom"),
                };
                if page.tweets.is_empty() {
                    empty_page.get_or_insert(page);
                    continue;
                }
                return Ok(page);
            }

            if let Some(page) = empty_page {
                return Ok(page);
            }

            Err(RefreshableError {
                message: last_error
                    .unwrap_or_else(|| format!("Unknown error fetching {operation_name}")),
                needs_refresh,
            })
        })
        .map_err(anyhow::Error::msg)
    }

    fn fetch_bookmark_folder_page(
        &self,
        folder_id: &str,
        page_count: usize,
        cursor: Option<String>,
        features: &Value,
        include_raw: bool,
    ) -> anyhow::Result<TweetTimelinePage> {
        self.with_refreshed_query_ids_on_error(|| {
            let mut last_error = None;

            for query_id in self.bookmark_folder_query_ids() {
                let variables_with_count = json!({
                    "bookmark_collection_id": folder_id,
                    "includePromotedContent": true,
                    "count": page_count,
                    "cursor": cursor
                });
                let variables_without_count = json!({
                    "bookmark_collection_id": folder_id,
                    "includePromotedContent": true,
                    "cursor": cursor
                });

                for variables in [variables_with_count, variables_without_count] {
                    let params = encode_params(&[
                        (
                            "variables",
                            serde_json::to_string(&variables).map_err(|error| {
                                RefreshableError {
                                    message: error.to_string(),
                                    needs_refresh: false,
                                }
                            })?,
                        ),
                        (
                            "features",
                            serde_json::to_string(features).map_err(|error| RefreshableError {
                                message: error.to_string(),
                                needs_refresh: false,
                            })?,
                        ),
                    ]);
                    let url =
                        format!("{TWITTER_API_BASE}/{query_id}/BookmarkFolderTimeline?{params}");
                    let response = self.fetch_with_retry("GET", &url, self.headers_json(), None);
                    let Ok(response) = response else {
                        last_error = Some(response.err().unwrap().to_string());
                        continue;
                    };
                    if response.status == 404 {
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

                    let data = response.json().map_err(|error| RefreshableError {
                        message: error.to_string(),
                        needs_refresh: false,
                    })?;
                    let instructions = data
                        .get("data")
                        .and_then(|value| value.get("bookmark_collection_timeline"))
                        .and_then(|value| value.get("timeline"))
                        .and_then(|value| value.get("instructions"))
                        .and_then(Value::as_array)
                        .map(Vec::as_slice);

                    if let Some(errors) = data.get("errors").and_then(Value::as_array) {
                        let message = format_errors(errors);
                        if instructions.is_none() {
                            if message.contains("Variable \"$count\"") {
                                continue;
                            }
                            if message.contains("Variable \"$cursor\"") && cursor.is_some() {
                                return Err(RefreshableError {
                                    message:
                                        "Bookmark folder pagination rejected the cursor parameter"
                                            .to_owned(),
                                    needs_refresh: false,
                                });
                            }
                            last_error = Some(message);
                            continue;
                        }
                    }

                    return Ok(TweetTimelinePage {
                        tweets: parse_tweets_from_instructions(
                            instructions,
                            self.quote_depth,
                            include_raw,
                        ),
                        cursor: extract_cursor_from_instructions(instructions, "Bottom"),
                    });
                }
            }

            Err(RefreshableError {
                message: last_error
                    .unwrap_or_else(|| "Unknown error fetching bookmark folder".to_owned()),
                needs_refresh: true,
            })
        })
        .map_err(anyhow::Error::msg)
    }

    fn fetch_news_tab(
        &self,
        tab_name: &str,
        timeline_id: &str,
        max_count: usize,
        ai_only: bool,
        include_raw: bool,
    ) -> anyhow::Result<Vec<NewsItem>> {
        let features = build_explore_features();
        let query_ids = self.generic_timeline_query_ids();
        let variables = json!({
            "timelineId": timeline_id,
            "count": max_count.saturating_mul(2),
            "includePromotedContent": false
        });
        let params = encode_params(&[
            ("variables", serde_json::to_string(&variables)?),
            ("features", serde_json::to_string(&features)?),
        ]);
        let data = self.fetch_graphql_json(
            &query_ids,
            "GenericTimelineById",
            "GET",
            &params,
            None,
            true,
        )?;

        Ok(parse_news_items_from_timeline(
            data.get("timeline").and_then(|value| value.get("timeline")),
            tab_name,
            max_count,
            ai_only,
            include_raw,
        ))
    }

    fn fetch_users_page_graphql(
        &self,
        user_id: &str,
        count: usize,
        cursor: Option<String>,
        operation_name: &str,
        query_ids: &[String],
    ) -> anyhow::Result<UsersPage> {
        let features = build_following_features();
        let variables = json!({
            "userId": user_id,
            "count": count,
            "includePromotedContent": false,
            "cursor": cursor
        });
        let params = encode_params(&[
            ("variables", serde_json::to_string(&variables)?),
            ("features", serde_json::to_string(&features)?),
        ]);

        self.with_refreshed_query_ids_on_error(|| {
            let mut last_error = None;
            let mut needs_refresh = false;
            for query_id in self.current_query_ids(operation_name, query_ids) {
                let url = format!("{TWITTER_API_BASE}/{query_id}/{operation_name}?{params}");
                let response = self.send_request("GET", &url, self.headers_json(), None);
                let Ok(response) = response else {
                    last_error = Some(response.err().unwrap().to_string());
                    continue;
                };
                if response.status == 404 {
                    needs_refresh = true;
                    last_error = Some("HTTP 404".to_owned());
                    continue;
                }
                if !response.is_success() {
                    let body = response.text();
                    needs_refresh |= message_suggests_stale_query_id(&body);
                    last_error = Some(format!(
                        "HTTP {}: {}",
                        response.status,
                        truncate(&body, 200)
                    ));
                    continue;
                }
                let data = response.json().map_err(|error| RefreshableError {
                    message: error.to_string(),
                    needs_refresh: false,
                })?;
                if let Some(errors) = data.get("errors").and_then(Value::as_array) {
                    let message = format_errors(errors);
                    needs_refresh |= message_suggests_stale_query_id(&message);
                    last_error = Some(message);
                    continue;
                }
                let instructions = data
                    .get("data")
                    .and_then(|value| value.get("user"))
                    .and_then(|value| value.get("result"))
                    .and_then(|value| value.get("timeline"))
                    .and_then(|value| value.get("timeline"))
                    .and_then(|value| value.get("instructions"))
                    .and_then(Value::as_array)
                    .map(Vec::as_slice);
                return Ok(UsersPage {
                    users: parse_users_from_instructions(instructions),
                    next_cursor: extract_cursor_from_instructions(instructions, "Bottom"),
                });
            }

            Err(RefreshableError {
                message: last_error
                    .unwrap_or_else(|| format!("Unknown error fetching {operation_name}")),
                needs_refresh,
            })
        })
        .map_err(anyhow::Error::msg)
    }

    fn fetch_users_page_rest(
        &self,
        user_id: &str,
        count: usize,
        cursor: Option<String>,
        action: &str,
    ) -> anyhow::Result<UsersPage> {
        let mut params = Serializer::new(String::new());
        params.append_pair("user_id", user_id);
        params.append_pair("count", &count.to_string());
        params.append_pair("skip_status", "true");
        params.append_pair("include_user_entities", "false");
        if let Some(cursor) = cursor.as_deref() {
            params.append_pair("cursor", cursor);
        }
        let params = params.finish();
        let urls = [
            format!("https://x.com/i/api/1.1/{action}/list.json?{params}"),
            format!("https://api.twitter.com/1.1/{action}/list.json?{params}"),
        ];
        let mut last_error = None;

        for url in urls {
            let response = self.send_request("GET", &url, self.headers_json(), None);
            let Ok(response) = response else {
                last_error = Some(response.err().unwrap().to_string());
                continue;
            };
            if !response.is_success() {
                last_error = Some(format!(
                    "HTTP {}: {}",
                    response.status,
                    truncate(&response.text(), 200)
                ));
                continue;
            }
            let data = response.json()?;
            let next_cursor = data
                .get("next_cursor_str")
                .and_then(Value::as_str)
                .filter(|value| *value != "0" && !value.is_empty())
                .map(ToOwned::to_owned);
            return Ok(UsersPage {
                users: parse_users_from_rest_response(data.get("users").and_then(Value::as_array)),
                next_cursor,
            });
        }

        anyhow::bail!(
            "{}",
            last_error.unwrap_or_else(|| format!("Unknown error fetching {action}"))
        )
    }

    fn client_user_id_value(&self) -> anyhow::Result<String> {
        self.ensure_client_user_id()?;
        self.client_user_id
            .lock()
            .ok()
            .and_then(|slot| slot.clone())
            .context("Could not determine client user id")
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
            for query_id in self.follow_query_ids(follow) {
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

    pub fn get_home_timeline(
        &self,
        count: usize,
        include_raw: bool,
    ) -> anyhow::Result<Vec<TweetData>> {
        self.fetch_home_timeline("HomeTimeline", count, include_raw)
    }

    pub fn get_home_latest_timeline(
        &self,
        count: usize,
        include_raw: bool,
    ) -> anyhow::Result<Vec<TweetData>> {
        self.fetch_home_timeline("HomeLatestTimeline", count, include_raw)
    }

    pub fn search(
        &self,
        query: &str,
        count: usize,
        include_raw: bool,
        cursor: Option<String>,
        max_pages: Option<usize>,
    ) -> anyhow::Result<TweetsPage> {
        let page_size = 20usize;
        let mut seen = std::collections::BTreeSet::new();
        let mut tweets = Vec::new();
        let mut cursor = cursor;
        let mut next_cursor = None;
        let mut pages_fetched = 0usize;
        let unlimited = max_pages.is_some();
        while unlimited || tweets.len() < count {
            let page_count = if unlimited {
                page_size
            } else {
                page_size.min(count.saturating_sub(tweets.len()))
            };
            let page = self.fetch_search_page(query, page_count, cursor.clone(), include_raw)?;
            pages_fetched += 1;
            let mut added = 0usize;
            for tweet in page.tweets {
                if seen.insert(tweet.id.clone()) {
                    tweets.push(tweet);
                    added += 1;
                    if !unlimited && tweets.len() >= count {
                        break;
                    }
                }
            }
            if page.next_cursor.is_none()
                || page.next_cursor == cursor
                || added == 0
                || max_pages.map(|max| pages_fetched >= max).unwrap_or(false)
            {
                next_cursor = page.next_cursor;
                break;
            }
            cursor = page.next_cursor.clone();
            next_cursor = cursor.clone();
        }
        Ok(TweetsPage {
            tweets,
            next_cursor,
        })
    }

    pub fn get_tweet(&self, tweet_id: &str, include_raw: bool) -> anyhow::Result<TweetData> {
        let data = self.fetch_tweet_detail(tweet_id, None)?;
        let tweet_result = data
            .get("tweetResult")
            .and_then(|value| value.get("result"))
            .cloned()
            .or_else(|| {
                find_tweet_in_instructions(
                    data.get("threaded_conversation_with_injections_v2")
                        .and_then(|value| value.get("instructions"))
                        .and_then(Value::as_array)
                        .map(Vec::as_slice),
                    tweet_id,
                )
            })
            .context("Tweet not found in response")?;
        map_tweet_result(&tweet_result, self.quote_depth, include_raw)
            .context("Tweet not found in response")
    }

    pub fn get_replies(
        &self,
        tweet_id: &str,
        include_raw: bool,
        cursor: Option<String>,
        max_pages: Option<usize>,
        page_delay: Duration,
    ) -> anyhow::Result<TweetsPage> {
        self.get_thread_like(tweet_id, include_raw, cursor, max_pages, page_delay, true)
    }

    pub fn get_thread(
        &self,
        tweet_id: &str,
        include_raw: bool,
        cursor: Option<String>,
        max_pages: Option<usize>,
        page_delay: Duration,
    ) -> anyhow::Result<TweetsPage> {
        self.get_thread_like(tweet_id, include_raw, cursor, max_pages, page_delay, false)
    }

    pub fn get_user_id_by_username(
        &self,
        username: &str,
    ) -> anyhow::Result<(String, String, Option<String>)> {
        let clean = normalize_handle(username).context("Invalid username")?;
        let query_ids = [
            "xc8f1g7BYqr6VTzTbvNlGw",
            "qW5u-DAuXpMEG0zA1F7UGQ",
            "sLVLhk0bGj3MVFEKTdax1w",
        ];
        let variables = json!({
            "screen_name": clean,
            "withSafetyModeUserFields": true
        });
        let features = json!({
            "hidden_profile_subscriptions_enabled": true,
            "hidden_profile_likes_enabled": true,
            "rweb_tipjar_consumption_enabled": true,
            "responsive_web_graphql_exclude_directive_enabled": true,
            "verified_phone_label_enabled": false,
            "subscriptions_verification_info_is_identity_verified_enabled": true,
            "subscriptions_verification_info_verified_since_enabled": true,
            "highlights_tweets_tab_ui_enabled": true,
            "responsive_web_twitter_article_notes_tab_enabled": true,
            "subscriptions_feature_can_gift_premium": true,
            "creator_subscriptions_tweet_preview_api_enabled": true,
            "responsive_web_graphql_skip_user_profile_image_extensions_enabled": false,
            "responsive_web_graphql_timeline_navigation_enabled": true,
            "blue_business_profile_image_shape_enabled": true
        });
        let field_toggles = json!({ "withAuxiliaryUserLabels": false });
        let params = encode_params(&[
            ("variables", serde_json::to_string(&variables)?),
            ("features", serde_json::to_string(&features)?),
            ("fieldToggles", serde_json::to_string(&field_toggles)?),
        ]);
        let mut last_failure: Option<String> = None;
        let mut fatal = false;
        for query_id in query_ids {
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

    pub fn get_user_tweets(
        &self,
        user_id: &str,
        count: usize,
        include_raw: bool,
        cursor: Option<String>,
        max_pages: Option<usize>,
        page_delay: Duration,
    ) -> anyhow::Result<TweetsPage> {
        collect_user_tweets(
            count,
            cursor,
            max_pages,
            page_delay,
            |page_count, page_cursor| {
                self.fetch_user_tweets_page(user_id, page_count, page_cursor, include_raw)
            },
        )
    }

    fn fetch_home_timeline(
        &self,
        operation: &str,
        count: usize,
        include_raw: bool,
    ) -> anyhow::Result<Vec<TweetData>> {
        let query_ids = if operation == "HomeTimeline" {
            self.home_timeline_query_ids()
        } else {
            self.home_latest_timeline_query_ids()
        };
        let mut tweets = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut cursor = None;
        while tweets.len() < count {
            let page_count = 20usize.min(count.saturating_sub(tweets.len()));
            let variables = json!({
                "count": page_count,
                "includePromotedContent": true,
                "latestControlAvailable": true,
                "requestContext": "launch",
                "withCommunity": true,
                "cursor": cursor
            });
            let features = build_home_timeline_features();
            let params = encode_params(&[
                ("variables", serde_json::to_string(&variables)?),
                ("features", serde_json::to_string(&features)?),
            ]);
            let data =
                self.fetch_graphql_json(&query_ids, operation, "GET", &params, None, true)?;
            let instructions = data
                .get("home")
                .and_then(|value| value.get("home_timeline_urt"))
                .and_then(|value| value.get("instructions"))
                .and_then(Value::as_array)
                .map(Vec::as_slice);
            let page_tweets =
                parse_tweets_from_instructions(instructions, self.quote_depth, include_raw);
            let next_cursor = extract_cursor_from_instructions(instructions, "Bottom");
            let mut added = 0usize;
            for tweet in page_tweets {
                if seen.insert(tweet.id.clone()) {
                    tweets.push(tweet);
                    added += 1;
                    if tweets.len() >= count {
                        break;
                    }
                }
            }
            if tweets.len() >= count {
                break;
            }
            if next_cursor.is_none() || next_cursor == cursor || added == 0 {
                break;
            }
            cursor = next_cursor;
        }
        Ok(tweets)
    }

    fn fetch_search_page(
        &self,
        query: &str,
        count: usize,
        cursor: Option<String>,
        include_raw: bool,
    ) -> anyhow::Result<TweetsPage> {
        let query_ids = self.search_timeline_query_ids();
        let variables = json!({
            "rawQuery": query,
            "count": count,
            "querySource": "typed_query",
            "product": "Latest",
            "cursor": cursor
        });
        let params = encode_params(&[("variables", serde_json::to_string(&variables)?)]);
        let body = json!({
            "features": build_search_features(),
            "queryId": query_ids[0]
        });
        let data = self.fetch_graphql_json(
            &query_ids,
            "SearchTimeline",
            "POST",
            &params,
            Some(serde_json::to_vec(&body)?),
            true,
        )?;
        let instructions = data
            .get("search_by_raw_query")
            .and_then(|value| value.get("search_timeline"))
            .and_then(|value| value.get("timeline"))
            .and_then(|value| value.get("instructions"))
            .and_then(Value::as_array)
            .map(Vec::as_slice);
        Ok(TweetsPage {
            tweets: parse_tweets_from_instructions(instructions, self.quote_depth, include_raw),
            next_cursor: extract_cursor_from_instructions(instructions, "Bottom"),
        })
    }

    fn fetch_tweet_detail(&self, tweet_id: &str, cursor: Option<String>) -> anyhow::Result<Value> {
        let variables = json!({
            "focalTweetId": tweet_id,
            "with_rux_injections": false,
            "rankingMode": "Relevance",
            "includePromotedContent": true,
            "withCommunity": true,
            "withQuickPromoteEligibilityTweetFields": true,
            "withBirdwatchNotes": true,
            "withVoice": true,
            "cursor": cursor
        });
        let features_value = {
            let mut features_map = build_tweet_detail_features()
                .as_object()
                .cloned()
                .unwrap_or_default();
            for (key, value) in [
                ("articles_preview_enabled", Value::Bool(true)),
                ("articles_rest_api_enabled", Value::Bool(true)),
                (
                    "responsive_web_graphql_skip_user_profile_image_extensions_enabled",
                    Value::Bool(false),
                ),
                (
                    "creator_subscriptions_tweet_preview_api_enabled",
                    Value::Bool(true),
                ),
                (
                    "graphql_is_translatable_rweb_tweet_is_translatable_enabled",
                    Value::Bool(true),
                ),
                ("view_counts_everywhere_api_enabled", Value::Bool(true)),
                ("longform_notetweets_consumption_enabled", Value::Bool(true)),
                (
                    "responsive_web_twitter_article_tweet_consumption_enabled",
                    Value::Bool(true),
                ),
                (
                    "freedom_of_speech_not_reach_fetch_enabled",
                    Value::Bool(true),
                ),
                ("standardized_nudges_misinfo", Value::Bool(true)),
                (
                    "tweet_with_visibility_results_prefer_gql_limited_actions_policy_enabled",
                    Value::Bool(true),
                ),
                ("rweb_video_timestamps_enabled", Value::Bool(true)),
            ] {
                features_map.insert(key.to_owned(), value);
            }
            Value::Object(features_map)
        };
        let field_toggles_value = {
            let mut field_toggles = build_article_field_toggles()
                .as_object()
                .cloned()
                .unwrap_or_default();
            field_toggles.insert("withArticleRichContentState".to_owned(), Value::Bool(true));
            Value::Object(field_toggles)
        };
        let params = encode_params(&[
            ("variables", serde_json::to_string(&variables)?),
            ("features", serde_json::to_string(&features_value)?),
            ("fieldToggles", serde_json::to_string(&field_toggles_value)?),
        ]);
        let mut refreshed = false;

        loop {
            for query_id in self.tweet_detail_query_ids() {
                let get_url = format!("{TWITTER_API_BASE}/{query_id}/TweetDetail?{params}");
                let get_response = self.send_request("GET", &get_url, self.headers_json(), None)?;
                if get_response.status != 404 {
                    return self.parse_graphql_detail_response(get_response);
                }

                let post_url = format!("{TWITTER_API_BASE}/{query_id}/TweetDetail");
                let post_body = serde_json::to_vec(&json!({
                    "variables": variables,
                    "features": features_value,
                    "queryId": query_id
                }))?;
                let post_response =
                    self.send_request("POST", &post_url, self.headers_json(), Some(post_body))?;
                if post_response.status != 404 {
                    return self.parse_graphql_detail_response(post_response);
                }
            }

            if refreshed {
                anyhow::bail!("Unable to resolve a working query id for TweetDetail");
            }

            let _ = self.refresh_query_ids();
            refreshed = true;
        }
    }

    fn parse_graphql_detail_response(
        &self,
        response: crate::transport::HttpResponse,
    ) -> anyhow::Result<Value> {
        if !response.is_success() {
            anyhow::bail!(
                "HTTP {}: {}",
                response.status,
                truncate(&response.text(), 200)
            );
        }
        let mut data = response.json()?;
        if let Some(errors) = data.get("errors").and_then(Value::as_array) {
            let has_usable_data = data
                .get("data")
                .and_then(|data| {
                    data.get("tweetResult")
                        .and_then(|value| value.get("result"))
                        .or_else(|| {
                            data.get("threaded_conversation_with_injections_v2")
                                .and_then(|value| value.get("instructions"))
                        })
                })
                .is_some();
            if !has_usable_data {
                anyhow::bail!(
                    "{}",
                    errors
                        .iter()
                        .filter_map(|error| error.get("message").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
        }
        Ok(data.get_mut("data").map(Value::take).unwrap_or_default())
    }

    fn fetch_user_tweets_page(
        &self,
        user_id: &str,
        count: usize,
        cursor: Option<String>,
        include_raw: bool,
    ) -> anyhow::Result<TweetsPage> {
        let query_ids = self.user_tweets_query_ids();
        let variables = json!({
            "userId": user_id,
            "count": count,
            "includePromotedContent": false,
            "withQuickPromoteEligibilityTweetFields": true,
            "withVoice": true,
            "cursor": cursor
        });
        let field_toggles = json!({ "withArticlePlainText": false });
        let params = encode_params(&[
            ("variables", serde_json::to_string(&variables)?),
            (
                "features",
                serde_json::to_string(&build_user_tweets_features())?,
            ),
            ("fieldToggles", serde_json::to_string(&field_toggles)?),
        ]);
        let data = self.fetch_graphql_json(&query_ids, "UserTweets", "GET", &params, None, true)?;
        let instructions = data
            .get("user")
            .and_then(|value| value.get("result"))
            .and_then(|value| value.get("timeline"))
            .and_then(|value| value.get("timeline"))
            .and_then(|value| value.get("instructions"))
            .and_then(Value::as_array)
            .map(Vec::as_slice);
        Ok(TweetsPage {
            tweets: parse_tweets_from_instructions(instructions, self.quote_depth, include_raw),
            next_cursor: extract_cursor_from_instructions(instructions, "Bottom"),
        })
    }

    fn get_thread_like(
        &self,
        tweet_id: &str,
        include_raw: bool,
        mut cursor: Option<String>,
        max_pages: Option<usize>,
        page_delay: Duration,
        replies_only: bool,
    ) -> anyhow::Result<TweetsPage> {
        let mut seen = std::collections::BTreeSet::new();
        let mut tweets = Vec::new();
        let mut root_id = None;
        let mut pages = 0usize;
        let next_cursor = loop {
            let data = self.fetch_tweet_detail(tweet_id, cursor.clone())?;
            let instructions = data
                .get("threaded_conversation_with_injections_v2")
                .and_then(|value| value.get("instructions"))
                .and_then(Value::as_array)
                .map(Vec::as_slice);
            let parsed =
                parse_tweets_from_instructions(instructions, self.quote_depth, include_raw);
            if root_id.is_none() {
                root_id = parsed
                    .iter()
                    .find(|tweet| tweet.id == tweet_id)
                    .and_then(|tweet| tweet.conversation_id.clone())
                    .or_else(|| Some(tweet_id.to_owned()));
            }
            let filtered = if replies_only {
                parsed
                    .into_iter()
                    .filter(|tweet| tweet.in_reply_to_status_id.as_deref() == Some(tweet_id))
                    .collect::<Vec<_>>()
            } else {
                let root_id = root_id.clone().unwrap_or_else(|| tweet_id.to_owned());
                let mut filtered = parsed
                    .into_iter()
                    .filter(|tweet| tweet.conversation_id.as_deref() == Some(root_id.as_str()))
                    .collect::<Vec<_>>();
                // created_at is X's raw date string and does not sort
                // chronologically; snowflake ids are time-ordered.
                filtered.sort_by_key(|tweet| tweet_id_sort_key(&tweet.id));
                filtered
            };
            let mut added = 0usize;
            for tweet in filtered {
                if seen.insert(tweet.id.clone()) {
                    tweets.push(tweet);
                    added += 1;
                }
            }
            pages += 1;
            let next_cursor = extract_cursor_from_instructions(instructions, "Bottom");
            if next_cursor.is_none()
                || next_cursor == cursor
                || added == 0
                || max_pages.map(|max| pages >= max).unwrap_or(false)
            {
                break next_cursor;
            }
            cursor = next_cursor.clone();
            if page_delay > Duration::ZERO {
                thread::sleep(page_delay);
            }
        };
        Ok(TweetsPage {
            tweets,
            next_cursor,
        })
    }

    fn fetch_graphql_json(
        &self,
        query_ids: &[String],
        operation_name: &str,
        method: &str,
        params: &str,
        body: Option<Vec<u8>>,
        refresh_on_404: bool,
    ) -> anyhow::Result<Value> {
        let mut refreshed = false;
        loop {
            let mut saw_refreshable_miss = false;
            for query_id in &self.current_query_ids(operation_name, query_ids) {
                let url = format!("{TWITTER_API_BASE}/{query_id}/{operation_name}?{params}");
                let response =
                    self.send_request(method, &url, self.headers_json(), body.clone())?;
                if response.status == 404 {
                    saw_refreshable_miss = true;
                    continue;
                }

                if !response.is_success() {
                    let body = response.text();
                    let should_refresh = response.status == 400
                        && (body.contains("GRAPHQL_VALIDATION_FAILED")
                            || body.contains("rawQuery")
                            || body.contains("query: unspecified")
                            || body.contains("must be defined"));
                    if should_refresh {
                        saw_refreshable_miss = true;
                    } else {
                        anyhow::bail!("HTTP {}: {}", response.status, truncate(&body, 200));
                    }
                    continue;
                }

                let mut data = response.json()?;
                if let Some(errors) = data.get("errors").and_then(Value::as_array) {
                    let message = errors
                        .iter()
                        .filter_map(|error| error.get("message").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join(", ");
                    if message.contains("query: unspecified")
                        || message.contains("GRAPHQL_VALIDATION_FAILED")
                        || message.contains("must be defined")
                    {
                        saw_refreshable_miss = true;
                        continue;
                    }
                    anyhow::bail!("{message}");
                }
                return Ok(data.get_mut("data").map(Value::take).unwrap_or_default());
            }

            if !saw_refreshable_miss || !refresh_on_404 || refreshed {
                anyhow::bail!("Unable to resolve a working query id for {operation_name}");
            }

            let _ = self.refresh_query_ids();
            refreshed = true;
        }
    }

    fn send_request(
        &self,
        method: &str,
        url: &str,
        mut headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
    ) -> anyhow::Result<crate::transport::HttpResponse> {
        self.session().ensure_not_rejected()?;
        if !headers
            .iter()
            .any(|(name, _)| name.eq_ignore_ascii_case("x-client-transaction-id"))
        {
            let transaction_id = self
                .transaction_ids
                .generate_with_cookies(
                    self.transport.as_ref(),
                    &self.user_agent,
                    Some(&self.cookie_header()),
                    method,
                    url,
                )
                .unwrap_or_else(|_| random_transaction_id());
            headers.push(("x-client-transaction-id".into(), transaction_id));
        }
        let response = self.transport.send(&HttpRequest {
            method: method.to_owned(),
            url: url.to_owned(),
            headers,
            body,
            timeout: self.timeout,
        });
        self.finish_session_check()?;
        response
    }

    fn fetch_with_retry(
        &self,
        method: &str,
        url: &str,
        headers: Vec<(String, String)>,
        body: Option<Vec<u8>>,
    ) -> anyhow::Result<crate::transport::HttpResponse> {
        let max_retries = 2usize;
        let base_delay = Duration::from_millis(500);
        for attempt in 0..=max_retries {
            let response = self.send_request(method, url, headers.clone(), body.clone())?;
            if !matches!(response.status, 429 | 500 | 502 | 503 | 504) || attempt == max_retries {
                return Ok(response);
            }

            let jitter = Duration::from_millis(rand::random::<u64>() % 500);
            let Some(backoff) = retry_backoff(
                response.headers.get("retry-after").map(String::as_str),
                base_delay * 2u32.pow(attempt as u32) + jitter,
            ) else {
                // The server asked for a longer wait than we are willing to
                // block for; let the caller see the 429/5xx instead.
                return Ok(response);
            };
            thread::sleep(backoff);
        }
        self.send_request(method, url, headers, body)
    }

    fn headers_json(&self) -> Vec<(String, String)> {
        let mut headers = self.base_headers();
        headers.push(("content-type".into(), "application/json".into()));
        headers
    }

    fn headers_json_with_referer(&self, referer: &str) -> Vec<(String, String)> {
        let mut headers = self.headers_json();
        override_header(&mut headers, "referer", referer.to_owned());
        headers
    }

    fn headers_form(&self) -> Vec<(String, String)> {
        let mut headers = self.base_headers();
        headers.push((
            "content-type".into(),
            "application/x-www-form-urlencoded".into(),
        ));
        headers
    }

    fn headers_form_with_referer(&self, referer: &str) -> Vec<(String, String)> {
        let mut headers = self.headers_form();
        override_header(&mut headers, "referer", referer.to_owned());
        headers
    }

    fn headers_multipart(&self, boundary: &str) -> Vec<(String, String)> {
        let mut headers = self.base_headers();
        headers.push((
            "content-type".into(),
            format!("multipart/form-data; boundary={boundary}"),
        ));
        headers
    }

    fn base_headers(&self) -> Vec<(String, String)> {
        let chrome_version = chrome_version_from_user_agent(&self.user_agent);
        let mut headers = vec![
            ("accept".into(), "*/*".into()),
            ("accept-language".into(), "en-US,en;q=0.9".into()),
            ("authorization".into(), format!("Bearer {BEARER_TOKEN}")),
            (
                "x-csrf-token".into(),
                self.cookies.ct0.clone().unwrap_or_default(),
            ),
            ("x-twitter-auth-type".into(), "OAuth2Session".into()),
            ("x-twitter-active-user".into(), "yes".into()),
            ("x-twitter-client-language".into(), "en".into()),
            ("x-client-uuid".into(), self.client_uuid.clone()),
            (
                "x-twitter-client-deviceid".into(),
                self.client_device_id.clone(),
            ),
            ("cookie".into(), self.cookie_header()),
            ("user-agent".into(), self.user_agent.clone()),
            (
                "sec-ch-ua".into(),
                format!(
                    "\"Chromium\";v=\"{chrome_version}\", \"Not(A:Brand\";v=\"99\", \"Google Chrome\";v=\"{chrome_version}\""
                ),
            ),
            ("sec-ch-ua-mobile".into(), "?0".into()),
            ("sec-ch-ua-platform".into(), "\"macOS\"".into()),
            ("sec-fetch-dest".into(), "empty".into()),
            ("sec-fetch-mode".into(), "cors".into()),
            ("sec-fetch-site".into(), "same-origin".into()),
            ("priority".into(), "u=1, i".into()),
            ("origin".into(), "https://x.com".into()),
            ("referer".into(), "https://x.com/".into()),
        ];
        if let Ok(slot) = self.client_user_id.lock()
            && let Some(user_id) = slot.as_ref()
        {
            headers.push(("x-twitter-client-user-id".into(), user_id.clone()));
        }
        headers
    }

    fn cookie_header(&self) -> String {
        self.cookies.cookie_header.clone().unwrap_or_else(|| {
            format!(
                "auth_token={}; ct0={}",
                self.cookies.auth_token.as_deref().unwrap_or_default(),
                self.cookies.ct0.as_deref().unwrap_or_default()
            )
        })
    }

    fn query_id(&self, operation: &str) -> String {
        self.query_ids.get_query_id(operation).unwrap_or_default()
    }

    /// The ids to try for `operation_name`: `query_ids`, which callers build before a
    /// request, behind the operation's current id. A retry after a query id refresh goes
    /// through here so that it sends the refreshed id rather than the one that just failed.
    fn current_query_ids(&self, operation_name: &str, query_ids: &[String]) -> Vec<String> {
        with_current_query_id(self.query_id(operation_name), query_ids)
    }

    fn home_timeline_query_ids(&self) -> Vec<String> {
        unique(vec![
            self.query_id("HomeTimeline"),
            "edseUwk9sP5Phz__9TIRnA".into(),
        ])
    }

    fn home_latest_timeline_query_ids(&self) -> Vec<String> {
        unique(vec![
            self.query_id("HomeLatestTimeline"),
            "iOEZpOdfekFsxSlPQCQtPg".into(),
        ])
    }

    fn search_timeline_query_ids(&self) -> Vec<String> {
        unique(vec![
            self.query_id("SearchTimeline"),
            "M1jEez78PEfVfbQLvlWMvQ".into(),
            "5h0kNbk3ii97rmfY6CdgAA".into(),
            "Tp1sewRU1AsZpBWhqCZicQ".into(),
        ])
    }

    fn tweet_detail_query_ids(&self) -> Vec<String> {
        unique(vec![
            self.query_id("TweetDetail"),
            "97JF30KziU00483E_8elBA".into(),
            "aFvUsJm2c-oDkJV75blV6g".into(),
        ])
    }

    fn user_tweets_query_ids(&self) -> Vec<String> {
        unique(vec![
            self.query_id("UserTweets"),
            "Wms1GvIiHXAPBaCr9KblaA".into(),
        ])
    }

    fn follow_query_ids(&self, follow: bool) -> Vec<String> {
        let operation = if follow {
            "CreateFriendship"
        } else {
            "DestroyFriendship"
        };
        let mut ids = vec![self.query_id(operation)];
        ids.extend(
            follow_fallback_query_ids(follow)
                .iter()
                .map(|id| (*id).to_owned()),
        );
        unique(ids)
    }

    fn likes_query_ids(&self) -> Vec<String> {
        unique(vec![
            self.query_id("Likes"),
            "JR2gceKucIKcVNB_9JkhsA".into(),
        ])
    }

    fn bookmarks_query_ids(&self) -> Vec<String> {
        unique(vec![
            self.query_id("Bookmarks"),
            "xtj3H29MLXk0r_3TIgdU5g".into(),
            "RV1g3b8n_SGOHwkqKYSCFw".into(),
            "tmd4ifV8RHltzn8ymGg1aw".into(),
        ])
    }

    fn bookmark_folder_query_ids(&self) -> Vec<String> {
        unique(vec![
            self.query_id("BookmarkFolderTimeline"),
            "KJIQpsvxrTfRIlbaRIySHQ".into(),
        ])
    }

    fn following_query_ids(&self) -> Vec<String> {
        unique(vec![
            self.query_id("Following"),
            "BEkNpEt5pNETESoqMsTEGA".into(),
        ])
    }

    fn followers_query_ids(&self) -> Vec<String> {
        unique(vec![
            self.query_id("Followers"),
            "kuFUYP9eV1FPoEy4N-pi7w".into(),
        ])
    }

    fn list_ownerships_query_ids(&self) -> Vec<String> {
        unique(vec![
            self.query_id("ListOwnerships"),
            "wQcOSjSQ8NtgxIwvYl1lMg".into(),
        ])
    }

    fn list_timeline_query_ids(&self) -> Vec<String> {
        unique(vec![
            self.query_id("ListLatestTweetsTimeline"),
            "2TemLyqrMpTeAmysdbnVqw".into(),
        ])
    }

    fn about_account_query_ids(&self) -> Vec<String> {
        unique(vec![
            self.query_id("AboutAccountQuery"),
            "zs_jFPFT78rBpXv9Z3U2YQ".into(),
        ])
    }

    fn generic_timeline_query_ids(&self) -> Vec<String> {
        unique(vec![
            self.query_id("GenericTimelineById"),
            "uGSr7alSjR9v6QJAIaqSKQ".into(),
            "QkTEwlbNN7EY8LsXdXwDLw".into(),
        ])
    }

    fn with_refreshed_query_ids_on_error<T, F>(&self, mut callback: F) -> Result<T, String>
    where
        F: FnMut() -> Result<T, RefreshableError>,
    {
        match callback() {
            Ok(value) => Ok(value),
            Err(first_error) if first_error.needs_refresh => {
                let _ = self.refresh_query_ids();
                callback().map_err(|second_error| second_error.message)
            }
            Err(error) => Err(error.message),
        }
    }
}

fn chrome_version_from_user_agent(user_agent: &str) -> String {
    CHROME_VERSION_RE
        .captures(user_agent)
        .and_then(|captures| captures.get(1).map(|value| value.as_str().to_owned()))
        .unwrap_or_else(|| "131".to_owned())
}

fn random_transaction_id() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill(&mut bytes);
    hex::encode(bytes)
}

#[derive(Debug, Clone)]
struct TweetTimelinePage {
    tweets: Vec<TweetData>,
    cursor: Option<String>,
}

#[derive(Debug, Clone)]
struct RefreshableError {
    message: String,
    needs_refresh: bool,
}

fn parse_users_from_rest_response(users: Option<&Vec<Value>>) -> Vec<TwitterUser> {
    users
        .into_iter()
        .flatten()
        .filter_map(|user| {
            let id = first_string(&[user.get("id_str"), user.get("id")])?;
            let username = first_string(&[user.get("screen_name")])?;
            Some(TwitterUser {
                id,
                username: username.clone(),
                name: first_string(&[user.get("name")]).unwrap_or(username),
                description: first_string(&[user.get("description")]),
                followers_count: user.get("followers_count").and_then(Value::as_u64),
                following_count: user.get("friends_count").and_then(Value::as_u64),
                is_blue_verified: user.get("verified").and_then(Value::as_bool),
                profile_image_url: first_string(&[user.get("profile_image_url_https")]),
                created_at: first_string(&[user.get("created_at")]),
            })
        })
        .collect()
}

fn vget_path<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut current = value;
    for segment in path {
        current = current.get(*segment)?;
    }
    Some(current)
}

fn first_string(values: &[Option<&Value>]) -> Option<String> {
    values.iter().flatten().find_map(|value| {
        value
            .as_str()
            .map(ToOwned::to_owned)
            .or_else(|| value.as_u64().map(|value| value.to_string()))
    })
}

fn encode_params(entries: &[(&str, String)]) -> String {
    let mut serializer = Serializer::new(String::new());
    for (key, value) in entries {
        serializer.append_pair(key, value);
    }
    serializer.finish()
}

fn bookmarks_variables(count: usize, cursor: Option<&str>) -> Value {
    let mut variables = json!({
        "count": count,
        "includePromotedContent": true
    });
    if let (Some(cursor), Some(map)) = (cursor, variables.as_object_mut()) {
        map.insert("cursor".to_owned(), Value::String(cursor.to_owned()));
    }
    variables
}

fn bookmark_page_needs_empty_verification(
    pages_fetched: usize,
    request_cursor: Option<&str>,
    page: &TweetTimelinePage,
) -> bool {
    pages_fetched == 0
        && page.tweets.is_empty()
        && match page.cursor.as_deref() {
            None => true,
            Some(response_cursor) => Some(response_cursor) == request_cursor,
        }
}

fn bookmark_stop_cursor(
    page_cursor: Option<&str>,
    repeated_cursor: bool,
    max_pages_reached: bool,
) -> Option<Option<String>> {
    if page_cursor.is_none() || repeated_cursor {
        Some(None)
    } else if max_pages_reached {
        Some(page_cursor.map(ToOwned::to_owned))
    } else {
        None
    }
}

fn normalize_handle(value: &str) -> Option<String> {
    let trimmed = value.trim().trim_start_matches('@');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn truncate(value: &str, max_len: usize) -> String {
    value.chars().take(max_len).collect()
}

fn with_current_query_id(current: String, query_ids: &[String]) -> Vec<String> {
    unique(
        std::iter::once(current)
            .chain(query_ids.iter().cloned())
            .collect(),
    )
}

fn unique(values: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut unique = Vec::new();
    for value in values {
        if !value.is_empty() && seen.insert(value.clone()) {
            unique.push(value);
        }
    }
    unique
}

fn urlencoding(value: &str) -> String {
    let mut serializer = Serializer::new(String::new());
    serializer.append_pair("value", value);
    serializer.finish().trim_start_matches("value=").to_owned()
}

#[derive(Debug, Clone)]
struct StatusUpdateInput {
    text: String,
    in_reply_to_tweet_id: Option<String>,
    media_ids: Vec<String>,
}

fn status_update_input_from_create_tweet_variables(variables: &Value) -> Option<StatusUpdateInput> {
    let text = variables
        .get("tweet_text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())?
        .to_owned();
    let in_reply_to_tweet_id = variables
        .get("reply")
        .and_then(|value| value.get("in_reply_to_tweet_id"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let media_ids = variables
        .get("media")
        .and_then(|value| value.get("media_entities"))
        .and_then(Value::as_array)
        .map(|entities| {
            entities
                .iter()
                .filter_map(|entity| entity.get("media_id"))
                .filter_map(|value| {
                    value
                        .as_str()
                        .map(ToOwned::to_owned)
                        .or_else(|| value.as_u64().map(|value| value.to_string()))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Some(StatusUpdateInput {
        text,
        in_reply_to_tweet_id,
        media_ids,
    })
}

fn format_errors(errors: &[Value]) -> String {
    errors
        .iter()
        .filter_map(|error| {
            let message = error.get("message").and_then(Value::as_str)?;
            Some(match error.get("code").and_then(Value::as_i64) {
                Some(code) => format!("{message} ({code})"),
                None => message.to_owned(),
            })
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Gathers news items across the requested tabs. A tab that fails is skipped so
/// items already collected are kept; the error is reported only when nothing
/// could be collected at all.
fn collect_news_items<F>(
    tabs: Vec<String>,
    count: usize,
    mut fetch_tab: F,
) -> anyhow::Result<Vec<NewsItem>>
where
    F: FnMut(&str, &str) -> anyhow::Result<Vec<NewsItem>>,
{
    let mut items = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut last_error = None;

    for tab in tabs {
        let Some(timeline_id) = explore_timeline_id(&tab) else {
            continue;
        };
        let tab_items = match fetch_tab(&tab, timeline_id) {
            Ok(tab_items) => tab_items,
            Err(error) => {
                last_error = Some(error);
                continue;
            }
        };
        for item in tab_items {
            if seen.insert(item.headline.clone()) {
                items.push(item);
                if items.len() >= count {
                    break;
                }
            }
        }
        if items.len() >= count {
            break;
        }
    }

    if items.is_empty() {
        return Err(match last_error {
            Some(error) => error,
            None => anyhow::anyhow!("No news items found"),
        });
    }

    items.truncate(count);
    Ok(items)
}

/// Looks up related tweets for each news item. This is best effort: a failed
/// search leaves that item's tweets unset instead of failing the command.
fn attach_news_tweets<F>(items: &mut [NewsItem], mut search: F)
where
    F: FnMut(&str) -> anyhow::Result<Vec<TweetData>>,
{
    for item in items {
        if let Ok(tweets) = search(&item.headline)
            && !tweets.is_empty()
        {
            item.tweets = Some(tweets);
        }
    }
}

/// True when an error message looks like X rejecting a stale query ID or
/// operation shape, the only case where re-discovering query IDs can help.
fn message_suggests_stale_query_id(message: &str) -> bool {
    message.contains("Query: Unspecified")
        || message.contains("GRAPHQL_VALIDATION_FAILED")
        || message.contains("must be defined")
}

fn timeline_page_error(
    errors: &[Value],
    has_instructions: bool,
    refresh_on_query_error: bool,
) -> Option<RefreshableError> {
    // X may return advisory GraphQL errors alongside a usable timeline page.
    // Keep consuming the supplied instructions instead of discarding its cursor.
    if has_instructions {
        return None;
    }

    let message = format_errors(errors);
    let needs_refresh = refresh_on_query_error && message_suggests_stale_query_id(&message);
    Some(RefreshableError {
        message,
        needs_refresh,
    })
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

fn explore_timeline_id(tab: &str) -> Option<&'static str> {
    match tab {
        EXPLORE_TAB_FOR_YOU => Some(EXPLORE_TIMELINE_FOR_YOU),
        EXPLORE_TAB_TRENDING => Some(EXPLORE_TIMELINE_TRENDING),
        EXPLORE_TAB_NEWS => Some(EXPLORE_TIMELINE_NEWS),
        EXPLORE_TAB_SPORTS => Some(EXPLORE_TIMELINE_SPORTS),
        EXPLORE_TAB_ENTERTAINMENT => Some(EXPLORE_TIMELINE_ENTERTAINMENT),
        _ => None,
    }
}

fn parse_news_items_from_timeline(
    timeline: Option<&Value>,
    source: &str,
    max_count: usize,
    ai_only: bool,
    include_raw: bool,
) -> Vec<NewsItem> {
    let instructions = timeline
        .and_then(|value| value.get("instructions"))
        .and_then(Value::as_array);
    let mut items = Vec::new();
    let mut seen = std::collections::BTreeSet::new();

    for instruction in instructions.unwrap_or(&Vec::new()) {
        let entries = instruction
            .get("entries")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_else(|| {
                instruction
                    .get("entry")
                    .cloned()
                    .map(|entry| vec![entry])
                    .unwrap_or_default()
            });
        for entry in entries {
            if items.len() >= max_count {
                break;
            }
            let entry_id = entry.get("entryId").and_then(Value::as_str);
            let Some(content) = entry.get("content") else {
                continue;
            };
            if let Some(item_content) = content.get("itemContent")
                && let Some(item) = parse_news_item_from_content(
                    item_content,
                    entry_id,
                    source,
                    &mut seen,
                    ai_only,
                    include_raw,
                )
            {
                items.push(item);
            }
            if let Some(content_items) = content.get("items").and_then(Value::as_array) {
                for item in content_items {
                    if items.len() >= max_count {
                        break;
                    }
                    let item_content = item
                        .get("itemContent")
                        .or_else(|| item.get("item").and_then(|value| value.get("itemContent")));
                    if let Some(item_content) = item_content
                        && let Some(item) = parse_news_item_from_content(
                            item_content,
                            entry_id,
                            source,
                            &mut seen,
                            ai_only,
                            include_raw,
                        )
                    {
                        items.push(item);
                    }
                }
            }
        }
        if items.len() >= max_count {
            break;
        }
    }

    items
}

fn parse_news_item_from_content(
    item_content: &Value,
    entry_id: Option<&str>,
    source: &str,
    seen_headlines: &mut std::collections::BTreeSet<String>,
    ai_only: bool,
    include_raw: bool,
) -> Option<NewsItem> {
    let headline = first_string(&[item_content.get("name"), item_content.get("title")])?;
    if !seen_headlines.insert(headline.clone()) {
        return None;
    }

    let social_context = item_content
        .get("social_context")
        .and_then(|value| value.get("text"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let has_news_category = social_context.contains("News") || social_context.contains("hours ago");
    let is_full_sentence = headline.split_whitespace().count() >= 5;
    let is_explicit_ai = item_content
        .get("is_ai_trend")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let is_ai_news = is_explicit_ai || (is_full_sentence && has_news_category);
    if ai_only && !is_ai_news {
        return None;
    }

    let trend_metadata = item_content.get("trend_metadata");
    let url = first_string(&[
        item_content
            .get("trend_url")
            .and_then(|value| value.get("url")),
        trend_metadata
            .and_then(|value| value.get("url"))
            .and_then(|value| value.get("url")),
    ]);

    let mut category = Some("Trending".to_owned());
    let mut time_ago = None;
    let mut post_count = None;

    for part in social_context
        .split('·')
        .map(str::trim)
        .filter(|part| !part.is_empty())
    {
        if part.contains("ago") {
            time_ago = Some(part.to_owned());
        } else if let Some(count) = parse_post_count(part) {
            post_count = Some(count);
        } else {
            category = Some(part.to_owned());
        }
    }

    if post_count.is_none() {
        post_count = trend_metadata
            .and_then(|value| value.get("meta_description"))
            .and_then(Value::as_str)
            .and_then(parse_post_count);
    }

    if let Some(domain_context) = trend_metadata
        .and_then(|value| value.get("domain_context"))
        .and_then(Value::as_str)
        && matches!(category.as_deref(), Some("Trending") | Some("News"))
    {
        category = Some(domain_context.to_owned());
    }
    if is_ai_news {
        category = Some(match category {
            Some(value) => format!("AI · {value}"),
            None => "AI".to_owned(),
        });
    }

    Some(NewsItem {
        id: url
            .clone()
            .or_else(|| entry_id.map(|entry_id| format!("{entry_id}-{headline}")))
            .unwrap_or_else(|| format!("{source}-{headline}")),
        headline,
        category,
        time_ago,
        post_count,
        description: first_string(&[item_content.get("description")]),
        url,
        tweets: None,
        raw: include_raw.then(|| item_content.clone()),
    })
}

fn parse_post_count(value: &str) -> Option<u64> {
    let captures = POST_COUNT_RE.captures(value)?;
    let number = captures.get(1)?.as_str().parse::<f64>().ok()?;
    let multiplier = match captures
        .get(2)
        .map(|value| value.as_str().to_ascii_uppercase())
        .as_deref()
    {
        Some("K") => 1_000f64,
        Some("M") => 1_000_000f64,
        Some("B") => 1_000_000_000f64,
        _ => 1f64,
    };
    Some((number * multiplier).round() as u64)
}

fn media_entities(media_ids: Option<&[String]>) -> Vec<Value> {
    media_ids
        .unwrap_or(&[])
        .iter()
        .map(|id| {
            json!({
                "media_id": id,
                "tagged_users": []
            })
        })
        .collect()
}

fn media_category_for_mime(mime_type: &str) -> Option<&'static str> {
    if mime_type.starts_with("image/") {
        return Some(if mime_type == "image/gif" {
            "tweet_gif"
        } else {
            "tweet_image"
        });
    }
    if mime_type.starts_with("video/") {
        return Some("tweet_video");
    }
    None
}

fn urlencoded_body(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut serializer = Serializer::new(String::new());
    for (key, value) in entries {
        serializer.append_pair(key, value);
    }
    serializer.finish().into_bytes()
}

fn override_header(headers: &mut Vec<(String, String)>, name: &str, value: String) {
    if let Some(existing) = headers
        .iter_mut()
        .find(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
    {
        existing.1 = value;
    } else {
        headers.push((name.to_owned(), value));
    }
}

#[derive(Debug, Clone)]
enum MultipartField {
    Text {
        name: &'static str,
        value: String,
    },
    File {
        name: &'static str,
        filename: String,
        content_type: String,
        data: Vec<u8>,
    },
}

fn multipart_form_data(fields: &[MultipartField]) -> (Vec<u8>, String) {
    let mut boundary_bytes = [0u8; 12];
    rand::rng().fill(&mut boundary_bytes);
    let boundary = format!("bird-{}", hex::encode(boundary_bytes));
    let mut body = Vec::new();
    for field in fields {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        match field {
            MultipartField::Text { name, value } => {
                body.extend_from_slice(
                    format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
                );
                body.extend_from_slice(value.as_bytes());
                body.extend_from_slice(b"\r\n");
            }
            MultipartField::File {
                name,
                filename,
                content_type,
                data,
            } => {
                body.extend_from_slice(
                    format!(
                        "Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\n"
                    )
                    .as_bytes(),
                );
                body.extend_from_slice(format!("Content-Type: {content_type}\r\n\r\n").as_bytes());
                body.extend_from_slice(data);
                body.extend_from_slice(b"\r\n");
            }
        }
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (body, boundary)
}

/// Built-in fallback query ids per operation. Each list must only hold ids of
/// that operation: a Create id posted to the Destroy endpoint (or the reverse)
/// must never be tried.
fn follow_fallback_query_ids(follow: bool) -> &'static [&'static str] {
    if follow {
        &["8h9JVdV8dlSyqyRDJEPCsA", "OPwKc1HXnBT_bWXfAlo-9g"]
    } else {
        &["ppXWuagMNXgvzx6WoXBW0Q"]
    }
}

/// Longest `Retry-After` wait the client will sleep through before retrying.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);

/// Delay before a retry: the server's `Retry-After` (in seconds) when present,
/// else `default`. Returns `None` when the server asks for more than
/// `MAX_RETRY_AFTER`, meaning the request should not be retried.
fn retry_backoff(retry_after: Option<&str>, default: Duration) -> Option<Duration> {
    match retry_after.and_then(|value| value.trim().parse::<u64>().ok()) {
        Some(seconds) => {
            let wait = Duration::from_secs(seconds);
            (wait <= MAX_RETRY_AFTER).then_some(wait)
        }
        None => Some(default),
    }
}

/// Statuses that retrying another query id or endpoint cannot fix: expired
/// or rejected credentials, and rate limiting.
fn user_lookup_status_is_fatal(status: u32) -> bool {
    matches!(status, 401 | 403 | 429)
}

fn user_lookup_failure(response: &crate::transport::HttpResponse) -> String {
    format!(
        "HTTP {}: {}",
        response.status,
        truncate(
            &response
                .text()
                .chars()
                .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\t'))
                .collect::<String>(),
            200
        )
    )
}

fn tweet_id_sort_key(id: &str) -> (usize, String) {
    let trimmed = id.trim_start_matches('0');
    (trimmed.len(), trimmed.to_owned())
}

fn maybe_wait_for_media_processing(
    client: &TwitterClient,
    media_id: &str,
    processing_info: Option<&Value>,
) -> anyhow::Result<()> {
    let Some(state) = processing_info
        .and_then(parse_processing_info)
        .filter(|state| state.state != "succeeded")
    else {
        return Ok(());
    };

    poll_media_processing(state, MEDIA_PROCESSING_MAX_WAIT, thread::sleep, || {
        let status_url = format!(
            "{TWITTER_UPLOAD_URL}?{}",
            Serializer::new(String::new())
                .append_pair("command", "STATUS")
                .append_pair("media_id", media_id)
                .finish()
        );
        let response = client.send_request("GET", &status_url, client.base_headers(), None)?;
        if !response.is_success() {
            anyhow::bail!(
                "HTTP {}: {}",
                response.status,
                truncate(&response.text(), 200)
            );
        }
        let data = response.json()?;
        Ok(data.get("processing_info").and_then(parse_processing_info))
    })
}

/// Total time to wait for the server to finish processing uploaded media.
const MEDIA_PROCESSING_MAX_WAIT: Duration = Duration::from_secs(300);

fn poll_media_processing(
    mut state: MediaProcessingInfo,
    max_wait: Duration,
    mut sleep: impl FnMut(Duration),
    mut fetch: impl FnMut() -> anyhow::Result<Option<MediaProcessingInfo>>,
) -> anyhow::Result<()> {
    let mut waited = Duration::ZERO;
    loop {
        if state.state == "failed" {
            anyhow::bail!(
                "{}",
                state
                    .error
                    .unwrap_or_else(|| "Media processing failed".to_owned())
            );
        }
        let delay = Duration::from_secs(state.check_after_secs.max(1));
        if waited + delay > max_wait {
            anyhow::bail!(
                "Media processing did not finish within {} seconds (last state: {})",
                max_wait.as_secs(),
                state.state
            );
        }
        sleep(delay);
        waited += delay;
        let Some(next_state) = fetch()? else {
            return Ok(());
        };
        if next_state.state == "succeeded" {
            return Ok(());
        }
        state = next_state;
    }
}

#[derive(Debug, Clone)]
struct MediaProcessingInfo {
    state: String,
    check_after_secs: u64,
    error: Option<String>,
}

fn parse_processing_info(value: &Value) -> Option<MediaProcessingInfo> {
    Some(MediaProcessingInfo {
        state: value.get("state")?.as_str()?.to_owned(),
        check_after_secs: value
            .get("check_after_secs")
            .and_then(Value::as_u64)
            .unwrap_or(2),
        error: value
            .get("error")
            .and_then(|error| {
                error
                    .get("message")
                    .and_then(Value::as_str)
                    .or_else(|| error.get("name").and_then(Value::as_str))
            })
            .map(ToOwned::to_owned),
    })
}

/// Pages through a user's tweets until `count` is reached, a page limit is hit
/// or the timeline ends. `next_cursor` is returned whenever more can be fetched
/// without skipping tweets, including when `count` is reached exactly at the end
/// of a page. If `count` is reached part-way through a page, the rest of that
/// page was fetched but not returned, so no cursor is offered (resuming from the
/// page's cursor would silently skip those tweets).
fn collect_user_tweets(
    count: usize,
    cursor: Option<String>,
    max_pages: Option<usize>,
    page_delay: Duration,
    mut fetch_page: impl FnMut(usize, Option<String>) -> anyhow::Result<TweetsPage>,
) -> anyhow::Result<TweetsPage> {
    let page_size = 20usize;
    let hard_max_pages = 10usize;
    let computed_max_pages = count.div_ceil(page_size).max(1);
    let effective_max_pages = max_pages.unwrap_or(computed_max_pages).min(hard_max_pages);
    let mut seen = std::collections::BTreeSet::new();
    let mut tweets = Vec::new();
    let mut cursor = cursor;
    let mut next_cursor = None;
    let mut pages_fetched = 0usize;

    while tweets.len() < count {
        if pages_fetched > 0 && page_delay > Duration::ZERO {
            thread::sleep(page_delay);
        }
        let remaining = count.saturating_sub(tweets.len());
        let page = fetch_page(remaining.min(page_size), cursor.clone())?;
        pages_fetched += 1;
        let mut added = 0usize;
        let mut page_tweets = page.tweets.into_iter();
        for tweet in page_tweets.by_ref() {
            if seen.insert(tweet.id.clone()) {
                tweets.push(tweet);
                added += 1;
                if tweets.len() >= count {
                    break;
                }
            }
        }
        if tweets.len() >= count {
            if page_tweets.next().is_none() && page.next_cursor != cursor {
                next_cursor = page.next_cursor;
            }
            break;
        }
        if page.next_cursor.is_none()
            || page.next_cursor == cursor
            || added == 0
            || pages_fetched >= effective_max_pages
        {
            next_cursor = page.next_cursor;
            break;
        }
        cursor = page.next_cursor.clone();
        next_cursor = cursor.clone();
    }
    Ok(TweetsPage {
        tweets,
        next_cursor,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        MediaProcessingInfo, MultipartField, TweetTimelinePage, TwitterClient,
        bookmark_page_needs_empty_verification, bookmark_stop_cursor, bookmarks_variables,
        collect_user_tweets, follow_fallback_query_ids, media_category_for_mime,
        multipart_form_data, poll_media_processing, retry_backoff,
        status_update_input_from_create_tweet_variables, timeline_page_error, tweet_id_sort_key,
        user_lookup_failure, user_lookup_status_is_fatal, with_current_query_id,
    };
    use crate::credentials::start_session;
    use crate::transport::{CurlTransport, HttpRequest, HttpResponse, HttpTransport};
    use crate::types::{NewsItem, ResolveCredentialsOptions, TwitterClientOptions};
    use std::sync::Arc;

    /// Answers the session check with a fixed status.
    struct CheckAnswer(u32);

    impl HttpTransport for CheckAnswer {
        fn send(&self, _request: &HttpRequest) -> anyhow::Result<HttpResponse> {
            Ok(HttpResponse {
                status: self.0,
                ..HttpResponse::default()
            })
        }
    }

    /// A client that cannot reach the network, with a session check answered by `status`.
    fn offline_client(status: u32) -> TwitterClient {
        let options = ResolveCredentialsOptions {
            auth_token: Some("auth".into()),
            ct0: Some("csrf".into()),
            ..ResolveCredentialsOptions::default()
        };
        let session = start_session(&options, &CheckAnswer(status)).unwrap();
        // Port 1 on the loopback interface refuses every connection.
        let transport = CurlTransport::new(Some("http://127.0.0.1:1".into()));
        TwitterClient::with_transport(
            TwitterClientOptions {
                cookies: session.cookies,
                user_agent: None,
                timeout: None,
                quote_depth: None,
            },
            Arc::new(transport),
        )
        .unwrap()
        .with_session_check(session.check.unwrap())
    }

    #[test]
    fn a_rejected_session_outranks_whatever_the_request_returned() {
        let client = offline_client(401);
        let rejection = "Cookie expired or invalid (HTTP 401)";
        for _ in 0..2 {
            let error = client
                .send_request(
                    "GET",
                    "https://x.com/i/api/test",
                    client.headers_json(),
                    None,
                )
                .unwrap_err();
            assert_eq!(error.to_string(), rejection);
        }
        // Nor does it go looking for new query ids with a dead session.
        for error in [
            client.refresh_query_ids().unwrap_err(),
            client.get_bookmarks(1, false, None, None).unwrap_err(),
            client.finish_session_check().unwrap_err(),
        ] {
            assert_eq!(error.to_string(), rejection);
        }
    }

    #[test]
    fn a_passed_session_check_leaves_the_request_result_alone() {
        let client = offline_client(200);
        let error = client
            .send_request(
                "GET",
                "https://x.com/i/api/test",
                client.headers_json(),
                None,
            )
            .unwrap_err();
        assert!(!error.to_string().contains("Cookie"), "{error}");
        client.finish_session_check().unwrap();
    }

    #[test]
    fn bookmark_variables_match_the_current_web_request() {
        assert_eq!(
            bookmarks_variables(20, None),
            json!({
                "count": 20,
                "includePromotedContent": true
            })
        );
        assert_eq!(
            bookmarks_variables(20, Some("next")),
            json!({
                "count": 20,
                "includePromotedContent": true,
                "cursor": "next"
            })
        );
    }

    #[test]
    fn terminal_empty_first_bookmark_request_requires_verification() {
        let terminal_empty_page = TweetTimelinePage {
            tweets: Vec::new(),
            cursor: None,
        };
        let repeated_empty_page = TweetTimelinePage {
            tweets: Vec::new(),
            cursor: Some("resume".to_owned()),
        };
        let advancing_empty_page = TweetTimelinePage {
            tweets: Vec::new(),
            cursor: Some("next".to_owned()),
        };

        assert!(bookmark_page_needs_empty_verification(
            0,
            Some("resume"),
            &terminal_empty_page
        ));
        assert!(bookmark_page_needs_empty_verification(
            0,
            Some("resume"),
            &repeated_empty_page
        ));
        assert!(!bookmark_page_needs_empty_verification(
            0,
            Some("resume"),
            &advancing_empty_page
        ));
        assert!(!bookmark_page_needs_empty_verification(
            1,
            Some("resume"),
            &terminal_empty_page
        ));
    }

    #[test]
    fn repeated_bookmark_cursor_never_becomes_a_resume_cursor() {
        assert_eq!(bookmark_stop_cursor(Some("loop"), true, true), Some(None));
        assert_eq!(
            bookmark_stop_cursor(Some("next"), false, true),
            Some(Some("next".to_owned()))
        );
        assert_eq!(bookmark_stop_cursor(None, false, false), Some(None));
        assert_eq!(bookmark_stop_cursor(Some("next"), false, false), None);
    }

    fn pending(secs: u64) -> MediaProcessingInfo {
        MediaProcessingInfo {
            state: "pending".to_owned(),
            check_after_secs: secs,
            error: None,
        }
    }

    #[test]
    fn media_processing_wait_errors_when_budget_is_exhausted() {
        let mut slept = std::time::Duration::ZERO;
        let result = poll_media_processing(
            pending(5),
            std::time::Duration::from_secs(60),
            |delay| slept += delay,
            || Ok(Some(pending(5))),
        );
        let error = result.expect_err("still pending must be an error");
        assert!(error.to_string().contains("did not finish"));
        assert!(slept <= std::time::Duration::from_secs(60));
    }

    #[test]
    fn media_processing_wait_succeeds_when_state_succeeds() {
        let mut polls = 0;
        let result = poll_media_processing(
            pending(1),
            std::time::Duration::from_secs(60),
            |_| {},
            || {
                polls += 1;
                Ok(Some(if polls < 3 {
                    pending(1)
                } else {
                    MediaProcessingInfo {
                        state: "succeeded".to_owned(),
                        check_after_secs: 0,
                        error: None,
                    }
                }))
            },
        );
        assert!(result.is_ok());
        assert_eq!(polls, 3);
    }

    #[test]
    fn tweet_ids_sort_chronologically_not_by_date_string() {
        let mut ids = vec![
            "1000000000000000002",
            "999999999999999999",
            "1000000000000000001",
        ];
        ids.sort_by_key(|id| tweet_id_sort_key(id));
        assert_eq!(
            ids,
            vec![
                "999999999999999999",
                "1000000000000000001",
                "1000000000000000002"
            ]
        );
    }

    #[test]
    fn media_category_maps_expected_types() {
        assert_eq!(media_category_for_mime("image/png"), Some("tweet_image"));
        assert_eq!(media_category_for_mime("image/gif"), Some("tweet_gif"));
        assert_eq!(media_category_for_mime("video/mp4"), Some("tweet_video"));
        assert_eq!(media_category_for_mime("application/pdf"), None);
    }

    #[test]
    fn status_update_input_extracts_reply_and_media_ids() {
        let variables = json!({
            "tweet_text": "hello",
            "reply": { "in_reply_to_tweet_id": "123" },
            "media": {
                "media_entities": [
                    { "media_id": "m1", "tagged_users": [] },
                    { "media_id": 42, "tagged_users": [] }
                ]
            }
        });

        let input = status_update_input_from_create_tweet_variables(&variables).expect("input");

        assert_eq!(input.text, "hello");
        assert_eq!(input.in_reply_to_tweet_id.as_deref(), Some("123"));
        assert_eq!(input.media_ids, vec!["m1".to_owned(), "42".to_owned()]);
    }

    #[test]
    fn multipart_encoder_contains_named_parts() {
        let (body, boundary) = multipart_form_data(&[
            MultipartField::Text {
                name: "command",
                value: "APPEND".to_owned(),
            },
            MultipartField::File {
                name: "media",
                filename: "media".to_owned(),
                content_type: "image/png".to_owned(),
                data: b"abc".to_vec(),
            },
        ]);
        let text = String::from_utf8(body).expect("utf8");

        assert!(text.contains(&format!("--{boundary}")));
        assert!(text.contains("name=\"command\""));
        assert!(text.contains("APPEND"));
        assert!(text.contains("name=\"media\"; filename=\"media\""));
        assert!(text.contains("Content-Type: image/png"));
    }

    #[test]
    fn retry_after_a_refresh_tries_the_refreshed_query_id_first() {
        let before_refresh = vec!["old".to_owned(), "fallback".to_owned()];

        assert_eq!(
            with_current_query_id("old".into(), &before_refresh),
            before_refresh
        );
        assert_eq!(
            with_current_query_id("fresh".into(), &before_refresh),
            vec!["fresh", "old", "fallback"]
        );
        assert_eq!(
            with_current_query_id(String::new(), &before_refresh),
            before_refresh
        );
    }

    #[test]
    fn timeline_accepts_instructions_with_advisory_graphql_errors() {
        let errors = json!([{ "message": "Query: Unspecified" }]);

        let result = timeline_page_error(errors.as_array().expect("errors"), true, true);

        assert!(result.is_none());
    }

    #[test]
    fn timeline_retries_refreshable_errors_without_instructions() {
        let errors = json!([{ "message": "Query: Unspecified" }]);

        let result = timeline_page_error(errors.as_array().expect("errors"), false, true)
            .expect("timeline error");

        assert_eq!(result.message, "Query: Unspecified");
        assert!(result.needs_refresh);
    }

    fn news_item(headline: &str) -> NewsItem {
        serde_json::from_value(json!({"id": headline, "headline": headline})).expect("news fixture")
    }

    #[test]
    fn news_keeps_items_when_a_later_tab_fails() {
        let mut calls = 0;
        let items = super::collect_news_items(vec!["forYou".into(), "news".into()], 5, |_, _| {
            calls += 1;
            if calls == 1 {
                Ok(vec![news_item("a"), news_item("b")])
            } else {
                anyhow::bail!("HTTP 429")
            }
        })
        .expect("items from the first tab are kept");

        assert_eq!(items.len(), 2);
        assert_eq!(calls, 2);
    }

    #[test]
    fn news_skips_a_failing_tab_and_uses_the_next() {
        let mut calls = 0;
        let items = super::collect_news_items(vec!["forYou".into(), "news".into()], 5, |_, _| {
            calls += 1;
            if calls == 1 {
                anyhow::bail!("HTTP 500")
            }
            Ok(vec![news_item("a")])
        })
        .expect("second tab used");

        assert_eq!(items.len(), 1);
    }

    #[test]
    fn news_reports_the_error_when_every_tab_fails() {
        let error =
            super::collect_news_items(vec!["forYou".into()], 5, |_, _| anyhow::bail!("HTTP 429"))
                .expect_err("nothing collected");

        assert!(error.to_string().contains("HTTP 429"), "{error}");
    }

    #[test]
    fn news_tweet_lookup_is_best_effort() {
        let mut items = vec![news_item("a"), news_item("b")];
        let mut calls = 0;
        super::attach_news_tweets(&mut items, |headline| {
            calls += 1;
            if headline == "a" {
                anyhow::bail!("HTTP 429")
            }
            Ok(vec![
                serde_json::from_value(json!({
                    "id": "1",
                    "text": "t",
                    "author": {"username": "u", "name": "n"}
                }))
                .expect("tweet fixture"),
            ])
        });

        assert_eq!(calls, 2);
        assert!(items[0].tweets.is_none());
        assert_eq!(items[1].tweets.as_ref().map(Vec::len), Some(1));
    }

    #[test]
    fn only_query_shape_errors_suggest_a_stale_query_id() {
        assert!(super::message_suggests_stale_query_id("Query: Unspecified"));
        assert!(super::message_suggests_stale_query_id(
            "Variable \"$x\" must be defined"
        ));
        assert!(super::message_suggests_stale_query_id(
            "{\"code\":\"GRAPHQL_VALIDATION_FAILED\"}"
        ));
        assert!(!super::message_suggests_stale_query_id(
            "HTTP 429: Rate limit exceeded"
        ));
        assert!(!super::message_suggests_stale_query_id(
            "HTTP 401: could not authenticate you"
        ));
        assert!(!super::message_suggests_stale_query_id(
            "connection timed out"
        ));
    }

    fn fake_page(ids: &[&str], next: Option<&str>) -> crate::TweetsPage {
        let tweets = ids
            .iter()
            .map(|id| {
                serde_json::from_value(json!({
                    "id": id,
                    "text": "t",
                    "author": {"username": "u", "name": "n"}
                }))
                .expect("tweet fixture")
            })
            .collect();
        crate::TweetsPage {
            tweets,
            next_cursor: next.map(ToOwned::to_owned),
        }
    }

    #[test]
    fn user_tweets_keep_resume_cursor_when_count_ends_a_page() {
        let page = collect_user_tweets(2, None, None, std::time::Duration::ZERO, |_, _| {
            Ok(fake_page(&["1", "2"], Some("next")))
        })
        .expect("page");
        assert_eq!(page.tweets.len(), 2);
        assert_eq!(page.next_cursor.as_deref(), Some("next"));
    }

    #[test]
    fn user_tweets_offer_no_cursor_that_would_skip_unreturned_tweets() {
        let page = collect_user_tweets(2, None, None, std::time::Duration::ZERO, |_, _| {
            Ok(fake_page(&["1", "2", "3"], Some("next")))
        })
        .expect("page");
        assert_eq!(page.tweets.len(), 2);
        assert_eq!(page.next_cursor, None);
    }

    #[test]
    fn user_tweets_cursor_survives_the_page_cap() {
        let mut n = 0;
        let page = collect_user_tweets(500, None, None, std::time::Duration::ZERO, |_, _| {
            n += 1;
            let ids: Vec<String> = (0..20).map(|i| format!("{}", n * 100 + i)).collect();
            let refs: Vec<&str> = ids.iter().map(String::as_str).collect();
            Ok(fake_page(&refs, Some(&format!("c{n}"))))
        })
        .expect("page");
        assert_eq!(page.tweets.len(), 200);
        assert_eq!(page.next_cursor.as_deref(), Some("c10"));
    }

    #[test]
    fn user_lookup_stops_on_credential_and_rate_limit_statuses() {
        for status in [401, 403, 429] {
            assert!(user_lookup_status_is_fatal(status));
        }
        for status in [400, 404, 500, 502] {
            assert!(!user_lookup_status_is_fatal(status));
        }
        let response = crate::transport::HttpResponse {
            status: 429,
            headers: Default::default(),
            body: b"Rate limit exceeded".to_vec(),
        };
        assert_eq!(
            user_lookup_failure(&response),
            "HTTP 429: Rate limit exceeded"
        );
        let hostile = crate::transport::HttpResponse {
            status: 403,
            headers: Default::default(),
            body: b"\x1b]0;pwn\x07\x1b[2Jdenied".to_vec(),
        };
        assert_eq!(user_lookup_failure(&hostile), "HTTP 403: ]0;pwn[2Jdenied");
    }

    #[test]
    fn retry_after_is_honored_only_up_to_the_cap() {
        use std::time::Duration;
        let default = Duration::from_millis(700);
        assert_eq!(retry_backoff(None, default), Some(default));
        assert_eq!(retry_backoff(Some("soon"), default), Some(default));
        assert_eq!(
            retry_backoff(Some("5"), default),
            Some(Duration::from_secs(5))
        );
        assert_eq!(
            retry_backoff(Some("30"), default),
            Some(Duration::from_secs(30))
        );
        assert_eq!(retry_backoff(Some("900"), default), None);
    }

    #[test]
    fn unfollow_fallbacks_do_not_include_follow_query_ids() {
        let follow = follow_fallback_query_ids(true);
        let unfollow = follow_fallback_query_ids(false);
        assert!(!unfollow.is_empty());
        assert!(unfollow.iter().all(|id| !follow.contains(id)));
    }
}
