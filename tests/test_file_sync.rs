//! Integration tests for file → DB synchronization.
//!
//! Tests the full file sync pipeline: create files, index, verify DB
//! entities; edit files, reindex, verify updates; delete files,
//! reindex, verify stale marking; verify rebuildability.

use std::path::{Path, PathBuf};

use cogz::files::sync::SyncError;
use cogz::files::{content_hash, scan_entity_files, sync_all, sync_incremental, sync_single_file};
use cogz::storage::{self, Storage};

fn setup_storage() -> Storage {
    Storage::open_memory().unwrap()
}

fn write_file(dir: &Path, rel_path: &str, content: &str) -> PathBuf {
    let path = dir.join(rel_path);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, content).unwrap();
    path
}

fn knowledge_file(id: &str, title: &str, category: &str, body: &str) -> String {
    format!(
        "---\nid: {}\ntitle: \"{}\"\ntype: knowledge\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: []\ncategory: {}\n---\n\n{}",
        id, title, category, body
    )
}

fn rule_file(id: &str, title: &str, body: &str) -> String {
    format!(
        "---\nid: {}\ntitle: \"{}\"\ntype: rule\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: []\n---\n\n{}",
        id, title, body
    )
}

fn observation_file(id: &str, title: &str, body: &str) -> String {
    format!(
        "---\nid: {}\ntitle: \"{}\"\ntype: observation\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: []\nsource: agent\nconfidence: 0.5\n---\n\n{}",
        id, title, body
    )
}

#[test]
fn content_hash_is_deterministic() {
    let h1 = content_hash("hello world");
    let h2 = content_hash("hello world");
    assert_eq!(h1, h2);
}

#[test]
fn content_hash_differs_for_different_content() {
    let h1 = content_hash("hello");
    let h2 = content_hash("world");
    assert_ne!(h1, h2);
}

#[test]
fn scan_finds_entity_files() {
    let dir = tempfile::tempdir().unwrap();
    write_file(dir.path(), "knowledge/arch/test.md", "content");
    write_file(dir.path(), "rules/test-rule.md", "content");
    write_file(dir.path(), "observations/2026-08/abc.md", "content");
    write_file(dir.path(), "knowledge/arch/notmd.txt", "content");

    let files = scan_entity_files(dir.path());
    assert_eq!(files.len(), 3); // notmd.txt excluded
}

#[test]
fn sync_creates_new_entities() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    write_file(
        dir.path(),
        "knowledge/architecture/overview.md",
        &knowledge_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000001",
            "Overview",
            "architecture",
            "System overview",
        ),
    );
    write_file(
        dir.path(),
        "rules/use-sqlite.md",
        &rule_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000003",
            "Use SQLite",
            "Always use SQLite",
        ),
    );

    let result = sync_all(&storage, dir.path());

    assert_eq!(result.created, 2);
    assert_eq!(result.errors.len(), 0);

    let conn = storage.conn();
    assert_eq!(storage::crud::count_all(&conn).unwrap(), 2);
}

#[test]
fn sync_rejects_file_containing_secret() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    // Files can arrive by hand edit or git pull — outside the MCP
    // secret scan — so the sync boundary must scan too.
    write_file(
        dir.path(),
        "knowledge/gotchas/leaked.md",
        &knowledge_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000042",
            "Leaked credential example",
            "gotchas",
            "The service reads its key from config: api_key = \"xK9mPq2vLw8nB4zR\"",
        ),
    );

    let result = sync_all(&storage, dir.path());

    assert_eq!(result.created, 0);
    assert_eq!(result.errors.len(), 1);
    let conn = storage.conn();
    assert_eq!(storage::crud::count_all(&conn).unwrap(), 0);
}

