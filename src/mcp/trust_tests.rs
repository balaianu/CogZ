//! Regression tests for the trusted-roots gate: the MCP server is a
//! confused deputy without it — any agent session (or injected
//! instruction) can point tools at any repo path on the machine.

use std::path::Path;

use crate::mcp::server::enforce_trusted_roots;

fn local_with_roots(roots: &[&str]) -> crate::config::LocalConfig {
    let toml = format!(
        "[trust]\ntrusted_roots = [{}]\n",
        roots
            .iter()
            .map(|r| format!("\"{}\"", r.replace('\\', "\\\\").replace('"', "\\\"")))
            .collect::<Vec<_>>()
            .join(", ")
    );
    toml::from_str(&toml).unwrap()
}

/// Teeth: pre-fix there was no gate at all — any path resolved.
#[test]
fn repo_outside_trusted_roots_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let trusted = dir.path().join("trusted");
    let outside = dir.path().join("outside");
    std::fs::create_dir_all(&trusted).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    let local = local_with_roots(&[trusted.to_str().unwrap()]);
    let result = enforce_trusted_roots(&outside.canonicalize().unwrap(), &local);
    assert!(
        result.is_err(),
        "path outside trusted_roots must be rejected"
    );
}

#[test]
fn repo_inside_trusted_roots_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let trusted = dir.path().join("trusted");
    let project = trusted.join("proj");
    std::fs::create_dir_all(&project).unwrap();

    let local = local_with_roots(&[trusted.to_str().unwrap()]);
    let canonical = project.canonicalize().unwrap();
    assert!(
        enforce_trusted_roots(&canonical, &local).is_ok(),
        "descendant of a trusted root must pass"
    );
    // The root itself passes too.
    assert!(enforce_trusted_roots(&trusted.canonicalize().unwrap(), &local).is_ok());
}

#[test]
fn empty_trusted_roots_is_unscoped_legacy() {
    let dir = tempfile::tempdir().unwrap();
    let anywhere = dir.path().join("anywhere");
    std::fs::create_dir_all(&anywhere).unwrap();

    let local = crate::config::LocalConfig::default();
    assert!(
        enforce_trusted_roots(&anywhere.canonicalize().unwrap(), &local).is_ok(),
        "empty trusted_roots preserves legacy unscoped behavior"
    );
}

/// Prefix confusion: `/home/me/src` must not trust `/home/me/src-evil`
/// — component-aware matching, not string prefix.
#[test]
fn sibling_prefix_is_not_trusted() {
    let dir = tempfile::tempdir().unwrap();
    let trusted = dir.path().join("src");
    let evil = dir.path().join("src-evil");
    std::fs::create_dir_all(&trusted).unwrap();
    std::fs::create_dir_all(&evil).unwrap();

    let local = local_with_roots(&[trusted.to_str().unwrap()]);
    assert!(
        enforce_trusted_roots(&evil.canonicalize().unwrap(), &local).is_err(),
        "string-prefix sibling must not pass a component-aware check"
    );
}

/// A trusted root that names a symlink resolves before comparison —
/// otherwise the gate compares lexical against canonical and either
/// over- or under-trusts.
#[cfg(unix)]
#[test]
fn symlinked_trusted_root_matches_canonical_repo() {
    let dir = tempfile::tempdir().unwrap();
    let real = dir.path().join("real");
    let project = real.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let link = dir.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();

    // Trust is expressed through the symlink; the repo path canonicalizes
    // through to the real directory.
    let local = local_with_roots(&[link.to_str().unwrap()]);
    let canonical = project.canonicalize().unwrap();
    assert!(
        enforce_trusted_roots(&canonical, &local).is_ok(),
        "canonical {canonical:?} should be under real {real:?}"
    );
}

#[test]
fn unresolvable_root_is_skipped_not_fatal() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("proj");
    std::fs::create_dir_all(&project).unwrap();

    let local = local_with_roots(&["/nonexistent/root", dir.path().to_str().unwrap()]);
    assert!(
        enforce_trusted_roots(&Path::new(&project).canonicalize().unwrap(), &local).is_ok(),
        "one bad root must not poison the good ones"
    );
}
