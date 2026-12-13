//! Integrity verification for model files against registry pins.
//!
//! Model files come from community HuggingFace re-exports over an
//! unauthenticated-beyond-TLS channel. The pin table in the registry
//! is the trust root; verification here fails closed — a mismatching
//! file makes the model unavailable and its cache is deleted for a
//! clean refetch, never a silent load.

use std::path::Path;

use super::checksum::sha256_file;
use super::registry::pinned_files;

/// Outcome of a verification pass over a model's files.
#[derive(Debug, PartialEq, Eq)]
pub enum VerifyOutcome {
    /// Every pinned file present and matching.
    Verified,
    /// The model has no pins — custom or unregistered. Unverified by
    /// construction; callers refuse unless the operator opted in.
    Unpinned,
    /// A pinned file is missing or hash-mismatched.
    Mismatch(String),
}

/// Opt-in escape hatch for unregistered models. `.cogz/config.toml`
/// is committed and shared — a clone can name any HuggingFace repo —
/// so trusting unpinned content must be a per-operator decision that
/// committed files cannot smuggle in. An environment variable is the
/// one configuration channel a repository cannot carry.
pub fn unpinned_models_allowed() -> bool {
    std::env::var_os("COGZ_ALLOW_UNPINNED_MODELS").is_some()
}

/// Marker file memoizing a successful verification of the large ONNX
/// file. Content is the hex digest verified — re-hashing hundreds of
/// megabytes on every process start would tax cold starts, and the
/// marker lives in the same trust domain as the cache itself: anyone
/// who can plant it could have poisoned the model directly.
const MARKER_NAME: &str = ".cogz-verified";

/// Small pinned files are hashed fresh on every load — a few
/// megabytes at most, negligible next to model load time. The large
/// ONNX file goes through the marker instead.
fn is_small_file(repo_relative: &str) -> bool {
    !repo_relative.ends_with(".onnx")
}

/// Verify the pinned files of `model_id` under `model_dir` (the flat
/// symlink into the hf-hub snapshot). Cheap when verified before:
/// small files re-hash, the ONNX file is skipped on a valid marker.
pub fn verify_model_files(model_id: &str, model_dir: &Path) -> VerifyOutcome {
    let Some(pins) = pinned_files(model_id) else {
        return VerifyOutcome::Unpinned;
    };
    for (rel, expected) in pins {
        let path = model_dir.join(rel);
        if !path.exists() {
            return VerifyOutcome::Mismatch(format!("pinned file missing: {rel}"));
        }
        if is_small_file(rel) {
            match sha256_file(&path) {
                Ok(actual) if actual == *expected => {}
                Ok(actual) => {
                    return VerifyOutcome::Mismatch(format!(
                        "{rel}: expected {expected}, got {actual}"
                    ));
                }
                Err(e) => {
                    return VerifyOutcome::Mismatch(format!("{rel}: unreadable: {e}"));
                }
            }
            continue;
        }
        if let Err(e) = verify_onnx_marked(&path, model_dir, expected) {
            return VerifyOutcome::Mismatch(format!("{rel}: {e}"));
        }
    }
    VerifyOutcome::Verified
}

/// Hash-verify the large ONNX file with marker memoization: a valid
/// marker skips the re-hash entirely; otherwise a full hash that,
/// on success, writes the marker for next time.
fn verify_onnx_marked(onnx_path: &Path, model_dir: &Path, expected: &str) -> Result<(), String> {
    if onnx_marker_valid(onnx_path, model_dir, expected) {
        return Ok(());
    }
    match sha256_file(onnx_path) {
        Ok(actual) if actual == expected => {
            write_marker(model_dir, onnx_path, expected);
            Ok(())
        }
        Ok(actual) => Err(format!("expected {expected}, got {actual}")),
        Err(e) => Err(format!("unreadable: {e}")),
    }
}

fn onnx_marker_valid(onnx_path: &Path, model_dir: &Path, expected: &str) -> bool {
    // Markers are trust-on-write: whoever can write the cache can
    // plant one. In a per-user data dir that is the owner themselves,
    // but the no-HOME fallback puts the cache in the world-writable
    // shared temp — there the ONNX file is re-hashed on every load
    // instead. Rare environment, correct trade.
    if crate::paths::data_dir().is_none() {
        return false;
    }
    let Ok(marker) = std::fs::read_to_string(model_dir.join(MARKER_NAME)) else {
        return false;
    };
    // The marker binds length and mtime alongside the digest —
    // `<digest> <len> <mtime-unix-nanos>` — so replacing the ONNX in
    // place (corruption, a swapped symlink target) re-hashes rather
    // than trusting a stale pass. A deliberate attacker with cache
    // write access can forge all three values; the boundary here is
    // accidental corruption and casual tampering, and per-user cache
    // permissions remain the real control beyond it. Legacy
    // digest-only markers simply fail the parse and re-hash once.
    let mut parts = marker.split_whitespace();
    let (Some(digest), Some(len), Some(mtime)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    if digest != expected {
        return false;
    }
    let Ok(meta) = std::fs::metadata(onnx_path) else {
        return false;
    };
    if len.parse::<u64>() != Ok(meta.len()) {
        return false;
    }
    let nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos());
    mtime.parse::<u128>().ok() == nanos
}