#[test]
fn sync_rejects_file_with_secret_in_frontmatter() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    // Scanning title+body alone misses secrets in other frontmatter
    // fields — the serialized file is the scan boundary.
    write_file(
        dir.path(),
        "knowledge/gotchas/leaked-fm.md",
        "---\nid: a1b2c3d4-e5f6-4789-abcd-000000000043\ntitle: \"Deploy notes\"\ntype: knowledge\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: []\ncategory: gotchas\ndeploy_key: glpat-\x5ax9Qw8Er7Ty6Ui5Op4As\n---\n\nRotate the deploy key quarterly.",
    );

    let result = sync_all(&storage, dir.path());

    assert_eq!(result.created, 0);
    assert_eq!(result.errors.len(), 1);
    assert!(matches!(
        result.errors[0].error,
        SyncError::SecretDetected(_)
    ));
    let conn = storage.conn();
    assert_eq!(storage::crud::count_all(&conn).unwrap(), 0);
}

#[test]
fn sync_duplicate_id_first_wins_no_flip_flop() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();
    let id = "a1b2c3d4-e5f6-4789-abcd-000000000055";

    // `a-dup.md` sorts before `b-dup.md` — sorted scan order makes
    // the winner deterministic across syncs.
    write_file(
        dir.path(),
        "knowledge/gotchas/a-dup.md",
        &knowledge_file(id, "Winner", "gotchas", "first body"),
    );
    write_file(
        dir.path(),
        "knowledge/gotchas/b-dup.md",
        &knowledge_file(id, "Loser", "gotchas", "second body"),
    );

    for round in 1..=2 {
        let result = sync_all(&storage, dir.path());
        let conn = storage.conn();

        assert_eq!(storage::crud::count_all(&conn).unwrap(), 1);
        assert!(
            result
                .errors
                .iter()
                .any(|f| matches!(f.error, SyncError::DuplicateId { .. })),
            "round {round}: expected a DuplicateId error"
        );
        let dup = result
            .errors
            .iter()
            .find(|f| matches!(f.error, SyncError::DuplicateId { .. }))
            .unwrap();
        match &dup.error {
            SyncError::DuplicateId { second, .. } => {
                assert!(second.ends_with("b-dup.md"));
            }
            _ => unreachable!(),
        }
        let entity = storage::crud::get_entity(&conn, id).unwrap();
        assert_eq!(entity.title.as_deref(), Some("Winner"), "round {round}");
    }
}

#[test]
fn sync_stores_forward_slash_file_paths() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    write_file(
        dir.path(),
        "knowledge/gotchas/seps.md",
        &knowledge_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000043",
            "Separator normalization",
            "gotchas",
            "file_path must be /-canonical for cross-platform matching",
        ),
    );

    let result = sync_all(&storage, dir.path());
    assert_eq!(result.errors.len(), 0);

    let conn = storage.conn();
    let fp: String = conn
        .query_row(
            "SELECT file_path FROM entities WHERE id = 'a1b2c3d4-e5f6-4789-abcd-000000000043'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(fp, "knowledge/gotchas/seps.md");
    assert!(!fp.contains('\\'));
}

#[test]
fn sync_updates_changed_files() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    let path = write_file(
        dir.path(),
        "knowledge/architecture/overview.md",
        &knowledge_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000001",
            "Overview",
            "architecture",
            "Original content",
        ),
    );

    // First sync creates
    let result = sync_all(&storage, dir.path());
    assert_eq!(result.created, 1);

    // Modify the file
    std::fs::write(
        &path,
        knowledge_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000001",
            "Overview",
            "architecture",
            "Updated content",
        ),
    )
    .unwrap();

    // Second sync updates
    let result = sync_all(&storage, dir.path());
    assert_eq!(result.updated, 1);
    assert_eq!(result.created, 0);

    let conn = storage.conn();
    let entity = storage::crud::get_entity(&conn, "a1b2c3d4-e5f6-4789-abcd-000000000001").unwrap();
    assert_eq!(entity.content, "Updated content");
}

#[test]
fn sync_incremental_skips_unchanged() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    write_file(
        dir.path(),
        "knowledge/architecture/overview.md",
        &knowledge_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000001",
            "Overview",
            "architecture",
            "Content",
        ),
    );

    // First sync creates
    let result = sync_incremental(&storage, dir.path());
    assert_eq!(result.created, 1);

    // Second sync skips (hash unchanged)
    let result = sync_incremental(&storage, dir.path());
    assert_eq!(result.skipped, 1);
    assert_eq!(result.created, 0);
    assert_eq!(result.updated, 0);
}

