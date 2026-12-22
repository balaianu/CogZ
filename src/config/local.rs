//! Machine-local config at `$XDG_CONFIG_HOME/cogz/config.toml`
//! (default `~/.config/cogz/config.toml`). Trust decisions live here
//! and only here: anything a committed repo config can ask for, this
//! file decides whether to grant. Absent or unparseable means
//! untrusted — the machine owner opts in, never the repo.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LocalConfig {
    #[serde(default)]
    pub trust: TrustSettings,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TrustSettings {
    /// Honor `[index].allow` from committed repo configs. Allow
    /// overrides gitignore — a committed config without this gate is
    /// a remote-controlled instruction to index the machine owner's
    /// gitignored secrets. Default false: allow patterns are ignored
    /// with a warning until the machine owner opts in here.
    #[serde(default)]
    pub committed_index_allow: bool,
    /// Absolute paths the MCP server may operate on. Empty means
    /// unscoped (legacy behavior) — see docs/configuration.md.
    #[serde(default)]
    pub trusted_roots: Vec<String>,
}

impl LocalConfig {
    /// Load the machine-local config. Missing file, missing directory,
    /// and unparseable contents all yield the untrusted default — a
    /// corrupt trust file must fail closed, not open.
    pub fn load_machine() -> Self {
        let Some(path) = Self::path() else {
            return Self::default();
        };
        Self::load_from(&path)
    }

    pub fn load_from(path: &std::path::Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(contents) => match toml::from_str(&contents) {
                Ok(config) => config,
                Err(err) => {
                    tracing::warn!(
                        "machine-local config {} failed to parse ({err}) — treating as untrusted",
                        path.display()
                    );
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        }
    }

    fn path() -> Option<PathBuf> {
        let base = std::env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var("HOME")
                    .ok()
                    .map(|h| PathBuf::from(h).join(".config"))
            })?;
        Some(base.join("cogz").join("config.toml"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_is_untrusted() {
        let config = LocalConfig::load_from(std::path::Path::new("/nonexistent/cogz/config.toml"));
        assert!(!config.trust.committed_index_allow);
        assert!(config.trust.trusted_roots.is_empty());
    }

    #[test]
    fn garbage_file_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "this is [not toml").unwrap();
        let config = LocalConfig::load_from(&path);
        assert!(
            !config.trust.committed_index_allow,
            "unparseable trust config must fail closed"
        );
    }

    #[test]
    fn explicit_opt_in_parses() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[trust]\ncommitted_index_allow = true\ntrusted_roots = [\"/home/me/src\"]\n",
        )
        .unwrap();
        let config = LocalConfig::load_from(&path);
        assert!(config.trust.committed_index_allow);
        assert_eq!(config.trust.trusted_roots, vec!["/home/me/src"]);
    }
}
