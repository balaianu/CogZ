use super::*;
use crate::storage::crud::insert_entity;
use crate::storage::edges::{Edge, insert_edge};
use crate::storage::ensure_vec_extension;
use crate::storage::schema::run_migrations;

fn setup() -> Connection {
    ensure_vec_extension();
    let conn = Connection::open_in_memory().unwrap();
    run_migrations(&conn, 768).unwrap();
    conn
}

fn entity(id: &str, r#type: &str, title: &str) -> Entity {
    let mut e = Entity::new(id, r#type, title, "content");
    e.status = "active".to_string();
    e
}

fn edge(source: &str, target: &str, edge_type: &str) -> Edge {
    Edge {
        source_id: source.to_string(),
        target_id: target.to_string(),
        edge_type: edge_type.to_string(),
        weight: 1.0,
        created_at: crate::timestamps::now_rfc3339(),
    }
}

// caller -> callee (calls); main -> caller (calls)
fn call_chain(conn: &Connection) {
    for (id, t) in [
        ("callee", "function"),
        ("caller", "function"),
        ("main_fn", "function"),
    ] {
        insert_entity(conn, &entity(id, t, id)).unwrap();
    }
    insert_edge(conn, &edge("caller", "callee", "calls")).unwrap();
    insert_edge(conn, &edge("main_fn", "caller", "calls")).unwrap();
}

#[test]
fn callers_of_returns_direct_callers() {
    let conn = setup();
    call_chain(&conn);
    let callers = callers_of(&conn, "callee", 50).unwrap();
    assert_eq!(callers.len(), 1);
    assert_eq!(callers[0].id, "caller");
    assert!(callers_of(&conn, "main_fn", 50).unwrap().is_empty());
}

#[test]
fn impact_set_transitive_dependents_with_depth() {
    let conn = setup();
    call_chain(&conn);
    let impacted = impact_set(&conn, "callee", 3, 50).unwrap();
    assert_eq!(impacted.len(), 2);
    assert_eq!(impacted[0].entity.id, "caller");
    assert_eq!(impacted[0].depth, 1);
    assert_eq!(impacted[0].via_edge, "calls");
    assert_eq!(impacted[1].entity.id, "main_fn");
    assert_eq!(impacted[1].depth, 2);
}

#[test]
fn impact_set_respects_max_depth_and_direction() {
    let conn = setup();
    call_chain(&conn);
    let one_hop = impact_set(&conn, "callee", 1, 50).unwrap();
    assert_eq!(one_hop.len(), 1);
    // Outgoing direction is not traversed: callee is a dependency
    // of caller, not a dependent.
    assert!(impact_set(&conn, "main_fn", 3, 50).unwrap().is_empty());
}

#[test]
fn impact_set_ignores_non_dependency_edges() {
    let conn = setup();
    call_chain(&conn);
    insert_entity(&conn, &entity("k1", "knowledge", "doc")).unwrap();
    insert_edge(&conn, &edge("k1", "callee", "references")).unwrap();
    // references is a knowledge link, not a dependency — it must
    // not appear in the transitive impact set.
    let impacted = impact_set(&conn, "callee", 3, 50).unwrap();
    assert!(impacted.iter().all(|i| i.entity.id != "k1"));
}

#[test]
fn referencing_knowledge_finds_manual_and_auto_links() {
    let conn = setup();
    call_chain(&conn);
    insert_entity(&conn, &entity("k1", "knowledge", "doc")).unwrap();
    insert_entity(&conn, &entity("o1", "observation", "obs")).unwrap();
    insert_edge(&conn, &edge("k1", "callee", "references")).unwrap();
    insert_edge(&conn, &edge("o1", "callee", "auto_references")).unwrap();
    let refs = referencing_knowledge(&conn, "callee", 50).unwrap();
    assert_eq!(refs.len(), 2);
    // Stale/draft knowledge doesn't surface.
    let mut stale = entity("s1", "knowledge", "stale doc");
    stale.status = "stale".to_string();
    insert_entity(&conn, &stale).unwrap();
    insert_edge(&conn, &edge("s1", "callee", "references")).unwrap();
    let refs = referencing_knowledge(&conn, "callee", 50).unwrap();
    assert_eq!(refs.len(), 2);
}

#[test]
fn rules_referencing_finds_rules_for_any_target_in_batch() {
    let conn = setup();
    call_chain(&conn);
    insert_entity(&conn, &entity("r1", "rule", "never panic")).unwrap();
    insert_entity(&conn, &entity("r2", "rule", "typed errors")).unwrap();
    insert_edge(&conn, &edge("r1", "callee", "references")).unwrap();
    insert_edge(&conn, &edge("r2", "caller", "auto_references")).unwrap();

    // One query serves the whole file's entity set: rules land
    // once even when several targets are passed.
    let rules = rules_referencing(&conn, &["callee".into(), "caller".into()], 50).unwrap();
    let ids: Vec<&str> = rules.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains(&"r1"));
    assert!(ids.contains(&"r2"));

    // Non-rule knowledge-layer entities don't surface — scoped
    // delivery is for directives, not documentation.
    insert_entity(&conn, &entity("k1", "knowledge", "doc")).unwrap();
    insert_edge(&conn, &edge("k1", "callee", "references")).unwrap();
    let rules = rules_referencing(&conn, &["callee".into()], 50).unwrap();
    assert!(rules.iter().all(|e| e.id != "k1"));

    // Non-active rules don't surface; empty input short-circuits.
    let mut stale = entity("r3", "rule", "old rule");
    stale.status = "stale".to_string();
    insert_entity(&conn, &stale).unwrap();
    insert_edge(&conn, &edge("r3", "callee", "references")).unwrap();
    let rules = rules_referencing(&conn, &["callee".into()], 50).unwrap();
    assert_eq!(rules.len(), 1);
    assert!(rules_referencing(&conn, &[], 50).unwrap().is_empty());
    // A target nothing references yields nothing.
    assert!(
        rules_referencing(&conn, &["main_fn".into()], 50)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn orphans_exclude_called_functions() {
    let conn = setup();
    call_chain(&conn);
    let orphans = orphan_code_entities(&conn, &["function"], 50).unwrap();
    let ids: Vec<&str> = orphans.iter().map(|e| e.id.as_str()).collect();
    assert!(ids.contains(&"main_fn"));
    assert!(!ids.contains(&"caller"));
    assert!(!ids.contains(&"callee"));
}

#[test]
fn orphans_exclude_test_files() {
    let conn = setup();
    // A function in a test file is excluded even though nothing
    // calls it — tests have no callers by design. Patterns mirror
    // `index::gitignore::is_test_file` like `query.rs` does.
    let mut test_fn = entity("test_fn", "function", "test_fn");
    test_fn.file_path = Some("tests/foo.rs".to_string());
    insert_entity(&conn, &test_fn).unwrap();
    let orphans = orphan_code_entities(&conn, &["function"], 50).unwrap();
    assert!(orphans.iter().all(|e| e.id != "test_fn"));
}

/// A stale row left behind by a moved function, still holding its edges.
fn ghost(conn: &Connection, id: &str) {
    let mut e = entity(id, "function", id);
    e.status = "stale".to_string();
    insert_entity(conn, &e).unwrap();
}

#[test]
fn stale_ghosts_are_not_callers_dependents_or_orphan_blockers() {
    let conn = setup();
    call_chain(&conn);
    ghost(&conn, "old_caller");
    insert_edge(&conn, &edge("old_caller", "callee", "calls")).unwrap();
    insert_entity(&conn, &entity("lonely", "function", "lonely")).unwrap();
    insert_edge(&conn, &edge("old_caller", "lonely", "calls")).unwrap();

    let callers: Vec<String> = callers_of(&conn, "callee", 50)
        .unwrap()
        .into_iter()
        .map(|e| e.id)
        .collect();
    assert_eq!(callers, ["caller"]);

    let impacted: Vec<String> = impact_set(&conn, "callee", 3, 50)
        .unwrap()
        .into_iter()
        .map(|i| i.entity.id)
        .collect();
    assert_eq!(impacted, ["caller", "main_fn"]);

    // Only a ghost calls `lonely`, so it is dead code.
    let orphans = orphan_code_entities(&conn, &["function"], 50).unwrap();
    assert!(orphans.iter().any(|e| e.id == "lonely"));
}

#[test]
fn impact_limit_keeps_the_nearest_dependents() {
    // 5 direct callers whose ids sort after their 10 depth-2 callers:
    // UUID-order truncation would drop direct callers first.
    let conn = setup();
    insert_entity(&conn, &entity("seed", "function", "seed")).unwrap();
    for i in 0..5 {
        let direct = format!("z-direct-{i}");
        insert_entity(&conn, &entity(&direct, "function", &direct)).unwrap();
        insert_edge(&conn, &edge(&direct, "seed", "calls")).unwrap();
        for j in 0..2 {
            let far = format!("a-far-{i}-{j}");
            insert_entity(&conn, &entity(&far, "function", &far)).unwrap();
            insert_edge(&conn, &edge(&far, &direct, "calls")).unwrap();
        }
    }

    let impacted = impact_set(&conn, "seed", 3, 7).unwrap();
    assert_eq!(impacted.len(), 7);
    let direct = impacted.iter().filter(|i| i.depth == 1).count();
    assert_eq!(direct, 5, "every direct caller must survive the limit");
    assert!(impacted.windows(2).all(|w| w[0].depth <= w[1].depth));
}
