use std::cmp::Reverse;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use sweet_cookie::{BrowserName, Cookie, CookieHeaderOptions, CookieHeaderSort, GetCookiesOptions};

use crate::register_secret_for_redaction;
use crate::transport::{HttpRequest, HttpResponse, HttpTransport, PendingResponse};
use crate::types::{CookieSource, ResolveCredentialsOptions, ResolvedCredentials, TwitterCookies};

const TWITTER_URL: &str = "https://x.com/";
const TWITTER_ORIGINS: &[&str] = &["https://x.com/", "https://twitter.com/"];
const DEFAULT_COOKIE_TIMEOUT: Duration = Duration::from_secs(30);
const COOKIE_CACHE_TTL_MS: u64 = 24 * 60 * 60 * 1000;
const KEYRING_SERVICE: &str = "dev.fightingentropy.bird";
const KEYRING_ACCOUNT: &str = "twitter-session";
const BEARER_TOKEN: &str = "AAAAAAAAAAAAAAAAAAAAANRILgAAAAAAnNwIzUejRCOuH5E6I8xnZz4puTs%3D1Zv7ttfk8LF81IUq16cHjhLTvJu4FA33AGWWjCpTnA";

#[derive(Clone, Serialize, Deserialize)]
struct CookieCacheRecord {
    auth_token: String,
    ct0: String,
    source: Option<String>,
    saved_at: u64,
}

pub fn default_cookie_cache_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".cache/bird/cookies.json")
}

/// Cookies to send requests with, and the session check that is still under way for them.
pub struct StartedSession {
    pub cookies: TwitterCookies,
    pub warnings: Vec<String>,
    /// `None` if there is nothing left to wait for: the cookies came from a browser and
    /// have been checked, or there are none.
    pub check: Option<SessionCheck>,
    /// The cookies come from the cache. If the check fails, a browser may still have a
    /// valid session; see [`resolve_browser_credentials`].
    pub from_cache: bool,
}

/// Finds cookies like [`resolve_credentials`], but does not wait for X to confirm the
/// session if they were passed in or cached.
pub fn start_session(
    options: &ResolveCredentialsOptions,
    transport: &dyn HttpTransport,
) -> anyhow::Result<StartedSession> {
    let mut warnings = Vec::new();
    let explicit = explicit_cookies(options);
    let from_cache = explicit.auth_token.is_none() || explicit.ct0.is_none();
    let cookies = if from_cache {
        cached_cookies(&mut warnings)
    } else {
        Some(explicit)
    };
    let Some(cookies) = cookies else {
        let resolved = resolve_browser_credentials(options, warnings, transport)?;
        return Ok(StartedSession {
            cookies: resolved.cookies,
            warnings: resolved.warnings,
            check: None,
            from_cache: false,
        });
    };
    let check = SessionCheck::start(&cookies, transport, default_user_agent())?;
    Ok(StartedSession {
        cookies,
        warnings,
        check: Some(check),
        from_cache,
    })
}

pub fn resolve_credentials(
    options: ResolveCredentialsOptions,
    transport: &dyn HttpTransport,
) -> anyhow::Result<ResolvedCredentials> {
    let session = start_session(&options, transport)?;
    if let Some(check) = session.check
        && let Err(error) = check.finish(transport)
    {
        if session.from_cache {
            return resolve_browser_credentials(&options, session.warnings, transport);
        }
        return Err(error);
    }
    Ok(ResolvedCredentials {
        cookies: session.cookies,
        warnings: session.warnings,
    })
}

