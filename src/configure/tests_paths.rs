//! Tests for the argv[0] `cogz configure` writes per scope: absolute
//! in machine-local user files, portable `cogz` in committed project
//! files, and in-place repair of earlier entries.

use super::*;
use serde_json::json;
use std::fs;

fn dirs() -> (tempfile::TempDir, tempfile::TempDir) {
    (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap())
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

/// Hook runtimes and MCP spawners often run without `~/.local/bin` on
/// PATH — a bare `cogz` command fails with exit 127. User-scope files
/// are machine-local, so they get the absolute binary path.
#[test]
fn user_scope_commands_invoke_the_absolute_bin() {
    let (repo, home) = dirs();
    let bin = "/home/u/.local/bin/cogz";
    run(repo.path(), "devin", Scope::User, home.path(), bin).unwrap();

    let cfg = read_json(&home.path().join(".config/devin/config.json"));
    let cmd = cfg["hooks"]["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert!(cmd.starts_with(bin), "hook must invoke resolved bin: {cmd}");
    assert!(cmd.contains("capture-event session_start"));

    let mcp = read_json(&home.path().join(".config/devin/mcp_config.json"));
    assert_eq!(mcp["mcpServers"]["cogz"]["command"], bin);
}

/// Project-scope files are committed and shared: a machine-specific
/// binary path would leak the local home directory and break every
/// teammate whose binary lives elsewhere.
#[test]
fn project_scope_commands_are_portable() {
    let (repo, home) = dirs();
    let bin = "/home/u/.local/bin/cogz";
    run(repo.path(), "devin", Scope::Project, home.path(), bin).unwrap();

    let hooks = fs::read_to_string(repo.path().join(".devin/hooks.v1.json")).unwrap();
    let mcp = fs::read_to_string(repo.path().join(".devin/mcp_config.json")).unwrap();
    assert!(!hooks.contains("/home/u") && !mcp.contains("/home/u"));
    let hooks: Value = serde_json::from_str(&hooks).unwrap();
    let cmd = hooks["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    assert!(cmd.starts_with("cogz capture-event session_start"), "{cmd}");
    let mcp: Value = serde_json::from_str(&mcp).unwrap();
    assert_eq!(mcp["mcpServers"]["cogz"]["command"], "cogz");
}

/// Configs generated (or hand-wired) before `bin` was resolved carry
/// bare `cogz` commands that die under PATH-less hook runtimes. Dedup
/// counts them as wired, so reconfigure must repair argv[0] in place —
/// flags preserved, foreign commands untouched.
#[test]
fn rerun_repairs_bare_cogz_hook_commands() {
    let (repo, home) = dirs();
    let cfg_dir = home.path().join(".config/devin");
    fs::create_dir_all(&cfg_dir).unwrap();
    let cfg = cfg_dir.join("config.json");
    fs::write(
        &cfg,
        r#"{"hooks":{"SessionStart":[{"matcher":"","hooks":[
            {"type":"command","command":"cogz capture-event session_start --hook-json","timeout":5},
            {"type":"command","command":"bash ~/hooks/other.sh","timeout":10}
        ]}]}}"#,
    )
    .unwrap();

    let bin = "/home/u/.local/bin/cogz";
    run(repo.path(), "devin", Scope::User, home.path(), bin).unwrap();

    let merged = read_json(&cfg);
    let entries = merged["hooks"]["SessionStart"][0]["hooks"]
        .as_array()
        .unwrap();
    let cmds: Vec<&str> = entries
        .iter()
        .map(|h| h["command"].as_str().unwrap())
        .collect();
    let want = format!("{bin} capture-event session_start --hook-json");
    assert!(cmds.contains(&want.as_str()), "repaired: {cmds:?}");
    assert_eq!(
        cmds.iter().filter(|c| c.contains("capture-event")).count(),
        1,
        "repair must not duplicate"
    );
    assert!(cmds.contains(&"bash ~/hooks/other.sh"));
}

/// Earlier releases wrote this machine's absolute path into committed
/// project files. Reconfiguring repairs our own path back to `cogz`
/// and leaves a path the user chose themselves alone.
#[test]
fn project_rerun_repairs_local_bin_to_portable_cogz() {
    let (repo, home) = dirs();
    let bin = "/opt/bin/cogz";
    // Recreate what an earlier release wrote: generated entries with
    // this machine's path, plus one entry the user pointed elsewhere.
    run(repo.path(), "claude-code", Scope::Project, home.path(), bin).unwrap();
    let mcp = repo.path().join(".mcp.json");
    let settings = repo.path().join(".claude/settings.json");
    for path in [&mcp, &settings] {
        let text = fs::read_to_string(path)
            .unwrap()
            .replace("\"cogz\"", "\"/opt/bin/cogz\"")
            .replace("\"cogz capture-event", "\"/opt/bin/cogz capture-event");
        fs::write(path, text).unwrap();
    }
    let generated = fs::read_to_string(&settings)
        .unwrap()
        .matches("capture-event")
        .count();
    let mut cfg = read_json(&settings);
    cfg["hooks"]["Stop"][0]["hooks"][0]["command"] =
        json!("/usr/local/team/cogz capture-event stop --hook-json");
    fs::write(&settings, cfg.to_string()).unwrap();

    run(repo.path(), "claude-code", Scope::Project, home.path(), bin).unwrap();

    let merged = read_json(&mcp);
    assert_eq!(merged["mcpServers"]["cogz"]["command"], "cogz");
    assert_eq!(merged["mcpServers"]["cogz"]["args"], json!(["mcp-stdio"]));
    let text = fs::read_to_string(&settings).unwrap();
    assert!(!text.contains("/opt/bin/cogz"), "{text}");
    assert!(text.contains("/usr/local/team/cogz capture-event stop"));
    assert_eq!(
        text.matches("capture-event").count(),
        generated,
        "repair must not duplicate"
    );
}

