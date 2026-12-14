//! File application for generated patches: read, merge, back up,
//! and atomically write. Parse errors on an existing file abort
//! rather than clobber.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{Map, Value};

use super::rewrite::{upgrade_json, upgrade_toml};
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
            "{} is a symlink — refusing to write: the backup copy would follow the link. \
             Replace it with a regular file (copy the target's content over the link, \
             or remove the link first) and re-run.",
            path.display()
        );
    }
    let existed = path.exists();
    if existed {
        let backup = backup_path(path);
        // fs::copy follows a destination symlink: a clone can carry
        // `<config>.cogz.bak` as a link and receive the copied content
        // anywhere on disk — same containment contract as the config
        // leaf itself.
        crate::security::ensure_writeable_leaf(&backup)
            .with_context(|| format!("refusing backup target {}", backup.display()))?;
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

/// Apply the subtractive half: strip cogz entries from one patch's
/// file. Same write discipline as `apply` — backup before overwrite,
/// atomic write, unchanged when nothing is wired. A missing file is
/// unchanged, not an error.
pub(super) fn apply_removal(patch: &Patch) -> Result<Outcome> {
    let (path, is_toml) = match patch {
        Patch::Json(path, _) => (path, false),
        Patch::Toml(path, _) => (path, true),
    };
    let Some(existing) = read_if_exists(path)? else {
        return Ok(Outcome::Unchanged { path: path.clone() });
    };
    let stripped = if is_toml {
        super::remove::strip_toml_str(&existing)
    } else {
        super::remove::strip_json_str(&existing)
    };
    let Some((new_text, changed)) = stripped else {
        anyhow::bail!(
            "existing {} is not valid {} — fix or remove it",
            path.display(),
            if is_toml { "TOML" } else { "JSON" }
        );
    };
    if !changed {
        return Ok(Outcome::Unchanged { path: path.clone() });
    }
    if path
        .symlink_metadata()
        .is_ok_and(|m| m.file_type().is_symlink())
    {
        anyhow::bail!(
            "{} is a symlink — refusing to write: the backup copy would follow the link. \
             Replace it with a regular file and re-run.",
            path.display()
        );
    }
    // A file stripped down to an empty object carried nothing but
    // cogz wiring — remove it outright rather than leave a husk
    // configure's merge side would never have written.
    let emptied = if is_toml {
        new_text.trim().is_empty()
    } else {
        matches!(new_text.trim(), "{}" | "[]")
    };
    let backup = backup_path(path);
    crate::security::ensure_writeable_leaf(&backup)
        .with_context(|| format!("refusing backup target {}", backup.display()))?;
    fs::copy(path, &backup).with_context(|| {
        format!(
            "failed to back up {} to {}",
            path.display(),
            backup.display()
        )
    })?;
    if emptied {
        fs::remove_file(path)
            .with_context(|| format!("failed to remove emptied {}", path.display()))?;
    } else {
        crate::files::atomic::atomic_write(path, new_text.as_bytes())
            .with_context(|| format!("failed to write {}", path.display()))?;
    }
    Ok(Outcome::Written {
        path: path.clone(),
        backed_up: true,
    })
}

/// First backup is `<file>.cogz.bak`; if that already exists (a
/// previous run's snapshot of the user's hand edits), write
/// `<file>.cogz.bak.<unix-seconds>` so earlier backups survive.
fn backup_path(path: &Path) -> PathBuf {
    let name = path.file_name().unwrap().to_string_lossy();
    let plain = path.with_file_name(format!("{name}.cogz.bak"));
    // symlink_metadata, not exists(): a dangling symlink must count as
    // occupied — it reads as absent through the link but writing the
    // backup would still follow it.
    if plain.symlink_metadata().is_err() {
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
        if candidate.symlink_metadata().is_err() {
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
