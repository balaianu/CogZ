//! Model paths with an empty environment. Kept in its own test binary
//! because it removes HOME for the whole process.

#[cfg(unix)]
#[test]
fn models_never_resolve_relative_to_the_working_directory() {
    // SAFETY: this binary runs a single test, so no other thread reads
    // the environment concurrently.
    unsafe { std::env::remove_var("HOME") };
    let dir = cogz::embed::models_dir();
    assert!(dir.is_absolute(), "{}", dir.display());
    let cwd = std::env::current_dir().unwrap();
    assert!(
        !dir.starts_with(&cwd),
        "{} is inside {}",
        dir.display(),
        cwd.display()
    );
}