/// Looks for a session in the browsers and checks it. `warnings` are the ones collected
/// before it came to that.
pub fn resolve_browser_credentials(
    options: &ResolveCredentialsOptions,
    mut warnings: Vec<String>,
    transport: &dyn HttpTransport,
) -> anyhow::Result<ResolvedCredentials> {
    let cookie_timeout = options.cookie_timeout.unwrap_or(DEFAULT_COOKIE_TIMEOUT);
    let sources = if options.cookie_source.is_empty() {
        vec![
            CookieSource::Safari,
            CookieSource::Chrome,
            CookieSource::Firefox,
        ]
    } else {
        options.cookie_source.clone()
    };
    for source in sources {
        let result = read_twitter_cookies_from_browser(
            source,
            options.chrome_profile.clone(),
            options.firefox_profile.clone(),
            cookie_timeout,
        )?;
        warnings.extend(result.warnings.clone());
        if result.cookies.auth_token.is_some() && result.cookies.ct0.is_some() {
            register_cookie_secrets(&result.cookies);
            verify_cookies(&result.cookies, transport, default_user_agent())?;
            if let Some(warning) = save_cookie_cache(&result.cookies)? {
                warnings.push(warning);
            }
            return Ok(ResolvedCredentials {
                cookies: result.cookies,
                warnings,
            });
        }
    }

    let mut cookies = explicit_cookies(options);
    if cookies.auth_token.is_none() {
        warnings.push("Missing auth_token - provide secure JSON via --credentials-stdin/--credentials-fd, set AUTH_TOKEN, or login to x.com in Safari/Chrome/Firefox".to_owned());
    }
    if cookies.ct0.is_none() {
        warnings.push("Missing ct0 - provide secure JSON via --credentials-stdin/--credentials-fd, set CT0, or login to x.com in Safari/Chrome/Firefox".to_owned());
    }
    if cookies.auth_token.is_some() && cookies.ct0.is_some() {
        cookies.cookie_header = Some(format!(
            "auth_token={}; ct0={}",
            cookies.auth_token.as_deref().unwrap_or_default(),
            cookies.ct0.as_deref().unwrap_or_default()
        ));
    }

    Ok(ResolvedCredentials { cookies, warnings })
}

/// Cookies from secure input, completed from the environment. When both are present they
/// are ready to use, header included.
fn explicit_cookies(options: &ResolveCredentialsOptions) -> TwitterCookies {
    let mut cookies = TwitterCookies::default();
    let source = options
        .credential_source
        .clone()
        .unwrap_or_else(|| "secure credential input".to_owned());
    if let Some(auth_token) = options.auth_token.clone() {
        cookies.auth_token = Some(auth_token);
        cookies.source = Some(source.clone());
    }
    if let Some(ct0) = options.ct0.clone() {
        cookies.ct0 = Some(ct0);
        cookies.source.get_or_insert(source);
    }
    read_env_cookie(&mut cookies, &["AUTH_TOKEN", "TWITTER_AUTH_TOKEN"], true);
    read_env_cookie(&mut cookies, &["CT0", "TWITTER_CT0"], false);

    if let (Some(auth_token), Some(ct0)) = (&cookies.auth_token, &cookies.ct0) {
        let cookie_header = format!("auth_token={auth_token}; ct0={ct0}");
        register_cookie_secrets(&cookies);
        cookies.cookie_header = Some(cookie_header);
    }
    cookies
}

fn cached_cookies(warnings: &mut Vec<String>) -> Option<TwitterCookies> {
    let cached = load_cookie_cache(warnings)?;
    let cookies = TwitterCookies {
        auth_token: Some(cached.auth_token),
        ct0: Some(cached.ct0),
        // Legacy cache records may contain a full browser cookie header.
        // Serde ignores that old field and bird rebuilds the minimum header.
        cookie_header: None,
        source: cached.source,
    };
    register_cookie_secrets(&cookies);
    Some(cookies)
}

fn register_cookie_secrets(cookies: &TwitterCookies) {
    for secret in [
        cookies.auth_token.as_deref(),
        cookies.ct0.as_deref(),
        cookies.cookie_header.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        register_secret_for_redaction(secret);
    }
}

