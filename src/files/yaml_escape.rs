//! YAML double-quoted scalar escaping for frontmatter emission.
//! Raw control characters are invalid in YAML even inside quoted
//! scalars — real parsers reject the file — so they are hex-escaped,
//! and the unescaper reverses the exact escape set the escaper emits.

/// Escape backslashes, double quotes, and control characters for a
/// YAML double-quoted scalar. `\` must be replaced first so emitted
/// escape sequences aren't re-escaped. ASCII control chars become
/// `\xNN`; the only ones with named YAML escapes are \n, \r, \t.
pub(crate) fn escape_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() && (c as u32) < 0x100 => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c if c.is_control() => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

/// Reverse `escape_string` so round-tripping is stable. Unknown
/// escapes pass through unchanged, matching YAML's tolerance.
pub(crate) fn unescape_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.peek() {
            Some('\\') | Some('"') => {
                out.push(chars.next().unwrap());
            }
            Some('n') => {
                chars.next();
                out.push('\n');
            }
            Some('r') => {
                chars.next();
                out.push('\r');
            }
            Some('t') => {
                chars.next();
                out.push('\t');
            }
            Some('x') | Some('u') => {
                let kind = chars.next().unwrap();
                let width = if kind == 'x' { 2 } else { 4 };
                let hex: String = chars.by_ref().take(width).collect();
                match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    Some(decoded) if hex.len() == width => out.push(decoded),
                    _ => {
                        // Not a valid hex escape — emit verbatim so
                        // nothing is silently lost.
                        out.push('\\');
                        out.push(kind);
                        out.push_str(&hex);
                    }
                }
            }
            _ => out.push('\\'),
        }
    }
    out
}
