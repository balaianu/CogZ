use crate::config::Config;
use crate::embed::model::{EmbeddingError, EmbeddingModel, NliModel};
use crate::mcp::server::CogzServer;

fn make_repo(root: &std::path::Path, edit: impl FnOnce(&mut Config)) -> String {
    let cogz_dir = root.join(".cogz");
    std::fs::create_dir_all(&cogz_dir).unwrap();
    let mut config = Config::default_for("test-project");
    // Never let a test reach the network for the ONNX Runtime.
    config.embedding.auto_download = false;
    edit(&mut config);
    std::fs::write(
        cogz_dir.join("config.toml"),
        toml::to_string(&config).unwrap(),
    )
    .unwrap();
    crate::storage::Storage::open(&cogz_dir.join("cogz.db"), config.embedding.dimension).unwrap();
    root.to_string_lossy().into_owned()
}

fn is_fts_only_stub(result: Result<Vec<Vec<f32>>, EmbeddingError>) -> bool {
    matches!(result, Err(EmbeddingError::ModelUnavailable(msg)) if msg.contains("FTS-only"))
}

#[test]
fn model_settings_stay_with_their_repo() {
    let a_dir = tempfile::tempdir().unwrap();
    let b_dir = tempfile::tempdir().unwrap();
    let models = tempfile::tempdir().unwrap();
    let a = make_repo(a_dir.path(), |c| c.embedding.force_fts_only = true);
    let b = make_repo(b_dir.path(), |c| c.embedding.code_embeddings = false);

    let server = CogzServer::with_models_dir_only(models.path());
    // Open order matters for the bug this guards: the last-opened repo
    // used to decide model policy for every repo in the process.
    let state_a = server.resolve_repo(&a).unwrap();
    let state_b = server.resolve_repo(&b).unwrap();

    assert!(is_fts_only_stub(state_a.query_model.embed(&["q"])));
    assert!(is_fts_only_stub(state_a.code_model.embed(&["q"])));
    assert!(matches!(
        state_a.nli_model.classify("a", "b"),
        Err(EmbeddingError::ModelUnavailable(msg)) if msg.contains("FTS-only")
    ));

    assert!(
        !is_fts_only_stub(state_b.query_model.embed(&["q"])),
        "repo B's knowledge model must not inherit repo A's force_fts_only"
    );
    assert!(is_fts_only_stub(state_b.code_model.embed(&["q"])));
}