fn read_twitter_cookies_from_browser(
    source: CookieSource,
    chrome_profile: Option<String>,
    firefox_profile: Option<String>,
    cookie_timeout: Duration,
) -> anyhow::Result<ResolvedCredentials> {
    let browser = match source {
        CookieSource::Safari => BrowserName::Safari,
        CookieSource::Chrome => BrowserName::Chrome,
        CookieSource::Firefox => BrowserName::Firefox,
    };
    let result = sweet_cookie::get_cookies(GetCookiesOptions {
        url: TWITTER_URL.to_owned(),
        origins: TWITTER_ORIGINS
            .iter()
            .map(|origin| (*origin).to_owned())
            .collect(),
        names: Vec::new(),
        browsers: vec![browser],
        profile: None,
        chrome_profile: chrome_profile.clone(),
        edge_profile: None,
        firefox_profile: firefox_profile.clone(),
        safari_cookies_file: None,
        include_expired: false,
        timeout: Some(cookie_timeout),
        debug: false,
        mode: Some(sweet_cookie::CookieMode::Merge),
        inline_cookies_file: None,
        inline_cookies_json: None,
        inline_cookies_base64: None,
    })?;
    let auth_token = pick_cookie_value(&result.cookies, "auth_token");
    let ct0 = pick_cookie_value(&result.cookies, "ct0");
    let mut cookies = TwitterCookies {
        auth_token,
        ct0,
        cookie_header: None,
        source: Some(match source {
            CookieSource::Safari => "Safari".to_owned(),
            CookieSource::Chrome => chrome_profile
                .clone()
                .map(|profile| format!("Chrome profile \"{profile}\""))
                .unwrap_or_else(|| "Chrome default profile".to_owned()),
            CookieSource::Firefox => firefox_profile
                .clone()
                .map(|profile| format!("Firefox profile \"{profile}\""))
                .unwrap_or_else(|| "Firefox default profile".to_owned()),
        }),
    };
    if cookies.auth_token.is_some() && cookies.ct0.is_some() {
        cookies.cookie_header = Some(build_cookie_header_from_cookies(
            &result.cookies,
            cookies.auth_token.clone(),
            cookies.ct0.clone(),
        ));
    }
    let has_credentials = cookies.auth_token.is_some() && cookies.ct0.is_some();
    let warnings = if has_credentials {
        result.warnings
    } else {
        let mut warnings = result.warnings;
        warnings.push(match source {
            CookieSource::Safari => {
                "No Twitter cookies found in Safari. Make sure you are logged into x.com in Safari."
            }
            CookieSource::Chrome => {
                "No Twitter cookies found in Chrome. Make sure you are logged into x.com in Chrome."
            }
            CookieSource::Firefox => {
                "No Twitter cookies found in Firefox. Make sure you are logged into x.com in Firefox and the profile exists."
            }
        }
        .to_owned());
        warnings
    };
    Ok(ResolvedCredentials { cookies, warnings })
}

pub fn verify_cookies(
    cookies: &TwitterCookies,
    transport: &dyn HttpTransport,
    user_agent: &str,
) -> anyhow::Result<()> {
    SessionCheck::start(cookies, transport, user_agent)?.finish(transport)
}

/// Asks X whether a session is still valid. The question is sent when the check starts, so
/// other requests can overlap with it.
pub struct SessionCheck {
    first: PendingResponse,
    second: HttpRequest,
}

