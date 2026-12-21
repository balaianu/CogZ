//! Release attestation verification for self-update.
//!
//! Checksum verification alone is circular: SHA256SUMS and the binary
//! come from the same release, so an attacker who can edit release
//! assets replaces both. The build-provenance attestation is the
//! independent trust root — a sigstore-signed in-toto statement
//! binding the binary's digest to the release workflow identity,
//! validated by GitHub at upload time and served from the attestation
//! store, which release-asset write access alone cannot populate.
//!
//! The verification here is provenance binding, not full sigstore
//! crypto: GitHub validates the bundle's signatures server-side at
//! upload, so the certificate in the store is a genuine Fulcio
//! identity. What the store does NOT check is whether that identity
//! is OUR workflow — the in-toto payload is attacker-controllable
//! content, so the binding is verified against the certificate
//! itself: the SAN URI a Fulcio-issued GitHub Actions cert carries
//! (`…/release.yml@refs/tags/<tag>`) cannot be minted without
//! running CI in this repository, and pinning the tag defeats
//! rollback of a new release to an old, validly-attested binary.
//! A fully-compromised repository — an attacker running CI itself —
//! remains out of scope, visible in the commit and workflow history
//! by construction.

use base64::Engine;
use serde_json::Value;

use super::UpdateError;
use crate::net::api_agent;

/// Repository the release workflow must belong to. Updating from any
/// other provenance is never legitimate for this binary.
const EXPECTED_REPOSITORY: &str = "https://github.com/balaianu/CogZ";
const EXPECTED_WORKFLOW_PATH: &str = ".github/workflows/release.yml";
const REPO_API: &str = "https://api.github.com/repos/balaianu/CogZ";

/// Environment escape hatch: skip attestation verification entirely.
/// Checked at the call site — skipping is a deliberate, visible act.
pub const SKIP_ENV: &str = "COGZ_UPDATE_SKIP_ATTESTATION";

/// Verify that `digest` (hex sha256 of the downloaded binary) carries
/// a build-provenance attestation from this repository's release
/// workflow. Fails closed: API errors, empty attestation lists, and
/// provenance mismatches all refuse the update — an unverified binary
/// is never installed. Update is rare and non-urgent, so transient
/// API failures cost a retry, not a bypass.
pub(super) fn verify_attestation(digest: &str, tag: &str) -> Result<(), UpdateError> {
    let url = format!("{REPO_API}/attestations/sha256:{digest}");
    let resp = api_agent()
        .get(&url)
        .header("User-Agent", "cogz-self-update")
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| {
            UpdateError::AttestationFailed(format!(
                "attestation lookup failed: {e} — refusing to install unverified binary"
            ))
        })?;
    let body: Value = resp.into_body().read_json().map_err(|e| {
        UpdateError::AttestationFailed(format!("attestation response invalid: {e}"))
    })?;
    verify_attestation_response(&body, digest, tag)
}

/// Validate the attestation-list response against the binary digest —
/// the network-independent core, tested against a captured real bundle.
pub(super) fn verify_attestation_response(
    body: &Value,
    digest: &str,
    tag: &str,
) -> Result<(), UpdateError> {
    let attestations = body
        .get("attestations")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            UpdateError::AttestationFailed("attestation response has no list".to_string())
        })?;
    if attestations.is_empty() {
        return Err(UpdateError::AttestationFailed(format!(
            "no attestation found for digest {digest} — the binary does not match anything \
             the release pipeline produced. Refusing to install: this is the post-publish \
             tampering posture."
        )));
    }
    for entry in attestations {
        match check_one_attestation(entry, digest, tag) {
            Ok(()) => return Ok(()),
            Err(e) => tracing::debug!("attestation entry rejected: {e}"),
        }
    }
    Err(UpdateError::AttestationFailed(format!(
        "{} attestation(s) found but none bind this binary to the release workflow — \
         refusing to install",
        attestations.len()
    )))
}

