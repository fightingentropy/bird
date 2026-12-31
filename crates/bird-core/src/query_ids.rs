use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::features::{features_path, features_snapshot};
use crate::transport::{HttpRequest, HttpTransport};
use crate::types::QueryIdSnapshot;

#[cfg(all(bird_blood, test))]
mod checks;
#[cfg(bird_blood)]
mod linked;
#[cfg(any(not(bird_blood), test))]
mod portable;

#[cfg(bird_blood)]
use linked::{Catalog, age, build_cache, fetch_and_extract, reuse};
#[cfg(not(bird_blood))]
use portable::{Catalog, age, build_cache, fetch_and_extract, reuse};
#[cfg(test)]
use portable::{
    MAX_LAZY_ERRORS, OPERATION_NAME_RE, QUERY_ID_RE, chunk_hashes, discover_lazy_bookmark_bundles,
    discover_lazy_chunks, extract_operations, nearby_pairs, prioritize_lazy_chunks,
};

const DISCOVERY_PAGES: &[&str] = &[
    "https://x.com/?lang=en",
    "https://x.com/i/bookmarks",
    "https://x.com/explore",
    "https://x.com/notifications",
    "https://x.com/settings/profile",
];
/// Signed in, x.com still serves the web client whose bundles carry the query ids;
/// logged-out pages now serve a different client.
const SIGNED_IN_DISCOVERY_PAGE: &str = "https://x.com/home";
const DEFAULT_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// Timeout for a page or entry bundle request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Lazy chunks are small CDN files; a slower response means a stalled network.
const LAZY_CHUNK_TIMEOUT: Duration = Duration::from_secs(10);
/// Upper bound for one whole discovery, so a stalled network cannot hold the refresh
/// lock (and every caller waiting on it) for long.
const DISCOVERY_BUDGET: Duration = Duration::from_secs(60);
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Snapshot {
    fetched_at: String,
    ttl_ms: u64,
    ids: BTreeMap<String, String>,
    discovery: Discovery,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Discovery {
    pages: Vec<String>,
    bundles: Vec<String>,
}

// Both maps are BTreeMaps. Their bytewise key order is part of the
// cache writer's merge contract. The page and bundle lists retain order.
#[derive(Serialize)]
struct QueryUpdate {
    previous: BTreeMap<String, String>,
    discovered: BTreeMap<String, String>,
    pages: Vec<String>,
    entry: Vec<String>,
    lazy: Vec<String>,
}

pub fn default_cache_path() -> PathBuf {
    std::env::var("BIRD_QUERY_IDS_CACHE")
        .ok()
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".config/bird/query-ids-cache.json")
        })
}

// Each row's first key is its public fallback. The remaining keys are
// in wire order, and are used only for that operation's own retries.
type Profiles = BTreeMap<&'static str, Vec<&'static str>>;
static PROFILES: std::sync::LazyLock<Profiles> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!("query_ids/profiles.json"))
        .expect("built-in query ID profiles")
});

pub(super) fn defaults(operation: &str) -> &'static [&'static str] {
    PROFILES
        .get(operation)
        .map(Vec::as_slice)
        .unwrap_or_default()
}

pub fn fallback_query_ids() -> BTreeMap<String, String> {
    PROFILES
        .iter()
        .map(|(&name, ids)| (name.to_owned(), ids[0].to_owned()))
        .collect()
}

#[cfg(all(feature = "client", bird_blood))]
pub(super) use linked::ordered;
#[cfg(all(feature = "client", not(bird_blood)))]
pub(super) use portable::ordered;

pub struct RuntimeQueryIdStore {
    cache_path: PathBuf,
    ttl: Duration,
    cached: OnceLock<RwLock<Option<Snapshot>>>,
    last_attempt: Mutex<Option<RefreshAttempt>>,
}

/// What the last discovery looked for and found, so a repeat request it already covers
/// is answered without going back to the network.
struct RefreshAttempt {
    at: Instant,
    operations: BTreeSet<String>,
    signed_in: bool,
    /// Operations the discovery found.
    found: BTreeSet<String>,
    /// False when a required refresh stopped scanning before every expected operation was
    /// found, so the rest were not searched for.
    exhaustive: bool,
    /// Why it failed, if it did.
    error: Option<String>,
}

impl RefreshAttempt {
    fn new(operations: &[String], signed_in: bool) -> Self {
        Self {
            at: Instant::now(),
            operations: operations.iter().cloned().collect(),
            signed_in,
            found: BTreeSet::new(),
            exhaustive: true,
            error: None,
        }
    }

    /// Whether this earlier attempt answers a new request, so repeating the discovery
    /// would only repeat its outcome: the request asks for nothing the attempt did not
    /// search for, and does not ask for a signed-in discovery the attempt was not.
    fn answers(&self, request: &Self, required_operation: Option<&str>) -> bool {
        reuse(self, request, required_operation, self.at.elapsed())
    }
}

/// Time left for one discovery.
#[derive(Clone, Copy)]
struct Deadline(Instant);