impl SessionCheck {
    fn start(
        cookies: &TwitterCookies,
        transport: &dyn HttpTransport,
        user_agent: &str,
    ) -> anyhow::Result<Self> {
        let auth_token = cookies
            .auth_token
            .as_deref()
            .context("missing auth_token")?;
        let ct0 = cookies.ct0.as_deref().context("missing ct0")?;
        let cookie_header = cookies
            .cookie_header
            .clone()
            .unwrap_or_else(|| format!("auth_token={auth_token}; ct0={ct0}"));
        let request = |url: &str| HttpRequest {
            method: "GET".into(),
            url: url.to_owned(),
            headers: vec![
                ("authorization".into(), format!("Bearer {BEARER_TOKEN}")),
                ("cookie".into(), cookie_header.clone()),
                ("x-csrf-token".into(), ct0.to_owned()),
                ("x-twitter-active-user".into(), "yes".into()),
                ("x-twitter-auth-type".into(), "OAuth2Session".into()),
                ("user-agent".into(), user_agent.to_owned()),
            ],
            body: None,
            timeout: Some(Duration::from_secs(15)),
        };
        Ok(Self {
            first: transport.start(&request(
                "https://api.x.com/1.1/account/verify_credentials.json",
            )),
            second: request("https://x.com/i/api/1.1/account/settings.json"),
        })
    }

    /// Waits for the answer. `transport` must be the one the check was started on.
    pub fn finish(self, transport: &dyn HttpTransport) -> anyhow::Result<()> {
        if !session_accepted(&transport.finish(self.first)?)? {
            // Neither yes nor no: ask the other endpoint, and take anything but a
            // rejection from that one as a yes.
            session_accepted(&transport.send(&self.second)?)?;
        }
        Ok(())
    }
}

fn session_accepted(response: &HttpResponse) -> anyhow::Result<bool> {
    if matches!(response.status, 401 | 403) {
        anyhow::bail!("Cookie expired or invalid (HTTP {})", response.status);
    }
    Ok(response.is_success())
}

pub fn default_user_agent() -> &'static str {
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36"
}

fn pick_cookie_value(cookies: &[Cookie], name: &str) -> Option<String> {
    let matches = cookies
        .iter()
        .filter(|cookie| cookie.name == name)
        .collect::<Vec<_>>();
    let preferred = matches
        .iter()
        .find(|cookie| {
            cookie
                .domain
                .as_deref()
                .unwrap_or_default()
                .ends_with("x.com")
        })
        .or_else(|| {
            matches.iter().find(|cookie| {
                cookie
                    .domain
                    .as_deref()
                    .unwrap_or_default()
                    .ends_with("twitter.com")
            })
        })
        .or_else(|| matches.first())?;
    Some(preferred.value.clone())
}

pub fn build_cookie_header_from_cookies(
    cookies: &[Cookie],
    auth_token: Option<String>,
    ct0: Option<String>,
) -> String {
    let mut cookies = cookies
        .iter()
        .filter(|cookie| !cookie.name.is_empty())
        .cloned()
        .collect::<Vec<_>>();
    if let Some(auth_token) = auth_token {
        cookies.push(Cookie {
            name: "auth_token".into(),
            value: auth_token,
            domain: Some("x.com".into()),
            path: Some("/".into()),
            url: None,
            expires: None,
            secure: false,
            http_only: false,
            same_site: None,
            source: None,
        });
    }
    if let Some(ct0) = ct0 {
        cookies.push(Cookie {
            name: "ct0".into(),
            value: ct0,
            domain: Some("x.com".into()),
            path: Some("/".into()),
            url: None,
            expires: None,
            secure: false,
            http_only: false,
            same_site: None,
            source: None,
        });
    }
    cookies.sort_by_key(|cookie| {
        let rank = if cookie.name == "auth_token" {
            0
        } else if cookie.name == "ct0" {
            1
        } else {
            2
        };
        (
            rank,
            Reverse(cookie_domain_rank(cookie)),
            cookie.name.clone(),
        )
    });
    sweet_cookie::to_cookie_header(
        &dedupe_by_name(cookies),
        CookieHeaderOptions {
            dedupe_by_name: false,
            sort: CookieHeaderSort::None,
        },
    )
}

fn dedupe_by_name(cookies: Vec<Cookie>) -> Vec<Cookie> {
    let mut seen = std::collections::BTreeSet::new();
    let mut deduped = Vec::new();
    for cookie in cookies {
        if seen.insert(cookie.name.clone()) {
            deduped.push(cookie);
        }
    }
    deduped
}

