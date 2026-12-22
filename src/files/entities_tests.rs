use super::*;

#[test]
fn sanitize_category_strips_path_traversal() {
    assert_eq!(sanitize_category("../../etc/passwd"), "etc-passwd");
    assert_eq!(sanitize_category("/absolute/path"), "absolute-path");
    assert_eq!(sanitize_category(".."), "uncategorized");
    assert_eq!(sanitize_category("normal"), "normal");
    assert_eq!(sanitize_category("with spaces"), "with-spaces");
    assert_eq!(sanitize_category(""), "uncategorized");
}

#[test]
fn knowledge_file_path_stays_within_cogz_dir() {
    let mut ef = EntityFile::new("Test Title", FileEntityType::Knowledge, "body");
    ef.frontmatter
        .insert("category", FmValue::String("../../../outside".to_string()));
    let cogz_dir = Path::new("/tmp/cogz");
    let path = ef.file_path(cogz_dir);
    // Path must stay within cogz_dir/knowledge/
    assert!(path.starts_with(cogz_dir.join("knowledge")));
    // No path traversal components
    assert!(
        !path
            .components()
            .any(|c| { matches!(c, std::path::Component::ParentDir) })
    );
}

/// A title with no transliterable characters (emoji- or
/// punctuation-only) slugifies to empty and must not produce
/// `<dir>/.md` — the entity UUID is the fallback so every such
/// entity gets a unique, meaningful filename.
#[test]
fn empty_slug_title_falls_back_to_uuid() {
    for ty in [FileEntityType::Knowledge, FileEntityType::Rule] {
        let ef = EntityFile::new("!!! --- ...", ty, "body");
        let path = ef.file_path(Path::new("/tmp/cogz"));
        assert_eq!(path.file_stem().unwrap(), ef.id.as_str(), "{ty:?}");
        assert_ne!(path.file_name().unwrap(), ".md");
    }
}

#[test]
fn sanitize_category_truncates_long_input() {
    let long = "a".repeat(300);
    let out = sanitize_category(&long);
    assert!(out.len() <= MAX_SLUG_LEN, "got {} chars", out.len());
}

#[test]
fn volatility_frontmatter_validated_on_parse() {
    let base = |vol: &str| {
        format!(
            "---\nid: 11111111-1111-4111-8111-111111111111\ntitle: t\n\
             type: knowledge\nstatus: active\n\
             created_at: \"2026-10-12T00:00:00Z\"\nupdated_at: \"2026-10-12T00:00:00Z\"\n\
             references: []\nvolatility: {vol}\n---\n\nbody"
        )
    };
    assert!(EntityFile::from_content(&base("living")).is_ok());
    assert!(EntityFile::from_content(&base("record")).is_ok());
    let err = EntityFile::from_content(&base("bogus")).unwrap_err();
    assert!(format!("{err:?}").contains("volatility"));
}

#[test]
fn write_refuses_unparseable_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let cogz_dir = dir.path().join(".cogz");
    std::fs::create_dir_all(&cogz_dir).unwrap();

    let mut ef = EntityFile::new("Bad refs", FileEntityType::Knowledge, "body");
    ef.frontmatter
        .insert("category", FmValue::String("test".to_string()));
    // A non-UUID reference set programmatically — bypasses the MCP
    // input validation and serializes into a file the parser rejects.
    ef.references = vec!["src/foo.rs".to_string()];

    let path = cogz_dir.join("knowledge/test/bad-refs.md");
    let err = write_entity_file(&path, &ef).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(!path.exists(), "rejected write must not create the file");

    let err = crate::mcp::helpers::write_entity_file_atomic(&path, &ef, &cogz_dir).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert!(!path.exists(), "rejected write must not create the file");
}

