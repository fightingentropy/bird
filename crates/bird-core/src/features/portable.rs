//! Reference resolver for portable builds, differential tests and recovery after an ABI error.
use super::*;

#[cfg(not(bird_blood))]
pub(super) type Settings = Vec<FeatureOverrides>;

#[cfg(not(bird_blood))]
pub(super) fn sources(file: Option<String>, env: Option<String>) -> Vec<FeatureOverrides> {
    [file, env]
        .into_iter()
        .flatten()
        .filter_map(|raw| serde_json::from_str(&raw).ok())
        .collect()
}

pub(super) fn resolve_profile(name: &str, inputs: &[FeatureOverrides]) -> Value {
    project(name, inputs).expect("known profile in the embedded table")
}

type Flags = BTreeMap<String, bool>;

#[derive(Deserialize)]
struct Table {
    defaults: FeatureOverrides,
    profiles: BTreeMap<String, Flags>,
}

pub(super) fn project(name: &str, inputs: &[FeatureOverrides]) -> Option<Value> {
    static SCHEMA: LazyLock<Table> =
        LazyLock::new(|| serde_json::from_slice(TABLE).expect("feature table"));
    let detail = name == "detailRequest";
    let name = if detail { "tweetDetail" } else { name };
    let mut rules = SCHEMA.defaults.clone();
    for input in inputs {
        rules.global.extend(input.global.clone());
        for (set, fields) in &input.sets {
            rules
                .sets
                .entry(set.clone())
                .or_default()
                .extend(fields.clone());
        }
    }
    if name == "snapshot" {
        return serde_json::to_value(rules).ok();
    }
    let apply = |name: &str, fields: &mut Flags| {
        for (key, value) in rules
            .global
            .iter()
            .chain(rules.sets.get(name).into_iter().flatten())
        {
            if name != "bookmarks" || fields.contains_key(key) {
                fields.insert(key.clone(), *value);
            }
        }
    };
    let base = |name: &str| -> Option<Flags> {
        let mut fields = SCHEMA.profiles.get(name)?.clone();
        apply(name, &mut fields);
        Some(fields)
    };
    let mut result = match name {
        "fields" => return serde_json::to_value(SCHEMA.profiles.get(name)?).ok(),
        "homeTimeline" | "likes" => base("search")?,
        "tweetDetail" => base("article")?,
        _ => return serde_json::to_value(base(name)?).ok(),
    };
    result.extend(
        SCHEMA
            .profiles
            .get(if name == "tweetDetail" {
                name
            } else {
                "timeline"
            })?
            .clone(),
    );
    apply(name, &mut result);
    if detail {
        result.extend(SCHEMA.profiles.get("detailOverrides")?.clone());
    }
    serde_json::to_value(result).ok()
}
