use std::fs;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use base64::Engine;
use rand::Rng;
use regex::Regex;
use scraper::{ElementRef, Html, Selector};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::{Url, form_urlencoded::Serializer};

use crate::transport::{HttpRequest, HttpTransport};

// `(?-u)` keeps `\d`, `\w` and `\s` to ASCII, which is all these texts contain. With the
// Unicode tables, compiling these patterns took a tenth of a cold start's instructions.
static CHROME_VERSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?-u)Chrome/(\d+)").expect("valid regex"));
static ONDEMAND_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?-u)['"]ondemand\.s['"]\s*:\s*['"]([\w]*)['"]"#).expect("valid regex")
});
static ONDEMAND_CHUNK_ID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?-u)(\d+(?:e\d+)?)\s*:\s*['"]ondemand\.s['"]"#).expect("valid regex")
});
static INDICES_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?-u)\(\w\[(\d{1,2})\],\s*16\)"#).expect("valid regex"));
static MIGRATION_REDIRECT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(http(?:s)?://(?:www\.)?(twitter|x){1}\.com(/x)?/migrate([/?])?tok=[a-zA-Z0-9%\-_]+)+"#,
    )
    .expect("valid regex")
});

const DEFAULT_TTL: Duration = Duration::from_secs(30 * 60);
/// After a failed bootstrap, skip refetching the x.com document for this long so every
/// request doesn't pay for a page fetch that is likely to fail again.
const FAILURE_BACKOFF: Duration = Duration::from_secs(5 * 60);
const X_TRANSACTION_URL: &str = "https://x.com";
const DEFAULT_KEYWORD: &str = "obfiowerehiring";
const ADDITIONAL_RANDOM_NUMBER: u8 = 3;
const TOTAL_TIME: f64 = 4096.0;
const TRANSACTION_EPOCH_SECONDS: u64 = 1_682_924_400;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TransactionState {
    key_bytes: Vec<u8>,
    animation_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedSnapshot {
    fetched_at_ms: u64,
    ttl_ms: u64,
    state: TransactionState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ondemand: Option<OndemandIndices>,
}

/// What bird needs from the `ondemand.s` script. The script's file name contains a hash of
/// its content, so this stays valid for as long as the x.com document names the same one,
/// however old the rest of the snapshot is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct OndemandIndices {
    token: String,
    row_index: usize,
    key_byte_indices: Vec<usize>,
}

fn default_cache_path() -> PathBuf {
    std::env::var("BIRD_TRANSACTION_ID_CACHE")
        .ok()
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".config/bird/transaction-id-cache.json")
        })
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}

impl TransactionState {
    fn generate(&self, method: &str, path: &str, time_now: u32, random_byte: u8) -> String {
        let data = format!(
            "{}!{}!{}{}{}",
            method.to_ascii_uppercase(),
            path,
            time_now,
            DEFAULT_KEYWORD,
            self.animation_key
        );
        let hash = Sha256::digest(data.as_bytes());
        let time_now_bytes = [
            (time_now & 0xff) as u8,
            ((time_now >> 8) & 0xff) as u8,
            ((time_now >> 16) & 0xff) as u8,
            ((time_now >> 24) & 0xff) as u8,
        ];
        let mut bytes =
            Vec::with_capacity(1 + self.key_bytes.len() + time_now_bytes.len() + 16 + 1);
        bytes.push(random_byte);
        for value in self
            .key_bytes
            .iter()
            .copied()
            .chain(time_now_bytes)
            .chain(hash[..16].iter().copied())
            .chain(std::iter::once(ADDITIONAL_RANDOM_NUMBER))
        {
            bytes.push(value ^ random_byte);
        }
        base64::engine::general_purpose::STANDARD_NO_PAD.encode(bytes)
    }
}

#[derive(Debug, Clone)]
struct CachedTransactionState {
    created_at: Instant,
    state: TransactionState,
}

#[derive(Debug)]
pub struct RuntimeTransactionIdStore {
    ttl: Duration,
    cache_path: PathBuf,
    cached: Mutex<Option<CachedTransactionState>>,
    failed_at: Mutex<Option<Instant>>,
}

impl Default for RuntimeTransactionIdStore {
    fn default() -> Self {
        Self::new(Some(DEFAULT_TTL))
    }
}

impl RuntimeTransactionIdStore {
    pub fn new(ttl: Option<Duration>) -> Self {
        Self {
            ttl: ttl.unwrap_or(DEFAULT_TTL),
            cache_path: default_cache_path(),
            cached: Mutex::new(None),
            failed_at: Mutex::new(None),
        }
    }

    pub fn generate(
        &self,
        transport: &dyn HttpTransport,
        user_agent: &str,
        method: &str,
        url: &str,
    ) -> anyhow::Result<String> {
        self.generate_with_cookies(transport, user_agent, None, method, url)
    }

