//! Entity-root scanning must not follow committed symlinks out of the
//! repository: walkdir follows root links by default, so a hostile
//! clone can plant `.cogz/knowledge` as a symlink to a sibling private
//! project and have its memory indexed into the hostile repo.

use cogz::files::scan_entity_files;

fn write_entity(dir: &std::path::Path, name: &str, title: &str) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join(name),
        format!(
            "---\nid: 11111111-1111-4111-8111-111111111111\ntype: knowledge\ntitle: {title}\nstatus: active\ncreated_at: 2026-01-01T00:00:00Z\nupdated_at: 2026-01-01T00:00:00Z\n---\nbody\n"
        ),
    )
    .unwrap();
}

#[cfg(unix)]
#[test]
fn symlinked_entity_root_is_not_scanned() {
    let dir = tempfile::tempdir().unwrap();

    // Outside "private" project with a memory file.
    let outside = dir.path().join("outside/.cogz/knowledge");
    write_entity(&outside, "leak.md", "Outside secret memory");

    // Hostile repo: .cogz/knowledge is a symlink into the outside tree.
    let cogz_dir = dir.path().join("repo/.cogz");
    std::fs::create_dir_all(&cogz_dir).unwrap();
    std::fs::create_dir_all(cogz_dir.join("rules")).unwrap();
    std::fs::create_dir_all(cogz_dir.join("observations")).unwrap();
    std::os::unix::fs::symlink(&outside, cogz_dir.join("knowledge")).unwrap();

    let found = scan_entity_files(&cogz_dir);
    assert!(
        found.is_empty(),
        "symlink-escaping entity root must be skipped, found: {found:?}"
    );
}

#[test]
fn real_entity_root_still_scanned() {
    let dir = tempfile::tempdir().unwrap();
    let cogz_dir = dir.path().join("repo/.cogz");
    write_entity(&cogz_dir.join("knowledge"), "real.md", "Real memory");
    std::fs::create_dir_all(cogz_dir.join("rules")).unwrap();
    std::fs::create_dir_all(cogz_dir.join("observations")).unwrap();

    let found = scan_entity_files(&cogz_dir);
    assert_eq!(found.len(), 1, "legitimate root unaffected: {found:?}");
}