#[test]
fn sync_all_skips_unchanged() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    write_file(
        dir.path(),
        "knowledge/architecture/overview.md",
        &knowledge_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000001",
            "Overview",
            "architecture",
            "Content",
        ),
    );

    // Full sync skips unchanged files too — identical bytes produce an
    // identical row, so a full index must not re-write or re-embed.
    let result = sync_all(&storage, dir.path());
    assert_eq!(result.created, 1);

    let result = sync_all(&storage, dir.path());
    assert_eq!(result.skipped, 1);
    assert_eq!(result.created, 0);
    assert_eq!(result.updated, 0);

    // And the skipped entity does not re-enter the embed queue.
    assert!(result.synced_entity_ids.is_empty());
}

#[test]
fn sync_marks_deleted_files_stale() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    let path = write_file(
        dir.path(),
        "rules/test-rule.md",
        &rule_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000003",
            "Test Rule",
            "Rule body",
        ),
    );

    // First sync creates
    sync_all(&storage, dir.path());

    // Delete the file
    std::fs::remove_file(&path).unwrap();

    // Second sync marks stale
    let result = sync_all(&storage, dir.path());
    assert_eq!(result.marked_stale, 1);

    let conn = storage.conn();
    let entity = storage::crud::get_entity(&conn, "a1b2c3d4-e5f6-4789-abcd-000000000003").unwrap();
    assert_eq!(entity.status, "stale");
}

#[test]
fn sync_drops_embeddings_for_deleted_files_active_and_stale() {
    use cogz::embed::{EmbeddingCache, MockEmbeddingModel};
    use cogz::files::embed_sync::{embed_entities, store_embeddings};

    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    let path_a = write_file(
        dir.path(),
        "rules/rule-a.md",
        &rule_file("a1b2c3d4-e5f6-4789-abcd-000000000004", "Rule A", "body a"),
    );
    let path_b = write_file(
        dir.path(),
        "rules/rule-b.md",
        &rule_file("a1b2c3d4-e5f6-4789-abcd-000000000005", "Rule B", "body b"),
    );
    sync_all(&storage, dir.path());

    let model = MockEmbeddingModel::new();
    let cache = EmbeddingCache::new();
    let entities: Vec<_> = {
        let conn = storage.conn();
        [
            "a1b2c3d4-e5f6-4789-abcd-000000000004",
            "a1b2c3d4-e5f6-4789-abcd-000000000005",
        ]
        .iter()
        .map(|id| storage::crud::get_entity(&conn, id).unwrap())
        .collect()
    };
    let embeddings = embed_entities(&model, &cache, &entities);
    {
        let mut conn = storage.conn();
        store_embeddings(&mut conn, &embeddings, "mock-model");
    }

    // Stale B file-first (stale_reason written to frontmatter), resync —
    // file still exists, so the vector is kept.
    let stale_b = rule_file("a1b2c3d4-e5f6-4789-abcd-000000000005", "Rule B", "body b").replace(
        "status: active",
        "status: stale\nstale_reason: code_orphaned",
    );
    write_file(dir.path(), "rules/rule-b.md", &stale_b);
    sync_all(&storage, dir.path());
    {
        let conn = storage.conn();
        let e = storage::crud::get_entity(&conn, "a1b2c3d4-e5f6-4789-abcd-000000000005").unwrap();
        assert_eq!(e.status, "stale");
        assert!(
            storage::embeddings::get_embedding(&conn, &e.id)
                .unwrap()
                .is_some()
        );
    }

    // Delete both files: A transitions active→stale and drops its
    // vector; B was already stale and must drop it too.
    std::fs::remove_file(&path_a).unwrap();
    std::fs::remove_file(&path_b).unwrap();
    sync_all(&storage, dir.path());

    let conn = storage.conn();
    for id in [
        "a1b2c3d4-e5f6-4789-abcd-000000000004",
        "a1b2c3d4-e5f6-4789-abcd-000000000005",
    ] {
        let e = storage::crud::get_entity(&conn, id).unwrap();
        assert_eq!(e.status, "stale");
        assert!(
            storage::embeddings::get_embedding(&conn, id)
                .unwrap()
                .is_none()
        );
    }
}

