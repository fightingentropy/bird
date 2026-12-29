//! The media controller selects byte ranges, pacing and completion.
//! The host owns the file, multipart boundary, clock and HTTP calls.
use super::*;
use crate::parser::media_next;
use crate::transport::HttpResponse;

const INIT: u64 = 1;
const APPEND: u64 = 2;
const FINALIZE: u64 = 3;
const STATUS: u64 = 4;
const LABEL: u64 = 5;
const DONE: u64 = 6;
const FAILED: u64 = 7;
const TIMEOUT: u64 = 8;

unsafe extern "C" {
    fn bird_media_category(mime: *const u8, n: usize) -> u64;
    fn bird_media_segment(
        boundary: *const u8,
        n: usize,
        id: *const u8,
        m: usize,
        mime: *const u8,
        k: usize,
        index: usize,
        src: *const u8,
        size: usize,
        dst: *mut u8,
        cap: usize,
    ) -> usize;
    fn birdlogic_last_trap_code() -> i32;
}

pub(super) fn media_category_for_mime(mime: &str) -> Option<&'static str> {
    // SAFETY: the input bytes live through this synchronous call.
    match unsafe { bird_media_category(mime.as_ptr(), mime.len()) } {
        1 => Some("tweet_gif"),
        2 => Some("tweet_image"),
        3 => Some("tweet_video"),
        _ => None,
    }
}

fn segment(id: &str, mime: &str, index: usize, chunk: &[u8]) -> anyhow::Result<(Vec<u8>, String)> {
    let mut bytes = [0u8; 12];
    rand::rng().fill(&mut bytes);
    let boundary = format!("bird-{}", hex::encode(bytes));
    // All fixed headers and five boundary markers fit in 512 bytes.
    let mut body = vec![0; chunk.len() + id.len() + mime.len() + 512];
    // SAFETY: the destination is independent of all borrowed inputs.
    let n = unsafe {
        bird_media_segment(
            boundary.as_ptr(),
            boundary.len(),
            id.as_ptr(),
            id.len(),
            mime.as_ptr(),
            mime.len(),
            index,
            chunk.as_ptr(),
            chunk.len(),
            body.as_mut_ptr(),
            body.len(),
        )
    };
    anyhow::ensure!(
        unsafe { birdlogic_last_trap_code() } == 0 && (1..=body.len()).contains(&n),
        "Could not encode media segment"
    );
    body.truncate(n);
    Ok((body, boundary))
}

fn decode(response: HttpResponse, empty: bool) -> anyhow::Result<Value> {
    if !response.is_success() {
        anyhow::bail!(
            "HTTP {}: {}",
            response.status,
            truncate(&response.text(), 200)
        )
    }
    if empty {
        Ok(Value::Null)
    } else {
        response.json()
    }
}

impl TwitterClient {
    pub(super) fn upload_media_impl(
        &self,
        data: &[u8],
        mime: &str,
        category: &str,
        alt: Option<&str>,
    ) -> anyhow::Result<String> {
        let alt = alt.filter(|text| !text.is_empty() && mime.starts_with("image/"));
        let body = urlencoded_body(&[
            ("command", "INIT"),
            ("total_bytes", &data.len().to_string()),
            ("media_type", mime),
            ("media_category", category),
        ]);
        let init =
            self.send_request("POST", TWITTER_UPLOAD_URL, self.headers_form(), Some(body))?;
        let mut reply = decode(init, false)?;
        let mut frame = [0; 6];
        let mut phase = INIT;
        let mut id = String::new();
        loop {
            let (next, mut value) =
                media_next(&reply, phase, data.len(), alt.is_some(), &mut frame)?;
            if phase == INIT {
                id = value
                    .take()
                    .context("Media upload INIT did not return media_id")?;
            }
            phase = next;
            let response = match phase {
                APPEND => {
                    let chunk = data
                        .get(frame[0]..)
                        .and_then(|s| s.get(..frame[4]))
                        .context("Invalid media segment")?;
                    let (body, boundary) = segment(&id, mime, frame[1], chunk)?;
                    self.send_request(
                        "POST",
                        TWITTER_UPLOAD_URL,
                        self.headers_multipart(&boundary),
                        Some(body),
                    )?
                }
                FINALIZE => {
                    let body = urlencoded_body(&[("command", "FINALIZE"), ("media_id", &id)]);
                    self.send_request("POST", TWITTER_UPLOAD_URL, self.headers_form(), Some(body))?
                }
                STATUS => {
                    thread::sleep(Duration::from_secs(frame[3] as u64));
                    let query =
                        encode_params(&[("command", "STATUS".into()), ("media_id", id.clone())]);
                    self.send_request(
                        "GET",
                        &format!("{TWITTER_UPLOAD_URL}?{query}"),
                        self.base_headers(),
                        None,
                    )?
                }
                LABEL => {
                    let text = alt.context("Missing image description")?;
                    let body =
                        serde_json::to_vec(&json!({"media_id":id,"alt_text":{"text":text}}))?;
                    self.send_request(
                        "POST",
                        TWITTER_MEDIA_METADATA_URL,
                        self.headers_json(),
                        Some(body),
                    )?
                }
                DONE => return Ok(id),
                FAILED => {
                    anyhow::bail!("{}", value.as_deref().unwrap_or("Media processing failed"))
                }
                TIMEOUT => anyhow::bail!(
                    "Media processing did not finish within 300 seconds (last state: {})",
                    value.unwrap_or_default()
                ),
                _ => anyhow::bail!("Invalid media action"),
            };
            reply = decode(response, matches!(phase, APPEND | LABEL))?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_delay_cannot_overflow_the_remaining_budget() {
        let pending = |secs| json!({"processing_info":{"state":"pending","check_after_secs":secs}});
        let mut frame = [0; 6];
        let first = media_next(&pending(0), FINALIZE, 0, false, &mut frame).unwrap();
        assert_eq!(first.0, STATUS);
        assert_eq!(frame[3], 1);
        let last = media_next(&pending(u64::MAX), STATUS, 0, false, &mut frame).unwrap();
        assert_eq!(last, (TIMEOUT, Some("pending".into())));
        assert_eq!(frame[2], 1);
    }

    #[test]
    fn the_last_partial_segment_is_sent_before_metadata() {
        let mut frame = [0; 6];
        let init = json!({"media_id":u64::MAX});
        let size = 5 * 1024 * 1024 + 1;
        let (phase, id) = media_next(&init, INIT, size, true, &mut frame).unwrap();
        assert_eq!(phase, APPEND);
        assert_eq!(id, Some(u64::MAX.to_string()));
        assert_eq!(frame[4], size - 1);
        for (current, want) in [
            (APPEND, APPEND),
            (APPEND, FINALIZE),
            (FINALIZE, LABEL),
            (LABEL, DONE),
        ] {
            assert_eq!(
                media_next(&Value::Null, current, size, true, &mut frame)
                    .unwrap()
                    .0,
                want
            );
            if want == APPEND {
                assert_eq!((frame[0], frame[1], frame[4]), (size - 1, 1, 1));
            }
            assert_eq!(frame[5], 0);
        }
    }
}
