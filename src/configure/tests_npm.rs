//! Tests for npm-shim-aware config generation: when cogz runs through
//! `@balaianu/cogz`, generated entries must invoke the pinned npx spec
//! rather than the volatile npm-cache binary path, and the merge
//! machinery must recognize npx-shaped entries as already wired.

use super::*;
use serde_json::json;
use std::fs;

fn dirs() -> (tempfile::TempDir, tempfile::TempDir) {
    (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap())
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn npm_inv() -> Invocation {
    Invocation::npm("@balaianu/cogz@9.9.9".to_string())
}

#[test]
fn npm_invocation_writes_npx_shaped_entries() {
    let (repo, home) = dirs();
    run(repo.path(), "devin", Scope::Project, home.path(), npm_inv()).unwrap();

    let mcp = read_json(&repo.path().join(".devin/mcp_config.json"));
    let entry = &mcp["mcpServers"]["cogz"];
    assert_eq!(entry["command"], json!("npx"));
    assert_eq!(
        entry["args"],
        json!(["-y", "@balaianu/cogz@9.9.9", "mcp-stdio"])
    );

    let hooks = read_json(&repo.path().join(".devin/hooks.v1.json"));
    let cmd = hooks["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert!(
        cmd.starts_with("npx -y @balaianu/cogz@9.9.9 capture-event"),
        "hook must invoke the pinned npx spec: {cmd}"
    );
}

#[test]
fn npm_invocation_shapes_codex_toml() {
    let (repo, home) = dirs();
    run(repo.path(), "codex", Scope::Project, home.path(), npm_inv()).unwrap();

    let text = fs::read_to_string(repo.path().join(".codex/config.toml")).unwrap();
    let doc: toml::Value = toml::from_str(&text).unwrap();
    let server = &doc["mcp_servers"]["cogz"];
    assert_eq!(server["command"].as_str().unwrap(), "npx");
    let args: Vec<&str> = server["args"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|a| a.as_str())
        .collect();
    assert_eq!(args, vec!["-y", "@balaianu/cogz@9.9.9", "mcp-stdio"]);
}

#[test]
fn npm_report_carries_native_hint() {
    let (repo, home) = dirs();
    let out = run(repo.path(), "devin", Scope::Project, home.path(), npm_inv()).unwrap();
    assert!(
        out.contains("native binary is faster"),
        "npm runs must surface the native-install hint:\n{out}"
    );
    let (repo2, home2) = dirs();
    let native = run(repo2.path(), "devin", Scope::Project, home2.path(), "cogz").unwrap();
    assert!(
        !native.contains("native binary is faster"),
        "native runs must not carry the hint:\n{native}"
    );
}

#[test]
fn npx_wired_entries_are_not_double_wired_by_native_rerun() {
    let (repo, home) = dirs();
    run(repo.path(), "devin", Scope::Project, home.path(), npm_inv()).unwrap();
    let out = run(
        repo.path(),
        "devin",
        Scope::Project,
        home.path(),
        "/home/u/.local/bin/cogz",
    )
    .unwrap();
    assert!(
        out.contains("already configured"),
        "native rerun over npm-wired entries must be a no-op:\n{out}"
    );

    let mcp = read_json(&repo.path().join(".devin/mcp_config.json"));
    assert_eq!(
        mcp["mcpServers"]["cogz"]["command"],
        json!("npx"),
        "existing npm wiring must survive the native rerun"
    );

    let hooks = read_json(&repo.path().join(".devin/hooks.v1.json"));
    let entries = hooks["SessionStart"][0]["hooks"].as_array().unwrap();
    let cmds: Vec<&str> = entries
        .iter()
        .filter_map(|h| h["command"].as_str())
        .filter(|c| c.contains("capture-event"))
        .collect();
    assert_eq!(cmds.len(), 1, "no duplicate session_start hook: {cmds:?}");
}

#[test]
fn native_wired_entries_are_not_double_wired_by_npm_rerun() {
    let (repo, home) = dirs();
    run(
        repo.path(),
        "devin",
        Scope::Project,
        home.path(),
        "/home/u/.local/bin/cogz",
    )
    .unwrap();
    let out = run(repo.path(), "devin", Scope::Project, home.path(), npm_inv()).unwrap();
    assert!(
        out.contains("already configured"),
        "npm rerun over native-wired entries must be a no-op:\n{out}"
    );
    let mcp = read_json(&repo.path().join(".devin/mcp_config.json"));
    assert_eq!(
        mcp["mcpServers"]["cogz"]["command"],
        json!("/home/u/.local/bin/cogz"),
        "existing native wiring must survive the npm rerun"
    );
}

#[test]
fn npm_upgrade_rewrites_hooks_but_not_mcp_scalars() {
    let (repo, home) = dirs();
    // Hand-wired bare-cogz entries: an MCP scalar and a hook command.
    fs::create_dir_all(repo.path().join(".devin")).unwrap();
    fs::write(
        repo.path().join(".devin/mcp_config.json"),
        r#"{"mcpServers":{"cogz":{"command":"cogz","args":["mcp-stdio"]}}}"#,
    )
    .unwrap();
    fs::write(
        repo.path().join(".devin/hooks.v1.json"),
        r#"{"SessionStart":[{"hooks":[{"type":"command","command":"cogz capture-event session_start --hook-json","timeout":15}]}]}"#,
    )
    .unwrap();

    run(repo.path(), "devin", Scope::Project, home.path(), npm_inv()).unwrap();

    // MCP scalar stays bare: it cannot express the multi-token npx
    // prefix, and rewriting it into one scalar would break spawning.
    let mcp = read_json(&repo.path().join(".devin/mcp_config.json"));
    assert_eq!(mcp["mcpServers"]["cogz"]["command"], json!("cogz"));

    // Hook commands are shell strings — the npx prefix fits fine there.
    let hooks = read_json(&repo.path().join(".devin/hooks.v1.json"));
    let cmd = hooks["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert!(
        cmd.starts_with("npx -y @balaianu/cogz@9.9.9 capture-event"),
        "bare-cogz hook must upgrade to the npx prefix: {cmd}"
    );
}

#[test]
fn invocation_env_switches_shape() {
    // invocation() reads COGZ_NPM_PINSPEC; env mutation is process-global
    // so this test must not run parallel with itself — fine, it's one test.
    unsafe { std::env::set_var("COGZ_NPM_PINSPEC", "@balaianu/cogz@1.2.3") };
    let inv = invocation();
    assert!(inv.is_npm());
    assert_eq!(inv.command, "npx");
    assert_eq!(inv.shell_prefix(), "npx -y @balaianu/cogz@1.2.3");
    unsafe { std::env::remove_var("COGZ_NPM_PINSPEC") };

    let native = invocation();
    assert!(!native.is_npm());
}
