//! Round-trip tests for `configure --remove`: stripping must unwire
//! exactly what configure writes — any invocation style — preserve
//! everything else, and stay a no-op when nothing is wired.

use super::*;
use serde_json::json;
use std::fs;

fn dirs() -> (tempfile::TempDir, tempfile::TempDir) {
    (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap())
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

/// Post-removal invariant: the file is either gone entirely (nothing
/// but cogz was ever in it) or contains no cogz wiring.
fn assert_cogz_free(path: &Path) {
    if let Ok(text) = fs::read_to_string(path) {
        assert!(
            !text.contains("cogz"),
            "{} still mentions cogz: {}",
            path.display(),
            text
        );
    }
}

fn write_then_remove(repo: &Path, home: &Path, scope: Scope, inv: Invocation) -> String {
    run(repo, "devin", scope, home, inv).unwrap();
    run_remove(repo, "devin", scope, home).unwrap()
}

#[test]
fn remove_unwires_native_user_scope() {
    let (repo, home) = dirs();
    let report = write_then_remove(
        repo.path(),
        home.path(),
        Scope::User,
        Invocation::native("/usr/local/bin/cogz".to_string()),
    );
    assert!(report.contains("unwired"), "report: {report}");

    assert_cogz_free(&home.path().join(".config/devin/mcp_config.json"));
    assert_cogz_free(&home.path().join(".config/devin/config.json"));
}

#[test]
fn remove_preserves_other_tools_entries() {
    let (repo, home) = dirs();
    // Seed a foreign server and a foreign hook BEFORE wiring cogz.
    let devin_dir = home.path().join(".config/devin");
    fs::create_dir_all(&devin_dir).unwrap();
    fs::write(
        devin_dir.join("mcp_config.json"),
        r#"{"mcpServers": {"other": {"command": "other-tool", "args": ["serve"]}}}"#,
    )
    .unwrap();
    fs::write(
        devin_dir.join("config.json"),
        r#"{"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "other-tool hook --flag"}]}]}}"#,
    )
    .unwrap();

    write_then_remove(
        repo.path(),
        home.path(),
        Scope::User,
        Invocation::native("/usr/local/bin/cogz".to_string()),
    );

    let mcp = read_json(&devin_dir.join("mcp_config.json"));
    assert_eq!(mcp["mcpServers"]["other"]["command"], json!("other-tool"));
    assert!(mcp["mcpServers"].get("cogz").is_none());

    let config = read_json(&devin_dir.join("config.json"));
    let groups = config["hooks"]["SessionStart"].as_array().unwrap();
    let cmds: Vec<&str> = groups
        .iter()
        .flat_map(|g| g["hooks"].as_array().unwrap().iter())
        .filter_map(|h| h["command"].as_str())
        .collect();
    assert!(
        cmds.iter().any(|c| c.contains("other-tool")),
        "foreign hook must survive: {cmds:?}"
    );
    assert!(
        !cmds.iter().any(|c| c.contains("cogz")),
        "cogz hook must be gone: {cmds:?}"
    );
}

#[test]
fn remove_handles_npm_shim_entries() {
    let (repo, home) = dirs();
    write_then_remove(
        repo.path(),
        home.path(),
        Scope::User,
        Invocation::npm("@balaianu/cogz@1.2.3".to_string()),
    );
    assert_cogz_free(&home.path().join(".config/devin/mcp_config.json"));
    assert_cogz_free(&home.path().join(".config/devin/config.json"));
}

#[test]
fn remove_is_noop_when_nothing_wired() {
    let (repo, home) = dirs();
    let report = run_remove(repo.path(), "devin", Scope::User, home.path()).unwrap();
    assert!(report.contains("nothing wired"), "report: {report}");
    // No files created, no backups written.
    assert!(!home.path().join(".config/devin/mcp_config.json").exists());
}

#[test]
fn remove_is_idempotent() {
    let (repo, home) = dirs();
    write_then_remove(
        repo.path(),
        home.path(),
        Scope::User,
        Invocation::native("/usr/local/bin/cogz".to_string()),
    );
    let report = run_remove(repo.path(), "devin", Scope::User, home.path()).unwrap();
    assert!(report.contains("nothing wired"), "second pass: {report}");
}

#[test]
fn remove_writes_backup_on_change() {
    let (repo, home) = dirs();
    run(
        repo.path(),
        "devin",
        Scope::User,
        home.path(),
        Invocation::native("/usr/local/bin/cogz".to_string()),
    )
    .unwrap();
    // The configure run itself leaves a clean-slate state; capture it.
    run_remove(repo.path(), "devin", Scope::User, home.path()).unwrap();
    assert!(
        home.path()
            .join(".config/devin/mcp_config.json.cogz.bak")
            .exists(),
        "removal must back up before overwrite"
    );
}

#[test]
fn remove_project_scope_strips_portable_entries() {
    let (repo, home) = dirs();
    fs::create_dir_all(repo.path().join(".git")).unwrap();
    write_then_remove(
        repo.path(),
        home.path(),
        Scope::Project,
        Invocation::native("/usr/local/bin/cogz".to_string()),
    );
    assert_cogz_free(&repo.path().join(".devin/mcp_config.json"));
}

#[test]
fn remove_drops_emptied_matcher_groups_but_keeps_shared_ones() {
    // A group mixing a cogz hook with a foreign hook keeps the group
    // shell; a cogz-only group disappears entirely.
    let (repo, home) = dirs();
    let devin_dir = home.path().join(".config/devin");
    fs::create_dir_all(&devin_dir).unwrap();
    fs::write(
        devin_dir.join("config.json"),
        r#"{"hooks": {"PostToolUse": [
          {"matcher": "Edit", "hooks": [
            {"type": "command", "command": "cogz capture-event file_save --hook-json"},
            {"type": "command", "command": "other-tool lint"}
          ]},
          {"matcher": "Write", "hooks": [
            {"type": "command", "command": "cogz capture-event post_tool_use --hook-json"}
          ]}
        ]}}"#,
    )
    .unwrap();
    run_remove(repo.path(), "devin", Scope::User, home.path()).unwrap();

    let config = read_json(&devin_dir.join("config.json"));
    let groups = config["hooks"]["PostToolUse"].as_array().unwrap();
    assert_eq!(groups.len(), 1, "cogz-only group must drop: {config}");
    assert_eq!(groups[0]["matcher"], json!("Edit"));
    let cmds: Vec<&str> = groups[0]["hooks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|h| h["command"].as_str())
        .collect();
    assert_eq!(cmds, vec!["other-tool lint"]);
}