#[test]
fn sync_reactivates_restored_file_marked_stale_by_deletion() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    let path = write_file(
        dir.path(),
        "rules/test-rule.md",
        &rule_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000003",
            "Test Rule",
            "Rule body",
        ),
    );
    sync_all(&storage, dir.path());

    // Deletion marks the row stale DB-side only — the file was gone,
    // so its frontmatter still declares active.
    std::fs::remove_file(&path).unwrap();
    sync_all(&storage, dir.path());
    {
        let conn = storage.conn();
        assert_eq!(
            storage::crud::get_entity(&conn, "a1b2c3d4-e5f6-4789-abcd-000000000003")
                .unwrap()
                .status,
            "stale"
        );
    }

    // Restoring the identical file must converge DB → file (active),
    // not stay skipped on the matching hash.
    write_file(
        dir.path(),
        "rules/test-rule.md",
        &rule_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000003",
            "Test Rule",
            "Rule body",
        ),
    );
    let result = sync_all(&storage, dir.path());
    assert_eq!(result.updated, 1);

    let conn = storage.conn();
    let entity = storage::crud::get_entity(&conn, "a1b2c3d4-e5f6-4789-abcd-000000000003").unwrap();
    assert_eq!(entity.status, "active");
}

#[test]
fn sync_preserves_edges_on_stale() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    // Create two files, one referencing the other
    write_file(
        dir.path(),
        "knowledge/architecture/overview.md",
        &knowledge_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000001",
            "Overview",
            "architecture",
            "Content",
        ),
    );
    write_file(
        dir.path(),
        "rules/ref-rule.md",
        "---\nid: a1b2c3d4-e5f6-4789-abcd-000000000003\ntitle: \"Ref Rule\"\ntype: rule\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: [\"a1b2c3d4-e5f6-4789-abcd-000000000001\"]\n---\n\nRule body",
    );

    sync_all(&storage, dir.path());

    {
        let conn = storage.conn();
        assert_eq!(storage::edges::count_edges(&conn).unwrap(), 1);
    }

    // Delete the knowledge file
    std::fs::remove_file(dir.path().join("knowledge/architecture/overview.md")).unwrap();
    sync_all(&storage, dir.path());

    // Edge should still exist (stale entity preserved)
    {
        let conn = storage.conn();
        assert_eq!(storage::edges::count_edges(&conn).unwrap(), 1);
    }
}

#[test]
fn sync_references_edges() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    write_file(
        dir.path(),
        "knowledge/architecture/overview.md",
        &knowledge_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000001",
            "Overview",
            "architecture",
            "Content",
        ),
    );
    write_file(
        dir.path(),
        "rules/ref-rule.md",
        "---\nid: a1b2c3d4-e5f6-4789-abcd-000000000003\ntitle: \"Ref Rule\"\ntype: rule\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: [\"a1b2c3d4-e5f6-4789-abcd-000000000001\"]\n---\n\nRule body",
    );

    let result = sync_all(&storage, dir.path());
    assert_eq!(result.created, 2);
    assert_eq!(result.errors.len(), 0);

    let conn = storage.conn();
    let edges =
        storage::edges::get_edges_from(&conn, "a1b2c3d4-e5f6-4789-abcd-000000000003").unwrap();
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].target_id, "a1b2c3d4-e5f6-4789-abcd-000000000001");
    assert_eq!(edges[0].edge_type, "references");
}

