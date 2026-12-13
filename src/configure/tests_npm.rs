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
    run(repo.path(), "devin", Scope::User, home.path(), npm_inv()).unwrap();

    let mcp = read_json(&home.path().join(".config/devin/mcp_config.json"));
    let entry = &mcp["mcpServers"]["cogz"];
    assert_eq!(entry["command"], json!("npx"));
    assert_eq!(
        entry["args"],
        json!(["-y", "@balaianu/cogz@9.9.9", "mcp-stdio"])
    );

    let config = read_json(&home.path().join(".config/devin/config.json"));
    let cmd = config["hooks"]["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert!(
        cmd.starts_with("npx -y @balaianu/cogz@9.9.9 capture-event"),
        "hook must invoke the pinned npx spec: {cmd}"
    );
}

#[test]
fn project_scope_stays_portable_under_npm() {
    // Project files are committed and shared across machines with
    // heterogeneous installs, so even an npm run writes the portable
    // bare cogz there — the pinned npx shape is user-scope only.
    let (repo, home) = dirs();
    run(repo.path(), "devin", Scope::Project, home.path(), npm_inv()).unwrap();

    let mcp = read_json(&repo.path().join(".devin/mcp_config.json"));
    assert_eq!(mcp["mcpServers"]["cogz"]["command"], json!("cogz"));

    let hooks = read_json(&repo.path().join(".devin/hooks.v1.json"));
    let cmd = hooks["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert!(
        cmd.starts_with("cogz capture-event"),
        "project hook must invoke portable cogz: {cmd}"
    );
}

#[test]
fn npm_invocation_shapes_codex_toml() {
    let (repo, home) = dirs();
    run(repo.path(), "codex", Scope::User, home.path(), npm_inv()).unwrap();

    let text = fs::read_to_string(home.path().join(".codex/config.toml")).unwrap();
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
    let out = run(repo.path(), "devin", Scope::User, home.path(), npm_inv()).unwrap();
    assert!(
        out.contains("native binary is faster"),
        "npm runs must surface the native-install hint:\n{out}"
    );
    let (repo2, home2) = dirs();
    let native = run(repo2.path(), "devin", Scope::User, home2.path(), "cogz").unwrap();
    assert!(
        !native.contains("native binary is faster"),
        "native runs must not carry the hint:\n{native}"
    );
}

#[test]
fn npx_wired_hooks_upgrade_to_native_on_rerun() {
    // The native-install hint promises it: re-running configure from
    // the native binary rewrites shim wiring rather than duplicating
    // it — hooks and MCP entries alike. The MCP entry is provably
    // cogz-shaped when the args carry the @balaianu/cogz pinspec,
    // so the joint command+args shape is conclusive evidence.
    let (repo, home) = dirs();
    run(repo.path(), "devin", Scope::User, home.path(), npm_inv()).unwrap();
    run(
        repo.path(),
        "devin",
        Scope::User,
        home.path(),
        "/home/u/.local/bin/cogz",
    )
    .unwrap();

    let mcp = read_json(&home.path().join(".config/devin/mcp_config.json"));
    assert_eq!(
        mcp["mcpServers"]["cogz"]["command"],
        json!("/home/u/.local/bin/cogz"),
        "shim MCP entry must upgrade to the native path"
    );
    assert_eq!(
        mcp["mcpServers"]["cogz"]["args"],
        json!(["mcp-stdio"]),
        "shim prefix args must be stripped, cogz args kept"
    );

    let config = read_json(&home.path().join(".config/devin/config.json"));
    let entries = config["hooks"]["SessionStart"][0]["hooks"]
        .as_array()
        .unwrap();
    let cmds: Vec<&str> = entries
        .iter()
        .filter_map(|h| h["command"].as_str())
        .filter(|c| c.contains("capture-event"))
        .collect();
    assert_eq!(cmds.len(), 1, "no duplicate session_start hook: {cmds:?}");
    assert!(
        cmds[0].starts_with("/home/u/.local/bin/cogz capture-event"),
        "shim hook must upgrade to the native path: {}",
        cmds[0]
    );
}

#[test]
fn non_cogz_npx_mcp_entries_survive_native_rerun() {
    // The joint rewrite must only fire on proven cogz shim entries —
    // other npm-based servers are none of configure's business.
    let (repo, home) = dirs();
    let mcp_path = home.path().join(".config/devin/mcp_config.json");
    std::fs::create_dir_all(mcp_path.parent().unwrap()).unwrap();
    std::fs::write(
        &mcp_path,
        r#"{"mcpServers":{"other-tool":{"command":"npx","args":["-y","some-other-tool@1.0","serve"]}}}"#,
    )
    .unwrap();
    run(
        repo.path(),
        "devin",
        Scope::User,
        home.path(),
        "/home/u/.local/bin/cogz",
    )
    .unwrap();
    let mcp = read_json(&mcp_path);
    assert_eq!(mcp["mcpServers"]["other-tool"]["command"], json!("npx"));
    assert_eq!(
        mcp["mcpServers"]["other-tool"]["args"],
        json!(["-y", "some-other-tool@1.0", "serve"])
    );
}

