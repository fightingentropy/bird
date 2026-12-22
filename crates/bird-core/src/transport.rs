use std::collections::{BTreeMap, HashMap, VecDeque};
use std::env;
#[cfg(target_os = "macos")]
use std::ffi::CString;
use std::fmt;
use std::ops::ControlFlow;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, bail};
use bird_curl_impersonate_sys as impersonate_sys;
use curl::{
    Error as CurlError,
    easy::{Easy2, Handler, HttpVersion, List, WriteError},
    multi::{Easy2Handle, Multi},
};
use serde::Serialize;
use url::Url;

const DEFAULT_IMPERSONATION_PROFILE: &str = "chrome136";
const TRANSPORT_BACKEND: &str = "libcurl";
const TRANSPORT_MODE_NATIVE: &str = "native-impersonation";
const TRANSPORT_MODE_PLAIN: &str = "plain";
const TRANSPORT_PLATFORM_NATIVE: &str = "macos-native";
const TRANSPORT_PLATFORM_PLAIN: &str = "plain";
const TRANSPORT_SCOPE: &str = "twitter-hosts-only";
const SUPPORTED_IMPERSONATION_PROFILES: &[&str] = &[
    "chrome99",
    "chrome99_android",
    "chrome100",
    "chrome101",
    "chrome104",
    "chrome107",
    "chrome110",
    "chrome116",
    "chrome119",
    "chrome120",
    "chrome123",
    "chrome124",
    "chrome131",
    "chrome131_android",
    "chrome133a",
    "chrome136",
    "chrome142",
    "chrome145",
    "edge99",
    "edge101",
    "firefox133",
    "firefox135",
    "firefox144",
    "firefox147",
    "safari153",
    "safari155",
    "safari170",
    "safari172_ios",
    "safari180",
    "safari180_ios",
    "safari184",
    "safari184_ios",
    "safari260",
    "safari2601",
    "safari260_ios",
    "tor145",
];

#[derive(Clone, Default)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Option<Duration>,
}

impl fmt::Debug for HttpRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let headers = self
            .headers
            .iter()
            .map(|(name, value)| {
                let value = if matches!(
                    name.to_ascii_lowercase().as_str(),
                    "authorization" | "cookie" | "x-csrf-token"
                ) {
                    "[REDACTED]"
                } else {
                    value.as_str()
                };
                (name, value)
            })
            .collect::<Vec<_>>();
        formatter
            .debug_struct("HttpRequest")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("headers", &headers)
            .field("body_bytes", &self.body.as_ref().map(Vec::len))
            .field("timeout", &self.timeout)
            .finish()
    }
}

#[derive(Debug, Clone, Default)]
pub struct HttpResponse {
    pub status: u32,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn json(&self) -> anyhow::Result<serde_json::Value> {
        serde_json::from_slice(&self.body).context("failed to decode JSON body")
    }
}

pub trait HttpTransport: Send + Sync {
    fn send(&self, request: &HttpRequest) -> anyhow::Result<HttpResponse>;

    /// Sends a request without waiting for the answer, which [`finish`](Self::finish)
    /// returns. It makes progress while the transport works on other requests. A transport
    /// that cannot overlap requests completes it here.
    fn start(&self, request: &HttpRequest) -> PendingResponse {
        PendingResponse::Ready(self.send(request))
    }

    fn finish(&self, pending: PendingResponse) -> anyhow::Result<HttpResponse> {
        match pending {
            PendingResponse::Ready(result) => result,
            PendingResponse::Running(_) => bail!("request was started on another transport"),
        }
    }

    /// Sends `requests` and passes each with its answer to `receive`, in order, until that
    /// breaks. A transport may send a few requests ahead of the answer it is waiting for;
    /// their answers are dropped on a break.
    fn send_each(
        &self,
        requests: &mut dyn Iterator<Item = HttpRequest>,
        receive: &mut dyn FnMut(&HttpRequest, anyhow::Result<HttpResponse>) -> ControlFlow<()>,
    ) {
        for request in requests {
            if receive(&request, self.send(&request)).is_break() {
                break;
            }
        }
    }
}