fn write_marker(model_dir: &Path, onnx_path: &Path, digest: &str) {
    if crate::paths::data_dir().is_none() {
        return;
    }
    let Ok(meta) = std::fs::metadata(onnx_path) else {
        return;
    };
    let nanos = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    // Best-effort: a read-only cache just means re-hashing next time.
    let _ = std::fs::write(
        model_dir.join(MARKER_NAME),
        format!("{digest} {} {nanos}", meta.len()),
    );
}

/// The cache root for a flat model directory. Model ids are
/// validated `owner/name` pairs, so the directory is always exactly
/// two components below the cache root — `model_dir.parent()` alone
/// is the owner directory, and using it as the root silently
/// deletes nothing.
pub fn cache_root_for(model_dir: &Path) -> Option<&Path> {
    model_dir.parent().and_then(Path::parent)
}

/// Guard at the model-load choke point. Returns `None` when the
/// load may proceed — verified, or unpinned-with-warning — and
/// `Some(message)` when it must abort: on mismatch the cache is
/// deleted for a clean refetch and the model stays unavailable.
pub fn load_guard(model_id: &str, model_dir: &Path, loaded_onnx: &Path) -> Option<String> {
    // Verify exactly the file being loaded: loaders pick the first
    // existing candidate across layouts, so an unpinned onnx sitting
    // in the snapshot (legacy cache, foreign content) would otherwise
    // shadow the verified one and load unchecked.
    if pinned_files(model_id).is_some()
        && let Ok(rel) = loaded_onnx.strip_prefix(model_dir)
    {
        let rel_str = rel.to_string_lossy();
        let pinned = pinned_files(model_id)
            .unwrap()
            .iter()
            .find(|(path, _)| *path == rel_str);
        match pinned {
            None => {
                return Some(format!(
                    "integrity verification failed for {model_id}: {rel_str} is not a pinned \
                     file — refusing to load a shadowing, unverified model file"
                ));
            }
            Some((_, expected)) => {
                if let Err(detail) = verify_onnx_marked(loaded_onnx, model_dir, expected) {
                    if detail.starts_with("expected") {
                        if let Some(cache_root) = cache_root_for(model_dir) {
                            delete_model_cache(model_id, cache_root);
                        }
                        return Some(format!(
                            "integrity verification failed for {model_id}: {rel_str}: {detail} — \
                             cache deleted, refusing to load"
                        ));
                    }
                    return Some(format!(
                        "integrity verification failed for {model_id}: {rel_str}: {detail}"
                    ));
                }
            }
        }
    }
    match verify_model_files(model_id, model_dir) {
        VerifyOutcome::Verified => None,
        VerifyOutcome::Unpinned => {
            if unpinned_models_allowed() {
                tracing::warn!(
                    "model {} is not in the integrity registry — loading UNVERIFIED content \
                     (COGZ_ALLOW_UNPINNED_MODELS opt-in)",
                    model_id
                );
                None
            } else {
                Some(format!(
                    "model {model_id} is not in the integrity registry — refusing to load \
                     unverified ONNX content. If you trust this model, set \
                     COGZ_ALLOW_UNPINNED_MODELS=1 in your environment (a per-machine decision \
                     committed repo config cannot make for you)"
                ))
            }
        }
        VerifyOutcome::Mismatch(detail) => {
            if let Some(cache_root) = cache_root_for(model_dir) {
                delete_model_cache(model_id, cache_root);
            }
            Some(format!(
                "integrity verification failed for {model_id}: {detail} — \
                 cache deleted, refusing to load unverified model"
            ))
        }
    }
}

