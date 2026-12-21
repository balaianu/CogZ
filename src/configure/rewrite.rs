//! The command-rewrite machinery: argv[0] upgrades for hook strings
//! and MCP scalars, npm-shim joint upgrades, and the recursive
//! JSON/TOML walks that apply them.

use serde_json::{Map, Value};

use super::apply::Upgrade;
use super::commands::{legacy_shell_argv0, shell_argv0};
use super::invocation::Invocation;

/// Rewrite a `command` value's argv[0] per `upgrade`. Only the argv[0]
/// token changes: flags, wrappers, and non-cogz commands are left
/// exactly as the user wrote them.
pub(super) fn rewrite_argv0(s: &str, upgrade: &Upgrade<'_>) -> Option<String> {
    // `raw_to` is the target's unquoted argv[0] — the legacy-variant
    // repair below must quote the raw path, not the final shell form.
    // npm targets are multi-token, so they have no raw form.
    let (from, raw_to, to) = match upgrade {
        Upgrade::ToAbsolute { inv } => {
            // An MCP `command` scalar is a single argv[0] — it cannot
            // express the multi-token npx prefix, so npm mode rewrites
            // hook command strings (which always carry capture-event)
            // and leaves MCP scalars as the user wrote them.
            if inv.is_npm() && !s.contains("capture-event") {
                return None;
            }
            (
                "cogz",
                if inv.is_npm() {
                    ""
                } else {
                    inv.command.as_str()
                },
                inv.shell_prefix(),
            )
        }
        Upgrade::ToPortable { local_bin } => (*local_bin, "cogz", "cogz".to_string()),
    };
    // MCP `command` fields hold the raw argv[0]; hook command strings
    // hold the shell-quoted argv[0] followed by arguments. `to` is
    // already in final shell form — `shell_prefix()` quotes native
    // paths internally and `cogz` is a bare word.
    if s == from {
        return (from != to.as_str()).then_some(to);
    }
    // The target's own legacy quoting is included so a re-run requotes
    // entries an older release wrote for the same binary.
    let mut variants = vec![shell_argv0(from), legacy_shell_argv0(from)];
    if !raw_to.is_empty() {
        variants.push(legacy_shell_argv0(raw_to));
    }
    if let Some(rest) = variants
        .into_iter()
        .filter(|prefix| *prefix != to)
        .find_map(|prefix| s.strip_prefix(&format!("{prefix} ")).map(str::to_owned))
    {
        return Some(format!("{to} {rest}"));
    }
    // npx-shaped shim entries rewrite to the current target: a native
    // binary strictly dominates the shim (no node startup per hook
    // event), and a newer npm pinspec strictly dominates an outdated
    // one — the update flow tells users to re-run configure precisely
    // so this refresh happens. The reverse never fires: native wiring
    // is not npx-shaped, so nothing here can downgrade it, and a
    // same-version rewrite is a no-op by construction.
    if let Upgrade::ToAbsolute { inv: _ } = upgrade
        && let Some(rest) = strip_npx_prefix(s)
    {
        return Some(if rest.is_empty() {
            to
        } else {
            format!("{to} {rest}")
        });
    }
    None
}

/// MCP-context twin of `rewrite_argv0`: the command scalar IS the
/// raw argv[0] — spawned without a shell — so targets must be the
/// unquoted path and the whole string is the token. Shell quoting a
/// path with spaces would bake the quotes into the executable name.
fn rewrite_argv0_mcp(s: &str, upgrade: &Upgrade<'_>) -> Option<String> {
    let (from, to) = match upgrade {
        Upgrade::ToAbsolute { inv } => {
            if inv.is_npm() {
                return None;
            }
            ("cogz", inv.command.as_str())
        }
        Upgrade::ToPortable { local_bin } => (*local_bin, "cogz"),
    };
    if s == from {
        return (from != to).then_some(to.to_string());
    }
    // Legacy repairs: older releases may have written the shell-quoted
    // form into the scalar — match and correct to the raw path.
    for variant in [shell_argv0(from), legacy_shell_argv0(from)] {
        if s == variant {
            return Some(to.to_string());
        }
    }
    None
}

/// TOML twin of `upgrade_shim_entry` — same shape, same contract.
fn upgrade_shim_entry_toml(table: &mut toml_edit::Table, inv: &Invocation) {
    if table.get("command").and_then(|i| i.as_str()) != Some("npx") {
        return;
    }
    let Some(args) = table.get("args").and_then(|i| i.as_array()) else {
        return;
    };
    let tokens: Vec<&str> = args.iter().filter_map(|v| v.as_str()).collect();
    let Some(pin_pos) = tokens
        .iter()
        .position(|t| *t == "@balaianu/cogz" || t.starts_with("@balaianu/cogz@"))
    else {
        return;
    };
    if inv.is_npm() {
        let pin = inv.npm_pinspec();
        if tokens[pin_pos] != pin {
            let mut new_args = toml_edit::Array::new();
            for (i, t) in tokens.iter().enumerate() {
                new_args.push(if i == pin_pos { pin } else { t });
            }
            table["args"] = toml_edit::value(new_args);
        }
        return;
    }
    let tail: Vec<String> = tokens[pin_pos + 1..]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut new_args = toml_edit::Array::new();
    for t in tail {
        new_args.push(t.as_str());
    }
    table["args"] = toml_edit::value(new_args);
    table["command"] = toml_edit::value(inv.command.as_str());
}

