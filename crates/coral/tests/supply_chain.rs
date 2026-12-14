//! Supply-chain end-to-end tests: `coral audit`, `Coral.lock` status,
//! cross-package configuration isolation and build-cache integrity
//! (compiler design §16.2 T5/T6, §16.5, §16.8).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

const HELLO: &str = "fn main() -> i32 { 42 }\n";

fn coral(args: &[&str], cwd: &Path) -> std::process::Output {
    coral_with_env(args, cwd, &[])
}

fn coral_with_env(args: &[&str], cwd: &Path, envs: &[(&str, &str)]) -> std::process::Output {
    ensure_coralc();
    let mut command = Command::new(env!("CARGO_BIN_EXE_coral"));
    command.args(args).current_dir(cwd);
    for (name, value) in envs {
        command.env(name, value);
    }
    command.output().expect("spawn coral")
}

fn coralc_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let mut dir = dir.to_path_buf();
        for _ in 0..2 {
            if let Some(up) = dir.parent() {
                dir = up.to_path_buf();
                candidates.push(dir.join(format!("coralc{}", std::env::consts::EXE_SUFFIX)));
            }
        }
    }
    candidates
}

fn coralc_exists() -> bool {
    if std::env::var_os("CORALC").is_some() {
        return true;
    }
    if coralc_candidates().iter().any(|path| path.is_file()) {
        return true;
    }
    Command::new(format!("coralc{}", std::env::consts::EXE_SUFFIX))
        .arg("--version")
        .output()
        .is_ok()
}

/// Full-workspace test runs already build `coralc`; a standalone run builds it
/// on demand so the suite is self-contained.
fn ensure_coralc() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        if coralc_exists() {
            return;
        }
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
        let status = Command::new(cargo)
            .args([
                "build",
                "-p",
                "coralc_driver",
                "--bin",
                "coralc",
                "--locked",
            ])
            .status()
            .expect("run cargo to build coralc");
        assert!(status.success(), "building coralc failed");
    });
}

fn stdout(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Writes a root package with a `[dependencies]` table.
fn write_root_with_dependencies(dir: &Path, dependencies: &str, source: &str) {
    fs::create_dir_all(dir.join("src")).expect("src dir");
    fs::write(
        dir.join("Coral.toml"),
        format!(
            "[package]\nname = \"hello\"\nversion = \"0.1.0\"\n\n[dependencies]\n{dependencies}"
        ),
    )
    .expect("manifest");
    fs::write(dir.join("src/main.coral"), source).expect("entry");
}

/// Writes a dependency package with extra manifest tables appended.
fn write_lib_package(dir: &Path, name: &str, extra: &str, source: &str) {
    fs::create_dir_all(dir.join("src")).expect("dep src dir");
    fs::write(
        dir.join("Coral.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.2.0\"\n{extra}\n"),
    )
    .expect("dep manifest");
    fs::write(dir.join("src/lib.coral"), source).expect("dep entry");
}

fn default_exe(root: &Path) -> PathBuf {
    root.join(".coral")
        .join("build")
        .join("dev")
        .join("host")
        .join(format!("hello{}", std::env::consts::EXE_SUFFIX))
}

#[test]
fn audit_reports_dependencies_macros_and_lock_status() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path().join("app");
    let util = dir.path().join("util");
    write_lib_package(&util, "util", "", "pub fn answer() -> i32 { 2 }\n");
    write_root_with_dependencies(
        &root,
        "util = { path = \"../util\" }\n",
        r#"macro twice { ($x:expr) => { $x }; }

tag pinned fragile;

fn main() -> i32 {
    twice!(40) + util::answer()
}
"#,
    );
    let build = coral(&["build"], &root);
    assert!(build.status.success(), "build failed: {}", stderr(&build));
    let lock_path = root.join("Coral.lock");
    let lock_before = fs::read(&lock_path).expect("lock");

    let audit = coral(&["audit"], &root);
    let report = stdout(&audit);
    assert!(
        audit.status.success(),
        "audit failed: {report}{}",
        stderr(&audit)
    );
    for expected in [
        "coral audit\n",
        "package: hello\n",
        "profile: dev\n",
        "lock: up-to-date\n",
        "dependencies (1):\n",
        "util 0.2.0 path+../util ",
        "config tags: (none)\n",
        "macros (1):\n",
        "crate::twice kind=declarative arms=1 sha256=",
        "tag declarations (1):\n",
        "pinned modifiers=fragile definition=(atomic) builtin=false\n",
        "capabilities: none",
        "metadata: valid (format 1 package main 0.1.0 checksum ",
        "audit: OK (lock up to date, metadata valid)",
    ] {
        assert!(
            report.contains(expected),
            "missing `{expected}` in:\n{report}"
        );
    }
    assert_eq!(
        fs::read(&lock_path).expect("lock after audit"),
        lock_before,
        "the audit must not rewrite `Coral.lock`"
    );
}

