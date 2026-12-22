//! YAML-subset serialization for frontmatter — key and scalar
//! quoting decisions live here so emission round-trips through the
//! parser. Split from frontmatter.rs for size.

use std::fmt::Write;

use super::frontmatter::FmValue;
use super::frontmatter::Frontmatter;
use super::yaml_escape;

/// Emit a key, quoting when it could not round-trip bare: colons,
/// leading/trailing whitespace, quotes, comment or indicator
/// characters. Plain keys pass through untouched.
fn emit_key(key: &str) -> String {
    let bare_ok = !key.is_empty()
        && key.trim() == key
        && !key.contains(':')
        && !key.contains('#')
        && !key.contains('"')
        && !key.contains('\'')
        && !key.starts_with('-')
        && !key.starts_with('%')
        && !key.chars().any(|c| c.is_control());
    if bare_ok {
        key.to_string()
    } else {
        format!("\"{}\"", yaml_escape::escape_string(key))
    }
}

/// Serialize a Frontmatter to a YAML string (without delimiters).
pub fn serialize(fm: &Frontmatter) -> String {
    let mut out = String::new();
    for (key, value) in &fm.entries {
        let key = emit_key(key);
        match value {
            FmValue::String(s) => {
                if needs_quotes(s) {
                    let _ = writeln!(out, "{}: \"{}\"", key, yaml_escape::escape_string(s));
                } else {
                    let _ = writeln!(out, "{}: {}", key, s);
                }
            }
            FmValue::Float(f) => {
                // {:?} always emits a decimal point ("1.0"), so a
                // whole float reparses as Float rather than Int.
                let _ = writeln!(out, "{}: {:?}", key, f);
            }
            FmValue::Int(i) => {
                let _ = writeln!(out, "{}: {}", key, i);
            }
            FmValue::Bool(b) => {
                let _ = writeln!(out, "{}: {}", key, b);
            }
            FmValue::Array(arr) => {
                if arr.is_empty() {
                    let _ = writeln!(out, "{}: []", key);
                } else {
                    let items: Vec<String> = arr
                        .iter()
                        .map(|s| format!("\"{}\"", yaml_escape::escape_string(s)))
                        .collect();
                    let _ = writeln!(out, "{}: [{}]", key, items.join(", "));
                }
            }
        }
    }
    out
}

/// Check if a string value needs quoting in YAML output.
fn needs_quotes(s: &str) -> bool {
    if s.is_empty() {
        // `key:` with nothing after it parses as null, not the empty
        // string — empties must be quoted to round-trip.
        return true;
    }
    // Quote if it contains special characters, starts with a digit,
    // or could be confused with a YAML keyword
    s.contains(':')
        || s.contains('#')
        || s.contains('{')
        || s.contains('}')
        || s.contains('[')
        || s.contains(']')
        || s.contains(',')
        || s.contains('|')
        || s.contains('>')
        || s.contains('&')
        || s.contains('*')
        || s.contains('!')
        || s.contains('?')
        || s.contains('@')
        || s.contains('`')
        || s.contains('"')
        || s.contains('\'')
        || s.starts_with(' ')
        || s.ends_with(' ')
        // Leading '-' is a block-sequence indicator to real parsers
        // (`- watch out` scan-errors, bare `-` type-corrupts), and a
        // leading '%' is a directive indicator — both scan-error.
        || s.starts_with('-')
        || s.starts_with('%')
        // Control chars (\n, \r, \t, NUL...) must be quoted+escaped:
        // a raw \n would split the entry into two lines on serialize,
        // and a trailing \r/\t is stripped by the parser's trim.
        || s.chars().any(|c| c.is_control())
        // YAML 1.1 boolean/null words — real parsers (PyYAML, ruamel)
        // read these unquoted as booleans or null, corrupting the
        // canonical value for any tool but our own parser.
        || matches!(
            s.to_ascii_lowercase().as_str(),
            "true" | "false" | "yes" | "no" | "on" | "off" | "y" | "n" | "null" | "~"
        )
        || s.parse::<f64>().is_ok()
        || s.parse::<i64>().is_ok()
}