#[test]
fn sync_forward_reference_edge_created() {
    // Knowledge is processed before rules (ENTITY_DIRS order).
    // A knowledge file referencing a rule is a forward reference —
    // the rule doesn't exist yet when the knowledge is synced.
    // The second pass must create the edge.
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    write_file(
        dir.path(),
        "knowledge/architecture/overview.md",
        "---\nid: a1b2c3d4-e5f6-4789-abcd-000000000001\ntitle: \"Overview\"\ntype: knowledge\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: [\"a1b2c3d4-e5f6-4789-abcd-000000000003\"]\ncategory: architecture\n---\n\nContent",
    );
    write_file(
        dir.path(),
        "rules/ref-rule.md",
        "---\nid: a1b2c3d4-e5f6-4789-abcd-000000000003\ntitle: \"Ref Rule\"\ntype: rule\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: []\n---\n\nRule body",
    );

    let result = sync_all(&storage, dir.path());
    assert_eq!(result.created, 2);
    assert_eq!(result.errors.len(), 0);

    let conn = storage.conn();
    let edges =
        storage::edges::get_edges_from(&conn, "a1b2c3d4-e5f6-4789-abcd-000000000001").unwrap();
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0].target_id, "a1b2c3d4-e5f6-4789-abcd-000000000003");
    assert_eq!(edges[0].edge_type, "references");
}

#[test]
fn sync_incremental_restores_forward_ref_to_new_entity() {
    // Entity A exists and references entity B (which doesn't exist yet).
    // First sync: A is created, B is missing — A's reference edge is
    // skipped (FK constraint). Second sync (incremental): B is added.
    // A is unchanged (hash matches, skipped). The reference edge from
    // A to B must be created in the second sync's reference pass.
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    // Create A with a reference to B (B doesn't exist yet).
    write_file(
        dir.path(),
        "knowledge/architecture/overview.md",
        "---\nid: a1b2c3d4-e5f6-4789-abcd-000000000001\ntitle: \"Overview\"\ntype: knowledge\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: [\"a1b2c3d4-e5f6-4789-abcd-000000000003\"]\ncategory: architecture\n---\n\nContent",
    );

    // First sync — A is created, reference to B is skipped (FK).
    let result = sync_all(&storage, dir.path());
    assert_eq!(result.created, 1);
    assert_eq!(result.errors.len(), 0);

    // No edge yet — B doesn't exist.
    {
        let conn = storage.conn();
        let edges =
            storage::edges::get_edges_from(&conn, "a1b2c3d4-e5f6-4789-abcd-000000000001").unwrap();
        assert!(edges.is_empty(), "no edges expected — target doesn't exist");
    }

    // Now create B.
    write_file(
        dir.path(),
        "rules/ref-rule.md",
        "---\nid: a1b2c3d4-e5f6-4789-abcd-000000000003\ntitle: \"Ref Rule\"\ntype: rule\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: []\n---\n\nRule body",
    );

    // Second sync — incremental. A is unchanged (skipped), B is new.
    // The reference pass must re-sync A's references and create the edge.
    let result = sync_incremental(&storage, dir.path());
    assert_eq!(result.created, 1);
    assert_eq!(result.errors.len(), 0);

    // Edge from A to B should now exist.
    {
        let conn = storage.conn();
        let edges =
            storage::edges::get_edges_from(&conn, "a1b2c3d4-e5f6-4789-abcd-000000000001").unwrap();
        assert_eq!(edges.len(), 1, "forward reference edge must be created");
        assert_eq!(edges[0].target_id, "a1b2c3d4-e5f6-4789-abcd-000000000003");
        assert_eq!(edges[0].edge_type, "references");
    }
}

#[test]
fn sync_supports_edges_from_supporting_ids() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    // Target observation that will be supported.
    write_file(
        dir.path(),
        "observations/2026-01/target.md",
        "---\nid: a1b2c3d4-e5f6-4789-abcd-000000000004\ntitle: \"Target Obs\"\ntype: observation\nstatus: active\ncreated_at: 2026-01-01T00:00:00Z\nupdated_at: 2026-01-01T00:00:00Z\nreferences: []\nsource: agent\nconfidence: 0.5\n---\n\nTarget content",
    );
    // Supporting observation with supporting_ids pointing to target.
    write_file(
        dir.path(),
        "observations/2026-01/supporter.md",
        "---\nid: a1b2c3d4-e5f6-4789-abcd-000000000005\ntitle: \"Supporter\"\ntype: observation\nstatus: active\ncreated_at: 2026-01-02T00:00:00Z\nupdated_at: 2026-01-02T00:00:00Z\nreferences: []\nsupporting_ids: [\"a1b2c3d4-e5f6-4789-abcd-000000000004\"]\nsource: agent\nconfidence: 0.5\n---\n\nSupporting content",
    );

    let result = sync_all(&storage, dir.path());
    assert_eq!(result.created, 2);
    assert_eq!(result.errors.len(), 0);

    let conn = storage.conn();
    let edges =
        storage::edges::get_edges_from(&conn, "a1b2c3d4-e5f6-4789-abcd-000000000005").unwrap();
    let supports_edges: Vec<_> = edges.iter().filter(|e| e.edge_type == "supports").collect();
    assert_eq!(supports_edges.len(), 1);
    assert_eq!(
        supports_edges[0].target_id,
        "a1b2c3d4-e5f6-4789-abcd-000000000004"
    );
}