impl Deadline {
    fn after(budget: Duration) -> Self {
        Self(Instant::now() + budget)
    }

    /// Timeout for the next request: `cap`, or what is left of the budget if that is
    /// less. `None` once the budget is spent.
    fn timeout(self, cap: Duration) -> Option<Duration> {
        let left = self.0.saturating_duration_since(Instant::now());
        (!left.is_zero()).then(|| left.min(cap))
    }
}

impl Default for RuntimeQueryIdStore {
    fn default() -> Self {
        Self::new(None, None)
    }
}

impl RuntimeQueryIdStore {
    pub fn new(cache_path: Option<PathBuf>, ttl: Option<Duration>) -> Self {
        Self {
            cache_path: cache_path.unwrap_or_else(default_cache_path),
            ttl: ttl.unwrap_or(DEFAULT_TTL),
            cached: OnceLock::new(),
            last_attempt: Mutex::new(None),
        }
    }

    pub fn get_query_id(&self, operation: &str) -> Option<String> {
        let cached_id = self
            .cached_snapshot()
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .and_then(|snapshot| snapshot.ids.get(operation).cloned());
        cached_id.or_else(|| defaults(operation).first().map(|&id| id.to_owned()))
    }

    pub fn snapshot(&self) -> QueryIdSnapshot {
        let features = features_snapshot();
        let features_path = features_path();
        if let Some(snapshot) = self.read_snapshot() {
            let freshness = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .and_then(|now| {
                    age(
                        &snapshot.fetched_at,
                        now.as_millis() as u64,
                        snapshot.ttl_ms,
                    )
                });
            QueryIdSnapshot {
                cached: true,
                cache_path: self.cache_path.clone(),
                fetched_at: Some(snapshot.fetched_at),
                is_fresh: Some(freshness.is_some_and(|(_, valid)| valid)),
                age_ms: freshness.map(|(elapsed, _)| elapsed),
                ids: snapshot.ids,
                discovery: serde_json::to_value(&snapshot.discovery).ok(),
                features_path,
                features,
            }
        } else {
            QueryIdSnapshot {
                cached: false,
                cache_path: self.cache_path.clone(),
                fetched_at: None,
                is_fresh: None,
                age_ms: None,
                ids: BTreeMap::new(),
                discovery: None,
                features_path,
                features,
            }
        }
    }

    pub fn refresh(
        &self,
        transport: &dyn HttpTransport,
        operations: &[String],
    ) -> anyhow::Result<QueryIdSnapshot> {
        self.refresh_inner(transport, operations, None, None)
    }

    /// Like [`refresh`](Self::refresh), discovering from the signed-in web client when
    /// `cookie_header` is given (logged-out pages no longer carry the query ids).
    pub fn refresh_with_cookies(
        &self,
        transport: &dyn HttpTransport,
        operations: &[String],
        cookie_header: Option<&str>,
    ) -> anyhow::Result<QueryIdSnapshot> {
        self.refresh_inner(transport, operations, None, cookie_header)
    }

    pub fn refresh_required(
        &self,
        transport: &dyn HttpTransport,
        operations: &[String],
        required_operation: &str,
    ) -> anyhow::Result<QueryIdSnapshot> {
        self.refresh_inner(transport, operations, Some(required_operation), None)
    }

    pub fn refresh_required_with_cookies(
        &self,
        transport: &dyn HttpTransport,
        operations: &[String],
        required_operation: &str,
        cookie_header: Option<&str>,
    ) -> anyhow::Result<QueryIdSnapshot> {
        self.refresh_inner(
            transport,
            operations,
            Some(required_operation),
            cookie_header,
        )
    }

    fn refresh_inner(
        &self,
        transport: &dyn HttpTransport,
        operations: &[String],
        required_operation: Option<&str>,
        cookie_header: Option<&str>,
    ) -> anyhow::Result<QueryIdSnapshot> {
        let mut attempt = RefreshAttempt::new(operations, cookie_header.is_some());
        // Held for the whole discovery: callers that queue behind it get its outcome.
        let mut last_attempt = self
            .last_attempt
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(previous) = last_attempt
            .as_ref()
            .filter(|previous| previous.answers(&attempt, required_operation))
        {
            return match &previous.error {
                Some(error) => Err(anyhow::anyhow!(
                    "{error} (query id discovery failed recently; not retrying yet)"
                )),
                None => Ok(self.snapshot()),
            };
        }
        let result = self.discover_and_store(
            transport,
            operations,
            required_operation,
            cookie_header,
            &mut attempt,
        );
        attempt.at = Instant::now();
        attempt.error = result.as_ref().err().map(|error| format!("{error:#}"));
        *last_attempt = Some(attempt);
        result
    }