#[test]
fn audit_rejects_missing_and_stale_locks() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path().join("app");
    let util = dir.path().join("util");
    write_lib_package(&util, "util", "", "pub fn answer() -> i32 { 2 }\n");
    write_root_with_dependencies(
        &root,
        "util = { path = \"../util\" }\n",
        "fn main() -> i32 { util::answer() }\n",
    );

    let audit = coral(&["audit"], &root);
    assert_eq!(audit.status.code(), Some(1), "missing lock must fail");
    assert!(stdout(&audit).contains("lock: missing"));
    assert!(
        !root.join("Coral.lock").exists(),
        "the audit must not create `Coral.lock`"
    );

    let build = coral(&["build"], &root);
    assert!(build.status.success(), "build failed: {}", stderr(&build));
    fs::write(util.join("src/lib.coral"), "pub fn answer() -> i32 { 3 }\n").expect("edit dep");
    let lock_before = fs::read(root.join("Coral.lock")).expect("lock");
    let audit = coral(&["audit"], &root);
    assert_eq!(audit.status.code(), Some(1), "stale lock must fail");
    let report = stdout(&audit);
    assert!(report.contains("lock: out of date"), "{report}");
    assert!(report.contains("checksum changed"), "{report}");
    assert!(report.contains("audit: FAILED"), "{report}");
    assert_eq!(
        fs::read(root.join("Coral.lock")).expect("lock after audit"),
        lock_before,
        "the audit must not repair the lock"
    );

    let build = coral(&["build"], &root);
    assert!(build.status.success(), "rebuild failed: {}", stderr(&build));
    let audit = coral(&["audit"], &root);
    assert!(
        audit.status.success(),
        "refreshed lock must pass: {}",
        stdout(&audit)
    );
}

#[test]
fn dependency_configuration_cannot_hijack_the_root() {
    // Supply-chain corpus, design §16.2 T5: a dependency that declares
    // `[tags]` and `[device]` must not alter the root CfgSet.
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path().join("app");
    let util = dir.path().join("util");
    write_lib_package(
        &util,
        "util",
        "[tags]\nhijack = []\n\n[device]\nfamilies = [\"cuda\"]\n",
        "pub fn answer() -> i32 { 2 }\n",
    );
    write_root_with_dependencies(
        &root,
        "util = { path = \"../util\" }\n",
        "fn main() -> i32 { util::answer() }\n",
    );
    let build = coral(&["build"], &root);
    assert!(build.status.success(), "build failed: {}", stderr(&build));

    let audit = coral(&["audit"], &root);
    let report = stdout(&audit);
    assert!(audit.status.success(), "audit failed: {report}");
    assert!(
        report.contains("config tags: (none)"),
        "the root CfgSet must stay empty:\n{report}"
    );
    assert!(
        !report.contains("gpu_cuda") && !report.contains("hijack"),
        "dependency configuration leaked into the root:\n{report}"
    );
}

#[test]
fn poisoned_cache_entries_are_rejected_and_rebuilt() {
    // Supply-chain corpus, design §16.2 T6 / §16.8: a tampered cache entry
    // must fail integrity verification, be removed and be rebuilt.
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path().join("app");
    write_root_with_dependencies(&root, "", HELLO);
    let build = coral(&["build"], &root);
    assert!(build.status.success(), "build failed: {}", stderr(&build));
    let exe = default_exe(&root);
    assert!(exe.is_file(), "build produced no executable");

    let build_cache = root.join(".coral").join("workflow").join("build");
    let entry = fs::read_dir(&build_cache)
        .expect("cache dir")
        .next()
        .expect("one cache entry")
        .expect("entry")
        .path();
    fs::write(entry.join("artifact"), b"tampered").expect("poison the entry");
    fs::remove_file(&exe).expect("drop the executable");

    let rebuild = coral_with_env(&["build"], &root, &[("CORAL_LOG", "1")]);
    assert!(
        rebuild.status.success(),
        "rebuild failed: {}",
        stderr(&rebuild)
    );
    assert!(
        stderr(&rebuild).contains("failed its integrity check"),
        "the poisoning must be reported: {}",
        stderr(&rebuild)
    );
    assert!(
        stderr(&rebuild).contains("(poisoned entry removed)"),
        "the cache log must record the removal: {}",
        stderr(&rebuild)
    );
    assert!(exe.is_file(), "the build must recompute the executable");
    assert_eq!(
        fs::read(entry.join("artifact")).expect("refreshed entry"),
        fs::read(&exe).expect("rebuilt executable"),
        "the rebuilt artifact replaces the poisoned entry"
    );
    let status = Command::new(&exe).status().expect("run rebuilt executable");
    assert_eq!(status.code(), Some(42), "the rebuilt executable runs");
}
