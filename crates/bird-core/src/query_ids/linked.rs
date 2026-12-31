//! The provider and query-ID store stay outside the Blood runtime. Each
//! export returns before the next request, even with pipelined transport.
use super::*;
use anyhow::{Context, ensure};
use std::{borrow::Cow, ffi::c_void};

unsafe extern "C" {
    fn bird_query_cache(
        raw: *const u8,
        len: usize,
        seconds: u64,
        ttl: u64,
        dst: *mut u8,
        cap: usize,
    ) -> u64;
    #[cfg(test)]
    fn bird_query_stamp(seconds: u64, out: *mut u8, n: usize) -> u64;
    fn bird_query_age(
        fetched: *const u8,
        n: usize,
        now: u64,
        ttl: u64,
        age: *mut u64,
        count: usize,
    ) -> u64;
    #[cfg(any(feature = "client", all(test, bird_blood)))]
    fn bird_query_order(ids: *const u8, n: usize, keep: *mut u8, len: usize) -> u64;
    fn birdlogic_last_trap_code() -> i32;
    fn bird_has_scripts(raw: *const u8, n: usize) -> u64;
    fn bird_catalog(out: *mut c_void, pages: *const u8, n: usize) -> u64;
    fn bird_discovery_step(
        event: u64,
        lazy: u64,
        required: u64,
        targets: *const u8,
        n: usize,
        raw: *const u8,
        m: usize,
        state: *mut u64,
        len: usize,
    ) -> u64;
    fn bird_refresh_reuse(
        age_ms: u64,
        failed: u64,
        scope_ok: u64,
        covers: u64,
        required: u64,
        found: u64,
        empty: u64,
        complete: u64,
    ) -> u64;
}

pub(super) fn reuse(
    prior: &RefreshAttempt,
    request: &RefreshAttempt,
    required: Option<&str>,
    age: Duration,
) -> bool {
    // A trapped reuse decision never validates an old result.
    unsafe {
        let answer = bird_refresh_reuse(
            age.as_millis().try_into().unwrap_or(u64::MAX),
            prior.error.is_some().into(),
            (!request.signed_in || prior.signed_in).into(),
            request.operations.is_subset(&prior.operations).into(),
            required.is_some().into(),
            required.is_some_and(|key| prior.found.contains(key)).into(),
            prior.found.is_empty().into(),
            prior.exhaustive.into(),
        );
        birdlogic_last_trap_code() == 0 && answer == 1
    }
}