#[test]
fn bare_cogz_toml_mcp_command_is_upgraded_in_user_scope() {
    let (repo, home) = dirs();
    let codex = home.path().join(".codex");
    fs::create_dir_all(&codex).unwrap();
    let cfg = codex.join("config.toml");
    fs::write(
        &cfg,
        "[mcp_servers.cogz]\ncommand = \"cogz\"\nargs = [\"mcp-stdio\"]\n",
    )
    .unwrap();

    run(
        repo.path(),
        "codex",
        Scope::User,
        home.path(),
        "/opt/bin/cogz",
    )
    .unwrap();

    let merged: toml::Value = toml::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
    let entry = &merged["mcp_servers"]["cogz"];
    assert_eq!(entry["command"].as_str().unwrap(), "/opt/bin/cogz");
    assert_eq!(entry["args"][0].as_str().unwrap(), "mcp-stdio");
}

/// A `bin` containing whitespace (`C:\Users\<name>\…`) must be quoted
/// in hook command strings so shell-splitting keeps it one token; MCP
/// `command` fields take the raw path (direct argv[0]).
#[test]
fn bin_with_spaces_is_quoted_in_hooks_raw_in_mcp() {
    let (repo, home) = dirs();
    let bin = "C:\\Users\\Jane Doe\\tools\\cogz.exe";
    run(repo.path(), "devin", Scope::User, home.path(), bin).unwrap();
    let cfg = home.path().join(".config/devin/config.json");

    let hooks = read_json(&cfg);
    let cmd = hooks["hooks"]["SessionStart"][0]["hooks"][0]["command"]
        .as_str()
        .unwrap();
    let quoted = super::commands::shell_argv0(bin);
    assert_ne!(quoted, bin);
    assert!(cmd.starts_with(&quoted), "spaced bin unquoted: {cmd}");

    let mcp = read_json(&home.path().join(".config/devin/mcp_config.json"));
    assert_eq!(mcp["mcpServers"]["cogz"]["command"], bin);

    // Repair path: a pre-existing bare-`cogz` entry upgrades to the
    // same quoted command rather than duplicating alongside it.
    fs::write(
        &cfg,
        r#"{"hooks":{"SessionStart":[{"matcher":"","hooks":[
            {"type":"command","command":"cogz capture-event session_start --hook-json","timeout":5}
        ]}]}}"#,
    )
    .unwrap();
    run(repo.path(), "devin", Scope::User, home.path(), bin).unwrap();
    let merged = read_json(&cfg);
    let entries = merged["hooks"]["SessionStart"][0]["hooks"]
        .as_array()
        .unwrap();
    let cmds: Vec<&str> = entries
        .iter()
        .filter_map(|h| h["command"].as_str())
        .filter(|c| c.contains("capture-event"))
        .collect();
    assert_eq!(cmds.len(), 1, "upgrade must not duplicate: {cmds:?}");
    assert_eq!(
        cmds[0],
        format!("{quoted} capture-event session_start --hook-json")
    );
}

#[cfg(unix)]
#[test]
fn hook_argv0_survives_sh_for_shell_special_paths() {
    for bin in [
        "/opt/cogz/bin/cogz",
        "/home/Jane Doe/bin/cogz",
        "/tmp/$HOME/cogz",
        "/tmp/a`id`b/cogz",
        "/tmp/it's/cogz",
        "/tmp/say \"hi\"/cogz",
        "/tmp/a;b&c|d/cogz",
    ] {
        let script = format!("printf '%s' {}", super::commands::shell_argv0(bin));
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg(&script)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), bin, "{script}");
        // Dedup must read the quoted word back as the same argv[0].
        let cmd = format!(
            "{} capture-event session_start --hook-json",
            super::commands::shell_argv0(bin)
        );
        assert_eq!(super::commands::split_argv0(&cmd).0, bin);
    }
}

#[cfg(unix)]
#[test]
fn rerun_requotes_entries_written_with_legacy_quoting() {
    let (repo, home) = dirs();
    let bin = "/opt/Jane Doe/cogz";
    let cfg = home.path().join(".config/devin/config.json");
    fs::create_dir_all(cfg.parent().unwrap()).unwrap();
    fs::write(
        &cfg,
        r#"{"hooks":{"SessionStart":[{"matcher":"","hooks":[
            {"type":"command","command":"\"/opt/Jane Doe/cogz\" capture-event session_start --hook-json","timeout":5}
        ]}]}}"#,
    )
    .unwrap();
    run(repo.path(), "devin", Scope::User, home.path(), bin).unwrap();
    let merged = read_json(&cfg);
    let cmds: Vec<&str> = merged["hooks"]["SessionStart"][0]["hooks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|h| h["command"].as_str())
        .filter(|c| c.contains("session_start"))
        .collect();
    assert_eq!(
        cmds,
        ["'/opt/Jane Doe/cogz' capture-event session_start --hook-json"]
    );
}

#[test]
fn user_scope_warns_when_wiring_a_cargo_build_output() {
    for (bin, warns) in [
        ("/src/cogz/target/debug/cogz", true),
        ("C:\\src\\cogz\\target\\release\\cogz.exe", true),
        ("/opt/target/bin/cogz", false),
        ("/usr/local/bin/cogz", false),
    ] {
        let (repo, home) = dirs();
        let report = run(repo.path(), "devin", Scope::User, home.path(), bin).unwrap();
        assert_eq!(report.contains("cargo build output"), warns, "{bin}");
    }
}
