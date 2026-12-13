//! Checks on the binary path `configure` is about to wire.

/// Whether `bin` sits in a cargo `target/<profile>/` directory.
pub(super) fn is_build_output(bin: &str) -> bool {
    let parts: Vec<&str> = bin.split(['/', '\\']).collect();
    parts
        .windows(2)
        .any(|w| w[0] == "target" && matches!(w[1], "debug" | "release"))
}

/// Whether `name` resolves to an executable on the current PATH.
pub(super) fn on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path)
        .any(|dir| dir.join(name).is_file() || dir.join(format!("{name}.exe")).is_file())
}
