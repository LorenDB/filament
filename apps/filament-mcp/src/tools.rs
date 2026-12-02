//! What every app's tools share: argument checks and result helpers.

use serde_json::{Map, Value};

pub type Args = Map<String, Value>;

/// A tool's text, or a failure the agent should read (`isError: true`).
pub type ToolResult = Result<String, String>;

pub fn text<E: std::fmt::Display>(err: E) -> String {
    err.to_string()
}

pub fn chain(err: anyhow::Error) -> String {
    format!("{err:#}")
}

pub fn pretty(value: &Value) -> ToolResult {
    serde_json::to_string_pretty(value).map_err(text)
}

/// The longest prefix of `s` of at most `max` bytes, and whether it was cut.
pub fn truncate(s: &str, max: usize) -> (&str, bool) {
    if s.len() <= max {
        return (s, false);
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    (&s[..end], true)
}

/// Rejects arguments the tool does not take, so a misspelt filter is an
/// error rather than silently ignored.
pub fn check_args(tool: &str, args: &Args, allowed: &[&str]) -> Result<(), String> {
    match args.keys().find(|k| !allowed.contains(&k.as_str())) {
        None => Ok(()),
        Some(key) if allowed.is_empty() => Err(format!("{tool} takes no arguments, got `{key}`")),
        Some(key) => Err(format!(
            "{tool} has no argument `{key}`; it takes {}",
            allowed
                .iter()
                .map(|a| format!("`{a}`"))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

pub fn opt_str(args: &Args, key: &str) -> Result<Option<String>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("`{key}` must be a string")),
    }
}

pub fn req_str(args: &Args, key: &str) -> Result<String, String> {
    opt_str(args, key)?
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("`{key}` is required"))
}

pub fn opt_bool(args: &Args, key: &str) -> Result<Option<bool>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("`{key}` must be true or false")),
    }
}

pub fn opt_usize(args: &Args, key: &str, max: usize) -> Result<Option<usize>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_u64() {
            Some(n) if n >= 1 => Ok(Some((n as usize).min(max))),
            _ => Err(format!("`{key}` must be a whole number from 1 to {max}")),
        },
    }
}
