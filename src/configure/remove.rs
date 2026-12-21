//! The subtractive half of configure: strip every cogz-wired entry
//! from harness config while preserving anything the user or other
//! tools wrote. Mirrors the merge side's contracts — backup before
//! overwrite, atomic write, no-op when nothing is wired — and uses
//! the same semantic recognition (`command_key`) so hand-customized
//! entries are found as reliably as stock ones.
//!
//! Container pruning is precise: arrays and objects emptied *by the
//! stripping* are pruned bottom-up; containers that were already
//! empty are not ours to remove and stay untouched.

use serde_json::Value;

use super::commands::command_key;

/// A JSON object is a cogz hook entry when its command invokes
/// `cogz capture-event` — any invocation style: bare, absolute path,
/// quoted, or the npx shim. Same recognizer the merge dedup uses.
fn is_cogz_hook_entry(obj: &serde_json::Map<String, Value>) -> bool {
    obj.get("command")
        .and_then(Value::as_str)
        .is_some_and(|cmd| command_key(cmd).starts_with("cogz-event:"))
}

fn is_empty_container(v: &Value) -> bool {
    matches!(v, Value::Array(a) if a.is_empty()) || matches!(v, Value::Object(o) if o.is_empty())
}

/// Strip cogz entries from a JSON config tree — true when anything
/// was removed.
pub(super) fn strip_json(v: &mut Value) -> bool {
    match v {
        Value::Object(map) => {
            let mut changed = false;
            // The cogz key under mcpServers is our namespace — remove
            // it whatever shape the entry has drifted into. When cogz
            // was the only server, the emptied container is stripped
            // content, so prune it here — the keys loop below cannot
            // see this mutation (it keys on recursion results).
            if let Some(Value::Object(servers)) = map.get_mut("mcpServers")
                && servers.remove("cogz").is_some()
            {
                changed = true;
                if servers.is_empty() {
                    map.remove("mcpServers");
                }
            }
            let keys: Vec<String> = map.keys().cloned().collect();
            for key in keys {
                let child_changed = match map.get_mut(&key) {
                    Some(child) => strip_json(child),
                    None => false,
                };
                if !child_changed {
                    continue;
                }
                changed = true;
                let child = &map[&key];
                if !is_empty_container(child) {
                    continue;
                }
                // An empty array under a group's `hooks` key is the
                // array level's signal to drop the whole group —
                // pruning the key here would erase that signal.
                let is_group_hooks_array = key == "hooks" && child.is_array();
                if !is_group_hooks_array {
                    map.remove(&key);
                }
            }
            changed
        }
        Value::Array(items) => {
            let mut changed = false;
            let mut kept = Vec::with_capacity(items.len());
            for mut item in std::mem::take(items) {
                if let Value::Object(obj) = &item
                    && is_cogz_hook_entry(obj)
                {
                    changed = true;
                    continue;
                }
                changed |= strip_json(&mut item);
                // A matcher group whose hooks stripped away entirely —
                // empty only through stripping, since a pre-empty
                // group produces no change — is dead weight: drop it.
                let emptied_group = matches!(
                    &item,
                    Value::Object(obj)
                        if obj.get("hooks").is_some_and(|h| matches!(h, Value::Array(a) if a.is_empty()))
                );
                if emptied_group {
                    changed = true;
                    continue;
                }
                kept.push(item);
            }
            *items = kept;
            changed
        }
        _ => false,
    }
}

/// Strip the cogz server table from a TOML config — the only TOML
/// surface configure writes (codex `mcp_servers`). Same pruning
/// contract as the JSON walk.
pub(super) fn strip_toml(table: &mut toml_edit::Table) -> bool {
    let Some(servers) = table
        .get_mut("mcp_servers")
        .and_then(|i| i.as_table_like_mut())
    else {
        return false;
    };
    if servers.remove("cogz").is_none() {
        return false;
    }
    if servers.is_empty() {
        table.remove("mcp_servers");
    }
    true
}

// ─── File-content drivers ─────────────────────────────────────────

/// Strip cogz entries from JSON file content — returns the new
/// content and whether anything changed.
pub(super) fn strip_json_str(content: &str) -> Option<(String, bool)> {
    let mut v: Value = serde_json::from_str(content).ok()?;
    if !strip_json(&mut v) {
        return Some((content.to_string(), false));
    }
    serde_json::to_string_pretty(&v)
        .ok()
        .map(|s| (format!("{s}\n"), true))
}

/// Same for TOML content, format-preserving via toml_edit.
pub(super) fn strip_toml_str(content: &str) -> Option<(String, bool)> {
    let mut doc = content.parse::<toml_edit::DocumentMut>().ok()?;
    if !strip_toml(doc.as_table_mut()) {
        return Some((content.to_string(), false));
    }
    Some((doc.to_string(), true))
}
