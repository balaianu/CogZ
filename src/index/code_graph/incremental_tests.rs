//! Incremental edge-sync regression tests: edges must survive
//! incremental reindex exactly as the full scan produced them.

use super::sync_code_edges_incremental;
use super::tests::index_files;
use crate::index::sync::sync_code_entities_incremental;
use crate::index::tree_sitter::{Language, extract_all};
use crate::storage::Storage;

#[test]
fn incremental_reindex_preserves_import_edges() {
    let storage = Storage::open_memory().unwrap();

    let utils_code = "pub fn helper() {}\n";
    let main_code = "use utils::helper;\nfn main() { helper(); }\n";

    let files = vec![
        (
            std::path::PathBuf::from("src/utils.rs"),
            utils_code.to_string(),
            Language::Rust,
        ),
        (
            std::path::PathBuf::from("src/main.rs"),
            main_code.to_string(),
            Language::Rust,
        ),
    ];

    index_files(&storage, &files);

    let imports_after_full: i64 = {
        let conn = storage.conn();
        conn.query_row(
            "SELECT COUNT(*) FROM edges WHERE edge_type = 'imports'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert!(
        imports_after_full >= 1,
        "expected at least 1 imports edge after full index, got {imports_after_full}"
    );

    // Incremental reindex: re-parse main.rs only (the importing file).
    let changed = vec![(
        std::path::PathBuf::from("src/main.rs"),
        main_code.to_string(),
        Language::Rust,
    )];

    let mut entities_by_file = Vec::new();
    let mut raw_edges_by_file = Vec::new();
    for (path, source, lang) in &changed {
        let (entities, raw_edges) = extract_all(path, source, *lang);
        let path_str = crate::index::path_to_string(path);
        entities_by_file.push((path_str.clone(), entities));
        raw_edges_by_file.push((path_str, raw_edges));
    }
    sync_code_entities_incremental(&storage, &entities_by_file);
    sync_code_edges_incremental(&storage, &entities_by_file, &raw_edges_by_file);

    let imports_after_incremental: i64 = {
        let conn = storage.conn();
        conn.query_row(
            "SELECT COUNT(*) FROM edges WHERE edge_type = 'imports'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert!(
        imports_after_incremental >= 1,
        "import edges should survive incremental reindex, got {imports_after_incremental}"
    );
}

#[test]
fn incremental_reindex_preserves_method_call_edges() {
    // Method calls are extracted with a qualified source (`Point::open`),
    // which the full-scan name map keys directly. The incremental map
    // must build the same keys from DB state or every incremental pass
    // drops edges sourced from method bodies.
    let storage = Storage::open_memory().unwrap();

    let code = "pub struct Point;\n\
                impl Point {\n\
                \x20   pub fn open(&self) { helper(); }\n\
                }\n\
                pub fn helper() {}\n";
    let files = vec![(
        std::path::PathBuf::from("src/model.rs"),
        code.to_string(),
        Language::Rust,
    )];
    index_files(&storage, &files);

    let calls_after_full: i64 = {
        let conn = storage.conn();
        conn.query_row(
            "SELECT COUNT(*) FROM edges WHERE edge_type = 'calls'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert!(
        calls_after_full >= 1,
        "expected method call edge after full index, got {calls_after_full}"
    );

    let changed = vec![(
        std::path::PathBuf::from("src/model.rs"),
        code.to_string(),
        Language::Rust,
    )];
    let mut entities_by_file = Vec::new();
    let mut raw_edges_by_file = Vec::new();
    for (path, source, lang) in &changed {
        let (entities, raw_edges) = extract_all(path, source, *lang);
        let path_str = crate::index::path_to_string(path);
        entities_by_file.push((path_str.clone(), entities));
        raw_edges_by_file.push((path_str, raw_edges));
    }
    sync_code_entities_incremental(&storage, &entities_by_file);
    sync_code_edges_incremental(&storage, &entities_by_file, &raw_edges_by_file);

    let calls_after_incremental: i64 = {
        let conn = storage.conn();
        conn.query_row(
            "SELECT COUNT(*) FROM edges WHERE edge_type = 'calls'",
            [],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(
        calls_after_full, calls_after_incremental,
        "incremental reindex must not erode method call edges"
    );
}