/// A request begun with [`HttpTransport::start`]; only that transport can finish it.
#[derive(Debug)]
pub enum PendingResponse {
    Ready(anyhow::Result<HttpResponse>),
    Running(usize),
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct TransportInfo {
    pub backend: &'static str,
    pub mode: &'static str,
    pub platform: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_source: Option<&'static str>,
    pub scope: &'static str,
    pub valid: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub struct CurlTransport {
    proxy: Option<String>,
    impersonation: ImpersonationConfig,
    transfers: Mutex<Transfers>,
}

impl fmt::Debug for CurlTransport {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CurlTransport")
            .field("proxy", &self.proxy.as_ref().map(|_| "[REDACTED]"))
            .field("impersonation", &self.impersonation)
            .finish_non_exhaustive()
    }
}

/// Applied when the caller configures no timeout, so a stalled connection or
/// proxy cannot block the process forever.
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const DEFAULT_TOTAL_TIMEOUT: Duration = Duration::from_secs(60);
/// Requests carrying a large body (media upload chunks) get more time.
const DEFAULT_UPLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const LARGE_BODY_BYTES: usize = 1024 * 1024;
/// How many requests `send_each` keeps under way. They share one HTTP/2 connection, so the
/// wait for a round trip is paid once per this many requests; more than this saves little
/// and wastes more when the caller stops early.
const REQUESTS_AT_ONCE: usize = 8;

fn effective_timeout(request: &HttpRequest) -> Duration {
    request.timeout.unwrap_or_else(|| {
        if request
            .body
            .as_ref()
            .is_some_and(|body| body.len() > LARGE_BODY_BYTES)
        {
            DEFAULT_UPLOAD_TIMEOUT
        } else {
            DEFAULT_TOTAL_TIMEOUT
        }
    })
}

/// Collects one response as libcurl delivers it.
#[derive(Default)]
struct ResponseCollector(HttpResponse);

impl Handler for ResponseCollector {
    fn write(&mut self, chunk: &[u8]) -> Result<usize, WriteError> {
        self.0.body.extend_from_slice(chunk);
        Ok(chunk.len())
    }

    fn header(&mut self, line: &[u8]) -> bool {
        if let Ok(line) = std::str::from_utf8(line)
            && let Some((name, value)) = line.split_once(':')
        {
            self.0
                .headers
                .insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
        true
    }
}

/// Every transfer of one transport, driven by whichever caller is waiting for an answer.
/// They share one libcurl multi handle and so its connections, DNS cache, TLS sessions and
/// parsed trust roots. Parsing the 123 system roots takes about 3 ms, more than the rest of
/// a TLS handshake.
struct Transfers {
    multi: Multi,
    running: HashMap<usize, Easy2Handle<ResponseCollector>>,
    done: HashMap<usize, Result<(), CurlError>>,
    next_id: usize,
}

// SAFETY: libcurl lets a multi handle and its easy handles move between threads as long as
// only one thread uses them at a time. `Transfers` owns all of them, hands none out, and is
// only reachable through the mutex in `CurlTransport`.
unsafe impl Send for Transfers {}

impl Transfers {
    fn new() -> Self {
        Self {
            multi: Multi::new(),
            running: HashMap::new(),
            done: HashMap::new(),
            next_id: 0,
        }
    }

    /// Hands a request to libcurl and lets it begin connecting.
    fn start(&mut self, easy: Easy2<ResponseCollector>) -> anyhow::Result<usize> {
        let id = self.next_id;
        self.next_id += 1;
        let mut handle = self.multi.add2(easy)?;
        handle.set_token(id)?;
        self.running.insert(id, handle);
        self.advance()?;
        Ok(id)
    }

    /// Does whatever work is ready on any transfer, without waiting for the network.
    fn advance(&mut self) -> anyhow::Result<()> {
        self.multi.perform()?;
        let Self {
            multi,
            running,
            done,
            ..
        } = self;
        multi.messages(|message| {
            if let Ok(id) = message.token()
                && let Some(handle) = running.get(&id)
                && let Some(result) = message.result_for2(handle)
            {
                done.insert(id, result);
            }
        });
        Ok(())
    }

    fn cancel(&mut self, id: usize) {
        self.done.remove(&id);
        // Dropping the handle takes it off the multi handle, which ends the transfer.
        self.running.remove(&id);
    }