fn frame(out: &mut Vec<u8>, s: &str) {
    out.extend_from_slice(&(s.len() as u64).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

#[derive(Default)]
pub(super) struct Catalog(Vec<u8>);

impl Catalog {
    pub(super) fn add(&mut self, body: &str) -> anyhow::Result<bool> {
        // The first usable script determines whether discovery needs to
        // continue on logged-out pages. An empty page has no base URL.
        if self.0.is_empty() {
            let result = unsafe { bird_has_scripts(body.as_ptr(), body.len()) };
            ensure!(
                unsafe { birdlogic_last_trap_code() } == 0 && matches!(result, 1 | 2),
                "Invalid manifest probe"
            );
            if result == 2 {
                return Ok(false);
            }
        }
        frame(&mut self.0, body);
        Ok(true)
    }

    pub(super) fn finish(self, pages: Vec<String>) -> anyhow::Result<DiscoveredBundles> {
        let mut result = DiscoveredBundles {
            pages,
            ..Default::default()
        };
        // SAFETY: only bird_catalog_append uses this output pointer. The
        // input and output are disjoint and live for the synchronous call.
        let status =
            unsafe { bird_catalog((&raw mut result).cast(), self.0.as_ptr(), self.0.len()) };
        ensure!(
            unsafe { birdlogic_last_trap_code() } == 0 && status == 1,
            "Could not read client manifests"
        );
        Ok(result)
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn bird_catalog_append(
    out: &mut DiscoveredBundles,
    lazy: u64,
    data: *const u8,
    len: usize,
) -> u64 {
    if data.is_null() || len == 0 || len > isize::MAX as usize || lazy > 1 {
        return 0;
    }
    // SAFETY: the linked writer provides a live UTF-8 string for this
    // callback. Copy it into the caller's owned list before returning.
    let bytes = unsafe { std::slice::from_raw_parts(data, len) };
    let Ok(url) = std::str::from_utf8(bytes) else {
        return 0;
    };
    if !url.starts_with("https://abs.twimg.com/responsive-web/client-web/")
        && !url.starts_with("https://abs.twimg.com/responsive-web/client-web-legacy/")
    {
        return 0;
    }
    let target = if lazy == 1 {
        &mut out.lazy
    } else {
        &mut out.entry
    };
    target.push(url.to_owned());
    1
}

// See discovery.blood. The host borrows the request keys and converts
// checked byte ranges into owned strings only for new matches.
const HEADER: usize = 6;
const OPEN: u64 = 0;
const ENTRY: u64 = 1;
const ENTER_LAZY: u64 = 2;
const ANSWER: u64 = 3;
const DISCONNECT: u64 = 4;

pub(super) fn fetch_and_extract(
    transport: &dyn HttpTransport,
    bundles: &DiscoveredBundles,
    operations: &[String],
    required_operation: Option<&str>,
    deadline: Deadline,
) -> anyhow::Result<Extraction> {
    let mut targets: Vec<&str> = operations.iter().map(String::as_str).collect();
    targets.sort_unstable();
    targets.dedup();
    let required = required_operation
        .and_then(|name| targets.binary_search(&name).ok())
        .unwrap_or(targets.len());
    let mut names = Vec::new();
    for name in &targets {
        frame(&mut names, name)
    }
    let mut state = vec![0u64; HEADER + 2 * targets.len()];
    let advance = |event, raw: &str, state: &mut [u64]| -> anyhow::Result<bool> {
        // SAFETY: each call borrows two immutable frames and the private
        // state of this discovery. No slice escapes the call.
        let action = unsafe {
            bird_discovery_step(
                event,
                bundles.lazy.len() as u64,
                required as u64,
                names.as_ptr(),
                names.len(),
                raw.as_ptr(),
                raw.len(),
                state.as_mut_ptr(),
                state.len(),
            )
        };
        ensure!(
            unsafe { birdlogic_last_trap_code() } == 0 && matches!(action, 1 | 2),
            "Invalid script discovery result"
        );
        Ok(action == 2)
    };
    advance(OPEN, "", &mut state)?;
    let lazy = bundles
        .lazy
        .get(..state[0] as usize)
        .context("Invalid lazy bundle count")?;
    let mut ids = BTreeMap::new();
    let mut lazy_used = Vec::new();

    for (urls, timeout, is_lazy) in [
        (bundles.entry.as_slice(), REQUEST_TIMEOUT, false),
        (lazy, LAZY_CHUNK_TIMEOUT, true),
    ] {
        if urls.is_empty() || (is_lazy && advance(ENTER_LAZY, "", &mut state)?) {
            continue;
        }
        let mut requests = script_requests(urls, deadline, timeout);
        let mut outcome = Ok(false);
        transport.send_each(&mut requests, &mut |request, response| {
            let event = if !is_lazy {
                ENTRY
            } else if response.is_ok() {
                ANSWER
            } else {
                DISCONNECT
            };
            let body = match &response {
                Ok(r) if r.is_success() => String::from_utf8_lossy(&r.body),
                _ => Cow::Borrowed(""),
            };
            outcome = advance(event, &body, &mut state).and_then(|stop| {
                if state[3] != 0 {
                    for (&name, pair) in targets.iter().zip(state[HEADER..].as_chunks_mut::<2>().0)
                    {
                        if pair[1] != 0 {
                            let id = body
                                .get(pair[0] as usize..pair[1] as usize)
                                .filter(|id| !id.is_empty())
                                .context("Invalid query id range")?;
                            ids.insert(name.to_owned(), id.to_owned());
                            pair[1] = 0;
                        }
                    }
                    if is_lazy {
                        lazy_used.push(request.url.clone())
                    }
                }
                Ok(stop)
            });
            if matches!(outcome, Ok(false)) {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break(())
            }
        });
        outcome?;
    }
    Ok(Extraction {
        ids,
        lazy_used,
        exhaustive: state[2] != 0,
    })
}

#[cfg(any(feature = "client", all(test, bird_blood)))]
pub(crate) fn ordered<'a>(
    ids: impl Iterator<Item = &'a str> + Clone,
) -> anyhow::Result<Vec<String>> {
    let mut packet = Vec::with_capacity(136);
    let mut count = 0;
    for id in ids.clone() {
        packet.extend_from_slice(id.as_bytes());
        packet.push(255);
        count += 1;
    }
    let end = packet.len();
    packet.resize(end + count, 0);
    let (source, keep) = packet.split_at_mut(end);
    // SAFETY: keep contains one slot per ID. The source and output are
    // disjoint and remain live until the synchronous operation returns.
    let status =
        unsafe { bird_query_order(source.as_ptr(), source.len(), keep.as_mut_ptr(), keep.len()) };
    ensure!(
        unsafe { birdlogic_last_trap_code() } == 0 && status == 1,
        "Invalid query ID plan"
    );
    Ok(ids
        .zip(keep.iter().copied())
        .filter(|(_, retain)| *retain == 1)
        .map(|(id, _)| id.to_owned())
        .collect())
}

pub(super) fn build_cache(update: QueryUpdate, seconds: u64, ttl: u64) -> anyhow::Result<Vec<u8>> {
    let request = serde_json::to_vec(&update)?;
    let capacity = request.len().saturating_add(1024).min(65536);
    // SAFETY: the request and output are disjoint, live for both calls
    // and never retained by the synchronous export.
    crate::blood::render(capacity, |out| unsafe {
        bird_query_cache(
            request.as_ptr(),
            request.len(),
            seconds,
            ttl,
            out.as_mut_ptr(),
            out.len(),
        )
    })
    .context("Could not construct the query ID cache")
}

#[cfg(test)]
pub(super) fn stamp(seconds: u64) -> anyhow::Result<String> {
    let mut out = [0u8; 48];
    // SAFETY: the runtime borrows out synchronously, and returns its length.
    let used = unsafe { bird_query_stamp(seconds, out.as_mut_ptr(), out.len()) } as usize;
    ensure!(
        unsafe { birdlogic_last_trap_code() } == 0 && (24..=out.len()).contains(&used),
        "Invalid snapshot timestamp"
    );
    Ok(std::str::from_utf8(&out[..used])?.to_owned())
}
pub(super) fn age(value: &str, now: u64, ttl: u64) -> Option<(u64, bool)> {
    let mut elapsed = 0u64;
    // SAFETY: the readonly input and the single result slot are disjoint.
    let code =
        unsafe { bird_query_age(value.as_ptr(), value.len(), now, ttl, &raw mut elapsed, 1) };
    (unsafe { birdlogic_last_trap_code() } == 0 && matches!(code, 1 | 2))
        .then_some((elapsed, code == 2))
}