/// Delete a model's cache artifacts after a verification failure so
/// the next auto-download re-fetches cleanly. Removes both the flat
/// symlink/dir and the hf-hub cache for the source repo. Best-effort
/// throughout: the failure to clean must never mask the mismatch.
pub fn delete_model_cache(model_id: &str, cache_root: &Path) {
    let flat = cache_root.join(model_id);
    if flat.is_symlink() || flat.exists() {
        if flat.is_dir() && !flat.is_symlink() {
            let _ = std::fs::remove_dir_all(&flat);
        } else {
            let _ = std::fs::remove_file(&flat);
        }
    }
    let (hf_source, _) = super::registry::resolve_source(model_id);
    let hf_cache = cache_root.join(format!("models--{}", hf_source.replace('/', "--")));
    if hf_cache.is_dir() {
        let _ = std::fs::remove_dir_all(&hf_cache);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_file(dir: &Path, rel: &str, content: &[u8]) {
        let path = dir.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
    }

    // Pins against fabricated content: the registry table is real, so
    // tests use a stand-in model id injected through the same code
    // path wherever possible, and table-driven cases otherwise.

    #[test]
    fn unpinned_model_reports_unpinned() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            verify_model_files("custom-user-model", dir.path()),
            VerifyOutcome::Unpinned
        );
    }

    #[test]
    fn missing_pinned_file_is_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        // bge-base pins exist; nothing on disk — must fail closed.
        let outcome = verify_model_files("BAAI/bge-base-en-v1.5", dir.path());
        assert!(matches!(outcome, VerifyOutcome::Mismatch(_)));
    }

    #[test]
    fn wrong_content_is_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        write_file(
            dir.path(),
            "model_optimized.onnx",
            b"definitely not the model",
        );
        write_file(dir.path(), "tokenizer.json", b"{}");
        write_file(dir.path(), "config.json", b"{}");
        let outcome = verify_model_files("BAAI/bge-base-en-v1.5", dir.path());
        assert!(matches!(outcome, VerifyOutcome::Mismatch(_)));
    }

    #[test]
    fn marker_roundtrip_skips_rehash_when_content_matches() {
        // Marker mechanics independent of real pins: a marker whose
        // content equals the file's actual hash validates.
        let dir = tempfile::tempdir().unwrap();
        let onnx = dir.path().join("model.onnx");
        std::fs::write(&onnx, b"fake onnx bytes").unwrap();
        let digest = sha256_file(&onnx).unwrap();
        assert!(!onnx_marker_valid(&onnx, dir.path(), &digest));
        write_marker(dir.path(), &onnx, &digest);
        assert!(onnx_marker_valid(&onnx, dir.path(), &digest));
        // Wrong expected hash never validates, marker or not.
        assert!(!onnx_marker_valid(
            &onnx,
            dir.path(),
            "0".repeat(64).as_str()
        ));
    }

    #[test]
    fn in_place_replacement_invalidates_the_marker() {
        // The staleness regression: a valid marker must not survive
        // the ONNX file being swapped underneath it.
        let dir = tempfile::tempdir().unwrap();
        let onnx = dir.path().join("model.onnx");
        std::fs::write(&onnx, b"original onnx bytes").unwrap();
        let digest = sha256_file(&onnx).unwrap();
        write_marker(dir.path(), &onnx, &digest);
        assert!(onnx_marker_valid(&onnx, dir.path(), &digest));
        // Replace in place — different length AND mtime both change.
        std::thread::sleep(std::time::Duration::from_millis(5));
        std::fs::write(&onnx, b"substituted").unwrap();
        assert!(!onnx_marker_valid(&onnx, dir.path(), &digest));
    }

    #[test]
    fn load_guard_refuses_unpinned_shadowing_file() {
        // A foreign onnx sitting in the snapshot must not load just
        // because the pinned files verify — the loaded file itself
        // must be a pinned one.
        let dir = tempfile::tempdir().unwrap();
        let model_dir = dir.path().join("BAAI/bge-base-en-v1.5");
        std::fs::create_dir_all(&model_dir).unwrap();
        // Shadowing file at a layout position with no pin behind it.
        let shadow = model_dir.join("model_optimized_avx2.onnx");
        std::fs::write(&shadow, b"foreign content").unwrap();
        let msg = load_guard("BAAI/bge-base-en-v1.5", &model_dir, &shadow);
        assert!(
            msg.as_deref()
                .is_some_and(|m| m.contains("not a pinned file")),
            "shadowing file must be refused: {msg:?}"
        );
    }

    #[test]
    fn load_guard_unpinned_model_refused_without_optin() {
        // Env can't be safely mutated in-process with parallel tests,
        // so this only asserts the default posture: unpinned refuses.
        if std::env::var_os("COGZ_ALLOW_UNPINNED_MODELS").is_some() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let model_dir = dir.path().join("custom-org/custom-model");
        std::fs::create_dir_all(&model_dir).unwrap();
        let onnx = model_dir.join("model.onnx");
        std::fs::write(&onnx, b"anything").unwrap();
        let msg = load_guard("custom-org/custom-model", &model_dir, &onnx);
        assert!(
            msg.as_deref()
                .is_some_and(|m| m.contains("COGZ_ALLOW_UNPINNED_MODELS")),
            "unpinned model must refuse with opt-in guidance: {msg:?}"
        );
    }

    #[test]
    fn delete_model_cache_removes_flat_and_hf_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let flat = dir.path().join("BAAI/bge-base-en-v1.5");
        std::fs::create_dir_all(&flat).unwrap();
        let hf = dir.path().join("models--Qdrant--bge-base-en-v1.5-onnx-Q");
        std::fs::create_dir_all(&hf).unwrap();
        delete_model_cache("BAAI/bge-base-en-v1.5", dir.path());
        assert!(!flat.exists());
        assert!(!hf.exists());
    }
}