#[test]
fn sync_observations_with_properties() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    write_file(
        dir.path(),
        "observations/2026-08/a1b2c3d4-e5f6-4789-abcd-000000000006.md",
        &observation_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000006",
            "Test Bug",
            "Found a bug",
        ),
    );

    let result = sync_all(&storage, dir.path());
    assert_eq!(result.created, 1);

    let conn = storage.conn();
    let entity = storage::crud::get_entity(&conn, "a1b2c3d4-e5f6-4789-abcd-000000000006").unwrap();
    assert_eq!(entity.r#type, "observation");
    assert_eq!(entity.properties["source"], "agent");
    assert_eq!(entity.properties["confidence"], 0.5);
}

#[test]
fn sync_finds_files_in_subdirectories() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    write_file(
        dir.path(),
        "knowledge/decisions/use-sqlite.md",
        &knowledge_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000007",
            "Use SQLite",
            "decisions",
            "Content",
        ),
    );
    write_file(
        dir.path(),
        "knowledge/gotchas/fts5-bug.md",
        &knowledge_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000008",
            "FTS5 Bug",
            "gotchas",
            "Content",
        ),
    );

    let result = sync_all(&storage, dir.path());
    assert_eq!(result.created, 2);
}

#[test]
fn sync_resets_db_rebuilds_from_files() {
    // The core invariant: reset + index rebuilds everything
    let dir = tempfile::tempdir().unwrap();

    write_file(
        dir.path(),
        "knowledge/architecture/overview.md",
        &knowledge_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000001",
            "Overview",
            "architecture",
            "Content",
        ),
    );
    write_file(
        dir.path(),
        "rules/test-rule.md",
        &rule_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000003",
            "Test Rule",
            "Rule body",
        ),
    );

    // First sync
    {
        let storage = Storage::open(&dir.path().join("test.db"), 768).unwrap();
        sync_all(&storage, dir.path());
        let conn = storage.conn();
        assert_eq!(storage::crud::count_all(&conn).unwrap(), 2);
    }

    // Drop the DB (simulating cogz reset)
    std::fs::remove_file(dir.path().join("test.db")).unwrap();

    // Rebuild from files
    {
        let storage = Storage::open(&dir.path().join("test.db"), 768).unwrap();
        let result = sync_all(&storage, dir.path());
        assert_eq!(result.created, 2);
        let conn = storage.conn();
        assert_eq!(storage::crud::count_all(&conn).unwrap(), 2);

        // Verify content is correct
        let k = storage::crud::get_entity(&conn, "a1b2c3d4-e5f6-4789-abcd-000000000001").unwrap();
        assert_eq!(k.content, "Content");
    }
}

#[test]
fn sync_handles_empty_cogz_dir() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    let result = sync_all(&storage, dir.path());
    assert_eq!(result.created, 0);
    assert_eq!(result.errors.len(), 0);
}

#[test]
fn sync_reports_errors_for_bad_files() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    write_file(dir.path(), "rules/bad.md", "not valid frontmatter");

    let result = sync_all(&storage, dir.path());
    assert_eq!(result.errors.len(), 1);
    assert_eq!(result.created, 0);
}

