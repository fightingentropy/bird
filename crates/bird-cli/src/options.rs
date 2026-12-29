//! Materialize only indices into the original argv. The Blood parser sees
//! public vocabulary, plus an opaque token for each positional or value.
//! Non-UTF-8 inputs, help, diagnostics and host trust controls stay in Clap.
use super::{Cli, domain};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::ffi::OsString;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    key: String,
    index: usize,
    kind: u8,
    global: bool,
    attached: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Invocation {
    operation: String,
    bindings: Vec<Binding>,
}

fn token(value: &str) -> Option<(&str, Option<&str>)> {
    let (head, attached) = if value.starts_with("--") {
        value
            .split_once('=')
            .map_or((value, None), |(k, v)| (k, Some(v)))
    } else if value.len() > 2 && (value.starts_with("-u") || value.starts_with("-n")) {
        (
            &value[..2],
            Some(value[2..].strip_prefix('=').unwrap_or(&value[2..])),
        )
    } else {
        (value, None)
    };
    match head {
        "--credentials-fd" | "--credentials-stdin" | "--trust-project-config" => None,
        "check"
        | "transport"
        | "whoami"
        | "query-ids"
        | "tweet"
        | "reply"
        | "unbookmark"
        | "follow"
        | "unfollow"
        | "likes"
        | "following"
        | "followers"
        | "about"
        | "bookmarks"
        | "lists"
        | "list-timeline"
        | "news"
        | "trending"
        | "home"
        | "read"
        | "replies"
        | "thread"
        | "search"
        | "mentions"
        | "user-tweets"
        | "--plain"
        | "--no-color"
        | "--no-emoji"
        | "--chrome-profile"
        | "--chrome-profile-dir"
        | "--firefox-profile"
        | "--cookie-timeout"
        | "--quote-depth"
        | "--timeout"
        | "--cookie-source"
        | "--media"
        | "--alt"
        | "--count"
        | "-n"
        | "--all"
        | "--cursor"
        | "--max-pages"
        | "--delay"
        | "--user"
        | "-u"
        | "--fresh"
        | "--json"
        | "--json-full"
        | "--following"
        | "--with-tweets"
        | "--tweets-per-item"
        | "--news-only"
        | "--ai-only"
        | "--sports"
        | "--entertainment"
        | "--trending-only"
        | "--for-you"
        | "--folder-id"
        | "--expand-root-only"
        | "--author-chain"
        | "--author-only"
        | "--full-chain-only"
        | "--include-parent"
        | "--thread-meta"
        | "--sort-chronological"
        | "--include-ancestor-branches" => Some((head, attached)),
        "--" if attached.is_none() => Some(("--", None)),
        _ if value.len() > 1 && value.starts_with('-') => Some(("--?", None)),
        _ => Some(("?", None)),
    }
}

pub(super) fn parse(argv: &[OsString]) -> Option<Cli> {
    let args = argv.get(1..)?;
    // Fall back rather than multiplying an unusually long vector by a plan.
    if args.is_empty() || args.len() > 512 {
        return None;
    }
    let mut words = Vec::with_capacity(args.len());
    for arg in args {
        let (name, value) = token(arg.to_str()?)?;
        words.push(if value.is_some() {
            format!("{name}=")
        } else {
            name.to_owned()
        });
    }
    let plan: Invocation = domain::invocation(&serde_json::to_vec(&words).ok()?)?;
    let mut global = Map::new();
    let mut command = Map::new();
    command.insert("operation".into(), Value::String(plan.operation));
    for field in plan.bindings {
        let output = if field.global {
            &mut global
        } else {
            &mut command
        };
        let value = match field.kind {
            0 => Value::Bool(true),
            4 => Value::from(field.index),
            1..=3 => {
                let word = args.get(field.index)?.to_str()?;
                let value = if field.attached {
                    token(word)?.1?
                } else {
                    word
                };
                if field.kind == 2 {
                    Value::from(value.parse::<u64>().ok()?)
                } else {
                    Value::String(value.to_owned())
                }
            }
            _ => return None,
        };
        if field.kind == 3 {
            output
                .entry(field.key)
                .or_insert_with(|| Value::Array(Vec::new()))
                .as_array_mut()?
                .push(value);
        } else if output.insert(field.key, value).is_some() {
            return None;
        }
    }
    Some(Cli {
        global: serde_json::from_value(Value::Object(global)).ok()?,
        command: serde_json::from_value(Value::Object(command)).ok()?,
    })
}