/// Strip an npx shim prefix — `npx [flags] @balaianu/cogz[@version]` —
/// returning the cogz arguments that follow, or None for non-shim
/// commands.
fn strip_npx_prefix(s: &str) -> Option<&str> {
    let after_npx = s.trim_start().strip_prefix("npx")?;
    if !after_npx.starts_with(char::is_whitespace) {
        return None;
    }
    let mut rest = after_npx;
    loop {
        rest = rest.trim_start();
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let (tok, after) = rest.split_at(end);
        if tok == "@balaianu/cogz" || tok.starts_with("@balaianu/cogz@") {
            return Some(after.trim_start());
        }
        if after.is_empty() {
            return None;
        }
        rest = after;
    }
}

pub(super) fn upgrade_json(v: &mut Value, upgrade: &Upgrade<'_>) {
    upgrade_json_ctx(v, upgrade, McpDepth::Outside);
}

/// How deep inside an `mcpServers`/`mcp_servers` tree the walk
/// currently is — the `command` scalar of a server entry is a raw
/// argv[0], not a shell string, and must rewrite differently.
#[derive(Clone, Copy, PartialEq)]
enum McpDepth {
    Outside,
    ServersMap,
    Entry,
}

fn upgrade_json_ctx(v: &mut Value, upgrade: &Upgrade<'_>, depth: McpDepth) {
    match v {
        Value::Object(map) => {
            // MCP server entries are command+args units: the npm shim
            // shape splits the invocation across both (`command:
            // "npx"`, pinspec in args), so the scalar rewrite below can
            // neither prove cogz-shape nor fix the entry alone. The
            // joint pass can — and must run before the scalar walk,
            // because rewriting only the command would strand shim
            // flags in args and break the entry.
            if let Upgrade::ToAbsolute { inv } = upgrade {
                upgrade_shim_entry(map, inv);
            }
            for (k, item) in map.iter_mut() {
                if k == "command" {
                    let rewritten = item.as_str().and_then(|s| {
                        if depth == McpDepth::Entry {
                            rewrite_argv0_mcp(s, upgrade)
                        } else {
                            rewrite_argv0(s, upgrade)
                        }
                    });
                    if let Some(new) = rewritten {
                        *item = Value::String(new);
                    }
                } else {
                    let child = match (depth, k.as_str()) {
                        (_, "mcpServers") => McpDepth::ServersMap,
                        (McpDepth::ServersMap, _) => McpDepth::Entry,
                        _ => McpDepth::Outside,
                    };
                    upgrade_json_ctx(item, upgrade, child);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|i| upgrade_json(i, upgrade)),
        _ => {}
    }
}

/// Upgrade an npm-shim MCP server entry to the native invocation,
/// jointly rewriting command and args. Fires only when the shape is
/// conclusively cogz's: `command` is exactly `npx` and the args carry
/// an `@balaianu/cogz` pinspec token — anything else belongs to some
/// other npm tool and is left alone. Shim tokens up to the pinspec
/// are dropped; cogz's own args (`mcp-stdio`) are kept.
fn upgrade_shim_entry(map: &mut Map<String, Value>, inv: &Invocation) {
    if map.get("command").and_then(Value::as_str) != Some("npx") {
        return;
    }
    let Some(args) = map.get("args").and_then(Value::as_array) else {
        return;
    };
    let tail_start = args.iter().position(|a| {
        a.as_str()
            .is_some_and(|t| t == "@balaianu/cogz" || t.starts_with("@balaianu/cogz@"))
    });
    let Some(pin_idx) = tail_start else {
        return;
    };
    if inv.is_npm() {
        // npm target: same shim shape, possibly a newer pinspec —
        // refresh the pinned token in place, keep everything else.
        let pin = inv.npm_pinspec();
        if args[pin_idx].as_str() != Some(pin) {
            let mut new_args = args.clone();
            new_args[pin_idx] = Value::String(pin.to_string());
            map.insert("args".to_string(), Value::Array(new_args));
        }
        return;
    }
    let tail: Vec<Value> = args[pin_idx + 1..].to_vec();
    map.insert("args".to_string(), Value::Array(tail));
    // MCP `command` is the raw argv[0], not a shell string — no quoting.
    map.insert("command".to_string(), Value::String(inv.command.clone()));
}

pub(super) fn upgrade_toml(table: &mut toml_edit::Table, upgrade: &Upgrade<'_>) {
    upgrade_toml_ctx(table, upgrade, McpDepth::Outside);
}

fn upgrade_toml_ctx(table: &mut toml_edit::Table, upgrade: &Upgrade<'_>, depth: McpDepth) {
    // Same joint command+args contract as the JSON walk — TOML MCP
    // entries carry the shim shape identically.
    if let Upgrade::ToAbsolute { inv } = upgrade {
        upgrade_shim_entry_toml(table, inv);
    }
    for (key, item) in table.iter_mut() {
        if key == "command" {
            let rewritten = item.as_str().and_then(|s| {
                if depth == McpDepth::Entry {
                    rewrite_argv0_mcp(s, upgrade)
                } else {
                    rewrite_argv0(s, upgrade)
                }
            });
            if let Some(new) = rewritten {
                *item = toml_edit::value(new);
            }
        } else {
            let child = match (depth, &*key) {
                (_, "mcp_servers") => McpDepth::ServersMap,
                (McpDepth::ServersMap, _) => McpDepth::Entry,
                _ => McpDepth::Outside,
            };
            match item {
                toml_edit::Item::Table(t) => upgrade_toml_ctx(t, upgrade, child),
                toml_edit::Item::ArrayOfTables(arrays) => {
                    for t in arrays.iter_mut() {
                        upgrade_toml_ctx(t, upgrade, child);
                    }
                }
                _ => {}
            }
        }
    }
}