/// One attestation entry: verify the signer certificate identity —
/// the only attacker-proof binding — then the payload's subject and
/// provenance as defense-in-depth.
fn check_one_attestation(entry: &Value, digest: &str, tag: &str) -> Result<(), String> {
    let bundle = entry.get("bundle").ok_or("no bundle")?;
    let cert_b64 = bundle
        .pointer("/verificationMaterial/certificate/rawBytes")
        .and_then(Value::as_str)
        .ok_or("no verification certificate")?;
    let der = base64::engine::general_purpose::STANDARD
        .decode(cert_b64)
        .map_err(|e| format!("certificate base64 invalid: {e}"))?;
    // The Fulcio SAN for a GitHub Actions build is the workflow URL
    // with the ref — contiguous bytes in the DER encoding. An
    // attacker's own keyless identity can mint any payload claims,
    // but never this string: it is exactly what sigstore signed.
    let expected_san = format!("{EXPECTED_REPOSITORY}/{EXPECTED_WORKFLOW_PATH}@refs/tags/{tag}");
    if !der
        .windows(expected_san.len())
        .any(|w| w == expected_san.as_bytes())
    {
        return Err(format!(
            "signer certificate is not the release workflow at {tag}"
        ));
    }
    let payload_b64 = bundle
        .get("dsseEnvelope")
        .and_then(|e| e.get("payload"))
        .and_then(Value::as_str)
        .ok_or("no DSSE payload")?;
    let payload_bytes = base64::engine::general_purpose::STANDARD
        .decode(payload_b64)
        .map_err(|e| format!("payload base64 invalid: {e}"))?;
    let payload: Value =
        serde_json::from_slice(&payload_bytes).map_err(|e| format!("payload json invalid: {e}"))?;

    if payload.get("_type").and_then(Value::as_str) != Some("https://in-toto.io/Statement/v1") {
        return Err("not an in-toto v1 statement".to_string());
    }
    // The subject binding: this statement must be about OUR binary.
    let subject_matches = payload
        .get("subject")
        .and_then(Value::as_array)
        .is_some_and(|subjects| {
            subjects.iter().any(|s| {
                s.pointer("/digest/sha256")
                    .and_then(Value::as_str)
                    .is_some_and(|d| d == digest)
            })
        });
    if !subject_matches {
        return Err("subject digest does not match the binary".to_string());
    }
    if payload.get("predicateType").and_then(Value::as_str)
        != Some("https://slsa.dev/provenance/v1")
    {
        return Err("not SLSA provenance v1".to_string());
    }
    let workflow = payload
        .pointer("/predicate/buildDefinition/externalParameters/workflow")
        .ok_or("no workflow provenance")?;
    let repository = workflow
        .get("repository")
        .and_then(Value::as_str)
        .ok_or("no repository")?;
    if repository != EXPECTED_REPOSITORY {
        return Err(format!("wrong repository: {repository}"));
    }
    let path = workflow
        .get("path")
        .and_then(Value::as_str)
        .ok_or("no workflow path")?;
    if path != EXPECTED_WORKFLOW_PATH {
        return Err(format!("wrong workflow: {path}"));
    }
    let build_ref = workflow
        .get("ref")
        .and_then(Value::as_str)
        .ok_or("no workflow ref")?;
    if build_ref != format!("refs/tags/{tag}") {
        return Err(format!("built at {build_ref}, not the release tag {tag}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL_DIGEST_V0613: &str =
        "ff3feff99d9530a733a8ed96a2030e6b328832cfd672f4b7e9c5574c710cf694";

    fn real_response() -> Value {
        serde_json::from_str(include_str!(
            "../../tests/fixtures/attestation-v0.6.13.json"
        ))
        .unwrap()
    }

    #[test]
    fn real_attestation_verifies_against_its_own_digest() {
        verify_attestation_response(&real_response(), REAL_DIGEST_V0613, "v0.6.13").unwrap();
    }

    #[test]
    fn wrong_digest_is_refused() {
        let result = verify_attestation_response(&real_response(), &"0".repeat(64), "v0.6.13");
        assert!(result.is_err());
    }

    #[test]
    fn empty_attestation_list_is_refused() {
        let body = serde_json::json!({"attestations": []});
        assert!(verify_attestation_response(&body, REAL_DIGEST_V0613, "v0.6.13").is_err());
    }

    #[test]
    fn wrong_tag_is_refused_even_with_valid_bundle() {
        // The rollback posture: a genuine v0.6.13 attestation must not
        // validate a release presented as some other version.
        assert!(
            verify_attestation_response(&real_response(), REAL_DIGEST_V0613, "v99.0.0").is_err()
        );
    }

    #[test]
    fn wrong_workflow_path_is_refused() {
        // Rewrite the provenance inside the real payload: re-encode a
        // tampered statement and confirm rejection. This is the fork-
        // or-wrong-workflow posture.
        let mut body = real_response();
        let bundle = body.pointer_mut("/attestations/0/bundle").unwrap();
        let payload_b64 = bundle
            .pointer("/dsseEnvelope/payload")
            .and_then(Value::as_str)
            .unwrap()
            .to_string();
        use base64::Engine;
        let mut payload: Value = serde_json::from_slice(
            &base64::engine::general_purpose::STANDARD
                .decode(&payload_b64)
                .unwrap(),
        )
        .unwrap();
        *payload
            .pointer_mut("/predicate/buildDefinition/externalParameters/workflow/path")
            .unwrap() = Value::String(".github/workflows/evil.yml".to_string());
        let reencoded =
            base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(&payload).unwrap());
        *bundle.pointer_mut("/dsseEnvelope/payload").unwrap() = Value::String(reencoded);
        assert!(verify_attestation_response(&body, REAL_DIGEST_V0613, "v0.6.13").is_err());
    }
}
