//! Only checked flag maps survive a lookup. Keep one compact JSON array
//! for the profile compiler, without rebuilding a serde map per request.
use super::*;
use crate::blood::render;

unsafe extern "C" {
    fn bird_feature_source(raw: *const u8, n: usize, dst: *mut u8, cap: usize) -> u64;
    fn bird_features(
        name: *const u8,
        n: usize,
        input: *const u8,
        len: usize,
        output: *mut u8,
        cap: usize,
    ) -> u64;
}

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Settings {
    packet: Vec<u8>,
    // One range per input so punctuation inside a single untrusted source
    // cannot impersonate the boundary between two checked documents.
    ranges: [std::ops::Range<usize>; 2],
}

impl Settings {
    pub(super) fn matches(&self, raw: &Inputs) -> bool {
        self.ranges
            .iter()
            .zip(raw)
            .all(|(range, input)| match input {
                None => range.is_empty(),
                Some(s) => !range.is_empty() && self.packet[range.clone()] == *s.as_bytes(),
            })
    }
}

fn checked(raw: &str) -> Option<Vec<u8>> {
    let size = raw.len().saturating_add(32).min(65536);
    // SAFETY: raw and the output buffer are disjoint and live during
    // the call. No borrowed memory survives the export.
    render(size, |out| unsafe {
        bird_feature_source(raw.as_ptr(), raw.len(), out.as_mut_ptr(), out.len())
    })
}

pub(super) fn sources(file: Option<String>, env: Option<String>) -> Settings {
    let mut settings = Settings::default();
    let packet = &mut settings.packet;
    for (range, raw) in settings.ranges.iter_mut().zip([file, env]) {
        let Some(raw) = raw else { continue };
        let bytes = match checked(&raw) {
            Some(bytes) if bytes.len() == 1 => continue, // rejected schema
            Some(bytes) => bytes,
            None => {
                // serde can skip unknown fields carrying otherwise malformed
                // UTF-16 escapes. Preserve that behavior on a syntax error.
                let Ok(rules) = serde_json::from_str::<FeatureOverrides>(&raw) else {
                    continue;
                };
                serde_json::to_vec(&rules).expect("serializable feature settings")
            }
        };
        packet.push(if packet.is_empty() { b'[' } else { b',' });
        *range = packet.len()..packet.len() + bytes.len();
        packet.extend_from_slice(&bytes);
    }
    if !packet.is_empty() {
        packet.push(b']');
    }
    settings
}

pub(super) fn project(name: &str, inputs: &Settings) -> Option<Value> {
    let payload = &inputs.packet;
    // SAFETY: the immutable slices and the disjoint result buffer remain
    // live throughout this synchronous call. No handles escape.
    let bytes = render(4096, |out| unsafe {
        bird_features(
            name.as_ptr(),
            name.len(),
            payload.as_ptr(),
            payload.len(),
            out.as_mut_ptr(),
            out.len(),
        )
    })?;
    serde_json::from_slice(&bytes).ok()
}

pub(super) fn resolve_profile(name: &str, inputs: &Settings) -> Value {
    if let Some(value @ Value::Object(_)) = project(name, inputs) {
        return value;
    }
    // Recover from an emission trap using the checked settings.
    let rules: Vec<FeatureOverrides> = serde_json::from_slice(&inputs.packet).unwrap_or_default();
    portable::resolve_profile(name, &rules)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compare(file: Option<&str>, env: Option<&str>) {
        let settings = sources(file.map(str::to_owned), env.map(str::to_owned));
        let expected = [file, env]
            .into_iter()
            .flatten()
            .filter_map(|raw| serde_json::from_str::<FeatureOverrides>(raw).ok())
            .collect::<Vec<_>>();
        let actual: Vec<FeatureOverrides> = if settings.packet.is_empty() {
            Vec::new()
        } else {
            serde_json::from_slice(&settings.packet).unwrap()
        };
        assert_eq!(actual, expected, "{file:?} {env:?}");
    }

    #[test]
    fn independent_documents_match_serde_even_on_duplicate_fields_and_positional_maps() {
        let cases = [
            "",
            "[",
            "null",
            "[]",
            "[{}]",
            "[{},{}]",
            "[{},{},{}]",
            r#"[{"a":true},{"b":{"c":false}}]"#,
            r#"{"global":null}"#,
            r#"{"sets":{"x":[]}}"#,
            r#"{"global":{"a":1,"a":false}}"#,
            r#"{"sets":{"x":null,"x":{}}}"#,
            r#"{"global":{"a":true,"a":false}}"#,
            r#"{"sets":{"x":{"a":true},"x":{"b":false}}}"#,
            r#"{"global":{},"g\u006cobal":{"a":true}}"#,
            r#"{"sets":{},"sets":{"x":{}}}"#,
            r#"{"sets":{"💡":{"\u0000":true}}}"#,
            r#"{"global":{"\ud800":false}}"#,
            r#"{"global":{"a":true},"unused":"\ud800"}"#,
            r#"{"global":{"b":false},"x":{"nested":[true,2,{}]}}"#,
            r#"{"sets":{"a":{"f":true}},"global":{"g":false}}"#,
            r#"{"global":{"a":true},"sets":{"x":{"b":false}}}"#,
        ];
        for file in cases {
            compare(Some(file), None);
            for env in cases {
                compare(Some(file), Some(env));
            }
        }
    }

    #[test]
    fn cache_matches_only_whole_checked_sources() {
        let a = r#"{"global":{"x":true},"sets":{}}"#;
        let b = r#"{"global":{},"sets":{"x":{"y":false}}}"#;
        assert!(checked(a).is_some_and(|v| v.len() > 1));
        assert_eq!(checked(r#"{"sets":{},"sets":{}}"#).unwrap().len(), 1);
        let key = sources(Some(a.into()), Some(b.into()));
        assert!(key.matches(&[Some(a.into()), Some(b.into())]));
        assert!(!key.matches(&[Some(format!("{a},{b}")), None]));
        assert!(!key.matches(&[None, Some(format!("{a},{b}"))]));
        assert!(!key.matches(&[Some(b.into()), Some(a.into())]));
        let key = sources(
            Some(r#"{"global":{"x":true},"ignore":"secret"}"#.into()),
            None,
        );
        assert!(!std::str::from_utf8(&key.packet).unwrap().contains("secret"));
    }
}
