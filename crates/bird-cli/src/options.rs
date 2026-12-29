//! Materialize only indices into the original argv. The Blood parser sees
//! public vocabulary, plus an opaque token for each positional or value.
//! Only the host can read credential input or open a project config file.
use super::{Cli, domain};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::ffi::OsString;
use std::sync::OnceLock;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Binding {
    key: String,
    index: usize,
    kind: u8,
    global: bool,
    attached: bool,
    shadowed: bool,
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
    static PUBLIC: OnceLock<Option<HashSet<String>>> = OnceLock::new();
    let permitted = PUBLIC
        .get_or_init(|| {
            let words = domain::vocabulary()?;
            Some(words.split_ascii_whitespace().map(str::to_owned).collect())
        })
        .as_ref()?;
    if permitted.contains(head) && (head != "--" || attached.is_none()) {
        Some((head, attached))
    } else if value.len() > 1 && value.starts_with('-') {
        Some(("--?", None))
    } else {
        Some(("?", None))
    }
}

pub(super) fn parse(argv: &[OsString]) -> Option<Cli> {
    let args = argv.get(1..)?;
    if args.is_empty() {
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
    let mut earlier = Map::new();
    command.insert("operation".into(), Value::String(plan.operation));
    for field in plan.bindings {
        let output = if field.shadowed {
            &mut earlier
        } else if field.global {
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
    if !earlier.is_empty() {
        serde_json::from_value::<super::GlobalOptions>(Value::Object(earlier)).ok()?;
    }
    Some(Cli {
        global: serde_json::from_value(Value::Object(global)).ok()?,
        command: serde_json::from_value(Value::Object(command)).ok()?,
    })
}

// Only public command names, a binary name and the package version enter
// the help renderer. Values beyond the first two tokens are never needed.
pub(super) fn help(argv: &[OsString]) -> Option<Vec<u8>> {
    let binary = std::path::Path::new(argv.first()?).file_name()?.to_str()?;
    let mut words = vec![binary, env!("CARGO_PKG_VERSION")];
    for arg in argv.iter().skip(1).take(2) {
        let (name, attached) = token(arg.to_str()?)?;
        words.push(if attached.is_none() { name } else { "?" });
    }
    if argv.len() > 3 {
        words.push("?");
    }
    domain::usage(&serde_json::to_vec(&words).ok()?)
}

// Run only on rejected invocations. The original diagnostic would repeat
// an accidental inline credential, or arbitrary text supplied as a file
// descriptor. Never change the actual command or its credential source.
pub(super) fn protect_diagnostics(argv: &mut [OsString]) {
    use std::os::unix::ffi::OsStrExt;
    fn numeric(bytes: &[u8]) -> bool {
        let digits = bytes
            .strip_prefix(b"+")
            .or_else(|| bytes.strip_prefix(b"-"))
            .unwrap_or(bytes);
        digits.iter().all(u8::is_ascii_digit)
    }
    let mut fd_value = false;
    for arg in argv.iter_mut().skip(1) {
        let raw = arg.as_os_str().as_bytes();
        if raw == b"--" {
            break;
        }
        let fd_flag = raw == b"--credentials-fd";
        if let Some(value) = raw.strip_prefix(b"--credentials-stdin=") {
            if !value.is_empty() {
                *arg = "--credentials-stdin=[REDACTED]".into();
            }
        } else if let Some(value) = raw.strip_prefix(b"--credentials-fd=") {
            if !numeric(value) {
                *arg = "--credentials-fd=[REDACTED]".into();
            }
        } else if fd_value && !raw.starts_with(b"-") && !numeric(raw) {
            *arg = "[REDACTED]".into();
        }
        fd_value = fd_flag;
    }
}
