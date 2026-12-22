//! Secret pattern scanner.
//!
//! Detects high-confidence secret patterns in entity content before
//! it's written to disk. Returns the matched pattern type so the
//! caller can report what was found.
//!
//! Design choices:
//! - Reject, don't redact. Redaction can mangle content in subtle
//!   ways and the agent should rewrite without the secret.
//! - High-confidence patterns only. False positives are disruptive
//!   (the write is rejected), so each pattern must be specific enough
//!   that it rarely matches non-secret text.
//! - No entropy-based detection. High-entropy string detection has
//!   too many false positives in code-aware knowledge bases that
//!   legitimately discuss hashes, UUIDs, and encoded data.

use std::sync::LazyLock;

/// A detected secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanResult {
    /// What kind of secret was detected.
    pub kind: SecretKind,
    /// The first few characters of the match (for error reporting,
    /// never the full secret).
    pub preview: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecretKind {
    PrivateKey,
    GithubToken,
    AwsAccessKey,
    SlackToken,
    OpenAiKey,
    AnthropicKey,
    GenericCredential,
    GitlabToken,
    HuggingFaceToken,
    GoogleApiKey,
    StripeKey,
    Jwt,
    CredentialInUri,
}

impl std::fmt::Display for SecretKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PrivateKey => write!(f, "private key"),
            Self::GithubToken => write!(f, "GitHub token"),
            Self::AwsAccessKey => write!(f, "AWS access key"),
            Self::SlackToken => write!(f, "Slack token"),
            Self::OpenAiKey => write!(f, "OpenAI API key"),
            Self::AnthropicKey => write!(f, "Anthropic API key"),
            Self::GenericCredential => write!(f, "credential assignment"),
            Self::GitlabToken => write!(f, "GitLab token"),
            Self::HuggingFaceToken => write!(f, "HuggingFace token"),
            Self::GoogleApiKey => write!(f, "Google API key"),
            Self::StripeKey => write!(f, "Stripe live key"),
            Self::Jwt => write!(f, "JWT"),
            Self::CredentialInUri => write!(f, "credential in URI"),
        }
    }
}

struct Pattern {
    kind: SecretKind,
    regex: regex::Regex,
    /// Extra check on a regex match; `None` accepts every match.
    confirm: Option<fn(&str) -> bool>,
}

impl Pattern {
    fn new(kind: SecretKind, regex: &str) -> Self {
        Self {
            kind,
            regex: regex::Regex::new(regex).expect("valid regex"),
            confirm: None,
        }
    }

    fn accepts(&self, matched: &str) -> bool {
        self.confirm.is_none_or(|confirm| confirm(matched))
    }
}

/// An env-style value reads as a credential when it carries a digit
/// or an uppercase letter — `SORT_KEY=created_at` is a setting,
/// `API_TOKEN=abcdefgh1234` is not — or when it is 16+ chars of
/// lowercase alphanumeric: single-charset random values that long
/// don't read as setting names, while snake_case, hyphenated, and
/// path-shaped values break the charset. Encoding padding strips
/// first — it is an artifact, not entropy, and the value is
/// everything after the FIRST `=`, since padding makes a trailing
/// fragment empty.
fn credential_like_value(matched: &str) -> bool {
    let value = matched
        .split_once('=')
        .map(|(_, v)| v.trim_end_matches('='))
        .unwrap_or("");
    value
        .chars()
        .any(|c| c.is_ascii_digit() || c.is_ascii_uppercase())
        || (value.len() >= 16
            && value
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit()))
}