#[test]
fn remove_strips_codex_toml_and_json() {
    let (repo, home) = dirs();
    run(
        repo.path(),
        "codex",
        Scope::User,
        home.path(),
        Invocation::native("/usr/local/bin/cogz".to_string()),
    )
    .unwrap();
    let toml_path = home.path().join(".codex/config.toml");
    assert!(
        fs::read_to_string(&toml_path).unwrap().contains("cogz"),
        "wired toml must mention cogz"
    );
    run_remove(repo.path(), "codex", Scope::User, home.path()).unwrap();

    assert_cogz_free(&toml_path);
    assert_cogz_free(&home.path().join(".codex/hooks.json"));
}

#[test]
fn remove_toml_preserves_foreign_servers() {
    let (repo, home) = dirs();
    let codex_dir = home.path().join(".codex");
    fs::create_dir_all(&codex_dir).unwrap();
    fs::write(
        codex_dir.join("config.toml"),
        "[mcp_servers.other]\ncommand = \"other-tool\"\n\n[some_other_section]\nkey = 1\n",
    )
    .unwrap();
    run(
        repo.path(),
        "codex",
        Scope::User,
        home.path(),
        Invocation::native("/usr/local/bin/cogz".to_string()),
    )
    .unwrap();
    run_remove(repo.path(), "codex", Scope::User, home.path()).unwrap();

    let text = fs::read_to_string(codex_dir.join("config.toml")).unwrap();
    assert!(
        text.contains("other-tool"),
        "foreign server survives: {text}"
    );
    assert!(
        text.contains("some_other_section"),
        "unrelated section survives: {text}"
    );
    assert!(!text.contains("cogz"), "cogz gone: {text}");
}

#[test]
fn remove_cursor_flat_entries() {
    let (repo, home) = dirs();
    let cursor_file = home.path().join(".cursor/hooks.json");
    fs::create_dir_all(home.path().join(".cursor")).unwrap();
    fs::write(
        &cursor_file,
        r#"{"version": 1, "hooks": {"afterFileEdit": [
          {"command": "other-tool fmt", "timeout": 5}
        ]}}"#,
    )
    .unwrap();
    run(
        repo.path(),
        "cursor",
        Scope::User,
        home.path(),
        Invocation::native("/usr/local/bin/cogz".to_string()),
    )
    .unwrap();
    run_remove(repo.path(), "cursor", Scope::User, home.path()).unwrap();

    let hooks = read_json(&cursor_file);
    let text = hooks.to_string();
    assert!(!text.contains("cogz"), "flat cogz entries stripped: {text}");
    assert!(
        text.contains("other-tool"),
        "foreign flat entry survives: {text}"
    );
    assert_eq!(hooks["version"], json!(1), "version key untouched");
}

#[test]
fn remove_gemini_settings_file_clears_both_mcp_and_hooks() {
    let (repo, home) = dirs();
    run(
        repo.path(),
        "gemini",
        Scope::User,
        home.path(),
        Invocation::native("/usr/local/bin/cogz".to_string()),
    )
    .unwrap();
    run_remove(repo.path(), "gemini", Scope::User, home.path()).unwrap();

    assert_cogz_free(&home.path().join(".gemini/settings.json"));
}

#[test]
fn remove_deletes_file_when_nothing_but_cogz_remains() {
    let (repo, home) = dirs();
    run(
        repo.path(),
        "devin",
        Scope::User,
        home.path(),
        Invocation::native("/usr/local/bin/cogz".to_string()),
    )
    .unwrap();
    let mcp_path = home.path().join(".config/devin/mcp_config.json");
    assert!(mcp_path.exists());
    run_remove(repo.path(), "devin", Scope::User, home.path()).unwrap();
    assert!(
        !mcp_path.exists(),
        "file carrying nothing but cogz wiring must be removed"
    );
    // The backup preserves what was there, so removal is reversible.
    assert!(
        home.path()
            .join(".config/devin/mcp_config.json.cogz.bak")
            .exists()
    );
}

#[test]
fn remove_prunes_empty_mcpservers_husk_but_keeps_file() {
    let (repo, home) = dirs();
    let devin_dir = home.path().join(".config/devin");
    fs::create_dir_all(&devin_dir).unwrap();
    // A top-level key configure never wrote — the file must survive.
    fs::write(
        devin_dir.join("mcp_config.json"),
        r#"{"userSetting": true, "mcpServers": {"cogz": {"command": "cogz", "args": ["mcp-stdio"]}}}"#,
    )
    .unwrap();
    run_remove(repo.path(), "devin", Scope::User, home.path()).unwrap();

    let text = fs::read_to_string(devin_dir.join("mcp_config.json")).unwrap();
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["userSetting"], json!(true), "unrelated key survives");
    assert!(
        v.get("mcpServers").is_none(),
        "emptied mcpServers husk must prune: {text}"
    );
}
