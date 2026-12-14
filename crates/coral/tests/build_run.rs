//! End-to-end tests for the `coral` build tool.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use tempfile::TempDir;

const HELLO: &str = "fn main() -> i32 { 42 }\n";

fn coral(args: &[&str], cwd: &Path) -> std::process::Output {
    ensure_coralc();
    Command::new(env!("CARGO_BIN_EXE_coral"))
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("spawn coral")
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

fn write_package(dir: &Path, build: &str, profiles: &str, source: &str) {
    fs::create_dir_all(dir.join("src")).expect("src dir");
    fs::write(
        dir.join("Coral.toml"),
        format!("[package]\nname = \"hello\"\nversion = \"0.1.0\"\n\n[build]\n{build}\n{profiles}"),
    )
    .expect("manifest");
    fs::write(dir.join("src/main.coral"), source).expect("entry");
}

/// Writes a root package whose manifest carries a `[dependencies]` table.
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

/// Writes a dependency package (`Coral.toml`, `src/lib.coral`).
fn write_lib_package(dir: &Path, name: &str, dependencies: &str, source: &str) {
    fs::create_dir_all(dir.join("src")).expect("dep src dir");
    let table = if dependencies.is_empty() {
        String::new()
    } else {
        format!("\n[dependencies]\n{dependencies}")
    };
    fs::write(
        dir.join("Coral.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.2.0\"\n{table}\n"),
    )
    .expect("dep manifest");
    fs::write(dir.join("src/lib.coral"), source).expect("dep entry");
}

fn default_build_dir(root: &Path, profile: &str) -> PathBuf {
    root.join(".coral").join("build").join(profile).join("host")
}

/// Like [`coral`], with additional environment variables (e.g. `CORAL_LOG`).
fn coral_with_env(args: &[&str], cwd: &Path, envs: &[(&str, &str)]) -> std::process::Output {
    ensure_coralc();
    let mut command = Command::new(env!("CARGO_BIN_EXE_coral"));
    command.args(args).current_dir(cwd);
    for (key, value) in envs {
        command.env(key, value);
    }
    command.output().expect("spawn coral")
}

/// Number of stored entries under `<cache>/build/`.
fn cache_entries(cache_build: &Path) -> usize {
    match fs::read_dir(cache_build) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_dir())
            .count(),
        Err(_) => 0,
    }
}

#[test]
fn build_produces_an_executable() {
    let dir = TempDir::new().expect("temp dir");
    write_package(dir.path(), "", "", HELLO);
    let output = coral(&["build"], dir.path());
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let exe =
        default_build_dir(dir.path(), "dev").join(format!("hello{}", std::env::consts::EXE_SUFFIX));
    assert!(exe.is_file(), "missing {}", exe.display());
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(printed.contains("hello"), "stdout: {printed}");
    let status = Command::new(&exe).status().expect("run built exe");
    assert_eq!(status.code(), Some(42));
}

#[test]
fn run_propagates_the_program_exit_code() {
    let dir = TempDir::new().expect("temp dir");
    write_package(dir.path(), "", "", HELLO);
    let output = coral(&["run"], dir.path());
    assert_eq!(output.status.code(), Some(42));
}

#[test]
fn release_profile_writes_into_its_own_directory() {
    let dir = TempDir::new().expect("temp dir");
    write_package(dir.path(), "", "", HELLO);
    let output = coral(&["build", "--profile", "release"], dir.path());
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        default_build_dir(dir.path(), "release")
            .join(format!("hello{}", std::env::consts::EXE_SUFFIX))
            .is_file()
    );
}

#[test]
fn aot_only_flag_rejects_jit_items() {
    let dir = TempDir::new().expect("temp dir");
    write_package(
        dir.path(),
        "",
        "",
        "#[jit]\nfn step() -> i32 {\n    1\n}\n\nfn main() -> i32 {\n    step()\n}\n",
    );
    let output = coral(&["build", "--aot-only"], dir.path());
    assert_eq!(output.status.code(), Some(1), "diagnostics expected");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("E-AOT-001"), "stderr: {stderr}");
}

#[test]
fn unknown_backend_in_the_manifest_is_a_usage_error() {
    let dir = TempDir::new().expect("temp dir");
    write_package(dir.path(), "backend = \"gcc\"", "", HELLO);
    let output = coral(&["build"], dir.path());
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("backend"), "stderr: {stderr}");
}