static PATTERNS: LazyLock<Vec<Pattern>> = LazyLock::new(|| {
    vec![
        // PEM private keys (RSA, EC, OpenSSH, PGP, etc.)
        Pattern::new(
            SecretKind::PrivateKey,
            r"-----BEGIN (?:RSA |EC |DSA |OPENSSH |PGP )?PRIVATE KEY-----",
        ),
        // GitHub tokens: ghp_, gho_, ghu_, ghs_, ghr_ + 36+ chars
        Pattern::new(SecretKind::GithubToken, r"gh[pousr]_[A-Za-z0-9]{36,}"),
        // AWS access key IDs: AKIA + 16 chars
        Pattern::new(SecretKind::AwsAccessKey, r"AKIA[0-9A-Z]{16}"),
        // Slack tokens: xox[baprs]- + 10+ chars
        Pattern::new(SecretKind::SlackToken, r"xox[baprs]-[A-Za-z0-9-]{10,}"),
        // OpenAI API keys: sk- + 20+ chars (project keys sk-proj-, classic sk-)
        Pattern::new(SecretKind::OpenAiKey, r"sk-(?:proj-)?[A-Za-z0-9]{20,}"),
        // Anthropic API keys: sk-ant- + 30+ chars
        Pattern::new(SecretKind::AnthropicKey, r"sk-ant-[A-Za-z0-9_-]{30,}"),
        // Generic credential assignment:
        // (password|passwd|pwd|secret|api_key|apikey|api-key|token|access_key)
        // optionally quoted, followed by = or : then a quoted string of 8+ chars.
        // Handles JSON ("password": "x"), YAML (password: "x"), and env (api_key="x").
        Pattern::new(
            SecretKind::GenericCredential,
            r#"(?i)(?:password|passwd|pwd|secret|api[_-]?key|token|access[_-]?key)["']?\s*[:=]\s*["'][^"']{8,}["']"#,
        ),
        // GitHub fine-grained PATs: github_pat_ + 80+ chars
        Pattern::new(SecretKind::GithubToken, r"github_pat_[A-Za-z0-9_]{80,}"),
        // GitLab PATs: glpat- + 20+ chars
        Pattern::new(SecretKind::GitlabToken, r"glpat-[A-Za-z0-9_-]{20,}"),
        // HuggingFace tokens: hf_ + 30+ alphanumerics
        Pattern::new(SecretKind::HuggingFaceToken, r"hf_[A-Za-z0-9]{30,}"),
        // Google API keys: AIza + 35 chars
        Pattern::new(SecretKind::GoogleApiKey, r"AIza[0-9A-Za-z_-]{35}"),
        // Stripe live keys: sk_live_/rk_live_ + 20+ chars
        Pattern::new(SecretKind::StripeKey, r"(?:sk|rk)_live_[A-Za-z0-9]{20,}"),
        // AWS session/temporary key IDs: ASIA + 16 chars
        Pattern::new(SecretKind::AwsAccessKey, r"ASIA[0-9A-Z]{16}"),
        // JWTs: header.payload. — a bearer token is a credential even
        // when its signature segment is missing.
        Pattern::new(SecretKind::Jwt, r"eyJ[A-Za-z0-9_-]+\.eyJ[A-Za-z0-9_-]+\."),
        // Credentials embedded in URIs: scheme://user:pass@host
        // The userinfo must end before the first `/`: a port followed
        // by a path containing `@` (`host:5173/@vite/client`) is not
        // a credential.
        Pattern::new(
            SecretKind::CredentialInUri,
            r"[a-z][a-z0-9+.-]*://[^\s:/@]+:[^\s/@]+@",
        ),
        // Encrypted PEM blocks — the ciphertext is sensitive even
        // without the passphrase.
        Pattern::new(
            SecretKind::PrivateKey,
            r"-----BEGIN ENCRYPTED PRIVATE KEY-----",
        ),
        // Env-file-style assignments with unquoted values: API_KEY=x
        // at line start. Case-insensitive — lowercase dotenv style
        // (`api_key=...`) is the most common shape in the wild. The
        // value must start and stay unquoted — [^\s"'] keeps
        // KEY = "x" in the quoted-pattern lane instead.
        Pattern {
            confirm: Some(credential_like_value),
            ..Pattern::new(
                SecretKind::GenericCredential,
                r#"(?im)^\s*[A-Z0-9_]*(?:KEY|TOKEN|SECRET|PASSWORD)\s*=\s*[^\s"']{8,}"#,
            )
        },
    ]
});

/// Scan content for secret patterns. Returns the first match, if any.
///
/// Scans both the title and body. The preview in the result is
/// truncated to 4 characters — just the identifying prefix, not
/// enough to expose the secret body. The `kind` field already
/// identifies the pattern type.
pub fn scan_content(title: &str, body: &str) -> Option<ScanResult> {
    let combined = format!("{}\n{}", title, body);
    for pattern in PATTERNS.iter() {
        if let Some(m) = pattern
            .regex
            .find_iter(&combined)
            .find(|m| pattern.accepts(m.as_str()))
        {
            let preview = m.as_str().chars().take(4).collect();
            return Some(ScanResult {
                kind: pattern.kind,
                preview,
            });
        }
    }
    None
}

/// Replace every secret-pattern match with `[redacted: kind]`.
///
/// Entity writes reject on `scan_content` — the agent rewrites without
/// the secret. Telemetry can't reject (the hook must still record the
/// event), so stored payload text is redacted instead.
pub fn redact_secrets(text: &str) -> String {
    let mut out = text.to_string();
    for pattern in PATTERNS.iter() {
        out = pattern
            .regex
            .replace_all(&out, |c: &regex::Captures| {
                if pattern.accepts(&c[0]) {
                    format!("[redacted: {}]", pattern.kind)
                } else {
                    c[0].to_string()
                }
            })
            .into_owned();
    }
    out
}

#[cfg(test)]
#[path = "scan_tests.rs"]
mod tests;