fn cookie_domain_rank(cookie: &Cookie) -> u8 {
    match cookie.domain.as_deref().unwrap_or_default() {
        domain if domain.ends_with("x.com") => 2,
        domain if domain.ends_with("twitter.com") => 1,
        _ => 0,
    }
}

fn read_env_cookie(cookies: &mut TwitterCookies, keys: &[&str], auth: bool) {
    let current = if auth {
        cookies.auth_token.as_ref()
    } else {
        cookies.ct0.as_ref()
    };
    if current.is_some() {
        return;
    }
    for key in keys {
        let value = std::env::var(key).ok().map(|value| value.trim().to_owned());
        let value = value.filter(|value| !value.is_empty());
        if let Some(value) = value {
            if auth {
                cookies.auth_token = Some(value);
            } else {
                cookies.ct0 = Some(value);
            }
            cookies.source.get_or_insert_with(|| format!("env {key}"));
            break;
        }
    }
}

fn load_cookie_cache(warnings: &mut Vec<String>) -> Option<CookieCacheRecord> {
    match load_keyring_cookie_cache() {
        Ok(Some(record)) => return fresh_cache_record(record),
        Ok(None) => {}
        Err(error) => warnings.push(format!(
            "OS credential store unavailable ({error}); checking the permission-hardened legacy cache"
        )),
    }

    let path = default_cookie_cache_path();
    if !harden_existing_cache_path(&path, warnings) {
        return None;
    }
    let raw = fs::read_to_string(path).ok()?;
    let parsed = serde_json::from_str::<CookieCacheRecord>(&raw).ok()?;
    fresh_cache_record(parsed)
}

fn fresh_cache_record(parsed: CookieCacheRecord) -> Option<CookieCacheRecord> {
    let now = current_time_millis();
    if now.saturating_sub(parsed.saved_at) > COOKIE_CACHE_TTL_MS {
        return None;
    }
    Some(parsed)
}

fn save_cookie_cache(cookies: &TwitterCookies) -> anyhow::Result<Option<String>> {
    let Some(auth_token) = cookies.auth_token.clone() else {
        return Ok(None);
    };
    let Some(ct0) = cookies.ct0.clone() else {
        return Ok(None);
    };
    let path = default_cookie_cache_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let payload = CookieCacheRecord {
        auth_token,
        ct0,
        source: cookies.source.clone(),
        saved_at: current_time_millis(),
    };
    let serialized = format!("{}\n", serde_json::to_string_pretty(&payload)?);
    match save_keyring_cookie_cache(&serialized) {
        Ok(()) => Ok(None),
        Err(error) => {
            secure_write(&path, serialized.as_bytes())?;
            Ok(Some(format!(
                "OS credential store unavailable ({error}); session cache is protected by 0700 directory and 0600 file permissions"
            )))
        }
    }
}

#[cfg(all(any(unix, windows), not(any(target_os = "ios", target_os = "android"))))]
fn keyring_entry() -> keyring_core::Result<keyring_core::Entry> {
    #[cfg(target_os = "macos")]
    use apple_native_keyring_store::keychain::Store;
    use keyring_core::api::CredentialStoreApi;
    #[cfg(windows)]
    use windows_native_keyring_store::Store;
    #[cfg(all(unix, not(target_os = "macos")))]
    use zbus_secret_service_keyring_store::Store;

    Store::new()?.build(KEYRING_SERVICE, KEYRING_ACCOUNT, None)
}

#[cfg(not(all(any(unix, windows), not(any(target_os = "ios", target_os = "android")))))]
fn keyring_entry() -> keyring_core::Result<keyring_core::Entry> {
    Err(keyring_core::Error::NoDefaultStore)
}