    fn discover_and_store(
        &self,
        transport: &dyn HttpTransport,
        operations: &[String],
        required_operation: Option<&str>,
        cookie_header: Option<&str>,
        attempt: &mut RefreshAttempt,
    ) -> anyhow::Result<QueryIdSnapshot> {
        let deadline = Deadline::after(DISCOVERY_BUDGET);
        let bundles = discover_bundles(transport, cookie_header, deadline)?;
        let Extraction {
            ids: discovered,
            lazy_used,
            exhaustive,
        } = fetch_and_extract(
            transport,
            &bundles,
            operations,
            required_operation,
            deadline,
        )?;
        attempt.found = discovered.keys().cloned().collect();
        attempt.exhaustive = exhaustive;
        if discovered.is_empty() {
            anyhow::bail!("No GraphQL query IDs discovered; refusing to reuse a stale cache.");
        }
        if let Some(required_operation) = required_operation
            && !discovered.contains_key(required_operation)
        {
            anyhow::bail!(
                "Could not discover the current {required_operation} query; refusing to reuse a stale cache."
            );
        }
        let update = QueryUpdate {
            previous: self.read_snapshot().map(|s| s.ids).unwrap_or_default(),
            discovered,
            pages: bundles.pages,
            entry: bundles.entry,
            lazy: lazy_used,
        };
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let bytes = build_cache(update, now, self.ttl.as_millis() as u64)?;
        // Decode before publication. A bad cache must not overwrite a
        // previously valid file or poison in-memory lookups.
        let snapshot = serde_json::from_slice(&bytes)?;
        crate::fs_util::write_atomic(&self.cache_path, &bytes)?;
        *self
            .cached_snapshot()
            .write()
            .unwrap_or_else(|error| error.into_inner()) = Some(snapshot);
        Ok(self.snapshot())
    }

    fn cached_snapshot(&self) -> &RwLock<Option<Snapshot>> {
        self.cached
            .get_or_init(|| RwLock::new(self.read_snapshot()))
    }

    fn read_snapshot(&self) -> Option<Snapshot> {
        let raw = fs::read_to_string(&self.cache_path).ok()?;
        serde_json::from_str(&raw).ok()
    }
}

pub fn target_query_id_operations() -> Vec<String> {
    PROFILES.keys().map(|&name| name.to_owned()).collect()
}

/// Bundles to scan: `entry` (the page's scripts plus known lazy bookmark bundles) first,
/// then `lazy` (every other named chunk, most likely first) for operations still missing.
#[derive(Debug, Default)]
struct DiscoveredBundles {
    pages: Vec<String>,
    entry: Vec<String>,
    lazy: Vec<String>,
}

fn discover_bundles(
    transport: &dyn HttpTransport,
    cookie_header: Option<&str>,
    deadline: Deadline,
) -> anyhow::Result<DiscoveredBundles> {
    let mut pages = Vec::new();
    let mut catalog = Catalog::default();
    let mut absorb = |url: &str, body: String| {
        pages.push(url.to_owned());
        catalog.add(&body)
    };
    let signed_in = cookie_header
        .and_then(|_| {
            fetch_discovery_page(transport, SIGNED_IN_DISCOVERY_PAGE, cookie_header, deadline)
        })
        .map(|body| absorb(SIGNED_IN_DISCOVERY_PAGE, body))
        .transpose()?
        .unwrap_or(false);
    if !signed_in {
        for page in DISCOVERY_PAGES {
            if let Some(body) = fetch_discovery_page(transport, page, None, deadline)
                && !absorb(page, body)?
            {
                // A logged-out page that loads without any bundle is the new client,
                // which carries none; the other pages would only redirect to login.
                break;
            }
        }
    }
    let bundles = catalog.finish(pages)?;
    if bundles.entry.is_empty() && bundles.lazy.is_empty() {
        if cookie_header.is_none() {
            anyhow::bail!(
                "No client bundles discovered; x.com only serves them to a signed-in session, or its layout changed."
            );
        }
        anyhow::bail!("No client bundles discovered; x.com layout may have changed.");
    }
    Ok(bundles)
}

fn fetch_discovery_page(
    transport: &dyn HttpTransport,
    url: &str,
    cookie_header: Option<&str>,
    deadline: Deadline,
) -> Option<String> {
    let timeout = deadline.timeout(REQUEST_TIMEOUT)?;
    let mut headers = vec![
        ("User-Agent".into(), "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/129.0.0.0 Safari/537.36".into()),
        ("Accept".into(), "text/html,application/json;q=0.9,*/*;q=0.8".into()),
        ("Accept-Language".into(), "en-US,en;q=0.9".into()),
    ];
    if let Some(cookie_header) = cookie_header {
        headers.push(("Cookie".into(), cookie_header.to_owned()));
    }
    let response = transport
        .send(&HttpRequest {
            method: "GET".into(),
            url: url.to_owned(),
            headers,
            body: None,
            timeout: Some(timeout),
        })
        .ok()?;
    response.is_success().then(|| response.text())
}

/// What a scan of the bundles found.
struct Extraction {
    ids: BTreeMap<String, String>,
    /// Lazy chunks that contributed any of the ids.
    lazy_used: Vec<String>,
    /// False when a required refresh stopped before every expected operation was found.
    exhaustive: bool,
}