    fn finish(&mut self, id: usize) -> anyhow::Result<HttpResponse> {
        let result = loop {
            if let Some(result) = self.done.remove(&id) {
                break result;
            }
            if !self.running.contains_key(&id) {
                bail!("request was already finished");
            }
            // The timeout is only a backstop; libcurl shortens it to its own next deadline.
            self.multi.poll(&mut [], Duration::from_secs(1))?;
            self.advance()?;
        };
        let handle = self
            .running
            .remove(&id)
            .context("finished request has no handle")?;
        let mut easy = self.multi.remove2(handle)?;
        result?;
        let status = easy.response_code()?;
        let mut response = std::mem::take(&mut easy.get_mut().0);
        response.status = status;
        Ok(response)
    }
}

impl CurlTransport {
    pub fn new(proxy: Option<String>) -> Self {
        Self {
            proxy,
            impersonation: ImpersonationConfig::detect(),
            transfers: Mutex::new(Transfers::new()),
        }
    }

    pub fn info(&self) -> TransportInfo {
        self.impersonation.info()
    }

    fn prepare(&self, request: &HttpRequest) -> anyhow::Result<Easy2<ResponseCollector>> {
        let mut easy = Easy2::new(ResponseCollector::default());
        easy.url(&request.url)?;
        easy.connect_timeout(DEFAULT_CONNECT_TIMEOUT)?;
        easy.timeout(effective_timeout(request))?;
        // Overlapping requests to one host wait for its first connection and share it, rather
        // than each opening their own. Only TLS connections can turn out to be HTTP/2.
        easy.pipewait(request.url.starts_with("https:"))?;
        if let Some(proxy) = &self.proxy {
            easy.proxy(proxy)?;
        }

        configure_easy_browser_profile(&mut easy);
        if let Some(profile) = self.impersonation.profile_for_url(&request.url)? {
            apply_impersonation_profile(&easy, profile)?;
        }

        match request.method.to_ascii_uppercase().as_str() {
            "GET" => {
                easy.get(true)?;
            }
            "POST" => {
                easy.post(true)?;
            }
            method => {
                easy.custom_request(method)?;
            }
        }

        if let Some(body) = &request.body {
            easy.post_fields_copy(body)?;
        }

        let mut headers = List::new();
        for (key, value) in &request.headers {
            headers.append(&format!("{key}: {value}"))?;
        }
        easy.http_headers(headers)?;
        Ok(easy)
    }

    fn transfers(&self) -> anyhow::Result<MutexGuard<'_, Transfers>> {
        self.transfers
            .lock()
            .map_err(|_| anyhow::anyhow!("curl handle mutex poisoned"))
    }

    fn cancel(&self, pending: PendingResponse) {
        if let PendingResponse::Running(id) = pending
            && let Ok(mut transfers) = self.transfers()
        {
            transfers.cancel(id);
        }
    }

    fn try_start(&self, request: &HttpRequest) -> anyhow::Result<usize> {
        let easy = self.prepare(request)?;
        self.transfers()?.start(easy)
    }
}

impl HttpTransport for CurlTransport {
    fn send(&self, request: &HttpRequest) -> anyhow::Result<HttpResponse> {
        let easy = self.prepare(request)?;
        let mut transfers = self.transfers()?;
        let id = transfers.start(easy)?;
        transfers.finish(id)
    }

    fn start(&self, request: &HttpRequest) -> PendingResponse {
        match self.try_start(request) {
            Ok(id) => PendingResponse::Running(id),
            Err(error) => PendingResponse::Ready(Err(error)),
        }
    }

    fn finish(&self, pending: PendingResponse) -> anyhow::Result<HttpResponse> {
        match pending {
            PendingResponse::Ready(result) => result,
            PendingResponse::Running(id) => self.transfers()?.finish(id),
        }
    }