fn load_keyring_cookie_cache() -> anyhow::Result<Option<CookieCacheRecord>> {
    let entry = keyring_entry().map_err(|error| anyhow::anyhow!(error.to_string()))?;
    let raw = match entry.get_password() {
        Ok(raw) => raw,
        Err(keyring_core::Error::NoEntry) => return Ok(None),
        Err(error) => return Err(anyhow::anyhow!(error.to_string())),
    };
    let parsed = serde_json::from_str::<CookieCacheRecord>(&raw)
        .context("OS credential-store entry is not valid bird cache JSON")?;
    Ok(Some(parsed))
}

fn save_keyring_cookie_cache(payload: &str) -> anyhow::Result<()> {
    let entry = keyring_entry().map_err(|error| anyhow::anyhow!(error.to_string()))?;
    entry
        .set_password(payload)
        .map_err(|error| anyhow::anyhow!(error.to_string()))
}

fn harden_existing_cache_path(path: &Path, warnings: &mut Vec<String>) -> bool {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return false;
    };
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        warnings.push(format!(
            "Ignoring unsafe cookie cache path {} (must be a regular file, not a link)",
            path.display()
        ));
        return false;
    }
    #[cfg(unix)]
    {
        if fs::set_permissions(path, fs::Permissions::from_mode(0o600)).is_err() {
            warnings.push(format!(
                "Ignoring cookie cache {} because permissions could not be restricted to 0600",
                path.display()
            ));
            return false;
        }
        if let Some(parent) = path.parent()
            && fs::set_permissions(parent, fs::Permissions::from_mode(0o700)).is_err()
        {
            warnings.push(format!(
                "Ignoring cookie cache {} because its directory could not be restricted to 0700",
                path.display()
            ));
            return false;
        }
    }
    true
}

