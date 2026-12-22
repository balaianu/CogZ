//! Containment regression tests for exact-file and incremental indexing.
//!
//! `reindex_single_file` is reachable from the exposed `capture_event`
//! MCP tool, so path escapes and policy bypasses are attack inputs,
//! not clerical errors.

use cogz::config::Config;
use cogz::index;
use cogz::storage::{self, Storage};

fn default_index_config() -> cogz::config::IndexConfig {
    Config::default_for("test-project").index
}

fn count_entities_at(storage: &Storage, file_path: &str) -> i64 {
    let conn = storage.conn();
    conn.query_row(
        "SELECT COUNT(*) FROM entities WHERE file_path = ?1",
        [file_path],
        |r| r.get(0),
    )
    .unwrap()
}

fn write_source_at(root: &std::path::Path, rel: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, "def helper():\n    return 1\n").unwrap();
}

fn init_git_repo(dir: &std::path::Path) {
    git2::Repository::init(dir).unwrap();
    let repo = git2::Repository::open(dir).unwrap();
    let mut config = repo.config().unwrap();
    config.set_str("user.name", "test").unwrap();
    config.set_str("user.email", "test@test.com").unwrap();
}

fn commit_all(dir: &std::path::Path) -> String {
    let repo = git2::Repository::open(dir).unwrap();
    let mut index = repo.index().unwrap();
    index
        .add_all(["*"].iter(), git2::IndexAddOption::DEFAULT, None)
        .unwrap();
    index.write().unwrap();
    let tree_oid = index.write_tree().unwrap();
    let tree = repo.find_tree(tree_oid).unwrap();
    let sig = repo.signature().unwrap();
    let head = repo.head().ok();
    let parents: Vec<_> = head
        .iter()
        .filter_map(|h| h.peel_to_commit().ok())
        .collect();
    let parent_refs: Vec<&git2::Commit> = parents.iter().collect();
    let commit = repo
        .commit(Some("HEAD"), &sig, &sig, "commit", &tree, &parent_refs)
        .unwrap();
    commit.to_string()
}

fn write_file(dir: &std::path::Path, rel: &str, content: &str) {
    let path = dir.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

#[test]
fn reindex_single_file_relativizes_absolute_hook_path() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/foo.py"), "def helper():\n    return 1\n").unwrap();

    let storage = Storage::open_memory().unwrap();
    let abs = root.join("src/foo.py").to_string_lossy().to_string();
    cogz::index::reindex_single_file(&storage, root, &abs, &default_index_config());

    let conn = storage.conn();
    let ghost: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM entities WHERE file_path LIKE '/%'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let rel: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM entities WHERE file_path = 'src/foo.py'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(ghost, 0, "absolute path must not mint ghost entities");
    assert!(rel > 0, "entities should key on the repo-relative path");
}

#[test]
fn reindex_single_file_normalizes_dot_relative_path() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/foo.py"), "def helper():\n    return 1\n").unwrap();

    let storage = Storage::open_memory().unwrap();
    cogz::index::reindex_single_file(&storage, root, "./src/foo.py", &default_index_config());

    let conn = storage.conn();
    let rel: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM entities WHERE file_path = 'src/foo.py'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        rel > 0,
        "'./' prefix must normalize to the canonical relative path"
    );
}

#[test]
fn reindex_single_file_rejects_parent_dir_escape() {
    // `../` input must index nothing: this entry point is reachable
    // from the exposed capture_event MCP tool, so the escape shape is
    // an attack input, not a clerical error.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    write_source_at(dir.path(), "outside.py");

    let storage = Storage::open_memory().unwrap();
    for escape in ["../outside.py", "src/../../outside.py", "./../outside.py"] {
        cogz::index::reindex_single_file(&storage, &root, escape, &default_index_config());
    }

    let conn = storage.conn();
    let total: i64 = conn
        .query_row("SELECT COUNT(*) FROM entities", [], |r| r.get(0))
        .unwrap();
    assert_eq!(total, 0, "no escape variant may index anything");
}

#[test]
fn reindex_single_file_rejects_absolute_path_outside_repo() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    write_source_at(dir.path(), "outside.py");

    let storage = Storage::open_memory().unwrap();
    let abs = dir.path().join("outside.py").to_string_lossy().to_string();
    cogz::index::reindex_single_file(&storage, &root, &abs, &default_index_config());
    // A lexical `/repo/../outside.py` shape must fail closed too —
    // canonicalization decides containment, not string prefixes.
    let tricky = root.join("../outside.py").to_string_lossy().to_string();
    cogz::index::reindex_single_file(&storage, &root, &tricky, &default_index_config());

    let conn = storage.conn();
    let total: i64 = conn
        .query_row("SELECT COUNT(*) FROM entities", [], |r| r.get(0))
        .unwrap();
    assert_eq!(total, 0);
}