#[test]
fn native_wired_entries_are_not_double_wired_by_npm_rerun() {
    // Native wiring is the faster end state — an npm rerun must not
    // downgrade it to the shim, only recognize it as already wired.
    let (repo, home) = dirs();
    run(
        repo.path(),
        "devin",
        Scope::User,
        home.path(),
        "/home/u/.local/bin/cogz",
    )
    .unwrap();
    let out = run(repo.path(), "devin", Scope::User, home.path(), npm_inv()).unwrap();
    assert!(
        out.contains("already configured"),
        "npm rerun over native-wired entries must be a no-op:\n{out}"
    );
    let mcp = read_json(&home.path().join(".config/devin/mcp_config.json"));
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
    fs::create_dir_all(home.path().join(".config/devin")).unwrap();
    fs::write(
        home.path().join(".config/devin/mcp_config.json"),
        r#"{"mcpServers":{"cogz":{"command":"cogz","args":["mcp-stdio"]}}}"#,
    )
    .unwrap();
    fs::write(
        home.path().join(".config/devin/config.json"),
        r#"{"hooks":{"SessionStart":[{"hooks":[{"type":"command","command":"cogz capture-event session_start --hook-json","timeout":15}]}]}}"#,
    )
    .unwrap();

    run(repo.path(), "devin", Scope::User, home.path(), npm_inv()).unwrap();

    // MCP scalar stays bare: it cannot express the multi-token npx
    // prefix, and rewriting it into one scalar would break spawning.
    let mcp = read_json(&home.path().join(".config/devin/mcp_config.json"));
    assert_eq!(mcp["mcpServers"]["cogz"]["command"], json!("cogz"));

    // Hook commands are shell strings — the npx prefix fits fine there.
    let hooks = read_json(&home.path().join(".config/devin/config.json"))["hooks"].clone();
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

#[test]
fn native_upgrade_writes_raw_path_with_spaces_into_mcp_scalars() {
    // A binary path with spaces is shell-quoted for hook command
    // strings but must stay RAW in MCP command scalars — those spawn
    // without a shell, so baked-in quotes corrupt the executable name.
    let (repo, home) = dirs();
    // Seed a portable-shaped entry by hand — as an older or
    // project-scope install would have written it.
    let devin_dir = home.path().join(".config/devin");
    fs::create_dir_all(&devin_dir).unwrap();
    fs::write(
        devin_dir.join("mcp_config.json"),
        r#"{"mcpServers": {"cogz": {"command": "cogz", "args": ["mcp-stdio"]}}}"#,
    )
    .unwrap();

    let spaced_dir = home.path().join("spaced bin");
    fs::create_dir_all(&spaced_dir).unwrap();
    let spaced_bin = spaced_dir.join("cogz");
    fs::write(&spaced_bin, b"").unwrap();
    let inv = Invocation::native(spaced_bin.to_string_lossy().to_string());
    run(repo.path(), "devin", Scope::User, home.path(), inv).unwrap();

    let mcp = read_json(&home.path().join(".config/devin/mcp_config.json"));
    let cmd = mcp["mcpServers"]["cogz"]["command"].as_str().unwrap();
    assert_eq!(
        cmd,
        spaced_bin.to_string_lossy(),
        "MCP scalar must be the raw path, unquoted: {cmd}"
    );

    // The hook string IS shell-quoted — opposite treatment, same run.
    let config = read_json(&home.path().join(".config/devin/config.json"));
    let hook_cmd = config["hooks"]["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert!(
        hook_cmd.contains('\'') || hook_cmd.contains('\\'),
        "spaced path in a shell string must be quoted: {hook_cmd}"
    );
}

#[test]
fn npm_rerun_with_newer_pinspec_refreshes_hooks_and_mcp() {
    // The documented npm upgrade path — re-run configure after
    // updating — must actually move wired entries to the new pinspec.
    let (repo, home) = dirs();
    run(
        repo.path(),
        "devin",
        Scope::User,
        home.path(),
        Invocation::npm("@balaianu/cogz@1.0.0".to_string()),
    )
    .unwrap();
    run(
        repo.path(),
        "devin",
        Scope::User,
        home.path(),
        Invocation::npm("@balaianu/cogz@2.0.0".to_string()),
    )
    .unwrap();

    let mcp = read_json(&home.path().join(".config/devin/mcp_config.json"));
    let args = mcp["mcpServers"]["cogz"]["args"].as_array().unwrap();
    assert!(
        args.iter()
            .any(|a| a.as_str() == Some("@balaianu/cogz@2.0.0")),
        "MCP pinspec must refresh: {args:?}"
    );
    assert!(
        !args
            .iter()
            .any(|a| a.as_str() == Some("@balaianu/cogz@1.0.0")),
        "old pinspec must not survive: {args:?}"
    );

    let config = read_json(&home.path().join(".config/devin/config.json"));
    let cmd = config["hooks"]["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert!(
        cmd.contains("@balaianu/cogz@2.0.0"),
        "hook pinspec must refresh: {cmd}"
    );
    assert!(!cmd.contains("@balaianu/cogz@1.0.0"));
    // And exactly one cogz hook entry — upgrade, not duplication.
    let entries = config["hooks"]["SessionStart"][0]["hooks"]
        .as_array()
        .unwrap();
    let cogz_count = entries
        .iter()
        .filter(|e| {
            e["command"]
                .as_str()
                .is_some_and(|c| c.contains("@balaianu/cogz"))
        })
        .count();
    assert_eq!(cogz_count, 1, "upgrade must rewrite in place");
}

#[test]
fn npm_rerun_same_version_is_idempotent() {
    let (repo, home) = dirs();
    let inv = || Invocation::npm("@balaianu/cogz@1.0.0".to_string());
    run(repo.path(), "devin", Scope::User, home.path(), inv()).unwrap();
    let before = fs::read_to_string(home.path().join(".config/devin/mcp_config.json")).unwrap();
    run(repo.path(), "devin", Scope::User, home.path(), inv()).unwrap();
    let after = fs::read_to_string(home.path().join(".config/devin/mcp_config.json")).unwrap();
    assert_eq!(before, after);
}
