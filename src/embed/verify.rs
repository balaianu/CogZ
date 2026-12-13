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
    /// The model has no pins — custom or unregistered. Callers warn
    /// and proceed; it is unverified by construction.
    Unpinned,
    /// A pinned file is missing or hash-mismatched.
    Mismatch(String),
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
        if onnx_marker_valid(&path, model_dir, expected) {
            continue;
        }
        match sha256_file(&path) {
            Ok(actual) if actual == *expected => {
                write_marker(model_dir, expected);
            }
            Ok(actual) => {
                return VerifyOutcome::Mismatch(format!(
                    "{rel}: expected {expected}, got {actual}"
                ));
            }
            Err(e) => {
                return VerifyOutcome::Mismatch(format!("{rel}: unreadable: {e}"));
            }
        }
    }
    VerifyOutcome::Verified
}

fn onnx_marker_valid(onnx_path: &Path, model_dir: &Path, expected: &str) -> bool {
    let Ok(marker) = std::fs::read_to_string(model_dir.join(MARKER_NAME)) else {
        return false;
    };
    if marker.trim() != expected {
        return false;
    }
    // A marker outliving its model file is worse than useless — but
    // the file existing is all we can cheaply assert; content is
    // re-verified whenever the marker is absent or wrong.
    onnx_path.exists()
}

fn write_marker(model_dir: &Path, digest: &str) {
    // Best-effort: a read-only cache just means re-hashing next time.
    let _ = std::fs::write(model_dir.join(MARKER_NAME), digest);
}

/// Guard at the model-load choke point. Returns `None` when the
/// load may proceed — verified, or unpinned-with-warning — and
/// `Some(message)` when it must abort: on mismatch the cache is
/// deleted for a clean refetch and the model stays unavailable.
pub fn load_guard(model_id: &str, model_dir: &Path) -> Option<String> {
    match verify_model_files(model_id, model_dir) {
        VerifyOutcome::Verified => None,
        VerifyOutcome::Unpinned => {
            tracing::warn!(
                "model {} is not in the integrity registry — loading UNVERIFIED content",
                model_id
            );
            None
        }
        VerifyOutcome::Mismatch(detail) => {
            if let Some(cache_root) = model_dir.parent() {
                delete_model_cache(model_id, cache_root);
            }
            Some(format!(
                "integrity verification failed for {model_id}: {detail} —                  cache deleted, refusing to load unverified model"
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
        write_marker(dir.path(), &digest);
        assert!(onnx_marker_valid(&onnx, dir.path(), &digest));
        // Wrong expected hash never validates, marker or not.
        assert!(!onnx_marker_valid(
            &onnx,
            dir.path(),
            "0".repeat(64).as_str()
        ));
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
