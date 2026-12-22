//! B4 regression: modify-then-revert must not be invisible. A file
//! edited, reindexed by the save hook, then reverted to its baseline
//! content produces an empty git diff — but the index still carries
//! the intermediate content. Content-aware drift detection must catch
//! what the HEAD-SHA baseline cannot see.

use std::fs;
use std::path::Path;

use cogz::config::Config;
use cogz::index;
use cogz::storage::Storage;

fn init_git_repo(dir: &Path) {
    git2::Repository::init(dir).unwrap();
    let repo = git2::Repository::open(dir).unwrap();
    let mut config = repo.config().unwrap();
    config.set_str("user.name", "test").unwrap();
    config.set_str("user.email", "test@test.com").unwrap();
}

fn commit_all(dir: &Path) {
    let repo = git2::Repository::open(dir).unwrap();
    let mut index = repo.index().unwrap();
    index
        .add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
        .unwrap();
    index.write().unwrap();
    let tree_oid = index.write_tree().unwrap();
    let tree = repo.find_tree(tree_oid).unwrap();
    let sig = repo.signature().unwrap();
    let parents: Vec<_> = repo
        .head()
        .iter()
        .filter_map(|h| h.peel_to_commit().ok())
        .collect();
    let parent_refs: Vec<&git2::Commit> = parents.iter().collect();
    repo.commit(Some("HEAD"), &sig, &sig, "commit", &tree, &parent_refs)
        .unwrap();
}

fn indexed_fn_body(storage: &Storage) -> String {
    let conn = storage.conn();
    conn.query_row(
        "SELECT content FROM entities WHERE type = 'function' AND status = 'active' LIMIT 1",
        [],
        |r| r.get::<_, String>(0),
    )
    .unwrap()
}

fn setup_indexed_repo() -> (tempfile::TempDir, Storage, Config) {
    let dir = tempfile::tempdir().unwrap();
    init_git_repo(dir.path());
    fs::create_dir_all(dir.path().join("src")).unwrap();
    fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn greet() -> &'static str { \"hello\" }\n",
    )
    .unwrap();
    fs::create_dir_all(dir.path().join(".cogz")).unwrap();
    fs::write(
        dir.path().join(".cogz/config.toml"),
        cogz::config::default_toml("test-project"),
    )
    .unwrap();
    commit_all(dir.path());

    let config = Config::default_for("test-project");
    let storage = Storage::open_memory().unwrap();
    index::index_code(&storage, dir.path(), &config);
    // The CLI layer establishes the baseline after the first index —
    // reindex_code itself never writes it on the full-scan path.
    index::baseline::update_baseline(&storage, dir.path());
    (dir, storage, config)
}

#[test]
fn modify_hook_revert_is_reindexed() {
    let (dir, storage, config) = setup_indexed_repo();
    let before = indexed_fn_body(&storage);
    assert!(before.contains("hello"), "baseline content indexed");

    // Edit the file and simulate the save hook's exact-file reindex.
    fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn greet() -> &'static str { \"INTERMEDIATE\" }\n",
    )
    .unwrap();
    index::reindex_single_file(&storage, dir.path(), "src/lib.rs", &config.index);
    assert!(
        indexed_fn_body(&storage).contains("INTERMEDIATE"),
        "hook reindex picks up the edit"
    );

    // Revert the file to its baseline content. Git diff vs baseline
    // is now empty — the modify-then-revert trap.
    fs::write(
        dir.path().join("src/lib.rs"),
        "pub fn greet() -> &'static str { \"hello\" }\n",
    )
    .unwrap();

    // Sanity: no commit happened, so HEAD == baseline and the git
    // diff is genuinely empty — this pins the trap. Without
    // content-aware detection the index keeps the intermediate
    // content forever.
    let baseline = index::baseline::read_baseline(&storage);
    let diff = index::detection::detect_changed_files(dir.path(), baseline.as_deref());
    assert!(
        diff.as_ref().is_none_or(|d| d.is_empty()),
        "test premise broken: git diff must be empty after the revert, got {:?}",
        diff.map(|d| d.len())
    );
    index::reindex_code(&storage, dir.path(), &config);

    let after = indexed_fn_body(&storage);
    assert!(
        after.contains("hello") && !after.contains("INTERMEDIATE"),
        "index must return to baseline content, got: {}",
        &after[..after.len().min(120)]
    );
}
