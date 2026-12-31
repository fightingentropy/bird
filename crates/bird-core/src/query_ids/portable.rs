//! Original parser and discovery policy for portable builds and parity tests.
use super::*;
use regex::Regex;
use std::sync::LazyLock;

static BUNDLE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"https://abs\.twimg\.com/responsive-web/client-web(?:-legacy)?/[A-Za-z0-9.\-]+\.js")
        .expect("valid regex")
});
// Chunk ids are JS number literals, so 9000 is written `9e3`; match those whole.
static CHUNK_NAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(\d+(?:e\d+)?):"([^"]*bundle\.Bookmarks[^"]*)""#).expect("valid regex")
});
/// Every named webpack chunk (`12345:"shared~bundle.Foo~bundle.Bar"`), for lazy discovery.
static ANY_CHUNK_NAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(\d+(?:e\d+)?):"([A-Za-z0-9_.~/-]*(?:bundle|loader)\.[A-Za-z0-9_.~/-]+)""#)
        .expect("valid regex")
});
static CHUNK_HASH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(\d+(?:e\d+)?):"([a-f0-9]{7,})""#).expect("valid regex"));
static CHUNK_SUFFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\}\)\[e\]\+"([^"]*\.js)""#).expect("valid regex"));
static EXPORTED_ID_FIRST_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"e\.exports=\{queryId\s*:\s*["']([^"']+)["']\s*,\s*operationName\s*:\s*["']([^"']+)["']"#,
    )
    .expect("valid regex")
});
static EXPORTED_NAME_FIRST_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"e\.exports=\{operationName\s*:\s*["']([^"']+)["']\s*,\s*queryId\s*:\s*["']([^"']+)["']"#,
    )
    .expect("valid regex")
});
pub(super) static OPERATION_NAME_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"operationName\s*[:=]\s*["']([^"']+)["']"#).expect("valid regex")
});
pub(super) static QUERY_ID_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"queryId\s*[:=]\s*["']([^"']+)["']"#).expect("valid regex"));
/// How many characters may separate an operation name from its query id.
const MAX_PAIR_GAP: usize = 4000;

/// Lazily loaded chunks scanned at most per refresh, for operations the entry bundles lack.
const MAX_LAZY_CHUNKS: usize = 600;
/// The lazy scan gives up after this many chunk requests in a row fail to connect.
pub(super) const MAX_LAZY_ERRORS: usize = 3;
/// A successful refresh answers matching repeat requests for this long.
const REFRESH_COOLDOWN: Duration = Duration::from_secs(60);
/// A failed refresh answers matching repeat requests with the same error for this long.
const FAILURE_COOLDOWN: Duration = Duration::from_secs(30);
/// Operations X's current web client no longer ships. They are still recorded when a
/// scanned bundle happens to carry them, but the lazy chunk scan does not keep going on
/// their account.
const RETIRED_OPERATIONS: &[&str] = &["AboutAccountQuery", "CreateFriendship", "DestroyFriendship"];

pub(super) fn reuse(
    prior: &RefreshAttempt,
    request: &RefreshAttempt,
    required_operation: Option<&str>,
    age: Duration,
) -> bool {
    let window = if prior.error.is_some() {
        FAILURE_COOLDOWN
    } else {
        REFRESH_COOLDOWN
    };
    if age >= window || (request.signed_in && !prior.signed_in) {
        return false;
    }
    let covers = request.operations.is_subset(&prior.operations);
    match (required_operation, prior.error.is_some()) {
        (Some(operation), false) => prior.found.contains(operation),
        (Some(operation), true) => covers && !prior.found.contains(operation),
        (None, false) => covers && prior.exhaustive,
        (None, true) => covers && prior.found.is_empty(),
    }
}

#[derive(Default)]
pub(super) struct Catalog {
    entry: BTreeSet<String>,
    lazy: BTreeSet<String>,
}

impl Catalog {
    pub(super) fn add(&mut self, body: &str) -> anyhow::Result<bool> {
        for capture in BUNDLE_RE.find_iter(body) {
            self.entry.insert(capture.as_str().to_owned());
        }
        self.entry.extend(discover_lazy_bookmark_bundles(body));
        self.lazy.extend(discover_lazy_chunks(body));
        Ok(!self.entry.is_empty())
    }

    pub(super) fn finish(self, pages: Vec<String>) -> anyhow::Result<DiscoveredBundles> {
        Ok(DiscoveredBundles {
            pages,
            lazy: prioritize_lazy_chunks(self.lazy.difference(&self.entry).cloned().collect()),
            entry: self.entry.into_iter().collect(),
        })
    }
}

/// Every named chunk in the page's webpack chunk map, as a URL.
pub(super) fn discover_lazy_chunks(html: &str) -> Vec<String> {
    let Some(base_url) = BUNDLE_RE
        .find(html)
        .and_then(|url| url.as_str().rsplit_once('/').map(|(base, _)| base))
    else {
        return Vec::new();
    };
    let suffix = CHUNK_SUFFIX_RE
        .captures(html)
        .and_then(|capture| capture.get(1))
        .map_or("a.js", |value| value.as_str());
    let hashes = chunk_hashes(html);
    ANY_CHUNK_NAME_RE
        .captures_iter(html)
        .filter_map(|capture| {
            let name = capture.get(2)?.as_str();
            let hash = hashes.get(capture.get(1)?.as_str())?;
            Some(format!("{base_url}/{name}.{hash}{suffix}"))
        })
        .collect()
}

/// Chunk id to content hash, from the page's webpack hash map.
pub(super) fn chunk_hashes(html: &str) -> BTreeMap<&str, &str> {
    CHUNK_HASH_RE
        .captures_iter(html)
        .filter_map(|capture| Some((capture.get(1)?.as_str(), capture.get(2)?.as_str())))
        .collect()
}

/// Bookmark and list chunks first (where bird's lazily loaded operations live), then
/// shared chunks, then the rest.
pub(super) fn prioritize_lazy_chunks(mut urls: Vec<String>) -> Vec<String> {
    let rank = |url: &str| {
        let name = url.rsplit('/').next().unwrap_or(url);
        if name.contains("Bookmark") || name.contains("List") {
            0
        } else if name.starts_with("shared~") {
            1
        } else {
            2
        }
    };
    urls.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.cmp(b)));
    urls
}