    fn send_each(
        &self,
        requests: &mut dyn Iterator<Item = HttpRequest>,
        receive: &mut dyn FnMut(&HttpRequest, anyhow::Result<HttpResponse>) -> ControlFlow<()>,
    ) {
        let mut under_way = VecDeque::with_capacity(REQUESTS_AT_ONCE);
        loop {
            while under_way.len() < REQUESTS_AT_ONCE
                && let Some(request) = requests.next()
            {
                let pending = self.start(&request);
                under_way.push_back((request, pending));
            }
            let Some((request, pending)) = under_way.pop_front() else {
                return;
            };
            if receive(&request, self.finish(pending)).is_break() {
                break;
            }
        }
        for (_, pending) in under_way {
            self.cancel(pending);
        }
    }
}

impl Default for CurlTransport {
    fn default() -> Self {
        Self::new(None)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ImpersonationConfig {
    Disabled,
    Enabled {
        profile: String,
        source: ProfileSource,
    },
    Invalid {
        message: String,
        source: ProfileSource,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProfileSource {
    Default,
    Environment,
}

impl ProfileSource {
    fn label(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Environment => "BIRD_CURL_IMPERSONATE",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedImpersonationProfile {
    profile: String,
    source: ProfileSource,
}

impl ImpersonationConfig {
    fn detect() -> Self {
        if !impersonate_sys::native_impersonation_enabled() {
            return Self::Disabled;
        }

        match resolve_impersonation_profile(read_env_nonempty("BIRD_CURL_IMPERSONATE").as_deref()) {
            Ok(resolved) => Self::Enabled {
                profile: resolved.profile,
                source: resolved.source,
            },
            Err(error) => Self::Invalid {
                message: error.to_string(),
                source: ProfileSource::Environment,
            },
        }
    }

    fn info(&self) -> TransportInfo {
        match self {
            Self::Disabled => TransportInfo {
                backend: TRANSPORT_BACKEND,
                mode: TRANSPORT_MODE_PLAIN,
                platform: TRANSPORT_PLATFORM_PLAIN,
                profile: None,
                profile_source: None,
                scope: TRANSPORT_SCOPE,
                valid: true,
                error: None,
            },
            Self::Enabled { profile, source } => TransportInfo {
                backend: TRANSPORT_BACKEND,
                mode: TRANSPORT_MODE_NATIVE,
                platform: TRANSPORT_PLATFORM_NATIVE,
                profile: Some(profile.clone()),
                profile_source: Some(source.label()),
                scope: TRANSPORT_SCOPE,
                valid: true,
                error: None,
            },
            Self::Invalid { message, source } => TransportInfo {
                backend: TRANSPORT_BACKEND,
                mode: TRANSPORT_MODE_NATIVE,
                platform: TRANSPORT_PLATFORM_NATIVE,
                profile: None,
                profile_source: Some(source.label()),
                scope: TRANSPORT_SCOPE,
                valid: false,
                error: Some(message.clone()),
            },
        }
    }

    fn profile_for_url<'a>(&'a self, url: &str) -> anyhow::Result<Option<&'a str>> {
        if !is_twitter_host(url) {
            return Ok(None);
        }

        match self {
            Self::Disabled => Ok(None),
            Self::Enabled { profile, .. } => Ok(Some(profile.as_str())),
            Self::Invalid { message, .. } => bail!("{message}"),
        }
    }
}

fn resolve_impersonation_profile(
    value: Option<&str>,
) -> anyhow::Result<ResolvedImpersonationProfile> {
    let trimmed = value.map(str::trim).filter(|value| !value.is_empty());
    let (profile, source) = match trimmed {
        Some(profile) => (profile, ProfileSource::Environment),
        None => (DEFAULT_IMPERSONATION_PROFILE, ProfileSource::Default),
    };
    if SUPPORTED_IMPERSONATION_PROFILES.contains(&profile) {
        return Ok(ResolvedImpersonationProfile {
            profile: profile.to_owned(),
            source,
        });
    }

    bail!(
        "unsupported BIRD_CURL_IMPERSONATE profile `{profile}`; supported profiles: {}",
        SUPPORTED_IMPERSONATION_PROFILES.join(", ")
    )
}

#[cfg(target_os = "macos")]
fn apply_impersonation_profile<H>(easy: &Easy2<H>, profile: &str) -> anyhow::Result<()> {
    let profile_cstr =
        CString::new(profile).context("impersonation profile contains an unexpected NUL byte")?;
    let code = unsafe { impersonate_sys::easy_impersonate(easy.raw(), profile_cstr.as_ptr(), 0) };
    if code == impersonate_sys::CURLE_OK {
        return Ok(());
    }

    Err(anyhow::Error::new(CurlError::new(code)).context(format!(
        "failed to apply BIRD_CURL_IMPERSONATE profile `{profile}`"
    )))
}

#[cfg(not(target_os = "macos"))]
fn apply_impersonation_profile<H>(_easy: &Easy2<H>, _profile: &str) -> anyhow::Result<()> {
    Ok(())
}

fn configure_easy_browser_profile<H>(easy: &mut Easy2<H>) {
    let _ = easy.http_version(HttpVersion::V2TLS);
    let _ = easy.accept_encoding("");
    let _ = easy.http_content_decoding(true);
}

fn is_twitter_host(url: &str) -> bool {
    let Ok(url) = Url::parse(url) else {
        return false;
    };
    matches!(
        url.host_str(),
        Some("x.com" | "api.x.com" | "twitter.com" | "api.twitter.com" | "upload.twitter.com")
    )
}

fn read_env_nonempty(name: &str) -> Option<String> {
    env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::ops::ControlFlow;
    use std::thread;
    use std::time::Duration;

    use super::{
        CurlTransport, DEFAULT_IMPERSONATION_PROFILE, HttpRequest, HttpTransport,
        ImpersonationConfig, ProfileSource, TransportInfo, is_twitter_host,
        resolve_impersonation_profile,
    };
    use bird_curl_impersonate_sys as impersonate_sys;

    fn get(url: String) -> HttpRequest {
        HttpRequest {
            method: "GET".into(),
            url,
            timeout: Some(Duration::from_secs(10)),
            ..HttpRequest::default()
        }
    }

    /// Reads one request and returns its path along with the connection to answer it on.
    fn accept(listener: &TcpListener) -> (String, TcpStream) {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let path = line.split(' ').nth(1).unwrap().to_owned();
        while line.trim_end() != "" {
            line.clear();
            reader.read_line(&mut line).unwrap();
        }
        (path, reader.into_inner())
    }

    fn answer(mut stream: &TcpStream, status: u32, body: &str) {
        write!(
            stream,
            "HTTP/1.1 {status} Test\r\nX-Name: {body}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    }

    #[test]
    fn started_request_overlaps_with_a_later_one() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        // The first request is answered only after the second has been answered, which would
        // never happen if the transport waited for the first before sending the second.
        let server = thread::spawn(move || {
            let (first_path, first) = accept(&listener);
            let (second_path, second) = accept(&listener);
            answer(&second, 200, &second_path[1..]);
            thread::sleep(Duration::from_millis(50));
            answer(&first, 503, &first_path[1..]);
        });

        let transport = CurlTransport::new(None);
        let pending = transport.start(&get(format!("{origin}/first")));
        let second = transport.send(&get(format!("{origin}/second"))).unwrap();
        let first = transport.finish(pending).unwrap();
        server.join().unwrap();

        assert_eq!((second.status, second.text().as_str()), (200, "second"));
        assert_eq!((first.status, first.text().as_str()), (503, "first"));
        assert_eq!(first.headers["x-name"], "first");
    }

    #[test]
    fn send_each_answers_in_order_and_stops_when_told() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        // Three requests are under way before any is answered, and the last to arrive is
        // answered first.
        let server = thread::spawn(move || {
            let mut waiting = (0..3).map(|_| accept(&listener)).collect::<Vec<_>>();
            while let Some((path, stream)) = waiting.pop() {
                answer(&stream, 200, &path[1..]);
            }
        });

        let transport = CurlTransport::new(None);
        let mut received = Vec::new();
        transport.send_each(
            &mut (0..3).map(|index| get(format!("{origin}/{index}"))),
            &mut |request, response| {
                assert!(request.url.ends_with(&response.as_ref().unwrap().text()));
                received.push(response.unwrap().text());
                if received.len() == 2 {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            },
        );
        server.join().unwrap();
        assert_eq!(received, ["0", "1"]);
    }

    #[test]
    fn started_request_reports_its_failure_when_finished() {
        // A port that was just released has nobody listening on it.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        drop(listener);

        let transport = CurlTransport::new(None);
        let pending = transport.start(&get(url.clone()));
        let started = transport.finish(pending).unwrap_err().to_string();
        let sent = transport.send(&get(url)).unwrap_err().to_string();

        assert!(started.contains("connect"), "{started}");
        assert!(sent.contains("connect"), "{sent}");
    }

    #[test]
    fn default_impersonation_profile_is_chrome136() {
        let resolved = resolve_impersonation_profile(None).unwrap();
        assert_eq!(resolved.profile, DEFAULT_IMPERSONATION_PROFILE);
        assert_eq!(resolved.source, ProfileSource::Default);
    }

    #[test]
    fn explicit_impersonation_profile_is_respected() {
        let resolved = resolve_impersonation_profile(Some("chrome145")).unwrap();
        assert_eq!(resolved.profile, "chrome145");
        assert_eq!(resolved.source, ProfileSource::Environment);
    }

    #[test]
    fn invalid_impersonation_profile_is_rejected() {
        let error = resolve_impersonation_profile(Some("not-a-browser")).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("unsupported BIRD_CURL_IMPERSONATE profile")
        );
    }

    #[test]
    fn impersonation_only_applies_to_twitter_hosts() {
        let config = ImpersonationConfig::Enabled {
            profile: "chrome136".into(),
            source: ProfileSource::Default,
        };
        assert_eq!(
            config
                .profile_for_url("https://x.com/i/api/graphql/test")
                .unwrap(),
            Some("chrome136")
        );
        assert_eq!(config.profile_for_url("https://example.com").unwrap(), None);
    }

    #[test]
    fn invalid_impersonation_config_only_errors_for_twitter_hosts() {
        let config = ImpersonationConfig::Invalid {
            message: "bad profile".into(),
            source: ProfileSource::Environment,
        };
        assert!(config.profile_for_url("https://x.com/home").is_err());
        assert_eq!(config.profile_for_url("https://example.com").unwrap(), None);
    }

    #[test]
    fn twitter_host_detection_matches_supported_hosts() {
        for url in [
            "https://x.com/home",
            "https://api.x.com/graphql/test",
            "https://twitter.com/home",
            "https://api.twitter.com/1.1/account/settings.json",
            "https://upload.twitter.com/1.1/media/upload.json",
        ] {
            assert!(is_twitter_host(url), "{url} should be matched");
        }

        for url in [
            "https://example.com",
            "https://pbs.twimg.com/media/test.jpg",
            "not-a-url",
        ] {
            assert!(!is_twitter_host(url), "{url} should not be matched");
        }
    }

    #[test]
    fn transport_info_matches_build_mode() {
        let info = if impersonate_sys::native_impersonation_enabled() {
            ImpersonationConfig::Enabled {
                profile: DEFAULT_IMPERSONATION_PROFILE.into(),
                source: ProfileSource::Default,
            }
            .info()
        } else {
            ImpersonationConfig::Disabled.info()
        };

        if impersonate_sys::native_impersonation_enabled() {
            assert_eq!(
                info,
                TransportInfo {
                    backend: "libcurl",
                    mode: "native-impersonation",
                    platform: "macos-native",
                    profile: Some("chrome136".into()),
                    profile_source: Some("default"),
                    scope: "twitter-hosts-only",
                    valid: true,
                    error: None,
                }
            );
        } else {
            assert_eq!(
                info,
                TransportInfo {
                    backend: "libcurl",
                    mode: "plain",
                    platform: "plain",
                    profile: None,
                    profile_source: None,
                    scope: "twitter-hosts-only",
                    valid: true,
                    error: None,
                }
            );
        }
    }

    #[test]
    fn invalid_transport_info_is_reported_without_network() {
        let info = ImpersonationConfig::Invalid {
            message: "bad profile".into(),
            source: ProfileSource::Environment,
        }
        .info();
        assert!(!info.valid);
        assert_eq!(info.profile, None);
        assert_eq!(info.profile_source, Some("BIRD_CURL_IMPERSONATE"));
        assert_eq!(info.error.as_deref(), Some("bad profile"));
    }

    #[test]
    fn request_debug_redacts_authentication_headers_and_body() {
        let request = HttpRequest {
            method: "POST".into(),
            url: "https://x.com/i/api/test".into(),
            headers: vec![
                ("cookie".into(), "auth_token=secret".into()),
                ("x-csrf-token".into(), "csrf-secret".into()),
                ("accept".into(), "application/json".into()),
            ],
            body: Some(b"private body".to_vec()),
            timeout: None,
        };
        let debug = format!("{request:?}");
        assert!(!debug.contains("secret"));
        assert!(!debug.contains("private body"));
        assert!(debug.contains("[REDACTED]"));
        assert!(debug.contains("application/json"));
    }

    #[test]
    fn requests_without_a_timeout_get_a_default() {
        let mut request = HttpRequest {
            method: "GET".into(),
            url: "https://x.com/".into(),
            headers: Vec::new(),
            body: None,
            timeout: None,
        };
        assert_eq!(
            super::effective_timeout(&request),
            std::time::Duration::from_secs(60)
        );
        request.body = Some(vec![0; 2 * 1024 * 1024]);
        assert_eq!(
            super::effective_timeout(&request),
            std::time::Duration::from_secs(300)
        );
        request.timeout = Some(std::time::Duration::from_secs(7));
        assert_eq!(
            super::effective_timeout(&request),
            std::time::Duration::from_secs(7)
        );
    }
}
