use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;

mod portable;

const TABLE: &[u8] = include_bytes!("feature_profiles.json");

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct FeatureOverrides {
    #[serde(default)]
    global: BTreeMap<String, bool>,
    #[serde(default)]
    sets: BTreeMap<String, BTreeMap<String, bool>>,
}

pub fn features_path() -> PathBuf {
    std::env::var("BIRD_FEATURES_CACHE")
        .ok()
        .or_else(|| std::env::var("BIRD_FEATURES_PATH").ok())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join(".config/bird/features.json")
        })
}

pub fn features_snapshot() -> Value {
    load("snapshot")
}

pub fn refresh_features_cache() -> anyhow::Result<(PathBuf, serde_json::Value)> {
    let path = features_path();
    let payload = features_snapshot();
    crate::fs_util::write_atomic(
        &path,
        format!("{}\n", serde_json::to_string_pretty(&payload)?).as_bytes(),
    )?;
    Ok((path, payload))
}

// Cache a single validated configuration. Read both sources on every call
// so replacing a file at the same path or editing its contents takes effect.
// No paths, raw configuration files or unrelated environment values are kept.
#[derive(Default)]
struct Resolved {
    sources: Vec<FeatureOverrides>,
    profiles: BTreeMap<&'static str, Value>,
    reads: BTreeMap<&'static str, Arc<ReadProfile>>,
}

impl Resolved {
    fn validate(&mut self, sources: Vec<FeatureOverrides>) {
        if self.sources != sources {
            self.reads.clear();
            self.profiles.clear();
            self.sources = sources;
        }
    }
    fn resolve(&mut self, name: &'static str, sources: Vec<FeatureOverrides>) -> Value {
        self.validate(sources);
        self.profiles
            .entry(name)
            .or_insert_with(|| resolve_profile(name, &self.sources))
            .clone()
    }
}

fn sources(file: Option<String>, env: Option<String>) -> Vec<FeatureOverrides> {
    [file, env]
        .into_iter()
        .flatten()
        .filter_map(|raw| serde_json::from_str(&raw).ok())
        .collect()
}

fn inputs() -> Vec<FeatureOverrides> {
    sources(
        fs::read_to_string(features_path()).ok(),
        std::env::var("BIRD_FEATURES_JSON").ok(),
    )
}
static CACHE: LazyLock<Mutex<Resolved>> = LazyLock::new(Default::default);
fn load(name: &'static str) -> Value {
    let input = inputs();
    CACHE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .resolve(name, input)
}

