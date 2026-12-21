//! Command-string machinery: shell quoting, argv[0] parsing, and the
//! cogz-shape recognition both hook dedup and the argv[0] upgrade
//! build on.

use serde_json::{Map, Value};

/// argv[0] safe to embed in a generated hook command string. MCP
/// `command` fields carry the raw path instead (argv[0] passed
/// directly, not shell-parsed).
///
/// Unix hooks run under `sh -c`, so any shell-special character
/// (`$`, backtick, quotes, whitespace) is single-quoted. Windows paths
/// cannot contain `"`, so double quotes around whitespace suffice there.
pub(super) fn shell_argv0(bin: &str) -> String {
    if cfg!(windows) {
        return legacy_shell_argv0(bin);
    }
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+:@%,=".contains(c);
    if !bin.is_empty() && bin.chars().all(plain) {
        bin.to_string()
    } else {
        format!("'{}'", bin.replace('\'', "'\\''"))
    }
}

/// Quoting written by releases before POSIX quoting: double quotes,
/// only around paths with whitespace. Still recognised so `configure`
/// upgrades those entries instead of adding a duplicate.
pub(super) fn legacy_shell_argv0(bin: &str) -> String {
    if bin.chars().any(char::is_whitespace) {
        format!("\"{bin}\"")
    } else {
        bin.to_string()
    }
}

/// Split a command string into argv[0] and the remainder. argv[0] is
/// one shell word: single-quoted segments (with the `'\\''` idiom),
/// double-quoted segments, and bare characters, ending at unquoted
/// whitespace. Bare backslashes stay literal so Windows paths survive.
pub(super) fn split_argv0(cmd: &str) -> (std::borrow::Cow<'_, str>, &str) {
    let t = cmd.trim_start();
    let mut word = String::new();
    let mut chars = t.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match c {
            c if c.is_whitespace() => return (word.into(), t[i..].trim_start()),
            '\'' | '"' => {
                for (_, q) in chars.by_ref() {
                    if q == c {
                        break;
                    }
                    word.push(q);
                }
            }
            '\\' if chars.peek().is_some_and(|&(_, n)| n == '\'') => {
                chars.next();
                word.push('\'');
            }
            c => word.push(c),
        }
    }
    (word.into(), "")
}

/// Basename of an argv[0], `.exe` stripped —
/// `cogz` ≡ `/usr/bin/cogz` ≡ `C:\Tools\cogz.exe`.
pub(super) fn argv0_base(argv0: &str) -> &str {
    let base = argv0.rsplit(['/', '\\']).next().unwrap_or(argv0);
    base.strip_suffix(".exe").unwrap_or(base)
}

/// Dedup identity of a command string. A `cogz capture-event <verb>`
/// invocation reduces to its verb — flag variants (`--fts-only`,
/// `--hook-format …`) are user customization, not a distinct hook —
/// while argv[0] is basename-normalized (`cogz` ≡ `/usr/bin/cogz` ≡
/// `cogz.exe`, and a quoted path is the same argv[0]). Anything else
/// compares as a sorted token multiset so flag order doesn't matter.
pub(super) fn command_key(cmd: &str) -> String {
    let (argv0, rest) = split_argv0(cmd);
    let rtoks: Vec<&str> = rest.split_whitespace().collect();
    // Native hooks start with a cogz binary path; npm-shim hooks start
    // with `npx` and carry the pinned spec as a token. Both are cogz.
    let is_cogz =
        argv0_base(&argv0) == "cogz" || rtoks.iter().any(|t| t.starts_with("@balaianu/cogz"));
    if is_cogz
        && let Some(verb) = rtoks
            .iter()
            .position(|t| *t == "capture-event")
            .and_then(|i| rtoks.get(i + 1))
    {
        return format!("cogz-event:{verb}");
    }
    let mut owned: Vec<String> = rtoks.iter().map(|t| t.to_string()).collect();
    owned.push(argv0_base(&argv0).to_string());
    owned.sort();
    owned.join(" ")
}

/// Does an argv[0] plus args pair invoke cogz? Native shape is any
/// cogz binary path; npm shape is `npx … @balaianu/cogz…` — either
/// flavor counts as wired.
pub(super) fn invokes_cogz(argv0: &str, args_contain: impl Fn(&str) -> bool) -> bool {
    if argv0_base(argv0) == "cogz" {
        return true;
    }
    matches!(argv0_base(argv0), "npx" | "npx.cmd") && args_contain("@balaianu/cogz")
}

/// An MCP server entry already wired to `cogz mcp-stdio` — any argv[0]
/// path variant counts, including the pinned npx invocation the npm
/// shim generates. Mirrors hook dedup: a hand-maintained entry
/// pointing at a different binary location or carrying extra keys
/// (`env`, `cwd`) is user wiring, not a gap to fill.
pub(super) fn is_cogz_server(obj: &Map<String, Value>) -> bool {
    let Some(cmd) = obj.get("command").and_then(|c| c.as_str()) else {
        return false;
    };
    let args_have = |needle: &str| {
        cmd.contains(needle)
            || obj
                .get("args")
                .and_then(|a| a.as_array())
                .is_some_and(|args| {
                    args.iter().any(|a| {
                        a.as_str()
                            .is_some_and(|s| s == needle || s.starts_with(&format!("{needle}@")))
                    })
                })
    };
    if !invokes_cogz(&split_argv0(cmd).0, |n| args_have(n)) && !cmd.contains("@balaianu/cogz") {
        return false;
    }
    cmd.contains("mcp-stdio")
        || obj
            .get("args")
            .and_then(|a| a.as_array())
            .is_some_and(|args| args.iter().any(|a| a.as_str() == Some("mcp-stdio")))
}

/// TOML counterpart of `is_cogz_server` — same shape, `toml_edit`
/// accessors.
pub(super) fn is_cogz_server_table(t: &toml_edit::Table) -> bool {
    let Some(cmd) = t.get("command").and_then(|c| c.as_str()) else {
        return false;
    };
    let args_have_pin = cmd.contains("@balaianu/cogz")
        || t.get("args")
            .and_then(|a| a.as_array())
            .is_some_and(|args| {
                args.iter()
                    .any(|a| a.as_str().is_some_and(|s| s.starts_with("@balaianu/cogz")))
            });
    if argv0_base(&split_argv0(cmd).0) != "cogz" && !args_have_pin {
        return false;
    }
    cmd.contains("mcp-stdio")
        || t.get("args")
            .and_then(|a| a.as_array())
            .is_some_and(|args| args.iter().any(|a| a.as_str() == Some("mcp-stdio")))
}