#[test]
fn sync_rejects_pruned_file_with_content() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    // A tombstone file must have an empty title and body — a pruned
    // file that still carries content is malformed and must not sync.
    write_file(
        dir.path(),
        "observations/bad-tombstone.md",
        "---\nid: a1b2c3d4-e5f6-4789-abcd-000000000099\ntitle: \"Should not survive\"\ntype: observation\nstatus: pruned\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: []\n---\n\nbody content that should not survive",
    );

    let result = sync_all(&storage, dir.path());
    assert_eq!(result.errors.len(), 1);
    assert_eq!(result.created, 0);
}

#[test]
fn sync_accepts_empty_tombstone_file() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    write_file(
        dir.path(),
        "observations/tombstone.md",
        "---\nid: a1b2c3d4-e5f6-4789-abcd-000000000098\ntitle: \"\"\ntype: observation\nstatus: pruned\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: []\n---\n\n",
    );

    let result = sync_all(&storage, dir.path());
    assert_eq!(result.errors.len(), 0);
    let conn = storage.conn();
    let entity = storage::crud::get_entity(&conn, "a1b2c3d4-e5f6-4789-abcd-000000000098").unwrap();
    assert_eq!(entity.status, "pruned");
    assert!(entity.content_hash.is_none());
}

#[test]
fn sync_records_create_and_edit_events() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    let path = write_file(
        dir.path(),
        "rules/test-rule.md",
        &rule_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000003",
            "Test Rule",
            "Original body",
        ),
    );

    // First sync — should record a rule_created event
    sync_all(&storage, dir.path());
    {
        let conn = storage.conn();
        let events =
            storage::events::get_events_for_entity(&conn, "a1b2c3d4-e5f6-4789-abcd-000000000003")
                .unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, "rule_created");
    }

    // Edit the body — should record a rule_edited event
    std::fs::write(
        &path,
        rule_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000003",
            "Test Rule",
            "Updated body",
        ),
    )
    .unwrap();
    sync_all(&storage, dir.path());
    {
        let conn = storage.conn();
        let events =
            storage::events::get_events_for_entity(&conn, "a1b2c3d4-e5f6-4789-abcd-000000000003")
                .unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].event_type, "rule_edited");
        assert_eq!(events[1].event_type, "rule_created");
    }
}

#[test]
fn sync_single_file_syncs_reference_edges() {
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    // Create a knowledge file with no references.
    write_file(
        dir.path(),
        "knowledge/architecture/overview.md",
        &knowledge_file(
            "a1b2c3d4-e5f6-4789-abcd-000000000001",
            "Overview",
            "architecture",
            "Content",
        ),
    );

    // Initial full sync.
    sync_all(&storage, dir.path());

    // Verify no references edge.
    {
        let conn = storage.conn();
        let edges =
            storage::edges::get_edges_from(&conn, "a1b2c3d4-e5f6-4789-abcd-000000000001").unwrap();
        assert!(edges.is_empty(), "no references expected initially");
    }

    // Edit the file to add a reference to a new entity.
    let target_content = knowledge_file(
        "a1b2c3d4-e5f6-4789-abcd-000000000002",
        "Target",
        "architecture",
        "Target content",
    );
    write_file(
        dir.path(),
        "knowledge/architecture/target.md",
        &target_content,
    );

    // Sync the target first so the FK constraint is satisfied.
    sync_all(&storage, dir.path());

    // Now edit the source file to add a reference to k2-uuid.
    let updated_source = "---\nid: a1b2c3d4-e5f6-4789-abcd-000000000001\ntitle: \"Overview\"\ntype: knowledge\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: [\"a1b2c3d4-e5f6-4789-abcd-000000000002\"]\ncategory: architecture\n---\n\nContent";
    let source_path = dir.path().join("knowledge/architecture/overview.md");
    std::fs::write(&source_path, updated_source).unwrap();

    // Sync only the single edited file (simulating the file_save hook).
    let result = sync_single_file(&storage, dir.path(), "knowledge/architecture/overview.md");
    assert_eq!(result.errors.len(), 0, "no errors expected");
    assert_eq!(result.updated, 1, "file should be updated");

    // Verify the references edge was created.
    {
        let conn = storage.conn();
        let edges =
            storage::edges::get_edges_from(&conn, "a1b2c3d4-e5f6-4789-abcd-000000000001").unwrap();
        assert_eq!(edges.len(), 1, "one references edge expected");
        assert_eq!(edges[0].edge_type, "references");
        assert_eq!(edges[0].target_id, "a1b2c3d4-e5f6-4789-abcd-000000000002");
    }
}

