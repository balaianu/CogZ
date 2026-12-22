//! B2 regression: write failures inside the reindex pipeline must be
//! visible to the caller. Before the fix, entity/edge/auto-link write
//! failures only logged a warning — the caller saw success counts and
//! advanced the baseline commit, permanently skipping the files whose
//! writes never landed. Fault injection here is blunt but honest:
//! dropping a table forces every dependent write to fail.

use cogz::index::tree_sitter::{Language, extract_all};
use cogz::index::{auto_link, code_graph, sync};
use cogz::storage::Storage;

fn rust_entities() -> Vec<(String, Vec<cogz::index::tree_sitter::CodeEntity>)> {
    let code = "pub fn alpha() { beta(); }\npub fn beta() {}\n";
    let (entities, _raw) = extract_all(std::path::Path::new("a.rs"), code, Language::Rust);
    vec![("a.rs".to_string(), entities)]
}

#[test]
fn entity_sync_reports_write_failures() {
    let storage = Storage::open_memory().unwrap();
    let entities = rust_entities();
    // Baseline: healthy DB reports no write failures.
    let ok = sync::sync_code_entities_incremental(&storage, &entities);
    assert!(
        !ok.had_write_failures,
        "healthy sync must not report failures"
    );

    // Fault: entities table gone — every insert fails.
    {
        let conn = storage.conn();
        conn.execute_batch("DROP TABLE entities").unwrap();
    }
    let broken = sync::sync_code_entities_incremental(&storage, &entities);
    assert!(
        broken.had_write_failures,
        "dropped entities table must surface as write failures, not silent skips"
    );
}

#[test]
fn edge_sync_reports_write_failures() {
    let storage = Storage::open_memory().unwrap();
    let entities = rust_entities();
    sync::sync_code_entities_incremental(&storage, &entities);

    // Healthy edge sync succeeds.
    let raw: Vec<(String, Vec<cogz::index::tree_sitter::RawEdge>)> = vec![];
    assert!(code_graph::sync_code_edges(&storage, &entities, &raw));

    {
        let conn = storage.conn();
        conn.execute_batch("DROP TABLE edges").unwrap();
    }
    assert!(
        !code_graph::sync_code_edges(&storage, &entities, &raw),
        "dropped edges table must surface as failure"
    );
}

#[test]
fn auto_link_reports_write_failures() {
    let storage = Storage::open_memory().unwrap();
    assert!(auto_link::sync_auto_links(&storage).is_some());
    {
        let conn = storage.conn();
        conn.execute_batch("DROP TABLE edges").unwrap();
    }
    assert!(
        auto_link::sync_auto_links(&storage).is_none(),
        "dropped edges table must surface as failure"
    );
}

#[test]
fn reindex_aggregates_write_failures_and_blocks_baseline() {
    let tmp = std::env::temp_dir().join(format!("cogz-b2-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    std::fs::write(tmp.join("a.rs"), "pub fn alpha() {}\n").unwrap();

    let storage = Storage::open_memory().unwrap();
    let changed = vec![cogz::index::git_diff::ChangedFile {
        path: std::path::PathBuf::from("a.rs"),
        change: cogz::index::git_diff::ChangeType::Added,
    }];

    // Healthy reindex: no failures, baseline may advance.
    let ok = cogz::index::reindex::reindex_files(&storage, &tmp, &changed, 1_000_000);
    assert!(
        !ok.had_failures(),
        "healthy reindex must report no failures"
    );
    assert!(cogz::index::baseline::should_update_baseline(
        ok.had_failures()
    ));

    // Fault injection: writes cannot land.
    {
        let conn = storage.conn();
        conn.execute_batch("DROP TABLE edges; DROP TABLE entities")
            .unwrap();
    }
    let broken = cogz::index::reindex::reindex_files(&storage, &tmp, &changed, 1_000_000);
    assert!(
        broken.had_write_failures,
        "write failures must be visible on the reindex result"
    );
    assert!(
        !cogz::index::baseline::should_update_baseline(broken.had_failures()),
        "baseline must not advance — advancing permanently skips the failed files"
    );

    std::fs::remove_dir_all(&tmp).ok();
}