// A read often uses the same flags across many pages. Cache only immutable
// configuration bytes. Variables, user data and IDs never enter this cache.
pub(crate) struct ReadProfile {
    pub json: String,
    suffix: String,
}
impl ReadProfile {
    fn new(name: &str, sources: &[FeatureOverrides]) -> Self {
        let json = resolve_profile(name, sources).to_string();
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        form.append_pair("features", &json);
        if name == "detailRequest" {
            let mut fields = build_article_field_toggles();
            fields["withArticleRichContentState"] = Value::Bool(true);
            form.append_pair("fieldToggles", &fields.to_string());
        } else if name == "userTweets" {
            form.append_pair("fieldToggles", r#"{"withArticlePlainText":false}"#);
        }
        Self {
            json,
            suffix: form.finish(),
        }
    }
    pub fn params(&self, variables: &str) -> String {
        let out = String::with_capacity(self.suffix.len() + variables.len() + 144);
        let mut form = url::form_urlencoded::Serializer::new(out);
        form.append_pair("variables", variables);
        let mut out = form.finish();
        out.push('&');
        out.push_str(&self.suffix);
        out
    }
    pub fn search_body(&self, id: &str) -> anyhow::Result<Vec<u8>> {
        let key = serde_json::to_string(id)?;
        Ok(format!(r#"{{"features":{},"queryId":{key}}}"#, self.json).into_bytes())
    }
}
impl Resolved {
    fn read(&mut self, name: &'static str, sources: Vec<FeatureOverrides>) -> Arc<ReadProfile> {
        self.validate(sources);
        self.reads
            .entry(name)
            .or_insert_with(|| Arc::new(ReadProfile::new(name, &self.sources)))
            .clone()
    }
}
pub(crate) fn read_profile(name: &'static str) -> Arc<ReadProfile> {
    let input = inputs();
    CACHE
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .read(name, input)
}

#[cfg(all(not(bird_dune), test))]
use portable::project;

#[cfg(bird_dune)]
fn project(name: &str, inputs: &[FeatureOverrides]) -> Option<Value> {
    unsafe extern "C" {
        fn bird_features(
            name: *const u8,
            n: usize,
            input: *const u8,
            len: usize,
            output: *mut u8,
            cap: usize,
        ) -> u64;
        fn birdlogic_last_trap_code() -> i32;
    }
    let payload = serde_json::to_vec(inputs).ok()?;
    let mut bytes = vec![0u8; 4096];
    for _ in 0..2 {
        // SAFETY: the two immutable slices and the disjoint result buffer
        // remain live throughout this synchronous call. No handles escape.
        let (size, trap) = unsafe {
            let n = bird_features(
                name.as_ptr(),
                name.len(),
                payload.as_ptr(),
                payload.len(),
                bytes.as_mut_ptr(),
                bytes.len(),
            );
            (n as usize, birdlogic_last_trap_code())
        };
        if trap != 0 || size == 0 {
            return None;
        }
        if size <= bytes.len() {
            return serde_json::from_slice(&bytes[..size]).ok();
        }
        bytes.try_reserve_exact(size - bytes.len()).ok()?;
        bytes.resize(size, 0);
    }
    None
}

// A trap or invalid output must never discard a user's overrides or
// abort the CLI. Rebuild the same profile from the checked-in table.
fn resolve_profile(name: &str, inputs: &[FeatureOverrides]) -> Value {
    #[cfg(bird_dune)]
    if let Some(value @ Value::Object(_)) = project(name, inputs) {
        return value;
    }
    portable::project(name, inputs).expect("known profile in the embedded table")
}

pub fn build_article_field_toggles() -> Value {
    static FIELDS: LazyLock<Value> = LazyLock::new(|| resolve_profile("fields", &[]));
    FIELDS.clone()
}
pub fn build_home_timeline_features() -> Value {
    load("homeTimeline")
}
pub fn build_bookmarks_features() -> Value {
    load("bookmarks")
}
pub fn build_likes_features() -> Value {
    load("likes")
}
pub fn build_lists_features() -> Value {
    load("lists")
}
pub fn build_following_features() -> Value {
    load("following")
}
pub fn build_explore_features() -> Value {
    load("explore")
}
pub fn build_search_features() -> Value {
    load("search")
}
pub fn build_tweet_create_features() -> Value {
    load("tweetCreate")
}
pub fn build_article_features() -> Value {
    load("article")
}
pub fn build_tweet_detail_features() -> Value {
    load("tweetDetail")
}
pub fn build_user_tweets_features() -> Value {
    load("userTweets")
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    #[test]
    fn encoded_parameters_follow_edits_and_cannot_overwrite_opaque_values() {
        let mut cache = Resolved::default();
        let mut last = None;
        let id = "\"} & + \0 🌍";
        let vars = serde_json::json!({"cursor":id}).to_string();
        for v in [true, false, true] {
            let file = serde_json::json!({"sets":{"tweetDetail":{"sample":v,"articles_preview_enabled":false}}});
            let config = sources(Some(file.to_string()), None);
            let read = cache.read("detailRequest", config.clone());
            assert!(Arc::ptr_eq(
                &read,
                &cache.read("detailRequest", config.clone())
            ));
            if let Some(previous) = last {
                assert!(!Arc::ptr_eq(&previous, &read));
            }
            let params = read.params(&vars);
            let pairs: BTreeMap<_, _> = url::form_urlencoded::parse(params.as_bytes()).collect();
            assert_eq!(pairs["variables"], vars);
            let features: Value = serde_json::from_str(&pairs["features"]).unwrap();
            assert_eq!(features["sample"], v);
            assert_eq!(features["articles_preview_enabled"], true);
            assert_eq!(
                cache.resolve("tweetDetail", config)["articles_preview_enabled"],
                false
            );
            let search: Value = serde_json::from_slice(&read.search_body(id).unwrap()).unwrap();
            assert_eq!(search["queryId"], id);
            assert_eq!(search["features"], features);
            last = Some(read);
        }
        assert!(
            !cache
                .read("detailRequest", Vec::new())
                .json
                .contains("sample")
        );
    }
    #[test]
    fn reloading_uses_contents_and_restores_defaults() {
        let mut cache = Resolved::default();
        let base = cache.resolve("likes", vec![]);
        for flag in ["true ", "false", "true "] {
            let raw = format!(r#"{{"sets":{{"search":{{"sample":{flag}}}}}}}"#);
            let current = cache.resolve("likes", sources(Some(raw), None));
            assert_eq!(current["sample"], flag.trim() == "true");
        }
        assert_eq!(
            cache.resolve("likes", sources(None, Some("{".into()))),
            base
        );
    }

    #[cfg(bird_dune)]
    #[test]
    fn compiled_and_portable_plans_match_in_parallel() {
        let profiles = [
            "fields",
            "snapshot",
            "homeTimeline",
            "likes",
            "bookmarks",
            "article",
            "tweetDetail",
            "detailRequest",
            "tweetCreate",
            "following",
            "lists",
            "search",
            "explore",
            "userTweets",
        ];
        std::thread::scope(|scope| {
            for worker in 0..4 {
                scope.spawn(move || {
                    for seed in 0..8 {
                        let mut sets = BTreeMap::new();
                        for name in profiles {
                            sets.insert(
                                name.to_owned(),
                                BTreeMap::from([
                                    ("post_ctas_fetch_enabled".to_owned(), seed & 1 != 0),
                                    ("interactive_text_enabled".to_owned(), seed & 2 != 0),
                                    (format!("flag{worker}"), seed & 4 != 0),
                                ]),
                            );
                        }
                        let inputs = [
                            FeatureOverrides {
                                global: BTreeMap::from([("global".into(), true)]),
                                sets,
                            },
                            FeatureOverrides {
                                global: BTreeMap::from([("global".into(), false)]),
                                ..Default::default()
                            },
                        ];
                        for name in profiles {
                            let real = project(name, &inputs);
                            assert!(real.is_some());
                            assert_eq!(
                                real,
                                portable::project(name, &inputs),
                                "worker {worker} {seed} {name}"
                            );
                        }
                    }
                });
            }
        });
    }

    #[test]
    fn bookmark_features_match_the_current_operation_shape() {
        let features = project("bookmarks", &[]).expect("valid bookmark profile");
        let features = features.as_object().expect("bookmark features");

        assert_eq!(features.len(), 39);
        assert_eq!(
            features
                .get("post_ctas_fetch_enabled")
                .and_then(Value::as_bool),
            Some(false)
        );
        assert_eq!(
            features
                .get("responsive_web_grok_annotations_enabled")
                .and_then(Value::as_bool),
            Some(true)
        );
        assert!(!features.contains_key("graphql_timeline_v2_bookmark_timeline"));
        assert!(!features.contains_key("responsive_web_graphql_exclude_directive_enabled"));
    }
}