fn secure_write(path: &Path, payload: &[u8]) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .context("cookie cache path has no parent directory")?;
    fs::create_dir_all(parent)?;
    #[cfg(unix)]
    fs::set_permissions(parent, fs::Permissions::from_mode(0o700))?;

    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    #[cfg(unix)]
    fs::set_permissions(temporary.path(), fs::Permissions::from_mode(0o600))?;
    temporary.write_all(payload)?;
    temporary.as_file().sync_all()?;
    #[cfg(unix)]
    fs::set_permissions(temporary.path(), fs::Permissions::from_mode(0o600))?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn current_time_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::fs;

    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;
    use sweet_cookie::Cookie;

    use super::{
        build_cookie_header_from_cookies, resolve_credentials, secure_write, start_session,
    };
    use crate::transport::{HttpRequest, HttpResponse, HttpTransport};
    use crate::types::ResolveCredentialsOptions;

    /// Answers requests with the given statuses in turn and records the URLs.
    struct Statuses {
        answers: Mutex<Vec<u32>>,
        urls: Mutex<Vec<String>>,
    }

    impl Statuses {
        fn new(answers: &[u32]) -> Self {
            Self {
                answers: Mutex::new(answers.iter().rev().copied().collect()),
                urls: Mutex::new(Vec::new()),
            }
        }
    }

    impl HttpTransport for Statuses {
        fn send(&self, request: &HttpRequest) -> anyhow::Result<HttpResponse> {
            self.urls.lock().unwrap().push(request.url.clone());
            Ok(HttpResponse {
                status: self.answers.lock().unwrap().pop().expect("one more answer"),
                ..HttpResponse::default()
            })
        }
    }

    fn explicit_options() -> ResolveCredentialsOptions {
        ResolveCredentialsOptions {
            auth_token: Some("auth".into()),
            ct0: Some("csrf".into()),
            ..ResolveCredentialsOptions::default()
        }
    }

    #[test]
    fn explicit_credentials_are_checked_before_they_are_returned() {
        let transport = Statuses::new(&[200]);
        let resolved = resolve_credentials(explicit_options(), &transport).unwrap();
        assert_eq!(
            resolved.cookies.header().as_deref(),
            Some("auth_token=auth; ct0=csrf")
        );
        assert_eq!(
            *transport.urls.lock().unwrap(),
            ["https://api.x.com/1.1/account/verify_credentials.json"]
        );
    }

    #[test]
    fn a_rejected_session_is_an_error() {
        for (answers, status) in [(&[401][..], 401), (&[403][..], 403), (&[500, 401][..], 401)] {
            let error = resolve_credentials(explicit_options(), &Statuses::new(answers))
                .unwrap_err()
                .to_string();
            assert_eq!(error, format!("Cookie expired or invalid (HTTP {status})"));
        }
    }

    #[test]
    fn an_unclear_answer_is_settled_by_the_second_endpoint() {
        for second in [200, 500] {
            let transport = Statuses::new(&[404, second]);
            resolve_credentials(explicit_options(), &transport).unwrap();
            assert_eq!(
                *transport.urls.lock().unwrap(),
                [
                    "https://api.x.com/1.1/account/verify_credentials.json",
                    "https://x.com/i/api/1.1/account/settings.json"
                ]
            );
        }
    }

    #[test]
    fn starting_a_session_leaves_the_verdict_to_the_check() {
        let transport = Statuses::new(&[401]);
        let session = start_session(&explicit_options(), &transport).unwrap();
        assert!(!session.from_cache);
        assert_eq!(session.cookies.auth_token.as_deref(), Some("auth"));
        let error = session.check.unwrap().finish(&transport).unwrap_err();
        assert_eq!(error.to_string(), "Cookie expired or invalid (HTTP 401)");
    }

    #[test]
    fn cookie_header_prefers_auth_and_ct0_first() {
        let header = build_cookie_header_from_cookies(
            &[
                Cookie {
                    name: "kdt".into(),
                    value: "one".into(),
                    domain: Some("twitter.com".into()),
                    path: Some("/".into()),
                    url: None,
                    expires: None,
                    secure: false,
                    http_only: false,
                    same_site: None,
                    source: None,
                },
                Cookie {
                    name: "lang".into(),
                    value: "en".into(),
                    domain: Some("x.com".into()),
                    path: Some("/".into()),
                    url: None,
                    expires: None,
                    secure: false,
                    http_only: false,
                    same_site: None,
                    source: None,
                },
            ],
            Some("auth".into()),
            Some("csrf".into()),
        );

        assert_eq!(header, "auth_token=auth; ct0=csrf; lang=en; kdt=one");
    }

    #[test]
    fn cookie_header_prefers_x_domain_for_duplicate_names() {
        let header = build_cookie_header_from_cookies(
            &[
                Cookie {
                    name: "lang".into(),
                    value: "legacy".into(),
                    domain: Some("twitter.com".into()),
                    path: Some("/".into()),
                    url: None,
                    expires: None,
                    secure: false,
                    http_only: false,
                    same_site: None,
                    source: None,
                },
                Cookie {
                    name: "lang".into(),
                    value: "modern".into(),
                    domain: Some("x.com".into()),
                    path: Some("/".into()),
                    url: None,
                    expires: None,
                    secure: false,
                    http_only: false,
                    same_site: None,
                    source: None,
                },
            ],
            None,
            None,
        );

        assert_eq!(header, "lang=modern");
    }

    #[test]
    #[cfg(unix)]
    fn fallback_cache_write_uses_private_permissions() {
        let temp = tempfile::tempdir().expect("temp dir");
        let path = temp.path().join("private/cache.json");
        secure_write(&path, b"secret").expect("secure write");

        let directory_mode = fs::metadata(path.parent().expect("parent"))
            .expect("directory metadata")
            .permissions()
            .mode()
            & 0o777;
        let file_mode = fs::metadata(path)
            .expect("file metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(directory_mode, 0o700);
        assert_eq!(file_mode, 0o600);
    }
}