    /// Like [`generate`](Self::generate), but bootstraps from the signed-in x.com document
    /// when `cookie_header` is given. Logged out, x.com serves a client that no longer
    /// carries the `ondemand.s` chunk the derivation needs.
    pub fn generate_with_cookies(
        &self,
        transport: &dyn HttpTransport,
        user_agent: &str,
        cookie_header: Option<&str>,
        method: &str,
        url: &str,
    ) -> anyhow::Result<String> {
        let path = Url::parse(url)
            .map(|url| url.path().to_owned())
            .unwrap_or_else(|_| url.to_owned());
        let state = self.get_or_init(transport, user_agent, cookie_header)?;
        let now = current_transaction_time();
        let random_byte = rand::rng().random::<u8>();
        Ok(state.generate(method, &path, now, random_byte))
    }

    fn get_or_init(
        &self,
        transport: &dyn HttpTransport,
        user_agent: &str,
        cookie_header: Option<&str>,
    ) -> anyhow::Result<TransactionState> {
        if let Some(state) = self.cached.lock().ok().and_then(|guard| guard.clone())
            && state.created_at.elapsed() <= self.ttl
        {
            return Ok(state.state);
        }

        let snapshot = self.read_disk_snapshot();
        if let Some(snapshot) = &snapshot
            && current_unix_ms().saturating_sub(snapshot.fetched_at_ms) <= snapshot.ttl_ms
        {
            self.store_in_memory(&snapshot.state);
            return Ok(snapshot.state.clone());
        }
        let known_ondemand = snapshot.and_then(|snapshot| snapshot.ondemand);

        if let Some(failed_at) = self.failed_at.lock().ok().and_then(|guard| *guard)
            && failed_at.elapsed() < FAILURE_BACKOFF
        {
            bail!("Transaction id bootstrap failed recently; retrying later");
        }

        let fetched = fetch_transaction_state(transport, user_agent, cookie_header, known_ondemand);
        let (state, ondemand) = match fetched {
            Ok(fetched) => fetched,
            Err(error) => {
                if let Ok(mut guard) = self.failed_at.lock() {
                    *guard = Some(Instant::now());
                }
                return Err(error);
            }
        };
        if let Ok(mut guard) = self.failed_at.lock() {
            *guard = None;
        }
        self.store_in_memory(&state);
        let _ = self.write_disk_snapshot(&state, ondemand);
        Ok(state)
    }

    fn store_in_memory(&self, state: &TransactionState) {
        if let Ok(mut guard) = self.cached.lock() {
            *guard = Some(CachedTransactionState {
                created_at: Instant::now(),
                state: state.clone(),
            });
        }
    }

    fn read_disk_snapshot(&self) -> Option<PersistedSnapshot> {
        let raw = fs::read_to_string(&self.cache_path).ok()?;
        serde_json::from_str(&raw).ok()
    }

    fn write_disk_snapshot(
        &self,
        state: &TransactionState,
        ondemand: OndemandIndices,
    ) -> anyhow::Result<()> {
        let snapshot = PersistedSnapshot {
            fetched_at_ms: current_unix_ms(),
            ttl_ms: self.ttl.as_millis() as u64,
            state: state.clone(),
            ondemand: Some(ondemand),
        };
        crate::fs_util::write_atomic_unsynced(
            &self.cache_path,
            serde_json::to_string(&snapshot)?.as_bytes(),
        )?;
        Ok(())
    }
}

fn fetch_transaction_state(
    transport: &dyn HttpTransport,
    user_agent: &str,
    cookie_header: Option<&str>,
    known_ondemand: Option<OndemandIndices>,
) -> anyhow::Result<(TransactionState, OndemandIndices)> {
    let document = match cookie_header {
        None => fetch_transaction_document(transport, user_agent, None)?,
        // A signed-in document that loads but lacks the ondemand chunk says nothing a
        // logged-out one would not, so the logged-out document is only for when the
        // signed-in one could not be fetched.
        Some(cookie_header) => {
            fetch_transaction_document(transport, user_agent, Some(cookie_header)).or_else(
                |signed_in_error| {
                    fetch_transaction_document(transport, user_agent, None).map_err(|_| {
                        signed_in_error
                            .context("Transaction id bootstrap failed signed in and logged out")
                    })
                },
            )?
        }
    };
    transaction_state_from_document(transport, &document, known_ondemand)
}

fn transaction_state_from_document(
    transport: &dyn HttpTransport,
    document: &Document,
    known_ondemand: Option<OndemandIndices>,
) -> anyhow::Result<(TransactionState, OndemandIndices)> {
    let token = extract_ondemand_token(&document.source)?;
    let ondemand = match known_ondemand.filter(|known| known.token == token) {
        Some(known) => known,
        None => fetch_ondemand_indices(transport, token)?,
    };
    let key_bytes = extract_site_verification_key_bytes(&document.html)?;
    let frame_paths = extract_frame_paths(&document.html)?;
    let animation_key = build_animation_key(
        &key_bytes,
        ondemand.row_index,
        &ondemand.key_byte_indices,
        &frame_paths,
    )?;
    let state = TransactionState {
        key_bytes,
        animation_key,
    };
    Ok((state, ondemand))
}

