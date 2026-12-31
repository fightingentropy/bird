//! Portable media upload and independent multipart/polling reference.
use super::*;

#[cfg(not(bird_blood))]
impl TwitterClient {
    pub(super) fn upload_media_impl(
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
}

#[cfg(not(bird_blood))]
pub(super) fn media_category_for_mime(mime_type: &str) -> Option<&'static str> {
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

#[derive(Debug, Clone)]
pub(super) enum MultipartField {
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

pub(super) fn multipart_form_data(fields: &[MultipartField]) -> (Vec<u8>, String) {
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

#[cfg(not(bird_blood))]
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
#[cfg(not(bird_blood))]
const MEDIA_PROCESSING_MAX_WAIT: Duration = Duration::from_secs(300);

pub(super) fn poll_media_processing(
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
pub(super) struct MediaProcessingInfo {
    pub(super) state: String,
    pub(super) check_after_secs: u64,
    pub(super) error: Option<String>,
}

#[cfg(not(bird_blood))]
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
