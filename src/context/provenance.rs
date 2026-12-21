//! Git provenance for injected rules — last commit and author per
//! file, collected in one bounded history walk.
//!
//! Rules are behavioral constraints injected into agent context;
//! knowing who last changed one (and in which commit) lets the
//! reader weigh it like code. Missing git history yields an empty
//! map — provenance is enrichment, never a delivery gate.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// How far back one provenance pass may walk. Enough to find the
/// last touch of every rule file in any realistic repo; beyond that
/// the rule is effectively unreviewed history anyway.
const MAX_COMMITS: usize = 1000;

/// Last-commit metadata for one tracked file.
#[derive(Debug, Clone)]
pub struct Provenance {
    /// Abbreviated commit hash.
    pub commit: String,
    /// Author name.
    pub author: String,
    /// Author date, `YYYY-MM-DD` in the author's timezone.
    pub date: String,
    /// The working-tree file differs from HEAD (edited, staged or
    /// untracked), so no commit vouches for its current text. The
    /// other fields are empty.
    pub uncommitted: bool,
}

/// Map each path (relative to `base_dir`) to the non-merge commit that
/// last changed it. `base_dir` may sit anywhere inside the repository;
/// paths are resolved against it, not against the repository root.
pub fn collect(base_dir: &Path, paths: &[String]) -> HashMap<String, Provenance> {
    if paths.is_empty() {
        return HashMap::new();
    }
    let Ok(repo) = git2::Repository::discover(base_dir) else {
        return HashMap::new();
    };
    let Some(workdir) = repo.workdir().and_then(|w| w.canonicalize().ok()) else {
        return HashMap::new();
    };
    let base = base_dir
        .canonicalize()
        .unwrap_or_else(|_| base_dir.to_path_buf());
    // (key as given, path relative to the repository root)
    let mut pending: Vec<(&String, PathBuf)> = paths
        .iter()
        .filter_map(|p| {
            let rel = base.join(p).strip_prefix(&workdir).ok()?.to_path_buf();
            Some((p, rel))
        })
        .collect();
    // An edited rule must not borrow the reviewed author of an older
    // version; its current text is unreviewed until committed.
    let mut map = HashMap::new();
    pending.retain(|(key, rel)| match repo.status_file(rel) {
        Ok(st) if !st.is_empty() && !st.contains(git2::Status::IGNORED) => {
            map.insert((*key).clone(), Provenance::uncommitted());
            false
        }
        _ => true,
    });
    map.extend(walk(&repo, &mut pending).unwrap_or_default());
    map
}

impl Provenance {
    fn uncommitted() -> Self {
        Self {
            commit: String::new(),
            author: String::new(),
            date: String::new(),
            uncommitted: true,
        }
    }
}

fn walk(
    repo: &git2::Repository,
    pending: &mut Vec<(&String, PathBuf)>,
) -> Result<HashMap<String, Provenance>, git2::Error> {
    let mut revwalk = repo.revwalk()?;
    revwalk.set_sorting(git2::Sort::TIME)?;
    revwalk.push_head()?;
    let mut map = HashMap::new();
    for oid in revwalk.take(MAX_COMMITS) {
        if pending.is_empty() {
            break;
        }
        let commit = repo.find_commit(oid?)?;
        if commit.parent_count() > 1 {
            continue;
        }
        let tree = commit.tree()?;
        let parent_tree = commit.parents().next().map(|p| p.tree()).transpose()?;
        let blob = |t: &git2::Tree, p: &Path| t.get_path(p).ok().map(|e| e.id());
        pending.retain(|(key, rel)| {
            let now = blob(&tree, rel);
            let before = parent_tree.as_ref().and_then(|t| blob(t, rel));
            if now.is_none() || now == before {
                return true;
            }
            map.insert((*key).clone(), provenance_of(&commit));
            false
        });
    }
    Ok(map)
}

fn provenance_of(commit: &git2::Commit) -> Provenance {
    let author = commit.author();
    let when = author.when();
    let date = chrono::DateTime::from_timestamp(when.seconds(), 0)
        .zip(chrono::FixedOffset::east_opt(when.offset_minutes() * 60))
        .map(|(utc, tz)| utc.with_timezone(&tz).format("%Y-%m-%d").to_string())
        .unwrap_or_default();
    Provenance {
        commit: commit.id().to_string().chars().take(12).collect(),
        author: author.name().unwrap_or("").to_string(),
        date,
        uncommitted: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two commits over distinct files: provenance must attribute each
    /// path to the commit that last touched it, not the latest commit.
    #[test]
    fn collect_attributes_last_touch_per_path() {
        let dir = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init(dir.path()).unwrap();
        let sig = git2::Signature::now("Tester", "t@example.com").unwrap();
        let mut index = repo.index().unwrap();
        for (file, content) in [("a.md", "one"), ("b.md", "two")] {
            std::fs::write(dir.path().join(file), content).unwrap();
            index.add_path(Path::new(file)).unwrap();
            index.write().unwrap();
            let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
            let parents: Vec<git2::Commit> = repo
                .head()
                .ok()
                .and_then(|h| h.peel_to_commit().ok())
                .into_iter()
                .collect();
            let refs: Vec<&git2::Commit> = parents.iter().collect();
            repo.commit(Some("HEAD"), &sig, &sig, "c", &tree, &refs)
                .unwrap();
        }
        std::fs::write(dir.path().join("a.md"), "one again").unwrap();
        index.add_path(Path::new("a.md")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let parent = repo.head().unwrap().peel_to_commit().unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "c2", &tree, &[&parent])
            .unwrap();

        let paths = vec!["a.md".to_string(), "b.md".to_string()];
        let map = collect(dir.path(), &paths);
        assert_eq!(map.len(), 2);
        assert_eq!(map["a.md"].author, "Tester");
        assert_ne!(map["a.md"].commit, map["b.md"].commit);

        let missing = collect(dir.path(), &["nope.md".to_string()]);
        assert!(missing.is_empty());

        // Edited and untracked rules carry no reviewed author.
        std::fs::write(dir.path().join("b.md"), "two, edited").unwrap();
        std::fs::write(dir.path().join("c.md"), "new").unwrap();
        let paths = ["a.md", "b.md", "c.md"].map(String::from);
        let map = collect(dir.path(), &paths);
        assert!(!map["a.md"].uncommitted);
        assert!(map["b.md"].uncommitted && map["b.md"].author.is_empty());
        assert!(map["c.md"].uncommitted);
    }
}
