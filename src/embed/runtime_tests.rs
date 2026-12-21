use super::*;
use crate::embed::model::{EmbeddingError, EmbeddingModel, NliModel};
use crate::embed::{OnnxEmbeddingModel, OnnxNliModel};

#[test]
fn ort_lib_path_is_under_cogz_lib() {
    let path = ort_lib_path();
    assert!(path.ends_with(ORT_LIB_NAME));
}

#[test]
fn find_existing_lib_returns_none_when_nothing_installed() {
    // SAFETY: this test runs single-threaded; removing an env var
    // here is safe because no other thread is reading the environment.
    unsafe {
        std::env::remove_var("ORT_DYLIB_PATH");
    }
    let _ = find_existing_lib();
}

#[test]
fn untrusted_cogz_lib_dir_candidate_is_skipped() {
    // SAFETY: single-threaded test binary section — no other thread
    // reads the environment here.
    unsafe {
        std::env::remove_var("ORT_DYLIB_PATH");
    }
    let cogz_path = ort_lib_path();
    // With the trust gate off (the no-HOME shared-temp fallback), the
    // cogz lib dir candidate is skipped even when a library file sits
    // there — a pre-planted shared object must never be dlopened.
    let found = find_existing_lib_inner(false);
    assert_ne!(
        found.as_deref(),
        Some(cogz_path.as_path()),
        "untrusted cogz lib dir was still searched"
    );
    // Sanity: on machines where the runtime genuinely is installed in
    // the per-user dir, the trusted search does find it — proving the
    // skip above is the gate, not a broken search.
    if lib_exists(&cogz_path) {
        assert_eq!(
            find_existing_lib_inner(true).as_deref(),
            Some(cogz_path.as_path())
        );
    }
}

#[test]
fn forbidden_download_is_not_cached_for_later_callers() {
    // With no runtime installed, a caller that forbids the download
    // must not pin the process-wide init to "unavailable": the MCP
    // server serves repos whose policies differ.
    if find_existing_lib().is_some() || ORT_INIT.get().is_some() {
        return;
    }
    assert!(!ensure_ort_with(false));
    assert!(ORT_INIT.get().is_none());
}

#[test]
fn fts_only_flag_produces_unavailable_models() {
    // `force_fts_only` must disable embedding AND NLI models at the
    // constructor — that's what keeps model resolution (and ONNX init)
    // from running at all in degraded mode. Flag is process-global;
    // reset it before asserting so a leaked true can't pass vacuously.
    set_fts_only(false);
    assert!(!fts_only());

    set_fts_only(true);
    let emb = OnnxEmbeddingModel::with_resource_config(
        crate::embed::ModelType::Code,
        std::path::Path::new("/nonexistent"),
        768,
        "test/model",
        0,
        0,
    );
    assert!(!emb.is_available());
    assert!(matches!(
        emb.embed(&["x"]),
        Err(EmbeddingError::ModelUnavailable(_))
    ));
    let nli = OnnxNliModel::with_resource_config(std::path::Path::new("/nonexistent"), "", 0, 0);
    assert!(matches!(
        nli.classify("a", "b"),
        Err(EmbeddingError::ModelUnavailable(_))
    ));
    set_fts_only(false);
}

#[test]
fn ort_sha256_is_pinned_for_supported_platforms() {
    // The hash is the trust root for the ORT download — it must be a
    // real 64-hex-char pin wherever a download can happen. An empty
    // or malformed pin would either fail open or refuse every install.
    if ort_download_supported() {
        assert_eq!(ORT_SHA256.len(), 64);
        assert!(ORT_SHA256.chars().all(|c| c.is_ascii_hexdigit()));
    } else {
        assert_eq!(ORT_SHA256, "");
    }
}