#[test]
fn mixed_backend_builds_modules_with_the_mapped_backends() {
    let dir = TempDir::new().expect("temp dir");
    write_package(
        dir.path(),
        "backend = \"mixed\"\n\n[build.backend-map]\ndefault = \"cranelift\"\nmath = \"cranelift\"",
        "",
        "mod math;\n\nfn main() -> i32 {\n    math::add(20, 22)\n}\n",
    );
    fs::write(
        dir.path().join("src/math.coral"),
        "pub fn add(left: i32, right: i32) -> i32 {\n    left + right\n}\n",
    )
    .expect("unit file");
    let output = coral(&["run"], dir.path());
    assert_eq!(
        output.status.code(),
        Some(42),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn backend_map_without_mixed_is_a_usage_error() {
    let dir = TempDir::new().expect("temp dir");
    write_package(
        dir.path(),
        "",
        "[build.backend-map]\nmath = \"llvm\"\n",
        HELLO,
    );
    let output = coral(&["build"], dir.path());
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("backend = \"mixed\""), "stderr: {stderr}");
}

#[test]
fn backend_map_values_are_validated() {
    let dir = TempDir::new().expect("temp dir");
    write_package(
        dir.path(),
        "backend = \"mixed\"",
        "[build.backend-map]\nmath = \"gcc\"\n",
        HELLO,
    );
    let output = coral(&["build"], dir.path());
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cranelift"), "stderr: {stderr}");
}

#[test]
fn missing_manifest_is_a_usage_error() {
    let dir = TempDir::new().expect("temp dir");
    let output = coral(&["build"], dir.path());
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Coral.toml"), "stderr: {stderr}");
}

#[test]
fn tag_flag_controls_conditional_compilation() {
    let dir = TempDir::new().expect("temp dir");
    write_package(
        dir.path(),
        "",
        "",
        "#[when(experimental)]\nfn value() -> i32 {\n    7\n}\n\n#[when(!experimental)]\nfn value() -> i32 {\n    3\n}\n\nfn main() -> i32 {\n    value()\n}\n",
    );
    let output = coral(&["run"], dir.path());
    assert_eq!(
        output.status.code(),
        Some(3),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = coral(&["run", "--tag", "experimental"], dir.path());
    assert_eq!(
        output.status.code(),
        Some(7),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn release_profile_enables_the_profile_release_tag() {
    let dir = TempDir::new().expect("temp dir");
    write_package(
        dir.path(),
        "",
        "",
        "#[when(profile_release)]\nfn value() -> i32 {\n    9\n}\n\n#[when(!profile_release)]\nfn value() -> i32 {\n    1\n}\n\nfn main() -> i32 {\n    value()\n}\n",
    );
    let output = coral(&["run"], dir.path());
    assert_eq!(
        output.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = coral(&["run", "--profile", "release"], dir.path());
    assert_eq!(
        output.status.code(),
        Some(9),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn multi_file_packages_build_through_the_manifest() {
    let dir = TempDir::new().expect("temp dir");
    write_package(
        dir.path(),
        "",
        "",
        "mod math;\n\nfn main() -> i32 {\n    math::add(20, 22)\n}\n",
    );
    fs::write(
        dir.path().join("src/math.coral"),
        "pub fn add(left: i32, right: i32) -> i32 {\n    left + right\n}\n",
    )
    .expect("unit file");
    let output = coral(&["run"], dir.path());
    assert_eq!(
        output.status.code(),
        Some(42),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn path_dependency_builds_runs_and_writes_the_lock() {
    let dir = TempDir::new().expect("temp dir");
    let app = dir.path().join("app");
    write_lib_package(
        &dir.path().join("utils"),
        "utils",
        "",
        "pub fn answer() -> i32 { 40 }\n",
    );
    write_root_with_dependencies(
        &app,
        "utils = { path = \"../utils\" }\n",
        "fn main() -> i32 {\n    utils::answer() + 2\n}\n",
    );
    let output = coral(&["run"], &app);
    assert_eq!(
        output.status.code(),
        Some(42),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lock = fs::read_to_string(app.join("Coral.lock")).expect("lock file");
    for expected in [
        "version = 1",
        "[[package]]",
        "name = \"utils\"",
        "version = \"0.2.0\"",
        "source = \"path+../utils\"",
        "checksum = \"",
    ] {
        assert!(lock.contains(expected), "lock misses `{expected}`:\n{lock}");
    }
}

#[test]
fn transitive_dependencies_are_spliced_in() {
    let dir = TempDir::new().expect("temp dir");
    let app = dir.path().join("app");
    write_lib_package(
        &dir.path().join("leaf"),
        "leaf",
        "",
        "pub fn value() -> i32 { 22 }\n",
    );
    write_lib_package(
        &dir.path().join("mid"),
        "mid",
        "leaf = { path = \"../leaf\" }\n",
        "pub fn step() -> i32 { 20 }\n",
    );
    write_root_with_dependencies(
        &app,
        "mid = { path = \"../mid\" }\n",
        "fn main() -> i32 {\n    mid::step() + leaf::value()\n}\n",
    );
    let output = coral(&["run"], &app);
    assert_eq!(
        output.status.code(),
        Some(42),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let lock = fs::read_to_string(app.join("Coral.lock")).expect("lock file");
    assert_eq!(
        lock.matches("[[package]]").count(),
        2,
        "both packages must be pinned:\n{lock}"
    );
    assert!(lock.contains("name = \"leaf\""), "lock:\n{lock}");
    assert!(lock.contains("name = \"mid\""), "lock:\n{lock}");
}

#[test]
fn hyphenated_dependency_keys_import_with_underscores() {
    let dir = TempDir::new().expect("temp dir");
    let app = dir.path().join("app");
    write_lib_package(
        &dir.path().join("coral-math"),
        "coral-math",
        "",
        "pub fn value() -> i32 { 42 }\n",
    );
    write_root_with_dependencies(
        &app,
        "coral-math = { path = \"../coral-math\" }\n",
        "fn main() -> i32 {\n    coral_math::value()\n}\n",
    );
    let output = coral(&["run"], &app);
    assert_eq!(
        output.status.code(),
        Some(42),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn dependency_cycles_are_rejected() {
    let dir = TempDir::new().expect("temp dir");
    let app = dir.path().join("app");
    write_lib_package(
        &dir.path().join("a"),
        "a",
        "b = { path = \"../b\" }\n",
        "pub fn a() -> i32 { 1 }\n",
    );
    write_lib_package(
        &dir.path().join("b"),
        "b",
        "a = { path = \"../a\" }\n",
        "pub fn b() -> i32 { 2 }\n",
    );
    write_root_with_dependencies(
        &app,
        "a = { path = \"../a\" }\n",
        "fn main() -> i32 {\n    a::a()\n}\n",
    );
    let output = coral(&["build"], &app);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("dependency cycle"), "stderr: {stderr}");
}

#[test]
fn locked_flag_detects_dependency_drift() {
    let dir = TempDir::new().expect("temp dir");
    let app = dir.path().join("app");
    let utils = dir.path().join("utils");
    write_lib_package(&utils, "utils", "", "pub fn answer() -> i32 { 42 }\n");
    write_root_with_dependencies(
        &app,
        "utils = { path = \"../utils\" }\n",
        "fn main() -> i32 {\n    utils::answer()\n}\n",
    );
    let output = coral(&["build", "--locked"], &app);
    assert_eq!(output.status.code(), Some(2), "no lock exists yet");
    let output = coral(&["build"], &app);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = coral(&["build", "--locked"], &app);
    assert!(
        output.status.success(),
        "a fresh lock must pass --locked: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let pinned = fs::read_to_string(app.join("Coral.lock")).expect("lock file");
    fs::write(
        utils.join("src/lib.coral"),
        "pub fn answer() -> i32 { 43 }\n",
    )
    .expect("edit dependency");
    let output = coral(&["build", "--locked"], &app);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Coral.lock"), "stderr: {stderr}");
    let output = coral(&["build"], &app);
    assert!(
        output.status.success(),
        "without --locked the lock is refreshed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let refreshed = fs::read_to_string(app.join("Coral.lock")).expect("lock file");
    assert_ne!(
        pinned, refreshed,
        "the checksum must change with the source"
    );
}

#[test]
fn unsupported_or_broken_dependencies_are_usage_errors() {
    let dir = TempDir::new().expect("temp dir");
    let app = dir.path().join("app");
    write_root_with_dependencies(
        &app,
        "math = { git = \"https://example.com/math\", rev = \"9f2c1a\" }\n",
        "fn main() -> i32 { 0 }\n",
    );
    let output = coral(&["build"], &app);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("not implemented yet"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = coral(&["build", "--offline"], &app);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("--offline"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    write_root_with_dependencies(
        &app,
        "missing = { path = \"../missing\" }\n",
        "fn main() -> i32 { 0 }\n",
    );
    let output = coral(&["build"], &app);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("does not exist"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let no_lib = dir.path().join("no-lib");
    fs::create_dir_all(no_lib.join("src")).expect("src dir");
    fs::write(
        no_lib.join("Coral.toml"),
        "[package]\nname = \"no-lib\"\nversion = \"0.1.0\"\n",
    )
    .expect("manifest");
    fs::write(no_lib.join("src/main.coral"), "fn main() -> i32 { 0 }\n").expect("entry");
    write_root_with_dependencies(
        &app,
        "no-lib = { path = \"../no-lib\" }\n",
        "fn main() -> i32 { 0 }\n",
    );
    let output = coral(&["build"], &app);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("src/lib.coral"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn workflow_plan_reflects_manifest_policies() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    fs::create_dir_all(root.join("src")).expect("src dir");
    fs::write(
        root.join("Coral.toml"),
        "[package]\nname = \"hello\"\nversion = \"0.1.0\"\n\n[workflow]\nkeep-going = true\nmax-parallel = 4\n",
    )
    .expect("manifest");
    fs::write(root.join("src/main.coral"), HELLO).expect("entry");
    let output = coral(&["build", "--emit-workflow"], root);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let plan = String::from_utf8_lossy(&output.stdout);
    assert!(plan.contains("\"schema_version\": 1"), "plan: {plan}");
    assert!(plan.contains("\"keep_going\": true"), "plan: {plan}");
    assert!(plan.contains("\"max_parallel\": 4"), "plan: {plan}");
    let output = coral(&["build", "--emit-workflow", "yaml"], root);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("only supports `json`"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = coral(&["run", "--emit-workflow"], root);
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn device_families_enable_family_tags() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    fs::create_dir_all(root.join("src")).expect("src dir");
    fs::write(
        root.join("Coral.toml"),
        "[package]\nname = \"hello\"\nversion = \"0.1.0\"\n\n[device]\nfamilies = [\"cuda\"]\n",
    )
    .expect("manifest");
    fs::write(
        root.join("src/main.coral"),
        "#[when(gpu_cuda)]\nfn value() -> i32 {\n    9\n}\n\n#[when(!gpu_cuda)]\nfn value() -> i32 {\n    1\n}\n\nfn main() -> i32 {\n    value()\n}\n",
    )
    .expect("entry");
    let output = coral(&["run"], root);
    assert_eq!(output.status.code(), Some(9));
}

#[test]
fn content_addressed_cache_reuses_builds() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    write_package(root, "", "", HELLO);
    let output = coral(&["build"], root);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cache_build = root.join(".coral").join("workflow").join("build");
    assert_eq!(
        cache_entries(&cache_build),
        1,
        "the first build stores one entry"
    );
    let exe = default_build_dir(root, "dev").join(format!("hello{}", std::env::consts::EXE_SUFFIX));
    fs::remove_file(&exe).expect("drop the executable");
    let output = coral_with_env(&["build"], root, &[("CORAL_LOG", "1")]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("coral: cache: hit"), "stderr: {stderr}");
    assert!(exe.is_file(), "the cache must restore the executable");
    let status = Command::new(&exe).status().expect("run restored exe");
    assert_eq!(status.code(), Some(42));
    fs::write(
        root.join("src/main.coral"),
        "fn main() -> i32 { 43 }
",
    )
    .expect("edit source");
    let output = coral_with_env(&["build"], root, &[("CORAL_LOG", "1")]);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("coral: cache: miss"), "stderr: {stderr}");
    assert_eq!(
        cache_entries(&cache_build),
        2,
        "a source change stores a new entry"
    );
    let status = Command::new(&exe).status().expect("run rebuilt exe");
    assert_eq!(status.code(), Some(43));
}

#[test]
fn custom_cache_dir_from_the_workflow_table() {
    let dir = TempDir::new().expect("temp dir");
    let root = dir.path();
    fs::create_dir_all(root.join("src")).expect("src dir");
    fs::write(
        root.join("Coral.toml"),
        "[package]
name = \"hello\"
version = \"0.1.0\"

[workflow]
cache-dir = \"artifacts-cache\"
",
    )
    .expect("manifest");
    fs::write(root.join("src/main.coral"), HELLO).expect("entry");
    let output = coral(&["build"], root);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        cache_entries(&root.join("artifacts-cache").join("build")),
        1,
        "the configured cache dir receives the entry"
    );
    assert!(
        !root.join(".coral").join("workflow").exists(),
        "the default cache location must stay unused"
    );
}

#[test]
fn doctor_reports_toolchain_host_and_locale_packs() {
    let dir = TempDir::new().expect("temp dir");
    let output = coral(&["doctor"], dir.path());
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(report.contains("coral doctor"), "report: {report}");
    assert!(report.contains("coralc: "), "report: {report}");
    assert!(report.contains("host: "), "report: {report}");
    for locale in ["en-US", "zh-CN"] {
        let line = report
            .lines()
            .find(|line| line.trim_start().starts_with(&format!("{locale}: ")))
            .unwrap_or_else(|| panic!("missing {locale} line in: {report}"));
        assert!(line.contains(", 0 missing"), "{locale} line: {line}");
    }
    assert!(
        report.contains("doctor: all checks passed"),
        "report: {report}"
    );
}

#[test]
fn doctor_detects_a_missing_compiler() {
    let dir = TempDir::new().expect("temp dir");
    let missing = dir.path().join("definitely-not-coralc");
    let output = Command::new(env!("CARGO_BIN_EXE_coral"))
        .arg("doctor")
        .current_dir(dir.path())
        .env("CORALC", &missing)
        .output()
        .expect("spawn coral doctor");
    assert_eq!(output.status.code(), Some(1), "a failed check exits 1");
    let report = String::from_utf8_lossy(&output.stdout);
    assert!(report.contains("coralc: FAILED"), "report: {report}");
    assert!(
        report.contains("doctor: 1 check(s) failed"),
        "report: {report}"
    );
}

#[test]
fn fmt_rewrites_sources_and_stays_canonical() {
    let dir = TempDir::new().expect("temp dir");
    write_package(dir.path(), "", "", "fn  main( )->i32{\n\n\n42\n}\n");
    let output = coral(&["fmt"], dir.path());
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(printed.contains("formatted"), "stdout: {printed}");
    let source = fs::read_to_string(dir.path().join("src/main.coral")).expect("read back");
    assert_eq!(source, "fn main() -> i32 {\n\n    42\n}\n");
    let output = coral(&["fmt", "--check"], dir.path());
    assert!(
        output.status.success(),
        "check after fmt: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).is_empty(),
        "a canonical package reports nothing"
    );
    let output = coral(&["run"], dir.path());
    assert_eq!(output.status.code(), Some(42), "the program still runs");
}

#[test]
fn fmt_check_reports_differences_without_writing() {
    let dir = TempDir::new().expect("temp dir");
    fs::create_dir_all(dir.path().join("src")).expect("src dir");
    let messy = "fn  f()->i32{1}\n";
    fs::write(dir.path().join("src/messy.coral"), messy).expect("source");
    let output = coral(&["fmt", "--check", "src"], dir.path());
    assert_eq!(
        output.status.code(),
        Some(1),
        "stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(printed.contains("would reformat"), "stdout: {printed}");
    let source = fs::read_to_string(dir.path().join("src/messy.coral")).expect("read back");
    assert_eq!(source, messy, "check mode must not write");
}

#[test]
fn fmt_refuses_unlexable_files() {
    let dir = TempDir::new().expect("temp dir");
    fs::create_dir_all(dir.path().join("src")).expect("src dir");
    let broken = "fn f() -> i32 { let s = \"unterminated; }\n";
    fs::write(dir.path().join("src/broken.coral"), broken).expect("source");
    let output = coral(&["fmt", "src"], dir.path());
    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("lexer"), "stderr: {stderr}");
    let source = fs::read_to_string(dir.path().join("src/broken.coral")).expect("read back");
    assert_eq!(source, broken, "unformattable files stay untouched");
}

#[test]
fn doc_generates_html_for_the_package() {
    let dir = TempDir::new().expect("temp dir");
    write_package(
        dir.path(),
        "",
        "",
        "/// Doubles a number.\npub fn double(x: i32) -> i32 {\n    x * 2\n}\n\nfn main() -> i32 {\n    double(21)\n}\n",
    );
    let output = coral(&["doc"], dir.path());
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(
        printed.contains("hello") && printed.contains("index.html"),
        "stdout: {printed}"
    );
    let html = fs::read_to_string(dir.path().join(".coral/doc/hello/index.html"))
        .expect("read generated document");
    assert!(html.contains("Coral API: hello"), "{html}");
    assert!(html.contains("pub fn double(x: i32) -&gt; i32"), "{html}");
    assert!(html.contains("Doubles a number."), "{html}");
    let output = coral(&["doc", "--output", "docs"], dir.path());
    assert!(output.status.success(), "custom output dir");
    assert!(dir.path().join("docs/hello/index.html").is_file());
}

#[test]
fn lsp_serves_diagnostics_over_stdio() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;

    fn write_lsp_message(stdin: &mut impl Write, message: &serde_json::Value) {
        let body = serde_json::to_string(message).expect("serialize");
        write!(stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).expect("write message");
        stdin.flush().expect("flush message");
    }

    fn read_lsp_message(stdout: &mut impl BufRead) -> serde_json::Value {
        let mut length = 0_usize;
        loop {
            let mut line = String::new();
            let read = stdout.read_line(&mut line).expect("header line");
            assert!(read > 0, "the server closed its output");
            let header = line.trim_end_matches(['\r', '\n']);
            if header.is_empty() {
                break;
            }
            if let Some((name, value)) = header.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().expect("content length");
            }
        }
        let mut body = vec![0_u8; length];
        stdout.read_exact(&mut body).expect("body");
        serde_json::from_slice(&body).expect("json body")
    }

    let dir = TempDir::new().expect("temp dir");
    let mut child = Command::new(env!("CARGO_BIN_EXE_coral"))
        .arg("lsp")
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn coral lsp");
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));
    write_lsp_message(
        &mut stdin,
        &serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
    );
    let response = read_lsp_message(&mut stdout);
    assert_eq!(response["result"]["capabilities"]["textDocumentSync"], 1);
    write_lsp_message(
        &mut stdin,
        &serde_json::json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
    );
    write_lsp_message(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {"textDocument": {
                "uri": "file:///bad.coral",
                "languageId": "coral",
                "version": 1,
                "text": "fn main() -> i32 { let }\n",
            }},
        }),
    );
    let published = read_lsp_message(&mut stdout);
    assert_eq!(published["method"], "textDocument/publishDiagnostics");
    assert_eq!(published["params"]["uri"], "file:///bad.coral");
    let diagnostics = published["params"]["diagnostics"]
        .as_array()
        .expect("diagnostics array");
    assert!(!diagnostics.is_empty(), "{published}");
    assert_eq!(diagnostics[0]["severity"], 1);
    assert!(
        diagnostics[0]["code"]
            .as_str()
            .is_some_and(|code| code.starts_with("E-")),
        "{published}"
    );
    write_lsp_message(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": {"uri": "file:///bad.coral", "version": 2},
                "contentChanges": [{"text": "fn main() -> i32 { 0 }\n"}],
            },
        }),
    );
    let published = read_lsp_message(&mut stdout);
    assert_eq!(
        published["params"]["diagnostics"]
            .as_array()
            .expect("diagnostics array")
            .len(),
        0,
        "{published}"
    );
    write_lsp_message(
        &mut stdin,
        &serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "shutdown", "params": null}),
    );
    let response = read_lsp_message(&mut stdout);
    assert!(response["result"].is_null());
    write_lsp_message(
        &mut stdin,
        &serde_json::json!({"jsonrpc": "2.0", "method": "exit", "params": null}),
    );
    drop(stdin);
    let status = child.wait().expect("wait for the server");
    assert_eq!(status.code(), Some(0));
}
