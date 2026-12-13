//! Validates the registry integrity pins against the real model
//! cache — the maintenance harness for pin updates. When a model
//! revision is intentionally bumped, recompute pins from a cache
//! known to be good, update the registry table, then run this to
//! confirm every cached model verifies.
//!
//! Ignored by default — needs the real ONNX models in the per-user
//! cache. Run: `cargo test --test test_pin_validation -- --ignored --nocapture`

#[test]
#[ignore = "needs the real per-user model cache"]
fn real_cached_models_verify() {
    let base = cogz::embed::models_dir();
    let mut checked = 0;
    for id in [
        "nomic-ai/CodeRankEmbed-int8",
        "BAAI/bge-base-en-v1.5",
        "BAAI/bge-small-en-v1.5",
        "cross-encoder/nli-deberta-v3-xsmall",
    ] {
        let dir = base.join(id);
        if !dir.exists() {
            eprintln!("skip {id}: not cached");
            continue;
        }
        let outcome = cogz::embed::verify::verify_model_files(id, &dir);
        eprintln!("{id}: {outcome:?}");
        assert_eq!(
            outcome,
            cogz::embed::verify::VerifyOutcome::Verified,
            "real cache failed verification for {id}"
        );
        checked += 1;
    }
    assert!(checked >= 2, "too few models cached to validate: {checked}");
}
