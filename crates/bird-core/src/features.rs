use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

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
}

impl Resolved {
    fn resolve(&mut self, name: &'static str, sources: Vec<FeatureOverrides>) -> Value {
        if self.sources != sources {
            self.profiles.clear();
            self.sources = sources;
        }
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

fn load(name: &'static str) -> Value {
    static CACHE: LazyLock<Mutex<Resolved>> = LazyLock::new(Default::default);
    let input = sources(
        fs::read_to_string(features_path()).ok(),
        std::env::var("BIRD_FEATURES_JSON").ok(),
    );
    CACHE
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .resolve(name, input)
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