/// Requests for `urls`, ending early once the discovery's time is up.
fn script_requests(
    urls: &[String],
    deadline: Deadline,
    timeout: Duration,
) -> impl Iterator<Item = HttpRequest> {
    urls.iter().map_while(move |url| {
        Some(HttpRequest {
            method: "GET".into(),
            url: url.clone(),
            headers: vec![],
            body: None,
            timeout: Some(deadline.timeout(timeout)?),
        })
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    use std::time::Duration;

    use regex::Regex;

    use crate::transport::{HttpRequest, HttpResponse, HttpTransport};

    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::{
        Deadline, DiscoveredBundles, Discovery, MAX_LAZY_ERRORS, OPERATION_NAME_RE, QUERY_ID_RE,
        RuntimeQueryIdStore, SIGNED_IN_DISCOVERY_PAGE, Snapshot, chunk_hashes,
        discover_lazy_bookmark_bundles, discover_lazy_chunks, extract_operations,
        fetch_and_extract, nearby_pairs, prioritize_lazy_chunks,
    };

    /// Logged out, x.com serves the new client (no bundles); signed in, the web client
    /// with a main bundle and a lazily loaded list chunk.
    #[derive(Default)]
    struct SignedInTransport {
        anonymous_pages: AtomicUsize,
        requests: AtomicUsize,
    }

    impl HttpTransport for SignedInTransport {
        fn send(&self, request: &HttpRequest) -> anyhow::Result<HttpResponse> {
            self.requests.fetch_add(1, Ordering::SeqCst);
            let signed_in = request.headers.iter().any(|(name, value)| {
                name.eq_ignore_ascii_case("cookie") && value.contains("auth_token")
            });
            let body = if request.url.ends_with("/main.abcdef01.js") {
                br#"e.exports={queryId:"home-id",operationName:"HomeTimeline"}"#.to_vec()
            } else if request
                .url
                .ends_with("/shared~bundle.UserLists.1234567a.js")
            {
                br#"e.exports={queryId:"lists-id",operationName:"ListOwnerships"}"#.to_vec()
            } else if request.url.ends_with(".js") {
                Vec::new()
            } else if request.url == SIGNED_IN_DISCOVERY_PAGE && signed_in {
                br#"
                    <script src="https://abs.twimg.com/responsive-web/client-web/main.abcdef01.js"></script>
                    <script>t.u=e=>(({101:"bundle.Grok",202:"shared~bundle.UserLists"})[e]||e)
                        +"."+({101:"7654321",202:"1234567"})[e]+"a.js"</script>
                "#
                .to_vec()
            } else {
                self.anonymous_pages.fetch_add(1, Ordering::SeqCst);
                br#"<script type="module" src="https://abs.twimg.com/x-web/x-web/entry-client-logged-out.js"></script>"#
                    .to_vec()
            };
            Ok(HttpResponse {
                status: 200,
                body,
                ..HttpResponse::default()
            })
        }
    }

    #[test]
    fn discovers_from_the_signed_in_page_and_lazy_chunks() {
        let temp = tempfile::tempdir().expect("temp directory");
        let store = RuntimeQueryIdStore::new(
            Some(temp.path().join("query-ids.json")),
            Some(Duration::from_secs(60)),
        );
        let transport = SignedInTransport::default();
        let snapshot = store
            .refresh_with_cookies(
                &transport,
                &["HomeTimeline".to_owned(), "ListOwnerships".to_owned()],
                Some("auth_token=a; ct0=b"),
            )
            .expect("refresh");

        assert_eq!(
            snapshot.ids.get("HomeTimeline").map(String::as_str),
            Some("home-id")
        );
        assert_eq!(
            snapshot.ids.get("ListOwnerships").map(String::as_str),
            Some("lists-id")
        );
        assert_eq!(transport.anonymous_pages.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn repeated_plain_refreshes_reuse_the_last_result() {
        let temp = tempfile::tempdir().expect("temp directory");
        let store = RuntimeQueryIdStore::new(
            Some(temp.path().join("query-ids.json")),
            Some(Duration::from_secs(60)),
        );
        let transport = SignedInTransport::default();
        let operations = ["HomeTimeline".to_owned()];
        store
            .refresh_with_cookies(&transport, &operations, Some("auth_token=a; ct0=b"))
            .expect("first refresh");
        let after_first = transport.requests.load(Ordering::SeqCst);
        store
            .refresh_with_cookies(&transport, &operations, Some("auth_token=a; ct0=b"))
            .expect("second refresh");
        assert_eq!(transport.requests.load(Ordering::SeqCst), after_first);
    }

    #[test]
    fn lists_every_named_chunk_and_ranks_likely_ones_first() {
        let html = r#"<script src="https://abs.twimg.com/responsive-web/client-web/main.abcdef01.js"></script>
            t.u=e=>(({1:"bundle.Grok",2:"shared~bundle.UserLists",3:"shared~bundle.AudioSpace",4:"i18n/en"})[e]||e)
            +"."+({1:"aaaaaaa",2:"bbbbbbb",3:"ccccccc",4:"ddddddd"})[e]+"a.js""#;
        let urls = prioritize_lazy_chunks(discover_lazy_chunks(html));
        let names = urls
            .iter()
            .map(|url| url.rsplit('/').next().unwrap_or_default())
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            vec![
                "shared~bundle.UserLists.bbbbbbba.js",
                "shared~bundle.AudioSpace.ccccccca.js",
                "bundle.Grok.aaaaaaaa.js",
            ]
        );
    }

    const COOKIE: Option<&str> = Some("auth_token=a; ct0=b");

    /// A signed-in page listing `chunks` lazily loaded chunks, `shared~bundle.Chunk000`
    /// onwards. `main.abcdef01.js` carries HomeTimeline; `bodies` gives other files' source.
    struct ChunkTransport {
        chunks: usize,
        bodies: BTreeMap<&'static str, &'static str>,
        chunk_errors: bool,
        requests: Mutex<Vec<String>>,
    }

    impl ChunkTransport {
        fn new(chunks: usize, bodies: &[(&'static str, &'static str)]) -> Self {
            Self {
                chunks,
                bodies: bodies.iter().copied().collect(),
                chunk_errors: false,
                requests: Mutex::new(Vec::new()),
            }
        }

        fn chunk_requests(&self) -> usize {
            self.requests
                .lock()
                .expect("requests")
                .iter()
                .filter(|url| url.contains("shared~bundle.Chunk"))
                .count()
        }
    }

    impl HttpTransport for ChunkTransport {
        fn send(&self, request: &HttpRequest) -> anyhow::Result<HttpResponse> {
            self.requests
                .lock()
                .expect("requests")
                .push(request.url.clone());
            if self.chunk_errors && request.url.contains("shared~bundle.Chunk") {
                anyhow::bail!("connection timed out");
            }
            let body = if request.url == SIGNED_IN_DISCOVERY_PAGE {
                let names = (0..self.chunks)
                    .map(|index| format!(r#"{}:"shared~bundle.Chunk{index:03}""#, 1000 + index))
                    .collect::<Vec<_>>()
                    .join(",");
                let hashes = (0..self.chunks)
                    .map(|index| format!(r#"{}:"{index:07x}""#, 1000 + index))
                    .collect::<Vec<_>>()
                    .join(",");
                format!(
                    r#"<script src="https://abs.twimg.com/responsive-web/client-web/main.abcdef01.js"></script>
                    <script>t.u=e=>(({{{names}}})[e]||e)+"."+({{{hashes}}})[e]+"a.js"</script>"#
                )
                .into_bytes()
            } else if request.url.ends_with("/main.abcdef01.js") {
                br#"e.exports={queryId:"home-id",operationName:"HomeTimeline"}"#.to_vec()
            } else {
                self.bodies
                    .iter()
                    .find(|(suffix, _)| request.url.contains(*suffix))
                    .map(|(_, body)| body.as_bytes().to_vec())
                    .unwrap_or_default()
            };
            Ok(HttpResponse {
                status: 200,
                body,
                ..HttpResponse::default()
            })
        }
    }

    const LISTS_BODY: &str = r#"e.exports={queryId:"lists-id",operationName:"ListOwnerships"}"#;

    fn temp_store(temp: &tempfile::TempDir) -> RuntimeQueryIdStore {
        RuntimeQueryIdStore::new(
            Some(temp.path().join("query-ids.json")),
            Some(Duration::from_secs(60)),
        )
    }

    fn names(operations: &[&str]) -> Vec<String> {
        operations.iter().map(|name| (*name).to_owned()).collect()
    }

    #[test]
    fn lazy_scan_stops_once_the_expected_operations_are_found() {
        let temp = tempfile::tempdir().expect("temp directory");
        let transport = ChunkTransport::new(40, &[("Chunk003", LISTS_BODY)]);
        // AboutAccountQuery is retired: its absence must not keep the scan going.
        let snapshot = temp_store(&temp)
            .refresh_with_cookies(
                &transport,
                &names(&["HomeTimeline", "ListOwnerships", "AboutAccountQuery"]),
                COOKIE,
            )
            .expect("refresh");

        assert_eq!(snapshot.ids.len(), 2);
        assert_eq!(transport.chunk_requests(), 4);
    }

    #[test]
    fn required_refresh_skips_the_lazy_scan_when_the_entry_bundles_have_it() {
        let temp = tempfile::tempdir().expect("temp directory");
        let store = temp_store(&temp);
        let transport = ChunkTransport::new(40, &[("Chunk003", LISTS_BODY)]);
        let operations = names(&["HomeTimeline", "ListOwnerships"]);

        store
            .refresh_required_with_cookies(&transport, &operations, "HomeTimeline", COOKIE)
            .expect("required refresh");
        assert_eq!(transport.chunk_requests(), 0);

        // It did not search for the rest, so a plain refresh is not answered by it ...
        let snapshot = store
            .refresh_with_cookies(&transport, &operations, COOKIE)
            .expect("plain refresh");
        assert_eq!(transport.chunk_requests(), 4);
        assert!(snapshot.ids.contains_key("ListOwnerships"));

        // ... while a repeat of the required refresh is.
        let requests = transport.requests.lock().expect("requests").len();
        store
            .refresh_required_with_cookies(&transport, &operations, "HomeTimeline", COOKIE)
            .expect("repeat required refresh");
        assert_eq!(transport.requests.lock().expect("requests").len(), requests);
    }

    #[test]
    fn required_refresh_scans_lazy_chunks_only_until_it_finds_the_operation() {
        let temp = tempfile::tempdir().expect("temp directory");
        let transport = ChunkTransport::new(40, &[("Chunk002", LISTS_BODY)]);
        let snapshot = temp_store(&temp)
            .refresh_required_with_cookies(
                &transport,
                &names(&["HomeTimeline", "ListOwnerships", "Likes"]),
                "ListOwnerships",
                COOKIE,
            )
            .expect("required refresh");

        assert!(snapshot.ids.contains_key("ListOwnerships"));
        assert_eq!(transport.chunk_requests(), 3);
    }

    #[test]
    fn repeat_refresh_for_other_operations_is_not_answered_from_the_cooldown() {
        let temp = tempfile::tempdir().expect("temp directory");
        let store = temp_store(&temp);
        let transport = ChunkTransport::new(5, &[("Chunk001", LISTS_BODY)]);

        store
            .refresh_with_cookies(&transport, &names(&["HomeTimeline"]), COOKIE)
            .expect("first refresh");
        let snapshot = store
            .refresh_with_cookies(&transport, &names(&["ListOwnerships"]), COOKIE)
            .expect("second refresh");

        assert!(snapshot.ids.contains_key("ListOwnerships"));
    }

    #[test]
    fn signed_in_refresh_is_not_answered_by_a_logged_out_one() {
        let temp = tempfile::tempdir().expect("temp directory");
        let store = temp_store(&temp);
        let transport = SignedInTransport::default();
        let operations = names(&["HomeTimeline"]);

        let error = store
            .refresh_with_cookies(&transport, &operations, None)
            .expect_err("the logged-out client carries no bundles");
        assert!(error.to_string().contains("signed-in session"));
        // Logged out, the first page without bundles ends the search.
        assert_eq!(transport.requests.load(Ordering::SeqCst), 1);

        store
            .refresh_with_cookies(&transport, &operations, COOKIE)
            .expect("signed-in refresh");
    }

    #[test]
    fn failed_refresh_is_not_repeated_right_away() {
        let temp = tempfile::tempdir().expect("temp directory");
        let store = temp_store(&temp);
        let transport = ChunkTransport::new(0, &[]);
        let operations = names(&["Likes"]);

        let first = store
            .refresh_with_cookies(&transport, &operations, COOKIE)
            .expect_err("nothing to discover");
        assert!(
            first
                .to_string()
                .contains("No GraphQL query IDs discovered")
        );
        let requests = transport.requests.lock().expect("requests").len();

        let second = store
            .refresh_with_cookies(&transport, &operations, COOKIE)
            .expect_err("failure is remembered");
        assert!(
            second
                .to_string()
                .contains("No GraphQL query IDs discovered")
        );
        assert!(second.to_string().contains("not retrying yet"));
        assert_eq!(transport.requests.lock().expect("requests").len(), requests);

        // Other operations may still be found, so they are not turned away.
        store
            .refresh_with_cookies(&transport, &names(&["HomeTimeline"]), COOKIE)
            .expect("a different request runs");
    }

    #[test]
    fn lazy_scan_gives_up_when_the_network_stops_answering() {
        let temp = tempfile::tempdir().expect("temp directory");
        let mut transport = ChunkTransport::new(100, &[]);
        transport.chunk_errors = true;

        let snapshot = temp_store(&temp)
            .refresh_with_cookies(
                &transport,
                &names(&["HomeTimeline", "ListOwnerships"]),
                COOKIE,
            )
            .expect("the entry bundle still yields HomeTimeline");

        assert!(snapshot.ids.contains_key("HomeTimeline"));
        assert_eq!(transport.chunk_requests(), MAX_LAZY_ERRORS);
    }

    /// Fails every request for the first entry bundle and serves HomeTimeline from the second.
    struct FlakyEntryTransport;

    impl HttpTransport for FlakyEntryTransport {
        fn send(&self, request: &HttpRequest) -> anyhow::Result<HttpResponse> {
            if request.url.ends_with("/flaky.00000001.js") {
                anyhow::bail!("connection reset");
            }
            Ok(HttpResponse {
                status: 200,
                body: br#"e.exports={queryId:"home-id",operationName:"HomeTimeline"}"#.to_vec(),
                ..HttpResponse::default()
            })
        }
    }

    #[test]
    fn a_failing_entry_bundle_does_not_abort_discovery() {
        let base = "https://abs.twimg.com/responsive-web/client-web";
        let bundles = DiscoveredBundles {
            pages: Vec::new(),
            entry: vec![
                format!("{base}/flaky.00000001.js"),
                format!("{base}/main.abcdef01.js"),
            ],
            lazy: Vec::new(),
        };

        let extraction = fetch_and_extract(
            &FlakyEntryTransport,
            &bundles,
            &names(&["HomeTimeline"]),
            None,
            Deadline::after(Duration::from_secs(30)),
        )
        .expect("one failing entry bundle is tolerated");

        assert_eq!(
            extraction.ids.get("HomeTimeline").map(String::as_str),
            Some("home-id")
        );
    }

    #[test]
    fn discovery_makes_no_request_once_its_budget_is_spent() {
        let transport = ChunkTransport::new(5, &[]);
        let bundles = DiscoveredBundles {
            pages: Vec::new(),
            entry: vec!["https://abs.twimg.com/responsive-web/client-web/main.abcdef01.js".into()],
            lazy: vec![
                "https://abs.twimg.com/responsive-web/client-web/shared~bundle.Chunk000.0000000a.js"
                    .into(),
            ],
        };

        let extraction = fetch_and_extract(
            &transport,
            &bundles,
            &names(&["HomeTimeline"]),
            None,
            Deadline::after(Duration::ZERO),
        )
        .expect("extraction");

        assert!(extraction.ids.is_empty());
        assert!(transport.requests.lock().expect("requests").is_empty());
    }

    #[test]
    fn chunk_ids_in_exponent_notation_keep_their_own_hash() {
        // 9000 and 79000 are minified to `9e3` and `79e3`: both must not collapse into `3`.
        let html = r#"<script src="https://abs.twimg.com/responsive-web/client-web/main.abcdef01.js"></script>
            t.u=e=>(({9e3:"loader.SignupModule",79e3:"bundle.Grok",5:"bundle.Home"})[e]||e)
            +"."+({9e3:"aaaaaaaaaaaaaaaa",79e3:"bbbbbbbbbbbbbbbb",5:"ccccccc"})[e]+"a.js""#;

        assert_eq!(
            chunk_hashes(html),
            BTreeMap::from([
                ("9e3", "aaaaaaaaaaaaaaaa"),
                ("79e3", "bbbbbbbbbbbbbbbb"),
                ("5", "ccccccc")
            ])
        );
        let urls = discover_lazy_chunks(html);
        for expected in [
            "/loader.SignupModule.aaaaaaaaaaaaaaaaa.js",
            "/bundle.Grok.bbbbbbbbbbbbbbbba.js",
            "/bundle.Home.ccccccca.js",
        ] {
            assert!(urls.iter().any(|url| url.ends_with(expected)), "{urls:?}");
        }
    }

    struct QueryIdTransport;
    struct EmptyQueryIdTransport;
    struct UnrelatedQueryIdTransport;

    impl HttpTransport for QueryIdTransport {
        fn send(&self, request: &HttpRequest) -> anyhow::Result<HttpResponse> {
            let body = if request
                .url
                .ends_with("shared~bundle.BookmarkFolders~bundle.Bookmarks.e9764eba.js")
            {
                br#"e.exports={queryId:"new-bookmarks-id",operationName:"Bookmarks"}"#.to_vec()
            } else if request.url.ends_with(".js") {
                Vec::new()
            } else {
                br#"
                    <script src="https://abs.twimg.com/responsive-web/client-web/main.abcdef01.js"></script>
                    <script>
                    e.u=e=>({34778:"shared~bundle.BookmarkFolders~bundle.Bookmarks"})[e]
                        +"."+({34778:"e9764eb"})[e]+"a.js"
                    </script>
                "#
                .to_vec()
            };
            Ok(HttpResponse {
                status: 200,
                body,
                ..HttpResponse::default()
            })
        }
    }

    impl HttpTransport for EmptyQueryIdTransport {
        fn send(&self, request: &HttpRequest) -> anyhow::Result<HttpResponse> {
            let body = if request.url.ends_with(".js") {
                Vec::new()
            } else {
                br#"<script src="https://abs.twimg.com/responsive-web/client-web/main.abcdef01.js"></script>"#
                    .to_vec()
            };
            Ok(HttpResponse {
                status: 200,
                body,
                ..HttpResponse::default()
            })
        }
    }

    impl HttpTransport for UnrelatedQueryIdTransport {
        fn send(&self, request: &HttpRequest) -> anyhow::Result<HttpResponse> {
            let body = if request.url.ends_with(".js") {
                br#"e.exports={queryId:"create-tweet-id",operationName:"CreateTweet"}"#.to_vec()
            } else {
                br#"<script src="https://abs.twimg.com/responsive-web/client-web/main.abcdef01.js"></script>"#
                    .to_vec()
            };
            Ok(HttpResponse {
                status: 200,
                body,
                ..HttpResponse::default()
            })
        }
    }

    #[test]
    fn discovers_lazy_bookmark_bundle_from_chunk_manifest() {
        let html = r#"
            <script src="https://abs.twimg.com/responsive-web/client-web/main.abcdef01.js"></script>
            <script>
            e.u=e=>({34778:"shared~bundle.BookmarkFolders~bundle.Bookmarks"})[e]
                +"."+({34778:"e9764eb"})[e]+"a.js"
            </script>
        "#;

        assert_eq!(
            discover_lazy_bookmark_bundles(html),
            vec![
                "https://abs.twimg.com/responsive-web/client-web/shared~bundle.BookmarkFolders~bundle.Bookmarks.e9764eba.js"
                    .to_owned()
            ]
        );
    }

    #[test]
    fn extracts_query_ids_from_bundle_patterns() {
        let js = r#"
            e.exports={queryId:"abc123",operationName:"HomeTimeline"}
            const value = { operationName: "TweetDetail", queryId: "def456" };
        "#;

        let operations = extract_operations(js);

        assert!(operations.contains(&("HomeTimeline", "abc123")));
        assert!(operations.contains(&("TweetDetail", "def456")));
    }

    #[test]
    fn nearby_pairs_match_what_one_pattern_would() {
        let single = Regex::new(
            r#"operationName\s*[:=]\s*["']([^"']+)["'](.{0,4000}?)queryId\s*[:=]\s*["']([^"']+)["']"#,
        )
        .expect("regex");
        let gap = |characters: usize| "é".repeat(characters);
        let pieces = [
            r#"operationName:"A""#.to_owned(),
            r#"operationName = 'B'"#.to_owned(),
            r#"operationName:"operationName:'C'"#.to_owned(),
            r#"queryId:"1""#.to_owned(),
            r#"queryId = '2'"#.to_owned(),
            r#"queryId:"queryId:'3'"#.to_owned(),
            // The id starts inside what the name captures.
            r#"operationName:"queryId:'4'"#.to_owned(),
            "operationName:queryId:".to_owned(),
            "\"".to_owned(),
            "\n".to_owned(),
            ",".to_owned(),
            gap(1999),
            gap(2001),
            gap(4000),
            gap(4001),
        ];
        let mut seed = 1_usize;
        let mut matches = 0;
        for _ in 0..200 {
            let mut js = String::new();
            for _ in 0..8 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                js.push_str(&pieces[(seed >> 33) % pieces.len()]);
            }
            let expected = single
                .captures_iter(&js)
                .map(|found| {
                    let (_, [name, _, query_id]) = found.extract();
                    (name, query_id)
                })
                .collect::<Vec<_>>();
            matches += expected.len();
            assert_eq!(
                nearby_pairs(&js, &OPERATION_NAME_RE, &QUERY_ID_RE),
                expected
            );
        }
        assert!(matches > 50, "only {matches} matches");
    }

    #[test]
    fn refresh_replaces_the_in_memory_snapshot() {
        let temp = tempfile::tempdir().expect("temp directory");
        let cache_path = temp.path().join("query-ids.json");
        let snapshot = Snapshot {
            fetched_at: "2026-07-25T00:00:00.000Z".to_owned(),
            ttl_ms: 60_000,
            ids: BTreeMap::from([
                ("Bookmarks".to_owned(), "old-bookmarks-id".to_owned()),
                ("HomeTimeline".to_owned(), "keep-home-id".to_owned()),
            ]),
            discovery: Discovery {
                pages: Vec::new(),
                bundles: Vec::new(),
            },
        };
        fs::write(
            &cache_path,
            serde_json::to_string(&snapshot).expect("snapshot JSON"),
        )
        .expect("cache write");
        let store = RuntimeQueryIdStore::new(Some(cache_path), Some(Duration::from_secs(60)));

        assert_eq!(
            store.get_query_id("Bookmarks").as_deref(),
            Some("old-bookmarks-id")
        );
        store
            .refresh(&QueryIdTransport, &["Bookmarks".to_owned()])
            .expect("refresh");
        assert_eq!(
            store.get_query_id("Bookmarks").as_deref(),
            Some("new-bookmarks-id")
        );
        assert_eq!(
            store.get_query_id("HomeTimeline").as_deref(),
            Some("keep-home-id")
        );
    }

    #[test]
    fn refresh_rejects_an_empty_discovery() {
        let temp = tempfile::tempdir().expect("temp directory");
        let store = RuntimeQueryIdStore::new(
            Some(temp.path().join("query-ids.json")),
            Some(Duration::from_secs(60)),
        );

        let error = store
            .refresh(&EmptyQueryIdTransport, &["Bookmarks".to_owned()])
            .expect_err("empty discovery should fail");

        assert!(
            error
                .to_string()
                .contains("No GraphQL query IDs discovered")
        );
    }

    #[test]
    fn required_refresh_rejects_an_unrelated_discovery() {
        let temp = tempfile::tempdir().expect("temp directory");
        let store = RuntimeQueryIdStore::new(
            Some(temp.path().join("query-ids.json")),
            Some(Duration::from_secs(60)),
        );

        let error = store
            .refresh_required(
                &UnrelatedQueryIdTransport,
                &["Bookmarks".to_owned(), "CreateTweet".to_owned()],
                "Bookmarks",
            )
            .expect_err("required operation should be newly discovered");

        assert!(error.to_string().contains("current Bookmarks query"));
    }
}