#[cfg(unix)]
#[test]
fn failed_write_leaves_original_file_intact() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let cogz_dir = dir.path().join(".cogz");
    let entity_dir = cogz_dir.join("knowledge/test");
    std::fs::create_dir_all(&entity_dir).unwrap();

    let id = "11111111-1111-4111-8111-111111111111";
    let path = entity_dir.join("original.md");
    let original = format!(
        "---\nid: {id}\ntitle: t\ntype: knowledge\nstatus: active\n\
         created_at: \"2026-10-12T00:00:00Z\"\nupdated_at: \"2026-10-12T00:00:00Z\"\n\
         references: []\n---\n\noriginal body"
    );
    std::fs::write(&path, &original).unwrap();

    // Read-only directory: the temp file inside atomic_write can't be
    // created, exercising the failure path a truncate-in-place writer
    // would have already corrupted the canonical file on.
    std::fs::set_permissions(&entity_dir, std::fs::Permissions::from_mode(0o555)).unwrap();

    let mut ef = EntityFile::new("Updated", FileEntityType::Knowledge, "new body");
    ef.frontmatter
        .insert("category", FmValue::String("test".to_string()));
    ef.id = id.to_string();

    assert!(write_entity_file(&path, &ef).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

    // Same id → the update branch (shared atomic_write), not create_new.
    assert!(crate::mcp::helpers::write_entity_file_atomic(&path, &ef, &cogz_dir).is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

    let stray_tmps = std::fs::read_dir(&entity_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .count();
    assert_eq!(stray_tmps, 0, "failed writes must not leak temp files");

    std::fs::set_permissions(&entity_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn write_refuses_symlinked_entity_directories() {
    // A hostile clone can commit `.cogz/knowledge` as a symlink to an
    // outside directory. Writes through it plant attacker-influenced
    // files outside the repo while the sync layer — correctly —
    // refuses to sync them back. The write itself must fail closed.
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let victim = dir.path().join("victim");
    std::fs::create_dir_all(&victim).unwrap();
    std::fs::create_dir_all(repo.join(".cogz")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&victim, repo.join(".cogz/knowledge")).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(&victim, repo.join(".cogz/knowledge")).unwrap();

    let mut ef = EntityFile::new("Test Title", FileEntityType::Knowledge, "body");
    ef.frontmatter
        .insert("category", FmValue::String("cat".to_string()));
    let path = ef.file_path(&repo.join(".cogz"));
    let result = write_entity_file(&path, &ef);

    assert!(result.is_err(), "write through symlinked dir must fail");
    assert!(
        std::fs::read_dir(&victim).unwrap().next().is_none(),
        "nothing may land in the victim directory"
    );
}

#[test]
fn write_refuses_symlinked_category_directory() {
    // Same escape one level deeper: `.cogz/knowledge` is real but the
    // category directory inside it is the symlink.
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    let victim = dir.path().join("victim");
    std::fs::create_dir_all(&victim).unwrap();
    std::fs::create_dir_all(repo.join(".cogz/knowledge")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&victim, repo.join(".cogz/knowledge/cat")).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(&victim, repo.join(".cogz/knowledge/cat")).unwrap();

    let mut ef = EntityFile::new("Test Title", FileEntityType::Knowledge, "body");
    ef.frontmatter
        .insert("category", FmValue::String("cat".to_string()));
    let path = ef.file_path(&repo.join(".cogz"));
    let result = write_entity_file(&path, &ef);

    assert!(result.is_err());
    assert!(std::fs::read_dir(&victim).unwrap().next().is_none());
}

#[test]
fn write_inside_real_cogz_dirs_is_unaffected() {
    let dir = tempfile::tempdir().unwrap();
    let cogz = dir.path().join(".cogz");
    std::fs::create_dir_all(&cogz).unwrap();

    let mut ef = EntityFile::new("Test Title", FileEntityType::Knowledge, "body");
    ef.frontmatter
        .insert("category", FmValue::String("cat".to_string()));
    let path = ef.file_path(&cogz);
    write_entity_file(&path, &ef).unwrap();
    assert!(path.exists());
}