#[test]
fn sync_incremental_skips_reference_resync_for_unrelated_files() {
    // The reference pass is scoped to changed files plus referrers of
    // entities created in the same sync. A skipped file that does not
    // reference a newly created entity is not re-synced — its edges
    // are post_index_pass's repair job, not the sync pass's.
    let storage = setup_storage();
    let dir = tempfile::tempdir().unwrap();

    write_file(
        dir.path(),
        "knowledge/architecture/overview.md",
        "---\nid: a1b2c3d4-e5f6-4789-abcd-000000000001\ntitle: \"Overview\"\ntype: knowledge\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: [\"a1b2c3d4-e5f6-4789-abcd-000000000002\"]\ncategory: architecture\n---\n\nContent",
    );
    write_file(
        dir.path(),
        "knowledge/architecture/target.md",
        "---\nid: a1b2c3d4-e5f6-4789-abcd-000000000002\ntitle: \"Target\"\ntype: knowledge\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: []\ncategory: architecture\n---\n\nTarget",
    );

    let result = sync_incremental(&storage, dir.path());
    assert_eq!(result.created, 2);

    // Drop overview's edge directly — simulating an FK-dropped edge
    // awaiting post_index repair.
    {
        let conn = storage.conn();
        storage::edges::delete_edges_by_source_and_type(
            &conn,
            "a1b2c3d4-e5f6-4789-abcd-000000000001",
            "references",
        )
        .unwrap();
    }

    // Create an unrelated file. Overview is skipped and doesn't
    // reference it, so the scoped pass must not touch overview's edges.
    write_file(
        dir.path(),
        "knowledge/architecture/unrelated.md",
        "---\nid: a1b2c3d4-e5f6-4789-abcd-000000000003\ntitle: \"Unrelated\"\ntype: knowledge\nstatus: active\ncreated_at: 2026-08-27T14:30:00Z\nupdated_at: 2026-08-27T14:30:00Z\nreferences: []\ncategory: architecture\n---\n\nUnrelated",
    );
    let result = sync_incremental(&storage, dir.path());
    assert_eq!(result.created, 1);
    assert_eq!(result.skipped, 2);

    let conn = storage.conn();
    let edges =
        storage::edges::get_edges_from(&conn, "a1b2c3d4-e5f6-4789-abcd-000000000001").unwrap();
    assert!(
        edges.is_empty(),
        "skipped non-referrer must not get a reference re-sync"
    );
}

#[test]
fn changing_a_files_id_in_place_retires_the_old_row() {
    let dir = tempfile::tempdir().unwrap();
    let cogz = dir.path().join(".cogz");
    let old_id = "11111111-1111-4111-8111-111111111111";
    let new_id = "22222222-2222-4222-8222-222222222222";
    let rel = "knowledge/general/note.md";
    let storage = setup_storage();
    let status = |id: &str| -> String {
        storage::crud::get_entity(&storage.conn(), id)
            .unwrap()
            .status
    };

    write_file(&cogz, rel, &knowledge_file(old_id, "Note", "general", "v1"));
    sync_all(&storage, &cogz);
    assert_eq!(status(old_id), "active");

    // Both the full scan and the file_save path must retire the row the
    // file no longer backs; otherwise two active rows share one path.
    for single in [false, true] {
        let (keep, drop) = if single {
            (old_id, new_id)
        } else {
            (new_id, old_id)
        };
        write_file(&cogz, rel, &knowledge_file(keep, "Note", "general", "v2"));
        if single {
            sync_single_file(&storage, &cogz, rel);
        } else {
            sync_incremental(&storage, &cogz);
        }
        assert_eq!(status(keep), "active");
        assert_eq!(status(drop), "stale");
        let active_on_path: i64 = storage
            .conn()
            .query_row(
                "SELECT COUNT(*) FROM entities WHERE file_path = ?1 AND status = 'active'",
                [rel],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(active_on_path, 1);
    }
}