fn fetch_ondemand_indices(
    transport: &dyn HttpTransport,
    token: String,
) -> anyhow::Result<OndemandIndices> {
    let url = format!("https://abs.twimg.com/responsive-web/client-web/ondemand.s.{token}a.js");
    let script = fetch_text(transport, "GET", &url, vec![], None)?;
    let (row_index, key_byte_indices) = extract_indices(&script)?;
    Ok(OndemandIndices {
        token,
        row_index,
        key_byte_indices,
    })
}

/// An x.com page, parsed once for everything that is looked up in it.
struct Document {
    source: String,
    html: Html,
}

impl Document {
    fn parse(source: String) -> Self {
        Self {
            html: Html::parse_document(&source),
            source,
        }
    }
}

fn fetch_transaction_document(
    transport: &dyn HttpTransport,
    user_agent: &str,
    cookie_header: Option<&str>,
) -> anyhow::Result<Document> {
    let browser_headers = transaction_document_headers(user_agent);
    // The session cookie goes to the constant x.com URL only. Later hops follow URLs the
    // document supplies, and the migration flow is logged out anyway.
    let mut first_headers = browser_headers.clone();
    if let Some(cookie_header) = cookie_header {
        first_headers.push(("cookie".into(), cookie_header.to_owned()));
    }
    let fetch = |method: &str, url: &str, headers, body| {
        fetch_text(transport, method, url, headers, body).map(Document::parse)
    };
    let mut document = fetch("GET", X_TRANSACTION_URL, first_headers, None)?;

    if let Some(redirect_url) = extract_migration_redirect_url(&document) {
        document = fetch("GET", &redirect_url, browser_headers.clone(), None)?;
    }

    if let Some(form) = extract_migration_form(&document.html)? {
        let action_url = resolve_url(X_TRANSACTION_URL, &form.action)?;
        let body = form.body.into_bytes();
        let mut headers = browser_headers;
        headers.push((
            "content-type".into(),
            "application/x-www-form-urlencoded".into(),
        ));
        if form.method.eq_ignore_ascii_case("GET") {
            let query = String::from_utf8(body).unwrap_or_default();
            let url = if query.is_empty() {
                action_url
            } else {
                format!("{action_url}?{query}")
            };
            document = fetch("GET", &url, headers, None)?;
        } else {
            document = fetch(&form.method, &action_url, headers, Some(body))?;
        }
    }

    Ok(document)
}

fn fetch_text(
    transport: &dyn HttpTransport,
    method: &str,
    url: &str,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
) -> anyhow::Result<String> {
    let response = transport.send(&HttpRequest {
        method: method.to_owned(),
        url: url.to_owned(),
        headers,
        body,
        timeout: Some(Duration::from_secs(20)),
    })?;
    if !response.is_success() {
        bail!("HTTP {} fetching {}", response.status, url);
    }
    Ok(response.text())
}

fn transaction_document_headers(user_agent: &str) -> Vec<(String, String)> {
    let chrome_version = chrome_version_from_user_agent(user_agent);
    vec![
        (
            "accept".into(),
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7"
                .into(),
        ),
        ("accept-language".into(), "en-US,en;q=0.9".into()),
        ("cache-control".into(), "no-cache".into()),
        ("pragma".into(), "no-cache".into()),
        ("priority".into(), "u=0, i".into()),
        (
            "sec-ch-ua".into(),
            format!(
                "\"Google Chrome\";v=\"{chrome_version}\", \"Not-A.Brand\";v=\"8\", \"Chromium\";v=\"{chrome_version}\""
            ),
        ),
        ("sec-ch-ua-mobile".into(), "?0".into()),
        ("sec-ch-ua-platform".into(), "\"macOS\"".into()),
        ("sec-fetch-dest".into(), "document".into()),
        ("sec-fetch-mode".into(), "navigate".into()),
        ("sec-fetch-site".into(), "none".into()),
        ("sec-fetch-user".into(), "?1".into()),
        ("upgrade-insecure-requests".into(), "1".into()),
        ("user-agent".into(), user_agent.to_owned()),
    ]
}

fn chrome_version_from_user_agent(user_agent: &str) -> String {
    CHROME_VERSION_RE
        .captures(user_agent)
        .and_then(|captures| captures.get(1).map(|value| value.as_str().to_owned()))
        .unwrap_or_else(|| "136".to_owned())
}

fn extract_ondemand_token(html: &str) -> anyhow::Result<String> {
    ONDEMAND_TOKEN_RE
        .captures(html)
        .and_then(|captures| captures.get(1))
        .map(|value| value.as_str().to_owned())
        .filter(|value| !value.is_empty())
        .or_else(|| extract_numeric_ondemand_token(html))
        .context(
            "Failed to locate ondemand token in x.com document (it is only served to signed-in sessions)",
        )
}