#[test]
fn reindex_single_file_respects_gitignore_and_deny() {
    // The exact-file path bypasses the scan walker, so scan policy must
    // be re-applied: a gitignored or deny-listed file is precisely where
    // local secrets live, and a save hook must not index it.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join(".gitignore"), "secret.py\n").unwrap();
    write_source_at(root, "secret.py");
    write_source_at(root, "denied.py");
    write_source_at(root, "ok.py");

    let mut config = default_index_config();
    config.deny = vec!["denied.py".to_string()];
    let storage = Storage::open_memory().unwrap();
    for f in ["secret.py", "denied.py", "ok.py"] {
        cogz::index::reindex_single_file(&storage, root, f, &config);
    }

    assert_eq!(count_entities_at(&storage, "secret.py"), 0);
    assert_eq!(count_entities_at(&storage, "denied.py"), 0);
    assert!(count_entities_at(&storage, "ok.py") > 0);
}

#[test]
fn reindex_single_file_allow_overrides_gitignore() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join(".git")).unwrap();
    std::fs::write(root.join(".gitignore"), "generated/\n").unwrap();
    write_source_at(root, "generated/code.py");

    let mut config = default_index_config();
    config.allow = vec!["generated/*.py".to_string()];
    let storage = Storage::open_memory().unwrap();
    cogz::index::reindex_single_file(&storage, root, "generated/code.py", &config);

    assert!(count_entities_at(&storage, "generated/code.py") > 0);
}

#[test]
fn reindex_single_file_skips_hidden_and_cogz_paths() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write_source_at(root, ".hidden.py");
    write_source_at(root, ".cogz/scratch.py");

    let storage = Storage::open_memory().unwrap();
    for f in [".hidden.py", ".cogz/scratch.py"] {
        cogz::index::reindex_single_file(&storage, root, f, &default_index_config());
    }

    let conn = storage.conn();
    let total: i64 = conn
        .query_row("SELECT COUNT(*) FROM entities", [], |r| r.get(0))
        .unwrap();
    assert_eq!(total, 0);
}
#[test]
fn incremental_reindex_respects_deny_list() {
    // Git reports every changed tracked file; scan policy is the single
    // source of truth for what may be indexed. A deny-listed file must
    // not re-enter the index through the incremental path.
    let dir = tempfile::tempdir().unwrap();
    init_git_repo(dir.path());
    write_file(dir.path(), "secret.py", "def secret():\n    return 1\n");
    write_file(dir.path(), "ok.py", "def ok():\n    return 2\n");
    write_file(
        dir.path(),
        ".cogz/config.toml",
        &cogz::config::default_toml("test-project"),
    );
    let sha = commit_all(dir.path());

    let db_path = dir.path().join(".cogz/cogz.db");
    let storage = Storage::open(&db_path, 768).unwrap();
    let mut config = Config::default_for("test-project");
    config.index.deny = vec!["secret.py".to_string()];
    cogz::index::index_code(&storage, dir.path(), &config);
    {
        let conn = storage.conn();
        storage::set_meta(&conn, "last_indexed_commit", &sha).unwrap();
    }

    let count = |storage: &Storage, path: &str| {
        let conn = storage.conn();
        conn.query_row(
            "SELECT COUNT(*) FROM entities WHERE file_path = ?1 AND status != 'stale'",
            [path],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
    };
    assert_eq!(count(&storage, "secret.py"), 0, "full scan must deny");
    assert!(count(&storage, "ok.py") > 0);

    // Modify both and reindex incrementally — the denied file must not
    // slip in through the git-diff path.
    write_file(dir.path(), "secret.py", "def secret():\n    return 3\n");
    write_file(dir.path(), "ok.py", "def ok():\n    return 4\n");
    let result = cogz::index::reindex_code(&storage, dir.path(), &config);
    assert!(result.incremental);

    assert_eq!(count(&storage, "secret.py"), 0, "incremental must deny");
    let conn = storage.conn();
    let ok_content: String = conn
        .query_row(
            "SELECT content FROM entities WHERE file_path = 'ok.py' AND type = 'file'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(ok_content.contains("return 4"), "ok.py must reindex");
}
