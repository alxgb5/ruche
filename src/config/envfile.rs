//! Reader for the optional env file (dotenv syntax, no interpolation, no inline comments).

use std::collections::BTreeMap;

/// Parses `KEY=VALUE` lines. Returns the entries or the numbers of the invalid lines.
/// The content of the lines is never put in the error, it may hold a secret.
pub fn parse(text: &str) -> Result<BTreeMap<String, String>, Vec<usize>> {
    let mut entries = BTreeMap::new();
    let mut bad = Vec::new();
    for (index, raw) in text.lines().enumerate() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line
            .strip_prefix("export ")
            .map(str::trim_start)
            .unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else {
            bad.push(index + 1);
            continue;
        };
        let key = key.trim();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            bad.push(index + 1);
            continue;
        }
        entries.insert(key.to_string(), unquote(value.trim()));
    }
    if bad.is_empty() {
        Ok(entries)
    } else {
        Err(bad)
    }
}

fn unquote(value: &str) -> String {
    let b = value.as_bytes();
    if b.len() >= 2 && (b[0] == b'"' || b[0] == b'\'') && b[b.len() - 1] == b[0] {
        value[1..value.len() - 1].to_string()
    } else {
        value.to_string()
    }
}

#[cfg(test)]
mod tests;
