//! How generated config invokes cogz: native binary path or
//! pinned npx spec when running through the `@balaianu/cogz` npm shim.

use super::commands::shell_argv0;
use super::self_bin;

/// How generated MCP entries and hook commands should invoke cogz.
/// Native installs write the binary path directly. When cogz runs
/// through the npm shim (`@balaianu/cogz`), the exe path points into
/// the volatile npm cache — eviction or `npm cache clean` would break
/// every wired entry — so generated config invokes the pinned npx
/// spec instead: `npx -y @balaianu/cogz@<version> …`.
#[derive(Clone)]
pub struct Invocation {
    /// argv[0] for MCP `command` fields: binary path or `npx`.
    pub(super) command: String,
    /// Args prepended before cogz's own: empty for native,
    /// `["-y", "<pinspec>"]` for npm.
    prefix: Vec<String>,
    npm: bool,
}

impl Invocation {
    pub fn native(bin: String) -> Self {
        Self {
            command: bin,
            prefix: Vec::new(),
            npm: false,
        }
    }

    pub fn npm(pinspec: String) -> Self {
        Self {
            command: "npx".to_string(),
            prefix: vec!["-y".to_string(), pinspec],
            npm: true,
        }
    }

    pub fn is_npm(&self) -> bool {
        self.npm
    }

    /// The pinned npm spec for npm invocations — the token configure
    /// refreshes in existing shim entries when versions move.
    pub(super) fn npm_pinspec(&self) -> &str {
        &self.prefix[1]
    }

    /// MCP args array with the invocation prefix applied —
    /// `args_tail(["mcp-stdio"])` is the full server entry args.
    pub(super) fn args_tail(&self, tail: &[&str]) -> Vec<String> {
        let mut out = self.prefix.clone();
        out.extend(tail.iter().map(|s| s.to_string()));
        out
    }

    /// Shell-safe invocation prefix for hook command strings —
    /// `<bin>` for native, `npx -y <pinspec>` for npm. The pinspec
    /// charset never contains shell whitespace, so plain joining is
    /// safe for npm; native paths go through `shell_argv0` quoting.
    pub(super) fn shell_prefix(&self) -> String {
        if self.npm {
            std::iter::once(self.command.as_str())
                .chain(self.prefix.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            shell_argv0(&self.command)
        }
    }
}

impl From<&str> for Invocation {
    fn from(bin: &str) -> Self {
        Self::native(bin.to_string())
    }
}

impl From<String> for Invocation {
    fn from(bin: String) -> Self {
        Self::native(bin)
    }
}

/// The invocation generated config should use, given how this process
/// itself was started. The npm shim sets `COGZ_NPM_PINSPEC` so harness
/// config survives npm cache eviction; anything else is a native
/// install and writes the resolved exe path.
pub fn invocation() -> Invocation {
    match std::env::var("COGZ_NPM_PINSPEC") {
        Ok(p) if valid_pinspec(&p) => Invocation::npm(p),
        _ => Invocation::native(self_bin()),
    }
}

/// npm package spec charset: alphanumerics plus `@/.-_` — everything
/// a registry spec legitimately uses. Anything else (whitespace,
/// shell metacharacters) is not a pinspec but an attempt to smuggle
/// shell syntax into every generated hook command, and falls back to
/// the native path instead.
fn valid_pinspec(p: &str) -> bool {
    !p.is_empty()
        && p.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '/' | '.' | '-' | '_'))
}

#[cfg(test)]
mod pinspec_tests {
    #[test]
    fn pinspec_charset_validation() {
        for good in [
            "@balaianu/cogz@1.2.3",
            "@balaianu/cogz",
            "cogz@0.6.13-beta.1",
        ] {
            assert!(super::valid_pinspec(good), "{good}");
        }
        for bad in [
            "",
            "x y",
            "x;rm -rf /",
            "x$(id)",
            "x`id`",
            "x|cat",
            "x&y",
            "x'y",
        ] {
            assert!(!super::valid_pinspec(bad), "{bad}");
        }
    }
}
