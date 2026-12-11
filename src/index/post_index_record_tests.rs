//! Record-volatility entities (observations, dated knowledge) are
//! append-only history: maintenance passes must never stamp them.

use super::*;
use crate::files::frontmatter::FmValue;
use crate::files::{EntityFile, FileEntityType};
use crate::index::drift_test_support::*;
use crate::storage::crud::insert_entity;

#[test]
fn stamping_skips_record_entities() {
    let (_d, storage, _cogz) = setup();
    let code_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    {
        let conn = storage.conn();
        insert_entity(&conn, &make_code(code_id, "hash1")).unwrap();
    }

    // Observation (record by default) gets no provenance stamps.
    let mut obs = EntityFile::new("saw it", FileEntityType::Observation, "content");
    obs.references = vec![code_id.to_string()];
    let n = {
        let conn = storage.conn();
        stamp_new_reference_hashes(&conn, &mut obs)
    };
    assert_eq!(n, 0);
    assert!(obs.frontmatter.get("verified_against").is_none());

    // Explicit living override on an observation restores stamping.
    obs.frontmatter
        .insert("volatility", FmValue::String("living".to_string()));
    let n = {
        let conn = storage.conn();
        stamp_new_reference_hashes(&conn, &mut obs)
    };
    assert_eq!(n, 1);
    assert!(obs.frontmatter.get("verified_against").is_some());
}

#[test]
fn post_index_pass_leaves_record_files_byte_identical() {
    let (_d, storage, cogz) = setup();
    let code_id = "aaaa0000-0000-4000-8000-0000000000cc";
    {
        let conn = storage.conn();
        insert_entity(&conn, &make_code(code_id, "h1")).unwrap();
    }
    // Observations and decision knowledge are append-only history: a
    // maintenance pass that stamps them dirties committed files.
    let obs = make_typed_entity(
        &storage,
        &cogz,
        "88888888-8888-4888-8888-888888888888",
        FileEntityType::Observation,
        serde_json::json!({}),
        code_id,
        &[],
    );
    let decision = make_typed_entity(
        &storage,
        &cogz,
        "99999999-9999-4999-8999-999999999999",
        FileEntityType::Knowledge,
        serde_json::json!({"category": "decisions"}),
        code_id,
        &[],
    );
    let before: Vec<String> = [&obs, &decision]
        .iter()
        .map(|ef| std::fs::read_to_string(ef.file_path(&cogz)).unwrap())
        .collect();

    let stats = post_index_pass(&storage, &cogz);

    assert_eq!(stats.verified_backfilled, 0);
    let after: Vec<String> = [&obs, &decision]
        .iter()
        .map(|ef| std::fs::read_to_string(ef.file_path(&cogz)).unwrap())
        .collect();
    assert_eq!(before, after);
}