/// The webpack chunk map is now keyed by numeric chunk id: the chunk file name is
/// `({..., 59924:"ondemand.s"})[e] + "." + ({..., 59924:"<hash>"})[e] + "a.js"`.
fn extract_numeric_ondemand_token(html: &str) -> Option<String> {
    let captures = ONDEMAND_CHUNK_ID_RE.captures(html)?;
    let id = captures.get(1)?.as_str();
    let after_name = &html[captures.get(0)?.end()..];
    // The hash map follows the name map inside the same chunk-file expression.
    let expression = after_name
        .find("a.js")
        .map_or(after_name, |end| &after_name[..end]);
    let id = regex::escape(id);
    let hash_re = Regex::new(&format!(r#"(?-u)[{{,]\s*{id}\s*:\s*['"]([0-9a-f]+)['"]"#)).ok()?;
    hash_re
        .captures(expression)
        .and_then(|captures| captures.get(1))
        .map(|value| value.as_str().to_owned())
}

fn extract_indices(ondemand_js: &str) -> anyhow::Result<(usize, Vec<usize>)> {
    let indices = INDICES_RE
        .captures_iter(ondemand_js)
        .filter_map(|captures| captures.get(1))
        .filter_map(|value| value.as_str().parse::<usize>().ok())
        .collect::<Vec<_>>();
    if indices.len() < 2 {
        bail!("Could not extract transaction indices from ondemand bundle");
    }
    Ok((indices[0], indices[1..].to_vec()))
}

fn extract_site_verification_key_bytes(document: &Html) -> anyhow::Result<Vec<u8>> {
    let selector =
        Selector::parse(r#"meta[name="twitter-site-verification"]"#).expect("valid selector");
    let encoded = document
        .select(&selector)
        .next()
        .and_then(|element| element.value().attr("content"))
        .filter(|value| !value.is_empty())
        .context("Couldn't get twitter-site-verification key from x.com document")?;
    base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .context("Failed to decode twitter-site-verification key")
}

fn extract_frame_paths(document: &Html) -> anyhow::Result<Vec<String>> {
    let selector = Selector::parse(r#"[id^="loading-x-anim"]"#).expect("valid selector");
    let frames = document.select(&selector).collect::<Vec<_>>();
    if frames.len() < 4 {
        bail!("Expected loading-x animation frames in x.com document");
    }
    let mut paths = Vec::with_capacity(frames.len());
    for frame in frames {
        let first_child = frame
            .children()
            .filter_map(ElementRef::wrap)
            .next()
            .context("Missing first child in loading-x frame")?;
        let mut inner_children = first_child.children().filter_map(ElementRef::wrap);
        let _ = inner_children.next();
        let target_child = inner_children
            .next()
            .context("Missing target path child in loading-x frame")?;
        let d_attr = target_child
            .value()
            .attr("d")
            .context("Missing path data in loading-x frame")?;
        paths.push(d_attr.to_owned());
    }
    Ok(paths)
}

fn build_animation_key(
    key_bytes: &[u8],
    row_index: usize,
    key_byte_indices: &[usize],
    frame_paths: &[String],
) -> anyhow::Result<String> {
    if key_bytes.len() <= 5 {
        bail!("Verification key is too short");
    }
    let frame_index = key_bytes[5] as usize % 4;
    let target_frame = frame_paths
        .get(frame_index)
        .context("Missing selected loading-x animation frame")?;
    let rows = parse_path_rows(target_frame);
    let selected_row_index = key_bytes
        .get(row_index)
        .copied()
        .context("Missing row selection byte in verification key")?
        as usize
        % 16;
    let row = rows
        .get(selected_row_index)
        .context("Missing selected animation row")?;
    if row.len() < 11 {
        bail!("Animation row is too short");
    }

    let mut frame_time = 1u64;
    for index in key_byte_indices {
        let value = key_bytes
            .get(*index)
            .copied()
            .with_context(|| format!("Missing key byte index {}", index))?;
        frame_time = frame_time.saturating_mul((value % 16) as u64);
    }
    frame_time = ((frame_time as f64 / 10.0).round() as u64) * 10;
    let target_time = frame_time as f64 / TOTAL_TIME;
    animate_row(row, target_time)
}

fn parse_path_rows(path: &str) -> Vec<Vec<u16>> {
    path.get(9..)
        .unwrap_or_default()
        .split('C')
        .map(|segment| {
            let cleaned = segment
                .chars()
                .map(|ch| if ch.is_ascii_digit() { ch } else { ' ' })
                .collect::<String>();
            cleaned
                .split_whitespace()
                .filter_map(|value| value.parse::<u16>().ok())
                .collect::<Vec<_>>()
        })
        .collect()
}

fn animate_row(row: &[u16], target_time: f64) -> anyhow::Result<String> {
    let from_color = row[0..3]
        .iter()
        .copied()
        .map(|value| value as f64)
        .chain(std::iter::once(1.0))
        .collect::<Vec<_>>();
    let to_color = row[3..6]
        .iter()
        .copied()
        .map(|value| value as f64)
        .chain(std::iter::once(1.0))
        .collect::<Vec<_>>();
    let to_rotation = solve(row[6], 60.0, 360.0, true);
    let curves = row[7..]
        .iter()
        .enumerate()
        .map(|(index, value)| solve(*value, odd_value(index), 1.0, false))
        .collect::<Vec<_>>();
    if curves.len() < 4 {
        bail!("Animation row does not contain cubic bezier curves");
    }

    let cubic = Cubic::new(curves);
    let interpolated = cubic.get_value(target_time);
    let color = interpolate(&from_color, &to_color, interpolated)
        .into_iter()
        .map(|value| value.max(0.0))
        .collect::<Vec<_>>();
    let matrix = convert_rotation_to_matrix(interpolate(&[0.0], &[to_rotation], interpolated)[0]);

    let mut parts = color
        .iter()
        .take(3)
        .map(|value| format!("{:x}", value.round() as i64))
        .collect::<Vec<_>>();
    for value in matrix {
        let mut rounded = (value * 100.0).round() / 100.0;
        if rounded < 0.0 {
            rounded = -rounded;
        }
        let hex = float_to_hex(rounded);
        if hex.starts_with('.') {
            parts.push(format!("0{}", hex.to_lowercase()));
        } else if hex.is_empty() {
            parts.push("0".to_owned());
        } else {
            parts.push(hex.to_lowercase());
        }
    }
    parts.push("0".into());
    parts.push("0".into());
    Ok(parts.join("").replace(['.', '-'], ""))
}

fn solve(value: u16, min_val: f64, max_val: f64, rounding: bool) -> f64 {
    let result = (value as f64 * (max_val - min_val)) / 255.0 + min_val;
    if rounding {
        result.floor()
    } else {
        (result * 100.0).round() / 100.0
    }
}

fn odd_value(index: usize) -> f64 {
    if index % 2 == 1 { -1.0 } else { 0.0 }
}

fn interpolate(from_list: &[f64], to_list: &[f64], factor: f64) -> Vec<f64> {
    from_list
        .iter()
        .zip(to_list.iter())
        .map(|(from, to)| from * (1.0 - factor) + to * factor)
        .collect()
}

fn convert_rotation_to_matrix(rotation: f64) -> [f64; 4] {
    let radians = rotation * std::f64::consts::PI / 180.0;
    [radians.cos(), -radians.sin(), radians.sin(), radians.cos()]
}

fn float_to_hex(mut value: f64) -> String {
    let mut result = Vec::new();
    let mut quotient = value.floor();
    let mut fraction = value - quotient;

    while quotient > 0.0 {
        let next_quotient = (value / 16.0).floor();
        let remainder = (value - next_quotient * 16.0).floor() as u8;
        result.insert(0, hex_digit(remainder));
        value = next_quotient;
        quotient = value.floor();
    }

    if fraction == 0.0 {
        return result.into_iter().collect();
    }

    result.push('.');
    while fraction > 0.0 {
        fraction *= 16.0;
        let integer = fraction.floor() as u8;
        fraction -= integer as f64;
        result.push(hex_digit(integer));
    }
    result.into_iter().collect()
}

fn hex_digit(value: u8) -> char {
    match value {
        0..=9 => (b'0' + value) as char,
        10..=15 => (b'A' + (value - 10)) as char,
        _ => '0',
    }
}

#[derive(Debug)]
struct Cubic {
    curves: Vec<f64>,
}

impl Cubic {
    fn new(curves: Vec<f64>) -> Self {
        Self { curves }
    }

    fn get_value(&self, time: f64) -> f64 {
        let mut start = 0.0;
        let mut mid = 0.0;
        let mut end = 1.0;

        if time <= 0.0 {
            let start_gradient = if self.curves[0] > 0.0 {
                self.curves[1] / self.curves[0]
            } else if self.curves[1] == 0.0 && self.curves[2] > 0.0 {
                self.curves[3] / self.curves[2]
            } else {
                0.0
            };
            return start_gradient * time;
        }

        if time >= 1.0 {
            let end_gradient = if self.curves[2] < 1.0 {
                (self.curves[3] - 1.0) / (self.curves[2] - 1.0)
            } else if self.curves[2] == 1.0 && self.curves[0] < 1.0 {
                (self.curves[1] - 1.0) / (self.curves[0] - 1.0)
            } else {
                0.0
            };
            return 1.0 + end_gradient * (time - 1.0);
        }

        while start < end {
            mid = (start + end) / 2.0;
            let estimate = cubic_calculate(self.curves[0], self.curves[2], mid);
            if (time - estimate).abs() < 0.00001 {
                return cubic_calculate(self.curves[1], self.curves[3], mid);
            }
            if estimate < time {
                start = mid;
            } else {
                end = mid;
            }
        }
        cubic_calculate(self.curves[1], self.curves[3], mid)
    }
}

fn cubic_calculate(a: f64, b: f64, m: f64) -> f64 {
    3.0 * a * (1.0 - m) * (1.0 - m) * m + 3.0 * b * (1.0 - m) * m * m + m * m * m
}

#[derive(Debug)]
struct MigrationForm {
    action: String,
    method: String,
    body: String,
}

fn extract_migration_redirect_url(document: &Document) -> Option<String> {
    let selector = Selector::parse(r#"meta[http-equiv="refresh"]"#).ok()?;
    let meta_content = document
        .html
        .select(&selector)
        .next()
        .and_then(|element| element.value().attr("content"))
        .unwrap_or_default();
    MIGRATION_REDIRECT_RE
        .captures(meta_content)
        .or_else(|| MIGRATION_REDIRECT_RE.captures(&document.source))
        .and_then(|captures| captures.get(0).map(|value| value.as_str().to_owned()))
}

fn extract_migration_form(document: &Html) -> anyhow::Result<Option<MigrationForm>> {
    let form_selector =
        Selector::parse(r#"form[name="f"], form[action="https://x.com/x/migrate"]"#)
            .expect("valid selector");
    let input_selector = Selector::parse("input").expect("valid selector");
    let Some(form) = document.select(&form_selector).next() else {
        return Ok(None);
    };
    let action = form
        .value()
        .attr("action")
        .unwrap_or("https://x.com/x/migrate")
        .to_owned();
    let method = form.value().attr("method").unwrap_or("POST").to_owned();
    let mut serializer = Serializer::new(String::new());
    for input in form.select(&input_selector) {
        if let (Some(name), Some(value)) = (input.value().attr("name"), input.value().attr("value"))
        {
            serializer.append_pair(name, value);
        }
    }
    Ok(Some(MigrationForm {
        action,
        method,
        body: serializer.finish(),
    }))
}

fn resolve_url(base: &str, url: &str) -> anyhow::Result<String> {
    if Url::parse(url).is_ok() {
        return Ok(url.to_owned());
    }
    Ok(Url::parse(base)?.join(url)?.to_string())
}

fn current_transaction_time() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs().saturating_sub(TRANSACTION_EPOCH_SECONDS) as u32)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use base64::Engine;

    use super::{
        RuntimeTransactionIdStore, TransactionState, animate_row, extract_indices,
        extract_ondemand_token, parse_path_rows,
    };
    use crate::transport::{HttpRequest, HttpResponse, HttpTransport};

    /// Serves an x.com document without the ondemand chunk and records the requests.
    #[derive(Default)]
    struct RecordingTransport {
        calls: AtomicUsize,
        cookies: Mutex<Vec<Option<String>>>,
    }

    impl HttpTransport for RecordingTransport {
        fn send(&self, request: &HttpRequest) -> anyhow::Result<HttpResponse> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let cookie = request
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("cookie"))
                .map(|(_, value)| value.clone());
            self.cookies.lock().expect("cookies").push(cookie);
            Ok(HttpResponse {
                status: 200,
                body: b"<html><body>no ondemand here</body></html>".to_vec(),
                ..HttpResponse::default()
            })
        }
    }

    fn temp_store(dir: &tempfile::TempDir) -> RuntimeTransactionIdStore {
        RuntimeTransactionIdStore {
            ttl: Duration::from_secs(60),
            cache_path: dir.path().join("transaction-id.json"),
            cached: Mutex::new(None),
            failed_at: Mutex::new(None),
        }
    }

    #[test]
    fn extracts_ondemand_token_from_numeric_chunk_map() {
        let html = r#"t.u=e=>(({346:"bundle.NotABot",59924:"ondemand.s"})[e]||e)+"."+({59862:"eabd1559",59924:"81a348d6aed80cad"})[e]+"a.js",t.miniCssF=e=>({59924:"0000000000000000"})[e]"#;
        assert_eq!(
            extract_ondemand_token(html).expect("token"),
            "81a348d6aed80cad"
        );
    }

    #[test]
    fn extracts_ondemand_token_for_an_exponent_notation_chunk_id() {
        // Chunk id 99000 is minified to `99e3`; `9e3` must not match its hash by suffix.
        let html = r#"t.u=e=>(({9e3:"loader.SignupModule",99e3:"ondemand.s"})[e]||e)+"."+({9e3:"1111111111111111",99e3:"81a348d6aed80cad"})[e]+"a.js""#;
        assert_eq!(
            extract_ondemand_token(html).expect("token"),
            "81a348d6aed80cad"
        );
    }

    #[test]
    fn missing_ondemand_chunk_is_an_error() {
        assert!(extract_ondemand_token(r#"({346:"bundle.NotABot"})"#).is_err());
    }

    type Responder = Box<dyn Fn(&HttpRequest) -> (u32, String) + Send + Sync>;

    /// Answers each request from `respond` (status, body) and records method, url and cookie.
    struct ScriptedTransport {
        respond: Responder,
        seen: Mutex<Vec<(String, String, Option<String>)>>,
    }

    impl ScriptedTransport {
        fn new(respond: impl Fn(&HttpRequest) -> (u32, String) + Send + Sync + 'static) -> Self {
            Self {
                respond: Box::new(respond),
                seen: Mutex::new(Vec::new()),
            }
        }

        fn seen(&self) -> Vec<(String, String, Option<String>)> {
            self.seen.lock().expect("seen").clone()
        }
    }

    impl HttpTransport for ScriptedTransport {
        fn send(&self, request: &HttpRequest) -> anyhow::Result<HttpResponse> {
            let cookie = request
                .headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("cookie"))
                .map(|(_, value)| value.clone());
            self.seen.lock().expect("seen").push((
                request.method.clone(),
                request.url.clone(),
                cookie,
            ));
            let (status, body) = (self.respond)(request);
            Ok(HttpResponse {
                status,
                body: body.into_bytes(),
                ..HttpResponse::default()
            })
        }
    }

    const SESSION: &str = "auth_token=SECRET; ct0=CSRF";

    fn bootstrap(transport: &ScriptedTransport, cookie: Option<&str>) -> anyhow::Error {
        let dir = tempfile::tempdir().expect("temp dir");
        temp_store(&dir)
            .generate_with_cookies(
                transport,
                "Mozilla/5.0 Chrome/141.0.0.0",
                cookie,
                "GET",
                "https://x.com/i/api/graphql/abc/HomeTimeline",
            )
            .expect_err("the documents lack the ondemand chunk")
    }

    #[test]
    fn signed_in_document_without_the_chunk_is_not_refetched_logged_out() {
        let transport = ScriptedTransport::new(|_| (200, "<html>no ondemand here</html>".into()));

        let error = bootstrap(&transport, Some(SESSION));

        assert!(format!("{error:#}").contains("ondemand token"));
        assert_eq!(
            transport.seen(),
            vec![("GET".into(), "https://x.com".into(), Some(SESSION.into()))]
        );
    }

    #[test]
    fn signed_in_fetch_failure_falls_back_logged_out() {
        let transport = ScriptedTransport::new(|request| {
            if request
                .headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("cookie"))
            {
                (503, String::new())
            } else {
                (200, "<html>no ondemand here</html>".into())
            }
        });

        let error = bootstrap(&transport, Some(SESSION));

        assert!(format!("{error:#}").contains("ondemand token"));
        let cookies = transport
            .seen()
            .into_iter()
            .map(|(_, _, cookie)| cookie)
            .collect::<Vec<_>>();
        assert_eq!(cookies, vec![Some(SESSION.to_owned()), None]);
    }

    #[test]
    fn session_cookie_never_reaches_a_page_supplied_url() {
        // The signed-in document points at a plaintext migration URL, whose page has a form
        // whose action only looks like x.com to a WHATWG URL parser.
        let transport = ScriptedTransport::new(|request| match request.url.as_str() {
            "https://x.com" => (
                200,
                r#"<meta http-equiv="refresh" content="0; url = http://x.com/x/migrate?tok=abc">"#
                    .into(),
            ),
            "http://x.com/x/migrate?tok=abc" => (
                200,
                r#"<form name="f" method="POST" action="https://x.com\@127.0.0.1:9/x/migrate">
                    <input name="tok" value="abc"></form>"#
                    .into(),
            ),
            _ => (200, "<html>no ondemand here</html>".into()),
        });

        bootstrap(&transport, Some(SESSION));

        let seen = transport.seen();
        assert_eq!(seen.len(), 3, "{seen:?}");
        assert_eq!(seen[0].2.as_deref(), Some(SESSION));
        assert!(
            seen[1..].iter().all(|(_, _, cookie)| cookie.is_none()),
            "{seen:?}"
        );
    }

    /// An x.com document that names the `ondemand.s` script with hash `token`.
    fn document(token: &str) -> String {
        let key = base64::engine::general_purpose::STANDARD.encode([1, 2, 3, 4, 5, 6, 7, 8]);
        let row = "C40,80,120,10,20,30,200,64,128,192,255";
        let frames = (0..4)
            .map(|index| {
                format!(
                    r#"<svg id="loading-x-anim-{index}"><g><path d=""/><path d="M0,0,0,0 {}"/></g></svg>"#,
                    row.repeat(17)
                )
            })
            .collect::<String>();
        format!(
            r#"<html><head><meta name="twitter-site-verification" content="{key}"></head>
            <body>{frames}<script>({{"ondemand.s":"{token}"}})</script></body></html>"#
        )
    }

    #[test]
    fn an_expired_snapshot_only_refetches_the_script_if_its_hash_changed() {
        let dir = tempfile::tempdir().expect("temp dir");
        let requests_for = |token: &'static str| {
            let transport = ScriptedTransport::new(move |request| match request.url.as_str() {
                "https://x.com" => (200, document(token)),
                _ => (200, "(a[2], 16), (b[3], 16), (c[4], 16)".into()),
            });
            // A lifetime of zero makes every snapshot an expired one.
            let store = RuntimeTransactionIdStore {
                ttl: Duration::ZERO,
                ..temp_store(&dir)
            };
            std::thread::sleep(Duration::from_millis(2));
            store
                .generate(&transport, "Mozilla/5.0", "GET", "https://x.com/i/api/x")
                .expect("transaction id");
            transport
                .seen()
                .into_iter()
                .map(|(_, url, _)| url)
                .collect::<Vec<_>>()
        };

        let script = |token: &str| {
            format!("https://abs.twimg.com/responsive-web/client-web/ondemand.s.{token}a.js")
        };
        assert_eq!(requests_for("aaa"), ["https://x.com".into(), script("aaa")]);
        assert_eq!(requests_for("aaa"), ["https://x.com"]);
        assert_eq!(requests_for("bbb"), ["https://x.com".into(), script("bbb")]);
    }

    #[test]
    fn a_snapshot_written_by_an_older_version_is_still_used() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = temp_store(&dir);
        let now = super::current_unix_ms();
        std::fs::write(
            &store.cache_path,
            format!(
                r#"{{"fetched_at_ms":{now},"ttl_ms":60000,"state":{{"key_bytes":[1,2],"animation_key":"a"}}}}"#
            ),
        )
        .expect("snapshot");
        let transport = RecordingTransport::default();
        store
            .generate(&transport, "Mozilla/5.0", "GET", "https://x.com/i/api/x")
            .expect("transaction id");
        assert_eq!(transport.calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn a_damaged_snapshot_is_fetched_again() {
        let dir = tempfile::tempdir().expect("temp dir");
        for damaged in ["", r#"{"fetched_at_ms":17"#] {
            let store = temp_store(&dir);
            std::fs::write(&store.cache_path, damaged).expect("snapshot");
            let transport = ScriptedTransport::new(|request| match request.url.as_str() {
                "https://x.com" => (200, document("aaa")),
                _ => (200, "(a[2], 16), (b[3], 16), (c[4], 16)".into()),
            });
            store
                .generate(&transport, "Mozilla/5.0", "GET", "https://x.com/i/api/x")
                .expect("transaction id");
            assert_eq!(transport.seen().len(), 2);
        }
    }

    #[test]
    fn failed_bootstrap_backs_off_instead_of_refetching() {
        let dir = tempfile::tempdir().expect("temp dir");
        let store = temp_store(&dir);
        let transport = RecordingTransport::default();
        for _ in 0..3 {
            let _ = store.generate(&transport, "Mozilla/5.0", "GET", "https://x.com/i/api/x");
        }
        assert_eq!(transport.calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn extracts_ondemand_token_from_homepage_html() {
        let html = r#"<script>window.__SCRIPTS__={"ondemand.s":"abc123"}</script>"#;
        assert_eq!(extract_ondemand_token(html).expect("token"), "abc123");
    }

    #[test]
    fn extracts_indices_from_ondemand_bundle() {
        let js = r#"return (a[5], 16), (b[2], 16), (c[7], 16), (d[9], 16);"#;
        let (row_index, indices) = extract_indices(js).expect("indices");
        assert_eq!(row_index, 5);
        assert_eq!(indices, vec![2, 7, 9]);
    }

    #[test]
    fn parses_svg_path_rows() {
        let rows = parse_path_rows("12345678912,34,56,78,90,12C13,14,15,16,17,18");
        assert_eq!(rows[0], vec![12, 34, 56, 78, 90, 12]);
        assert_eq!(rows[1], vec![13, 14, 15, 16, 17, 18]);
    }

    #[test]
    fn generates_deterministic_transaction_id() {
        let state = TransactionState {
            key_bytes: vec![1, 2, 3, 4, 5, 6, 7, 8],
            animation_key: "abcdef1234".into(),
        };
        let value = state.generate("GET", "/i/api/test", 123456, 42);
        assert_eq!(value, "KisoKS4vLC0iasgrKumXZGaA9atwL902kEAn7Zgp");
    }

    #[test]
    fn animation_key_matches_js_port_vector() {
        let row = vec![40, 80, 120, 10, 20, 30, 200, 64, 128, 192, 255];
        let key = animate_row(&row, 0.5).expect("animation");
        assert_eq!(
            key,
            "19324b0d70a3d70a3d70808a3d70a3d70a408a3d70a3d70a40d70a3d70a3d70800"
        );
    }
}