pub(super) fn discover_lazy_bookmark_bundles(html: &str) -> Vec<String> {
    let Some(base_url) = BUNDLE_RE
        .find(html)
        .and_then(|url| url.as_str().rsplit_once('/').map(|(base, _)| base))
    else {
        return Vec::new();
    };
    let Some(suffix) = CHUNK_SUFFIX_RE
        .captures(html)
        .and_then(|capture| capture.get(1))
        .map(|value| value.as_str())
    else {
        return Vec::new();
    };
    let hashes = chunk_hashes(html);

    CHUNK_NAME_RE
        .captures_iter(html)
        .filter_map(|capture| {
            let chunk_id = capture.get(1)?.as_str();
            let name = capture.get(2)?.as_str();
            let hash = hashes.get(chunk_id)?;
            Some(format!("{base_url}/{name}.{hash}{suffix}"))
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

/// Scan the entry bundles, then lazy chunks until every expected operation is found, or,
/// for a required refresh, until the required one is. The lazy scan also stops when the
/// budget runs out or the network stops answering.
pub(super) fn fetch_and_extract(
    transport: &dyn HttpTransport,
    bundles: &DiscoveredBundles,
    operations: &[String],
    required_operation: Option<&str>,
    deadline: Deadline,
) -> anyhow::Result<Extraction> {
    let targets = operations.iter().cloned().collect::<BTreeSet<_>>();
    let expected = targets
        .iter()
        .filter(|operation| !RETIRED_OPERATIONS.contains(&operation.as_str()))
        .collect::<Vec<_>>();
    let mut discovered = BTreeMap::new();
    if !bundles.entry.is_empty() {
        let mut requests = script_requests(&bundles.entry, deadline, REQUEST_TIMEOUT);
        transport.send_each(&mut requests, &mut |_, response| {
            // One unreachable entry bundle must not lose what the others contain; if
            // nothing is found at all the caller reports that.
            if let Ok(response) = response
                && response.is_success()
            {
                extract_targets(&response.text(), &targets, &mut discovered);
            }
            if discovered.len() == targets.len() {
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        });
    }

    let mut lazy_used = Vec::new();
    let mut exhaustive = true;
    let mut connect_errors = 0;
    let lazy = &bundles.lazy[..bundles.lazy.len().min(MAX_LAZY_CHUNKS)];
    let mut chunks_left = lazy.len();
    let mut scan_is_over = |discovered: &BTreeMap<String, String>, chunks_left: usize| {
        if chunks_left == 0
            || expected
                .iter()
                .all(|operation| discovered.contains_key(*operation))
        {
            return true;
        }
        if required_operation.is_some_and(|operation| discovered.contains_key(operation)) {
            exhaustive = false;
            return true;
        }
        false
    };
    if !scan_is_over(&discovered, chunks_left) {
        let mut requests = script_requests(lazy, deadline, LAZY_CHUNK_TIMEOUT);
        transport.send_each(&mut requests, &mut |request, response| {
            chunks_left -= 1;
            match response {
                Ok(response) => {
                    connect_errors = 0;
                    if response.is_success()
                        && extract_targets(&response.text(), &targets, &mut discovered)
                    {
                        lazy_used.push(request.url.clone());
                    }
                }
                Err(_) => connect_errors += 1,
            }
            if connect_errors >= MAX_LAZY_ERRORS || scan_is_over(&discovered, chunks_left) {
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        });
    }
    Ok(Extraction {
        ids: discovered,
        lazy_used,
        exhaustive,
    })
}

/// Record target operations found in `js`; true if any were new.
pub(super) fn extract_targets(
    js: &str,
    targets: &BTreeSet<String>,
    discovered: &mut BTreeMap<String, String>,
) -> bool {
    let mut added = false;
    for (operation_name, query_id) in extract_operations(js) {
        if targets.contains(operation_name) && !discovered.contains_key(operation_name) {
            discovered.insert(operation_name.to_owned(), query_id.to_owned());
            added = true;
        }
    }
    added
}

pub(super) fn extract_operations(js: &str) -> Vec<(&str, &str)> {
    let exported = |pattern: &Regex| {
        pattern
            .captures_iter(js)
            .map(|found| found.extract().1.into())
            .collect::<Vec<(&str, &str)>>()
    };
    let swap = |(query_id, name)| (name, query_id);
    let mut operations = Vec::new();
    operations.extend(exported(&EXPORTED_ID_FIRST_RE).into_iter().map(swap));
    operations.extend(exported(&EXPORTED_NAME_FIRST_RE));
    operations.extend(nearby_pairs(js, &OPERATION_NAME_RE, &QUERY_ID_RE));
    operations.extend(
        nearby_pairs(js, &QUERY_ID_RE, &OPERATION_NAME_RE)
            .into_iter()
            .map(swap),
    );
    operations
}

/// The captures of every `first` followed on the same line by a `second`, with at most
/// `MAX_PAIR_GAP` characters between them. This finds what the single pattern
/// `first(.{0,4000}?)second` finds, but the regex crate turns that counted gap into
/// thousands of states.
pub(super) fn nearby_pairs<'a>(
    js: &'a str,
    first: &Regex,
    second: &Regex,
) -> Vec<(&'a str, &'a str)> {
    // The next match at or after `from`, with where it is and the value it captured.
    let next = |pattern: &Regex, from: usize| {
        let found = pattern.captures_at(js, from)?;
        Some((found.get(0)?.range(), found.extract::<1>().1[0]))
    };
    let mut pairs = Vec::new();
    let mut from = 0;
    let mut tail = next(second, 0);
    while let Some((head_at, head)) = next(first, from) {
        // Look for a new tail only once this one is behind, so a long script is read once.
        if tail.as_ref().is_some_and(|(at, _)| at.start < head_at.end) {
            tail = next(second, head_at.end);
        }
        let Some((tail_at, value)) = &tail else { break };
        let gap = &js[head_at.end..tail_at.start];
        if gap.len() <= MAX_PAIR_GAP * 4
            && gap.chars().count() <= MAX_PAIR_GAP
            && !gap.contains('\n')
        {
            pairs.push((head, *value));
            from = tail_at.end;
        } else {
            from = head_at.start + 1;
        }
    }
    pairs
}

#[cfg(any(feature = "client", all(test, bird_blood)))]
pub(crate) fn ordered<'a>(
    ids: impl Iterator<Item = &'a str> + Clone,
) -> anyhow::Result<Vec<String>> {
    let mut seen = BTreeSet::new();
    Ok(ids
        .filter(|id| !id.is_empty() && seen.insert(*id))
        .map(str::to_owned)
        .collect())
}

pub(super) fn build_cache(update: QueryUpdate, seconds: u64, ttl: u64) -> anyhow::Result<Vec<u8>> {
    let mut ids = update.previous;
    ids.extend(update.discovered);
    let snapshot = Snapshot {
        fetched_at: stamp(seconds)?,
        ttl_ms: ttl,
        ids,
        discovery: Discovery {
            pages: update.pages,
            bundles: update
                .entry
                .iter()
                .chain(&update.lazy)
                .map(|url| url.rsplit('/').next().unwrap_or(url.as_str()).to_owned())
                .collect(),
        },
    };
    let mut output = serde_json::to_vec_pretty(&snapshot)?;
    output.push(b'\n');
    Ok(output)
}

pub(super) fn stamp(seconds: u64) -> anyhow::Result<String> {
    let now = time_like::utc_components(seconds);
    Ok(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z",
        now.0, now.1, now.2, now.3, now.4, now.5
    ))
}
pub(super) fn age(value: &str, now: u64, ttl: u64) -> Option<(u64, bool)> {
    let fetched = time_like::parse_rfc3339_millis(value)?;
    let elapsed = now.saturating_sub(fetched);
    Some((elapsed, elapsed <= ttl))
}

mod time_like {
    pub fn parse_rfc3339_millis(value: &str) -> Option<u64> {
        let date_time = value.split('T').collect::<Vec<_>>();
        if date_time.len() != 2 {
            return None;
        }
        let date = date_time[0].split('-').collect::<Vec<_>>();
        let time = date_time[1]
            .trim_end_matches('Z')
            .split(':')
            .collect::<Vec<_>>();
        if date.len() != 3 || time.len() != 3 {
            return None;
        }
        let year = date[0].parse::<i32>().ok()?;
        let month = date[1].parse::<u32>().ok()?;
        let day = date[2].parse::<u32>().ok()?;
        let second_parts = time[2].split('.').collect::<Vec<_>>();
        let hour = time[0].parse::<u32>().ok()?;
        let minute = time[1].parse::<u32>().ok()?;
        let second = second_parts.first()?.parse::<u32>().ok()?;
        let days = days_since_unix_epoch(year, month, day)?;
        Some(((days * 24 + hour as u64) * 60 + minute as u64) * 60_000 + second as u64 * 1_000)
    }

    pub fn utc_components(mut seconds: u64) -> (u64, u64, u64, u64, u64, u64) {
        let second = seconds % 60;
        seconds /= 60;
        let minute = seconds % 60;
        seconds /= 60;
        let hour = seconds % 24;
        let days = seconds / 24;
        let (year, month, day) = civil_from_days(days as i64);
        (year as u64, month as u64, day as u64, hour, minute, second)
    }

    fn days_since_unix_epoch(year: i32, month: u32, day: u32) -> Option<u64> {
        let days = days_from_civil(year as i64, month as i64, day as i64);
        if days < 0 { None } else { Some(days as u64) }
    }

    fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
        let year = year - (month <= 2) as i64;
        let era = if year >= 0 { year } else { year - 399 } / 400;
        let year_of_era = year - era * 400;
        let month = month + if month > 2 { -3 } else { 9 };
        let day_of_year = (153 * month + 2) / 5 + day - 1;
        let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
        era * 146097 + day_of_era - 719468
    }

    fn civil_from_days(days: i64) -> (i64, i64, i64) {
        let days = days + 719468;
        let era = if days >= 0 { days } else { days - 146096 } / 146097;
        let day_of_era = days - era * 146097;
        let year_of_era =
            (day_of_era - day_of_era / 1460 + day_of_era / 36524 - day_of_era / 146096) / 365;
        let mut year = year_of_era + era * 400;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let month_piece = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * month_piece + 2) / 5 + 1;
        let month = month_piece + if month_piece < 10 { 3 } else { -9 };
        year += (month <= 2) as i64;
        (year, month, day)
    }
}
