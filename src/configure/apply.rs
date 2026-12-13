//! File application for generated patches: read, merge, back up,
//! and atomically write. Parse errors on an existing file abort
//! rather than clobber.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{Map, Value};

use super::commands::{legacy_shell_argv0, shell_argv0};
use super::{Invocation, Outcome, Patch, merge_json, merge_toml_doc};

/// Read, merge, and write one file. Returns the outcome; parse errors
/// on an existing file abort rather than clobber.
pub(super) fn apply(patch: &Patch, upgrade: &Upgrade<'_>) -> Result<Outcome> {
    let (path, merged_text, changed) = match patch {
        Patch::Json(path, patch_value) => {
            let existing = read_if_exists(path)?;
            let mut base: Value = match &existing {
                Some(text) => serde_json::from_str(text).with_context(|| {
                    format!(
                        "existing {} is not valid JSON — fix or remove it",
                        path.display()
                    )
                })?,
                None => Value::Object(Map::new()),
            };
            merge_json(&mut base, patch_value.clone());
            upgrade_json(&mut base, upgrade);
            let new_text = format!("{}\n", serde_json::to_string_pretty(&base).unwrap());
            let changed = existing.as_deref() != Some(new_text.as_str());
            (path, new_text, changed)
        }
        Patch::Toml(path, patch_value) => {
            let existing = read_if_exists(path)?;
            let mut base: toml_edit::DocumentMut = match &existing {
                Some(text) => text.parse().with_context(|| {
                    format!(
                        "existing {} is not valid TOML — fix or remove it",
                        path.display()
                    )
                })?,
                None => toml_edit::DocumentMut::new(),
            };
            let patch_text =
                toml::to_string(patch_value).context("failed to serialize TOML patch")?;
            let patch_doc: toml_edit::DocumentMut = patch_text
                .parse()
                .context("generated TOML patch is invalid")?;
            merge_toml_doc(base.as_table_mut(), patch_doc.as_table());
            upgrade_toml(base.as_table_mut(), upgrade);
            let new_text = base.to_string();
            let changed = existing.as_deref() != Some(new_text.as_str());
            (path, new_text, changed)
        }
    };

    if !changed {
        return Ok(Outcome::Unchanged { path: path.clone() });
    }

    // Write-time symlink refusal. Reading through a symlink is
    // harmless, and the atomic rename below would replace the link
    // rather than write through it — but the backup copy *follows*
    // the link, so a symlinked project config would copy its
    // target's content into the repository as a committable
    // `.cogz.bak` file. Dotfile-managed harness configs must be
    // copies, not links.
    if path
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        anyhow::bail!(
            "{} is a symlink — refusing to write: the backup copy would follow the link.              Replace it with a regular file (cp --remove-destination) and re-run.",
            path.display()
        );
    }
    let existed = path.exists();
    if existed {
        let backup = backup_path(path);
        fs::copy(path, &backup).with_context(|| {
            format!(
                "failed to back up {} to {}",
                path.display(),
                backup.display()
            )
        })?;
    }
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    crate::files::atomic::atomic_write(path, merged_text.as_bytes())
        .with_context(|| format!("failed to write {}", path.display()))?;
    Ok(Outcome::Written {
        path: path.clone(),
        backed_up: existed,
    })
}

/// First backup is `<file>.cogz.bak`; if that already exists (a
/// previous run's snapshot of the user's hand edits), write
/// `<file>.cogz.bak.<unix-seconds>` so earlier backups survive.
fn backup_path(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap().to_string_lossy();
    let plain = path.with_file_name(format!("{name}.cogz.bak"));
    if !plain.exists() {
        return plain;
    }
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Same-second reruns collide; suffix them rather than overwrite.
    for i in 0.. {
        let suffix = if i == 0 {
            format!("{ts}")
        } else {
            format!("{ts}.{i}")
        };
        let candidate = path.with_file_name(format!("{name}.cogz.bak.{suffix}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    unreachable!()
}

fn read_if_exists(path: &Path) -> Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("failed to read {}", path.display())),
    }
}

// ─── argv0 upgrade ────────────────────────────────────────────────

/// How existing cogz commands are rewritten after the merge. Dedup
/// counts any argv[0] variant as wired, so repair happens here rather
/// than by appending a second entry.
pub(super) enum Upgrade<'a> {
    /// User-scope files: a bare `cogz` resolves via PATH, which hook
    /// runtimes often lack, so it becomes the configured invocation —
    /// the absolute binary path, or the pinned npx spec under npm.
    ToAbsolute { inv: &'a Invocation },
    /// Project-scope files are committed: an argv[0] naming this
    /// machine's binary becomes the portable `cogz`.
    ToPortable { local_bin: &'a str },
}

/// Rewrite a `command` value's argv[0] per `upgrade`. Only the argv[0]
/// token changes: flags, wrappers, and non-cogz commands are left
/// exactly as the user wrote them.
fn rewrite_argv0(s: &str, upgrade: &Upgrade<'_>) -> Option<String> {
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
    // npx-shaped shim entries upgrade to a native target: the native
    // binary strictly dominates the shim (no node startup per hook
    // event), so a native re-run rewrites shim wiring rather than
    // duplicating it. npm targets leave shim entries as they are —
    // and the reverse rewrite never happens, since native wiring is
    // the faster end state.
    if let Upgrade::ToAbsolute { inv } = upgrade
        && !inv.is_npm()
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

fn upgrade_json(v: &mut Value, upgrade: &Upgrade<'_>) {
    match v {
        Value::Object(map) => {
            // MCP server entries are command+args units: the npm shim
            // shape splits the invocation across both (`command:
            // "npx"`, pinspec in args), so the scalar rewrite below can
            // neither prove cogz-shape nor fix the entry alone. The
            // joint pass can — and must run before the scalar walk,
            // because rewriting only the command would strand shim
            // flags in args and break the entry.
            if let Upgrade::ToAbsolute { inv } = upgrade
                && !inv.is_npm()
            {
                upgrade_shim_entry(map, inv);
            }
            for (k, item) in map.iter_mut() {
                if k == "command" {
                    if let Some(s) = item.as_str()
                        && let Some(new) = rewrite_argv0(s, upgrade)
                    {
                        *item = Value::String(new);
                    }
                } else {
                    upgrade_json(item, upgrade);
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
    let tail: Vec<Value> = args[pin_idx + 1..].to_vec();
    map.insert("args".to_string(), Value::Array(tail));
    // MCP `command` is the raw argv[0], not a shell string — no quoting.
    map.insert("command".to_string(), Value::String(inv.command.clone()));
}

fn upgrade_toml(table: &mut toml_edit::Table, upgrade: &Upgrade<'_>) {
    // Same joint command+args contract as the JSON walk — TOML MCP
    // entries carry the shim shape identically.
    if let Upgrade::ToAbsolute { inv } = upgrade
        && !inv.is_npm()
    {
        upgrade_shim_entry_toml(table, inv);
    }
    for (key, item) in table.iter_mut() {
        if key == "command" {
            if let Some(s) = item.as_str()
                && let Some(new) = rewrite_argv0(s, upgrade)
            {
                *item = toml_edit::value(new);
            }
        } else {
            match item {
                toml_edit::Item::Table(t) => upgrade_toml(t, upgrade),
                toml_edit::Item::ArrayOfTables(arrays) => {
                    for t in arrays.iter_mut() {
                        upgrade_toml(t, upgrade);
                    }
                }
                _ => {}
            }
        }
    }
}
