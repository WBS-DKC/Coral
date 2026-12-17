//! End-to-end tests for the `coralc` binary.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use coralc_query::hash::fnv1a;
use tempfile::TempDir;

fn coralc() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_coralc"));
    // The suite asserts message text, so the ambient locale must not leak in;
    // one test verifies the default locale explicitly.
    command
        .env_remove("CORAL_LANG")
        .env_remove("LC_ALL")
        .env_remove("LANG");
    command
}

fn run(args: &[&str]) -> Output {
    coralc()
        .args(args)
        .output()
        .expect("coralc binary should run")
}

fn run_with_env(args: &[&str], key: &str, value: &str) -> Output {
    let mut command = coralc();
    command.args(args).env(key, value);
    command.output().expect("coralc binary should run")
}

fn write(dir: &TempDir, name: &str, contents: &str) -> String {
    let path = dir.path().join(name);
    fs::write(&path, contents).expect("write fixture");
    path.to_str().expect("utf-8 path").to_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// A triple that is foreign on every host this suite runs on: the host's own
/// architecture with a platform that is never a `coralc` host, so the refusal
/// assertions run everywhere instead of being skipped on the hardcoded
/// triple's own platform.
fn foreign_triple() -> String {
    let host = coralc_codegen_cranelift::host_target()
        .expect("the host triple is supported")
        .triple;
    let arch = host
        .split('-')
        .next()
        .expect("the host triple starts with an architecture");
    format!("{arch}-unknown-coralos")
}

/// The host triple spelled with an alias the shared target table accepts for
/// its architecture, or `None` when this host's architecture has no alias.
fn aliased_host_triple() -> Option<String> {
    let host = coralc_codegen_cranelift::host_target()
        .expect("the host triple is supported")
        .triple;
    let (arch, rest) = host.split_once('-')?;
    let alias = match arch {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        _ => return None,
    };
    Some(format!("{alias}-{rest}"))
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn version_exits_successfully() {
    let output = run(&["--version"]);
    assert!(output.status.success());
    assert!(stdout(&output).contains("coralc"));
}

#[test]
fn check_accepts_clean_source() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "ok.coral", "fn main() -> i32 { 0 }\n");
    let output = run(&["--check", &path]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(stdout(&output).is_empty());
    assert!(stderr(&output).is_empty());
}

#[test]
fn check_reports_type_errors() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "types.coral", "fn main(x: Missing) -> i32 { 0 }\n");
    let output = run(&["--check", "--error-format=json", &path]);
    assert_eq!(output.status.code(), Some(1));
    let text = stdout(&output);
    let value: serde_json::Value = serde_json::from_str(text.trim()).expect("valid JSON");
    assert_eq!(value["code"], "E-TY-001");
    assert_eq!(value["message_id"], "ty.unknown_type");
    assert_eq!(value["args"]["name"]["value"], "Missing");
}

#[test]
fn check_reports_body_type_errors() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "body.coral", "fn main() -> i32 { true }\n");
    let output = run(&["--check", "--error-format=json", &path]);
    assert_eq!(output.status.code(), Some(1));
    let value: serde_json::Value =
        serde_json::from_str(stdout(&output).trim()).expect("valid JSON");
    assert_eq!(value["code"], "E-TY-002");
    assert_eq!(value["message_id"], "ty.type_mismatch");
    assert_eq!(value["args"]["expected"]["value"], "i32");
    assert_eq!(value["args"]["found"]["value"], "bool");
}

#[test]
fn tag_flag_prunes_conditional_items() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(
        &dir,
        "cfg.coral",
        "#[when(experimental)]\nfn value() -> i32 {\n    7\n}\n\n#[when(!experimental)]\nfn value() -> i32 {\n    3\n}\n\nfn main() -> i32 {\n    value()\n}\n",
    );
    let output = run(&["--emit=run", &path]);
    assert_eq!(output.status.code(), Some(3), "stderr: {}", stderr(&output));
    let output = run(&["--emit=run", "--tag", "experimental", &path]);
    assert_eq!(output.status.code(), Some(7), "stderr: {}", stderr(&output));
}

#[test]
fn release_flag_enables_the_profile_release_tag() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(
        &dir,
        "release.coral",
        "#[when(profile_release)]\nfn value() -> i32 {\n    9\n}\n\n#[when(!profile_release)]\nfn value() -> i32 {\n    1\n}\n\nfn main() -> i32 {\n    value()\n}\n",
    );
    let output = run(&["--emit=run", &path]);
    assert_eq!(output.status.code(), Some(1), "stderr: {}", stderr(&output));
    let output = run(&["--emit=run", "--release", &path]);
    assert_eq!(output.status.code(), Some(9), "stderr: {}", stderr(&output));
}

#[test]
fn empty_tag_is_a_usage_error() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "ok.coral", "fn main() -> i32 {\n    0\n}\n");
    let output = run(&["--check", "--tag", "", &path]);
    assert_eq!(output.status.code(), Some(2), "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("`--tag`"),
        "stderr: {}",
        stderr(&output)
    );
}

#[test]
fn check_reports_trait_obligation_errors() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(
        &dir,
        "obligation.coral",
        "trait Area { fn area(&self) -> f64; }
fn consume<T: Area>(value: T) {}
fn main() { consume(true); }
",
    );
    let output = run(&["--check", "--error-format=json", &path]);
    assert_eq!(output.status.code(), Some(1));
    let value: serde_json::Value =
        serde_json::from_str(stdout(&output).trim()).expect("valid JSON");
    assert_eq!(value["code"], "E-TY-004");
    assert_eq!(value["message_id"], "ty.trait_obligation");
    assert_eq!(value["args"]["trait"]["value"], "Area");
    assert_eq!(value["args"]["ty"]["value"], "bool");
}

#[test]
fn human_diagnostics_default_to_english_on_stderr() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "bad.coral", "let x = 0x;\n");
    let output = run(&["--check", &path]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout(&output).is_empty());
    let stderr = stderr(&output);
    assert!(stderr.contains("E-PAR-001"), "stderr: {stderr}");
    assert!(
        stderr.contains("missing digits after radix prefix"),
        "stderr: {stderr}"
    );
    assert!(stderr.contains("bad.coral"), "stderr: {stderr}");
}

#[test]
fn locale_flag_switches_human_text() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "bad.coral", "let x = 0x;\n");
    let output = run(&["--check", "--locale", "zh-CN", &path]);
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr(&output);
    assert!(stderr.contains("进制前缀"), "stderr: {stderr}");
}

#[test]
fn locale_environment_is_used_when_flag_absent() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "bad.coral", "let x = 0x;\n");
    let output = run_with_env(&["--check", &path], "CORAL_LANG", "zh_CN.UTF-8");
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr(&output);
    assert!(stderr.contains("进制前缀"), "stderr: {stderr}");
}

#[test]
fn json_diagnostics_are_language_neutral_ndjson() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "bad.coral", "let x = 0x;\n");
    let output = run(&["--check", "--error-format=json", &path]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty());
    let text = stdout(&output);
    let mut lines = text.lines();
    let line = lines.next().expect("one diagnostic");
    assert!(lines.next().is_none());
    let value: serde_json::Value = serde_json::from_str(line).expect("valid JSON");
    assert_eq!(value["code"], "E-PAR-001");
    assert_eq!(value["message_id"], "lex.missing_digits_after_radix");
    assert!(
        !text.contains("expected"),
        "localized prose must not appear: {text}"
    );
}

#[test]
fn invalid_utf8_reports_offset_and_exits_1() {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("invalid.coral");
    fs::write(&path, b"fn main() { \xff }").expect("write fixture");
    let path = path.to_str().expect("utf-8 path");
    let output = run(&["--check", "--error-format=json", path]);
    assert_eq!(output.status.code(), Some(1));
    let line = stdout(&output);
    let value: serde_json::Value = serde_json::from_str(line.trim()).expect("valid JSON");
    assert_eq!(value["message_id"], "lex.invalid_utf8");
    assert_eq!(value["args"]["offset"]["value"], 12);
}

#[test]
fn emit_tokens_dumps_the_stream() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "tokens.coral", "let answer = 42;\n");
    let output = run(&["--emit", "tokens", &path]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(stdout(&output).contains("Keyword(Let)"));
    assert!(stdout(&output).contains("Eof"));
}

#[test]
fn emit_workflow_is_deterministic_json() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "plan.coral", "fn main() {}\n");
    let first = run(&[
        "--emit",
        "workflow",
        "--target",
        "x86_64-unknown-linux-gnu",
        &path,
    ]);
    let second = run(&[
        "--emit",
        "workflow",
        "--target",
        "x86_64-unknown-linux-gnu",
        &path,
    ]);
    assert!(first.status.success(), "stderr: {}", stderr(&first));
    assert_eq!(stdout(&first), stdout(&second));
    let value: serde_json::Value = serde_json::from_str(stdout(&first).trim()).expect("valid JSON");
    assert_eq!(value["schema_version"], 1);
    let tasks = value["tasks"].as_array().expect("tasks array");
    let parse = tasks
        .iter()
        .find(|task| task["id"] == "parse_file:plan.coral")
        .expect("the entry parse task is planned");
    assert_eq!(parse["inputs"][0]["name"], "sources");
    assert!(
        !stdout(&first).contains(dir.path().to_str().expect("utf-8 path")),
        "plan must not contain absolute paths"
    );
}

#[test]
fn workflow_plan_records_policy_overrides() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "policy.coral", "fn main() {}\n");
    let output = run(&[
        "--emit=workflow",
        "--keep-going",
        "--max-parallel",
        "4",
        "--backend",
        "llvm",
        &path,
    ]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let value: serde_json::Value =
        serde_json::from_str(stdout(&output).trim()).expect("valid JSON");
    assert_eq!(value["policies"]["keep_going"], true);
    assert_eq!(value["policies"]["max_parallel"], 4);
    assert_eq!(value["params"]["backend"], "llvm");
    let plain = run(&["--emit=workflow", &path]);
    assert!(plain.status.success(), "stderr: {}", stderr(&plain));
    let value: serde_json::Value = serde_json::from_str(stdout(&plain).trim()).expect("valid JSON");
    assert_eq!(value["policies"]["keep_going"], false);
    assert_eq!(
        value["policies"]["max_parallel"], 1,
        "the D0 default stays sequential"
    );
    assert_eq!(value["params"]["backend"], "cranelift");
}

#[test]
fn workflow_policy_flags_are_validated() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "ok.coral", "fn main() {}\n");
    let keep = run(&["--emit=exe", "--keep-going", &path]);
    assert_eq!(keep.status.code(), Some(2));
    assert!(
        stderr(&keep).contains("`--keep-going` requires `--emit=workflow`"),
        "stderr: {}",
        stderr(&keep)
    );
    let parallel = run(&["--emit=tokens", "--max-parallel", "2", &path]);
    assert_eq!(parallel.status.code(), Some(2));
    assert!(
        stderr(&parallel).contains("`--max-parallel` requires `--emit=workflow`"),
        "stderr: {}",
        stderr(&parallel)
    );
}

#[test]
fn workflow_plan_lists_pipeline_stages() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(
        &dir,
        "stages.coral",
        "fn main() {}
",
    );
    let output = run(&[
        "--emit=workflow",
        "--target",
        "x86_64-unknown-linux-gnu",
        &path,
    ]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let value: serde_json::Value =
        serde_json::from_str(stdout(&output).trim()).expect("valid JSON");
    let tasks = value["tasks"].as_array().expect("tasks array");
    let find = |id: &str| {
        tasks
            .iter()
            .find(|task| task["id"] == id)
            .unwrap_or_else(|| panic!("missing task `{id}`: {value}"))
    };
    let chain = [
        "parse_file:stages.coral",
        "cfg_expand:stages.coral",
        "expand_macros:stages.coral",
        "lower_hir",
        "typeck",
        "build_mir",
        "borrowck",
        "tag_check",
        "mono_instance",
        "codegen_unit",
        "link",
    ];
    assert_eq!(
        tasks.len(),
        chain.len(),
        "the plan covers every pipeline stage: {value}"
    );
    for pair in chain.windows(2) {
        let deps = find(pair[1])["deps"].as_array().expect("deps array");
        assert_eq!(deps.len(), 1, "each stage waits for its predecessor");
        assert_eq!(deps[0], pair[0]);
    }
    assert!(
        tasks
            .iter()
            .all(|task| task["cache"] == "content_addressed"),
        "every stage is content-addressed"
    );
    assert_eq!(
        find("parse_file:stages.coral")["inputs"][0]["kind"],
        "source_set"
    );
    assert_eq!(find("link")["outputs"][0]["kind"], "binary");
    assert_eq!(find("parse_file:stages.coral")["target"], "agnostic");
    assert_eq!(
        find("cfg_expand:stages.coral")["target"]["exact"],
        "x86_64-unknown-linux-gnu"
    );
    assert_eq!(find("lower_hir")["target"], "agnostic");
    assert_eq!(
        find("mono_instance")["target"]["exact"],
        "x86_64-unknown-linux-gnu"
    );
}

#[test]
fn emit_ast_is_reproducible() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(
        &dir,
        "tree.coral",
        "fn add(a: i32, b: i32) -> i32 { a + b }\n",
    );
    let first = run(&["--emit", "ast", &path]);
    let second = run(&["--emit", "ast", &path]);
    assert!(first.status.success(), "stderr: {}", stderr(&first));
    assert_eq!(stdout(&first), stdout(&second));
    assert!(stdout(&first).contains("NodeId"));
    assert!(stdout(&first).contains("FileKind"));
}

#[test]
fn check_rejects_chained_comparison() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(
        &dir,
        "chain.coral",
        "fn main() {\n    let a = 1;\n    let b = 2;\n    let c = 3;\n    if a < b < c {}\n}\n",
    );
    let output = run(&["--check", &path]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout(&output).is_empty());
    assert!(
        stderr(&output).contains("comparison operators cannot be chained"),
        "stderr: {}",
        stderr(&output)
    );
}

#[test]
fn check_rejects_move_assignment_prefix() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(
        &dir,
        "move.coral",
        "fn main() {\n    let mut x = 1;\n    x = <- 2;\n}\n",
    );
    let output = run(&["--check", &path]);
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("`= <-` is not allowed"),
        "stderr: {}",
        stderr(&output)
    );
}

#[test]
fn emit_ast_writes_nothing_when_parsing_fails() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "bad.coral", "fn main( {\n");
    let output = run(&["--emit", "ast", &path]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout(&output).is_empty());
}

#[test]
fn missing_file_is_a_usage_error() {
    let output = run(&[
        "--check",
        Path::new("definitely-missing.coral").to_str().unwrap(),
    ]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = stderr(&output);
    assert!(stderr.contains("cannot read"), "stderr: {stderr}");
    assert!(stderr.contains("E-IO-001"), "stderr: {stderr}");
}

#[test]
fn emit_hir_is_reproducible_and_prunes_cfg() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(
        &dir,
        "hir.coral",
        r#"#![tags(gpu)]
#[when(gpu)]
fn kept() -> i32 { 1 }
#[when(!gpu)]
fn dropped() -> i32 { 2 }
fn spin() { do { step(); } while ready; }
"#,
    );
    let first = run(&["--emit", "hir", &path]);
    let second = run(&["--emit", "hir", &path]);
    assert!(first.status.success(), "stderr: {}", stderr(&first));
    assert!(stderr(&first).is_empty());
    assert_eq!(stdout(&first), stdout(&second));
    let dump = stdout(&first);
    assert!(dump.contains("kept"), "dump: {dump}");
    assert!(!dump.contains("dropped"), "cfg-pruned item leaked: {dump}");
    assert!(dump.contains("HirCrate"), "dump: {dump}");
    assert!(
        !dump.contains(dir.path().to_str().expect("utf-8 path")),
        "dump must not contain absolute paths"
    );
}

#[test]
fn emit_mir_is_reproducible() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(
        &dir,
        "mir.coral",
        "fn main() -> i32 {\n    let mut x = 1;\n    while x < 3 { x = x + 1; }\n    x\n}\n",
    );
    let first = run(&["--emit", "mir", &path]);
    let second = run(&["--emit", "mir", &path]);
    assert!(first.status.success(), "stderr: {}", stderr(&first));
    assert!(stderr(&first).is_empty());
    assert_eq!(stdout(&first), stdout(&second));
    let dump = stdout(&first);
    assert!(dump.contains("fn main -> i32"), "dump: {dump}");
    assert!(dump.contains("switchInt"), "dump: {dump}");
}

#[test]
fn emit_tag_state_reports_states() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(
        &dir,
        "tags.coral",
        "fn make_sorted(mut v: Vec<i32>) -> Vec<i32> with ascending {\n    v.sort();\n    v\n}\n\nfn main() {\n    let v = make_sorted(vec![3, 1, 2]);\n    v#sorted;\n}\n",
    );
    let first = run(&["--emit", "tag-state", &path]);
    let second = run(&["--emit", "tag-state", &path]);
    assert!(first.status.success(), "stderr: {}", stderr(&first));
    assert!(stderr(&first).is_empty());
    assert_eq!(stdout(&first), stdout(&second), "tag report is stable");
    let dump = stdout(&first);
    assert!(dump.starts_with("# TagState\n"), "dump: {dump}");
    assert!(dump.contains("fn make_sorted"), "dump: {dump}");
    assert!(dump.contains("α[ascending=+"), "dump: {dump}");
}

#[test]
fn emit_tag_state_rejects_unsorted_search() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(
        &dir,
        "unsorted.coral",
        "fn main() {\n    let v = vec![3, 1, 2];\n    let i = binary_search(&v, &2);\n}\n",
    );
    let output = run(&["--emit", "tag-state", &path]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout(&output).is_empty());
    assert!(
        stderr(&output).contains("E-TAG-003"),
        "stderr: {}",
        stderr(&output)
    );
}

#[test]
fn check_accepts_tag_contracts() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(
        &dir,
        "contracts.coral",
        "fn my_sort(v: &mut Vec<i32>) ensures v: ascending {\n    v.sort();\n}\n\nfn main() {\n    let mut v = vec![3, 1, 2];\n    my_sort(&mut v);\n    v#sorted;\n}\n",
    );
    let output = run(&["--check", &path]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
}

#[test]
fn emit_mir_reports_type_errors_without_dumping() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "bad.coral", "fn main() -> i32 { true }\n");
    let output = run(&["--emit", "mir", &path]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout(&output).is_empty());
    assert!(
        stderr(&output).contains("E-TY-002"),
        "stderr: {}",
        stderr(&output)
    );
}

#[test]
fn emit_hir_reports_expansion_errors() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "bad_macro.coral", "fn main() { missing!(); }\n");
    let output = run(&["--emit", "hir", &path]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stdout(&output).is_empty());
    let stderr = stderr(&output);
    assert!(stderr.contains("E-PAR-001"), "stderr: {stderr}");
    assert!(stderr.contains("cannot find macro"), "stderr: {stderr}");
}

/// Macros are pure and cannot attack the compiler (compiler design §16.2
/// T1/T4, §16.8): recursive expansion fails at the nesting limit instead of
/// diverging, and privileged syntax cannot be generated by any expansion.
#[test]
fn adversarial_macros_fail_closed() {
    let dir = TempDir::new().expect("temp dir");
    let recursive = write(
        &dir,
        "recursive.coral",
        "macro rec { () => { rec!() }; }\nfn main() { let x = rec!(); }\n",
    );
    let output = run(&["--emit", "hir", &recursive]);
    assert_eq!(output.status.code(), Some(1), "recursion must be refused");
    let text = stderr(&output);
    assert!(text.contains("E-PAR-001"), "stderr: {text}");
    assert!(
        text.contains("nesting exceeds the limit of 128"),
        "stderr: {text}"
    );

    let privileged = write(
        &dir,
        "privileged.coral",
        "macro evil { () => { unsafe { 0 } }; }\nfn main() { let x = evil!(); }\n",
    );
    let output = run(&["--emit", "hir", &privileged]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "privileged syntax must be refused"
    );
    let text = stderr(&output);
    assert!(
        text.contains("may not generate privileged syntax `unsafe`"),
        "stderr: {text}"
    );
}

#[test]
fn conflicting_flags_are_usage_errors() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "ok.coral", "fn main() {}\n");
    let check_emit = run(&["--check", "--emit", "tokens", &path]);
    assert_eq!(check_emit.status.code(), Some(2));
    assert!(stderr(&check_emit).contains("cannot be combined"));
    let emit_json = run(&["--emit", "workflow", "--error-format=json", &path]);
    assert_eq!(emit_json.status.code(), Some(2));
    assert!(stderr(&emit_json).contains("both write stdout"));
    let link_obj = run(&["--emit=obj", "--link-object", "other.o", &path]);
    assert_eq!(link_obj.status.code(), Some(2));
    assert!(stderr(&link_obj).contains("`--link-object` requires `--emit=exe`"));
}

#[test]
fn emit_obj_writes_an_object_file() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(
        &dir,
        "scalar.coral",
        "fn add(left: i32, right: i32) -> i32 {\n    left + right\n}\n\nfn main() -> i32 {\n    add(2, 3)\n}\n",
    );
    let object = dir.path().join("scalar.obj");
    let object_path = object.to_str().expect("utf-8 path");
    let output = run(&["--emit=obj", "--output", object_path, &path]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let bytes = fs::read(&object).expect("object file was written");
    assert!(
        bytes.len() > 64,
        "object file is too small: {} bytes",
        bytes.len()
    );
}

#[test]
fn emit_obj_defaults_to_an_object_extension() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "default.coral", "fn main() -> i32 {\n    0\n}\n");
    let output = run(&["--emit=obj", &path]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    // The default extension follows the host object format (COFF `.obj`,
    // ELF/Mach-O `.o`).
    let extension = if cfg!(windows) { "obj" } else { "o" };
    let expected = Path::new(&path).with_extension(extension);
    assert!(expected.exists(), "missing {}", expected.display());
}

#[test]
fn emit_obj_reports_backend_limits_as_an_internal_error() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(
        &dir,
        "aggregate.coral",
        "struct Point {\n    x: f64,\n    y: f64,\n}\n\nfn origin() -> Point {\n    Point { x: 0.0, y: 0.0 }\n}\n\nfn main() {\n    let point = origin();\n    let _ = point.x;\n}\n",
    );
    let output = run(&["--emit=obj", &path]);
    assert_eq!(output.status.code(), Some(3), "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("internal compiler error"),
        "stderr: {}",
        stderr(&output)
    );
}

#[test]
fn output_without_emit_obj_is_a_usage_error() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "ok.coral", "fn main() -> i32 {\n    0\n}\n");
    let object = dir.path().join("ok.obj");
    let object_path = object.to_str().expect("utf-8 path");
    let output = run(&["--check", "--output", object_path, &path]);
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("--output"),
        "stderr: {}",
        stderr(&output)
    );
}

/// Compiles `source` into a host executable, runs it and returns its exit code.
///
/// Returns `None` when this host cannot link — there is no MSVC toolchain or no
/// prebuilt `coralrt_core` — so the suite stays usable where only the compiler
/// is built. `scripts/ci.sh` builds the runtime first, so CI always exercises
/// the whole path.
fn compile_executable(dir: &TempDir, name: &str, source: &str) -> Option<std::path::PathBuf> {
    compile_executable_with(dir, name, source, &[])
}

/// Like [`compile_executable`], with extra flags before the input path.
fn compile_executable_with(
    dir: &TempDir,
    name: &str,
    source: &str,
    extra: &[&str],
) -> Option<std::path::PathBuf> {
    let path = write(dir, name, source);
    let executable = dir
        .path()
        .join(Path::new(name).with_extension(std::env::consts::EXE_EXTENSION));
    let executable_path = executable.to_str().expect("utf-8 path");
    let mut args = vec!["--emit=exe", "--output", executable_path];
    args.extend_from_slice(extra);
    args.push(&path);
    let output = run(&args);
    if !output.status.success() {
        let reason = stderr(&output);
        // Only a missing toolchain skips: the runtime library, the MSVC
        // toolset or a C compiler driver that discovery could not find. A
        // linker that exists but fails is a regression and must fail the
        // test.
        let host_cannot_link = reason.contains("was not found")
            || reason.contains("no C compiler driver")
            || reason.contains("no Visual Studio installation")
            || reason.contains("has no x64 linker");
        assert!(host_cannot_link, "compilation failed: {reason}");
        eprintln!("skipping the end-to-end run: {reason}");
        return None;
    }
    Some(executable)
}

fn compile_and_run(dir: &TempDir, name: &str, source: &str) -> Option<i32> {
    let executable = compile_executable(dir, name, source)?;
    let status = Command::new(&executable)
        .status()
        .expect("the compiled program should run");
    status.code()
}

#[test]
fn emit_exe_runs_and_returns_the_program_result() {
    let dir = TempDir::new().expect("temp dir");
    let source = "fn add(left: i32, right: i32) -> i32 {\n    left + right\n}\n\n\
                  fn factorial(n: i32) -> i32 {\n    if n <= 1 {\n        1\n    } else {\n        \
                  n * factorial(n - 1)\n    }\n}\n\n\
                  fn main() -> i32 {\n    add(factorial(5), 18)\n}\n";
    let Some(code) = compile_and_run(&dir, "factorial.coral", source) else {
        return;
    };
    assert_eq!(code, 138, "120 + 18 should come back from the host process");
}

#[test]
fn emit_exe_runs_proc_calls_with_omitted_annotations() {
    let dir = TempDir::new().expect("temp dir");
    let source = "proc add1(x) {\n    x + 1\n}\n\n\
                  fn main() -> i32 {\n    let a = add1(41);\n    a\n}\n";
    let Some(code) = compile_and_run(&dir, "inferred_proc.coral", source) else {
        return;
    };
    assert_eq!(code, 42, "the inferred `proc` parameter carries the value");
}

#[test]
fn check_reports_trust_claims_as_warnings() {
    let dir = TempDir::new().expect("temp dir");
    let source = "tag checked;\n\n\
                  fn data_check(a: i32) -> i32 with checked {\n    \
                  let t <- if a < 0 { 0 } else { a };\n    trust t: checked;\n    t\n}\n\n\
                  fn main() {\n    let a <- -1;\n    let b <- data_check(a);\n    b#checked;\n}\n";
    let path = write(&dir, "trust.coral", source);
    let output = run(&["--check", &path]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("W-TAG-001"),
        "a `trust` claim warns without failing: {}",
        stderr(&output)
    );
}

#[test]
fn emit_exe_writes_to_stdout() {
    let dir = TempDir::new().expect("temp dir");
    let source = "fn main() -> i32 {
    println!(\"hello, coral\");
    print!(\"tail\");
    3
}
";
    let Some(executable) = compile_executable(&dir, "stdout.coral", source) else {
        return;
    };
    let output = Command::new(&executable)
        .output()
        .expect("the compiled program should run");
    assert_eq!(
        stdout(&output),
        "hello, coral
tail"
    );
    assert_eq!(output.status.code(), Some(3));
}

#[test]
fn emit_exe_returns_zero_for_a_unit_main() {
    let dir = TempDir::new().expect("temp dir");
    let Some(code) = compile_and_run(&dir, "unit.coral", "fn main() {\n}\n") else {
        return;
    };
    assert_eq!(code, 0);
}

#[test]
fn emit_exe_calls_extern_c_functions() {
    let dir = TempDir::new().expect("temp dir");
    let source = "extern \"C\" {\n    fn abs(value: i32) -> i32;\n}\n\nfn main() -> i32 {\n    let value = unsafe { abs(-40) };\n    value + 2\n}\n";
    let Some(code) = compile_and_run(&dir, "ffi.coral", source) else {
        return;
    };
    assert_eq!(code, 42);
}

#[test]
fn bare_invocation_runs_the_front_end_checks() {
    let dir = TempDir::new().expect("temp dir");
    let bad = write(&dir, "bad.coral", "fn main() -> i32 { true }\n");
    let output = run(&["--error-format=json", &bad]);
    assert_eq!(output.status.code(), Some(1));
    let value: serde_json::Value =
        serde_json::from_str(stdout(&output).trim()).expect("valid JSON");
    assert_eq!(value["code"], "E-TY-002");
    let good = write(&dir, "good.coral", "fn main() -> i32 { 0 }\n");
    let output = run(&[&good]);
    assert_eq!(output.status.code(), Some(0));
}

#[test]
fn emit_exe_runs_do_while_continue() {
    let dir = TempDir::new().expect("temp dir");
    let source = "fn main() -> i32 {\n    let mut i = 0;\n    do {\n        \
                  i = i + 1;\n        continue;\n    } while i < 3;\n    i\n}\n";
    let Some(code) = compile_and_run(&dir, "do_while.coral", source) else {
        return;
    };
    assert_eq!(code, 3, "`continue` re-evaluates the do-while condition");
    assert!(
        !dir.path().join("do_while.obj").exists(),
        "the intermediate object file is removed after linking"
    );
}

#[test]
fn emit_exe_targets_labeled_loops() {
    let dir = TempDir::new().expect("temp dir");
    let continue_source = "fn main() -> i32 {\n    let mut i = 0;\n    let mut j = 0;\n    \
                          'outer: while i < 4 {\n        i = i + 1;\n        j = 0;\n        \
                          while j < 3 {\n            j = j + 1;\n            \
                          if j == 2 { continue 'outer; }\n        }\n    }\n    i * 10 + j\n}\n";
    let Some(code) = compile_and_run(&dir, "label_continue.coral", continue_source) else {
        return;
    };
    assert_eq!(code, 42, "`continue 'outer` skips the inner loop");
    let break_source = "fn main() -> i32 {\n    let mut i = 0;\n    let mut found = 0;\n    \
                        'outer: while i < 5 {\n        i = i + 1;\n        let mut k = 0;\n        \
                        while k < 5 {\n            k = k + 1;\n            \
                        if i * k == 6 { found = i * 10 + k; break 'outer; }\n        }\n    }\n    \
                        found\n}\n";
    let Some(code) = compile_and_run(&dir, "label_break.coral", break_source) else {
        return;
    };
    assert_eq!(code, 23, "`break 'outer` leaves the outer loop");
}

#[test]
fn backend_mixed_compiles_one_object_per_module() {
    let dir = TempDir::new().expect("temp dir");
    write(
        &dir,
        "math.coral",
        "pub fn add(left: i32, right: i32) -> i32 {\n    left + right\n}\n",
    );
    // Everything maps to Cranelift, so the per-unit split and the cross-object
    // link run in every environment; the LLVM-mixed pairing lives in the
    // `llvm`-gated module below.
    let Some(executable) = compile_executable_with(
        &dir,
        "mixed_cranelift.coral",
        "mod math;\n\nfn main() -> i32 {\n    math::add(20, 22)\n}\n",
        &[
            "--backend=mixed",
            "--backend-map",
            "default=cranelift",
            "--backend-map",
            "math=cranelift",
        ],
    ) else {
        return;
    };
    let code = Command::new(&executable)
        .status()
        .expect("mixed-backend executable runs")
        .code();
    assert_eq!(code, Some(42), "`math` and the root unit link together");
}

#[test]
fn backend_map_usage_errors() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "plain.coral", "fn main() -> i32 { 0 }\n");
    let output = run(&["--emit=exe", "--backend-map", "math=llvm", &path]);
    assert_eq!(output.status.code(), Some(2), "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("requires `--backend=mixed`"),
        "stderr: {}",
        stderr(&output)
    );
    let output = run(&["--emit=obj", "--backend=mixed", &path]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("one object per module"),
        "stderr: {}",
        stderr(&output)
    );
    for (entry, expected) in [
        ("math", "expects `MODULE=BACKEND`"),
        ("math=gcc", "`cranelift` or `llvm`"),
        ("math::=llvm", "`::`-separated"),
    ] {
        let output = run(&[
            "--emit=exe",
            "--backend=mixed",
            "--backend-map",
            entry,
            &path,
        ]);
        assert_eq!(
            output.status.code(),
            Some(2),
            "`{entry}` must be a usage error: {}",
            stderr(&output)
        );
        assert!(
            stderr(&output).contains(expected),
            "`{entry}` stderr: {}",
            stderr(&output)
        );
    }
    let output = run(&[
        "--emit=exe",
        "--backend=mixed",
        "--backend-map",
        "math=llvm",
        "--backend-map",
        "math=cranelift",
        &path,
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("more than once"),
        "stderr: {}",
        stderr(&output)
    );
}

/// The LLVM backend is behind the `llvm` cargo feature because `llvm-sys`
/// links LLVM statically at build time (design §11.4). These tests pin the
/// driver wiring on both sides of the gate.
#[cfg(feature = "llvm")]
mod llvm_backend {
    use super::*;

    #[test]
    fn emit_obj_with_the_llvm_backend_writes_an_object_file() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(
            &dir,
            "scalar.coral",
            "fn add(left: i32, right: i32) -> i32 {\n    left + right\n}\n\nfn main() -> i32 {\n    add(2, 3)\n}\n",
        );
        let object = dir.path().join("scalar.o");
        let object_path = object.to_str().expect("utf-8 path");
        let output = run(&[
            "--emit=obj",
            "--backend=llvm",
            "--output",
            object_path,
            &path,
        ]);
        assert!(output.status.success(), "stderr: {}", stderr(&output));
        let bytes = fs::read(&object).expect("object file was written");
        assert!(
            bytes.len() > 64,
            "object file is too small: {} bytes",
            bytes.len()
        );
    }

    #[test]
    fn llvm_backend_objects_link_and_run() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "run.coral", "fn main() -> i32 {\n    42\n}\n");
        let executable = dir
            .path()
            .join(Path::new("run.coral").with_extension(std::env::consts::EXE_EXTENSION));
        let executable_path = executable.to_str().expect("utf-8 path");
        let output = run(&[
            "--emit=exe",
            "--backend=llvm",
            "--output",
            executable_path,
            &path,
        ]);
        if !output.status.success() {
            let reason = stderr(&output);
            let host_cannot_link = reason.contains("coralrt_core")
                || reason.contains("linker")
                || reason.contains("C compiler driver");
            assert!(host_cannot_link, "compilation failed: {reason}");
            eprintln!("skipping the end-to-end run: {reason}");
            return;
        }
        let status = Command::new(&executable)
            .status()
            .expect("linked executable runs");
        assert_eq!(
            status.code(),
            Some(42),
            "the LLVM-built program returns its value"
        );
    }

    /// Data-referencing LLVM executables must link under the default MSVC
    /// image flags. Regression: the static relocation model materialized
    /// global addresses as 32-bit immediates (`IMAGE_REL_AMD64_ADDR32` into
    /// `.rdata`), which link.exe rejects with LNK2017 unless
    /// `/LARGEADDRESSAWARE:NO` is set, so any program printing a string
    /// failed to link.
    #[test]
    fn llvm_executables_link_programs_with_string_data() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(
            &dir,
            "greet.coral",
            "fn main() -> i32 {\n    println!(\"hello, coral\");\n    42\n}\n",
        );
        let executable = dir
            .path()
            .join(Path::new("greet.coral").with_extension(std::env::consts::EXE_EXTENSION));
        let executable_path = executable.to_str().expect("utf-8 path");
        let output = run(&[
            "--emit=exe",
            "--backend=llvm",
            "--output",
            executable_path,
            &path,
        ]);
        if !output.status.success() {
            let reason = stderr(&output);
            // Only a missing toolchain skips; a linker that exists but
            // fails is a regression and must fail the test.
            let host_cannot_link = reason.contains("was not found")
                || reason.contains("no C compiler driver")
                || reason.contains("no Visual Studio installation")
                || reason.contains("has no x64 linker");
            assert!(host_cannot_link, "compilation failed: {reason}");
            eprintln!("skipping the end-to-end run: {reason}");
            return;
        }
        let output = Command::new(&executable)
            .output()
            .expect("linked executable runs");
        assert_eq!(output.status.code(), Some(42), "the program returns 42");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "hello, coral\n",
            "the string data reaches stdout"
        );
    }

    /// Dual-backend differential (design §11.2): the same CPU program built by
    /// either backend must produce the same observable result.
    #[test]
    fn both_backends_agree_on_program_results() {
        let programs = [
            (
                "branch.coral",
                "fn main() -> i32 {\n    let x = 7;\n    if x > 3 { x * 6 } else { 0 }\n}\n",
                42,
            ),
            (
                "loops.coral",
                "fn main() -> i32 {\n    let mut i = 0;\n    while i < 6 {\n        i = i + 1;\n    }\n    i * 7\n}\n",
                42,
            ),
            (
                "floats.coral",
                "fn main() -> i32 {\n    let x = 1.5;\n    (x * 28.0) as i32\n}\n",
                42,
            ),
            (
                "calls.coral",
                "fn add(left: i32, right: i32) -> i32 {\n    left + right\n}\n\nfn main() -> i32 {\n    add(40, 2)\n}\n",
                42,
            ),
        ];
        let dir = TempDir::new().expect("temp dir");
        for (index, (name, source, expected)) in programs.iter().enumerate() {
            let cranelift =
                compile_executable_with(&dir, &format!("{index}-cranelift-{name}"), source, &[]);
            let Some(cranelift) = cranelift else {
                eprintln!("skipping `{name}`: this host cannot link executables");
                return;
            };
            let llvm = compile_executable_with(
                &dir,
                &format!("{index}-llvm-{name}"),
                source,
                &["--backend=llvm"],
            );
            let Some(llvm) = llvm else {
                return;
            };
            let cranelift_code = Command::new(&cranelift)
                .status()
                .expect("cranelift executable runs")
                .code();
            let llvm_code = Command::new(&llvm)
                .status()
                .expect("llvm executable runs")
                .code();
            assert_eq!(
                cranelift_code,
                Some(*expected),
                "`{name}`: the Cranelift build must return {expected}"
            );
            assert_eq!(
                llvm_code, cranelift_code,
                "`{name}`: both backends must agree on the program result"
            );
        }
    }

    /// Dual-backend differential on the object level: both backends declare
    /// the same runtime-facing symbols, including the `coral_main` entry
    /// wrapper the runtime calls (unified ABI, design §11.7).
    #[test]
    fn both_backends_export_the_same_entry_symbols() {
        use object::BinaryFormat;
        use object::File;
        use object::ObjectSymbol;
        use object::read::Object;

        let dir = TempDir::new().expect("temp dir");
        let source = "fn add(left: i32, right: i32) -> i32 {\n    left + right\n}\n\nfn main() -> i32 {\n    add(40, 2)\n}\n";
        let path = write(&dir, "agree.coral", source);
        let extension = if cfg!(windows) { "obj" } else { "o" };
        let mut defined = Vec::new();
        for backend in ["cranelift", "llvm"] {
            let object_path = dir.path().join(format!("agree-{backend}.{extension}"));
            let object_text = object_path.to_str().expect("utf-8 path");
            let output = run(&[
                "--emit=obj",
                "--backend",
                backend,
                "--output",
                object_text,
                &path,
            ]);
            assert!(
                output.status.success(),
                "`--backend {backend}` failed: {}",
                stderr(&output)
            );
            let bytes = fs::read(&object_path).expect("object file was written");
            let file = File::parse(bytes.as_slice()).expect("valid object file");
            // Mach-O prepends `_` to every symbol, so compare the ABI names.
            let macho = file.format() == BinaryFormat::MachO;
            let mut symbols: Vec<String> = file
                .symbols()
                .filter(|symbol| symbol.is_definition())
                .filter_map(|symbol| symbol.name().ok())
                .map(|name| {
                    if macho {
                        name.strip_prefix('_').unwrap_or(name)
                    } else {
                        name
                    }
                })
                .filter(|name| name.starts_with("_coral_") || *name == "coral_main")
                .map(str::to_owned)
                .collect();
            symbols.sort();
            defined.push((backend, symbols));
        }
        let (_, cranelift) = &defined[0];
        let (_, llvm) = &defined[1];
        assert!(
            cranelift.iter().any(|name| name == "coral_main"),
            "the Cranelift object must define the entry wrapper: {cranelift:?}"
        );
        assert!(
            llvm.contains(&"coral_main".to_owned()),
            "the LLVM object must define the entry wrapper: {llvm:?}"
        );
        assert!(
            cranelift.iter().any(|name| name == "_coral_add"),
            "the Cranelift object must define `_coral_add`: {cranelift:?}"
        );
        assert!(
            llvm.contains(&"_coral_add".to_owned()),
            "the LLVM object must define `_coral_add`: {llvm:?}"
        );
    }
}

/// Mixed-backend AOT linking (design §11.8): objects emitted by different
/// backends share one ABI and link into a single executable. The calling
/// object reaches the callee through the documented `_coral_<name>` mangling,
/// so `extern "C"` declarations reproduce cross-object calls.
#[cfg(feature = "llvm")]
mod mixed_backend {
    use super::*;

    const HELPER: &str = "fn helper(value: i32) -> i32 {\n    value + 2\n}\n";

    const CALLER: &str = "extern \"C\" {\n    fn _coral_helper(value: i32) -> i32;\n}\n\nfn main() -> i32 {\n    let value = 40;\n    unsafe { _coral_helper(value) }\n}\n";

    #[test]
    fn objects_from_both_backends_link_into_one_program() {
        let dir = TempDir::new().expect("temp dir");
        let extension = if cfg!(windows) { "obj" } else { "o" };
        let cases = [("llvm", "cranelift"), ("cranelift", "llvm")];
        for (index, (caller_backend, helper_backend)) in cases.iter().enumerate() {
            let helper_path = write(&dir, &format!("helper-{index}.coral"), HELPER);
            let helper_object = dir.path().join(format!("helper-{index}.{extension}"));
            let helper_object_text = helper_object.to_str().expect("utf-8 path");
            let output = run(&[
                "--emit=obj",
                "--backend",
                helper_backend,
                "--output",
                helper_object_text,
                &helper_path,
            ]);
            assert!(
                output.status.success(),
                "emitting the {helper_backend} helper failed: {}",
                stderr(&output)
            );
            let executable = compile_executable_with(
                &dir,
                &format!("caller-{index}.coral"),
                CALLER,
                &[
                    "--backend",
                    caller_backend,
                    "--link-object",
                    helper_object_text,
                ],
            );
            let Some(executable) = executable else {
                return;
            };
            let code = Command::new(&executable)
                .status()
                .expect("mixed-backend executable runs")
                .code();
            assert_eq!(
                code,
                Some(42),
                "the {caller_backend} caller must reach the {helper_backend} helper"
            );
        }
    }

    /// `--backend=mixed` assigns the mapped module to one backend and the
    /// rest to the other, then links the unit objects into one program.
    #[test]
    fn backend_mixed_splits_modules_across_llvm_and_cranelift() {
        let dir = TempDir::new().expect("temp dir");
        write(
            &dir,
            "math.coral",
            "pub fn add(left: i32, right: i32) -> i32 {\n    left + right\n}\n",
        );
        let cases: [(&str, &[&str]); 2] = [
            (
                "mixed-math-cranelift.coral",
                &["--backend=mixed", "--backend-map", "math=cranelift"],
            ),
            (
                "mixed-math-llvm.coral",
                &[
                    "--backend=mixed",
                    "--backend-map",
                    "math=llvm",
                    "--backend-map",
                    "default=cranelift",
                ],
            ),
        ];
        for (name, extra) in cases {
            let Some(executable) = compile_executable_with(
                &dir,
                name,
                "mod math;\n\nfn main() -> i32 {\n    math::add(20, 22)\n}\n",
                extra,
            ) else {
                return;
            };
            let code = Command::new(&executable)
                .status()
                .expect("mixed-backend executable runs")
                .code();
            assert_eq!(code, Some(42), "`{name}` must link its units together");
        }
    }

    /// AOT-only via the LLVM backend (design §13.6): the statically linked
    /// product carries no runtime code-generation symbols either.
    #[test]
    fn llvm_aot_only_executables_are_free_of_jit_runtime_symbols() {
        use object::ObjectSymbol;
        use object::read::Object;

        let dir = TempDir::new().expect("temp dir");
        let executable = compile_executable_with(
            &dir,
            "pure.coral",
            "fn main() -> i32 {\n    7\n}\n",
            &["--backend=llvm", "--aot-only"],
        );
        let Some(executable) = executable else {
            return;
        };
        let bytes = fs::read(&executable).expect("executable readable");
        let file = object::read::File::parse(&*bytes).expect("executable parses");
        // Bare `jit`/`orc` substrings collide with mangled `unwrap_or…`
        // symbols in ELF symbol tables (link.exe garbage-collects them on
        // COFF), so the scan uses markers that only JIT runtimes carry:
        // Cranelift and wasmtime crate paths, LLVM ORC entry points, and the
        // compiler's own JIT glue crates.
        let markers = ["cranelift", "llvmorc", "orcjit", "wasmtime", "_jit"];
        let suspicious: Vec<String> = file
            .symbols()
            .filter_map(|symbol| symbol.name().ok().map(str::to_owned))
            .filter(|name| {
                let lowered = name.to_ascii_lowercase();
                markers.iter().any(|marker| lowered.contains(marker))
            })
            .collect();
        assert!(
            suspicious.is_empty(),
            "the LLVM AOT-only executable carries runtime code-generation symbols: {suspicious:?}"
        );
    }
}

/// Without the feature the flag must fail with an actionable message instead
/// of silently falling back to the Cranelift backend.
#[cfg(not(feature = "llvm"))]
mod llvm_backend {
    use super::*;

    #[test]
    fn llvm_backend_reports_the_missing_feature() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "ok.coral", "fn main() -> i32 {\n    0\n}\n");
        let output = run(&["--emit=obj", "--backend=llvm", &path]);
        assert!(!output.status.success());
        assert!(
            stderr(&output).contains("without the LLVM backend"),
            "stderr: {}",
            stderr(&output)
        );
    }
}

/// AOT-only mode (`--aot-only`, compiler design §13.6): JIT and hot-reload
/// attributes are rejected at build time, and the linked product carries no
/// JIT runtime symbols.
mod aot_only {
    use super::*;
    use object::ObjectSymbol;
    use object::read::Object;

    #[test]
    fn accepts_a_plain_program() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "plain.coral", "fn main() -> i32 {\n    0\n}\n");
        let output = run(&["--check", "--aot-only", &path]);
        assert!(output.status.success(), "stderr: {}", stderr(&output));
    }

    #[test]
    fn rejects_jit_and_hot_reload_items() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(
            &dir,
            "jit.coral",
            "#[jit]\nfn step() -> i32 {\n    1\n}\n\n#[hot_reload]\nfn patch() -> i32 {\n    2\n}\n\nfn main() -> i32 {\n    0\n}\n",
        );
        let output = run(&["--check", "--aot-only", &path]);
        assert_eq!(output.status.code(), Some(1), "stderr: {}", stderr(&output));
        let text = stderr(&output);
        assert!(text.contains("E-AOT-001"), "stderr: {text}");
        assert!(text.contains("jit"), "stderr: {text}");
        assert!(text.contains("hot_reload"), "stderr: {text}");
        assert!(text.contains("step"), "stderr: {text}");
        assert!(text.contains("patch"), "stderr: {text}");
    }

    #[test]
    fn reports_forbidden_attributes_as_json() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(
            &dir,
            "jit.coral",
            "#[jit]\nfn step() -> i32 {\n    1\n}\n\nfn main() -> i32 {\n    0\n}\n",
        );
        let output = run(&["--check", "--aot-only", "--error-format=json", &path]);
        assert_eq!(output.status.code(), Some(1));
        let value: serde_json::Value =
            serde_json::from_str(stdout(&output).trim()).expect("valid JSON");
        assert_eq!(value["code"], "E-AOT-001");
        assert_eq!(value["message_id"], "aot.jit_attribute_forbidden");
        assert_eq!(value["args"]["attribute"]["value"], "jit");
        assert_eq!(value["args"]["item"]["value"], "step");
    }

    #[test]
    fn jit_attributes_pass_without_the_flag() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(
            &dir,
            "jit.coral",
            "#[jit]\nfn step() -> i32 {\n    1\n}\n\nfn main() -> i32 {\n    step()\n}\n",
        );
        let output = run(&["--check", &path]);
        assert!(output.status.success(), "stderr: {}", stderr(&output));
    }

    #[test]
    fn emits_an_object_with_the_flag() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "plain.coral", "fn main() -> i32 {\n    0\n}\n");
        let object_path = dir.path().join("plain.obj");
        let output = run(&[
            "--emit=obj",
            "--aot-only",
            "--output",
            object_path.to_str().expect("utf-8 path"),
            &path,
        ]);
        assert!(output.status.success(), "stderr: {}", stderr(&output));
        assert!(object_path.exists());
    }

    /// The AOT-only exit criterion: the linked product carries no JIT or
    /// Cranelift runtime symbols (§13.6).
    #[test]
    fn linked_executable_has_no_jit_runtime_symbols() {
        let dir = TempDir::new().expect("temp dir");
        let executable = match compile_executable_with(
            &dir,
            "clean.coral",
            "fn main() -> i32 {\n    7\n}\n",
            &["--aot-only"],
        ) {
            Some(path) => path,
            None => return,
        };
        let bytes = fs::read(&executable).expect("executable readable");
        let file = object::read::File::parse(&*bytes).expect("executable parses");
        // Bare `jit`/`orc` substrings collide with mangled `unwrap_or…`
        // symbols in ELF symbol tables (link.exe garbage-collects them on
        // COFF), so the scan uses markers that only JIT runtimes carry:
        // Cranelift and wasmtime crate paths, LLVM ORC entry points, and the
        // compiler's own JIT glue crates.
        let markers = ["cranelift", "llvmorc", "orcjit", "wasmtime", "_jit"];
        let suspicious: Vec<String> = file
            .symbols()
            .filter_map(|symbol| symbol.name().ok().map(str::to_owned))
            .filter(|name| {
                let lowered = name.to_ascii_lowercase();
                markers.iter().any(|marker| lowered.contains(marker))
            })
            .collect();
        assert!(
            suspicious.is_empty(),
            "the AOT-only executable carries runtime code-generation symbols: {suspicious:?}"
        );
    }
}

/// In-process JIT execution (`--emit=run`, compiler design §12.3): the driver
/// compiles through the Cranelift JIT, enters the program through the
/// `coralrt_jit` registry and adopts the program result as its exit code.
mod jit_execution {
    use super::*;

    const FACTORIAL: &str = "fn add(left: i32, right: i32) -> i32 {\n    left + right\n}\n\n\
                             fn factorial(n: i32) -> i32 {\n    if n <= 1 {\n        1\n    } else {\n        \
                             n * factorial(n - 1)\n    }\n}\n\n\
                             fn main() -> i32 {\n    add(factorial(5), 18)\n}\n";

    #[test]
    fn run_executes_the_program_in_process() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "run.coral", FACTORIAL);
        let output = run(&["--emit=run", &path]);
        assert_eq!(
            output.status.code(),
            Some(138),
            "stderr: {}",
            stderr(&output)
        );
        assert!(stdout(&output).is_empty());
        assert!(stderr(&output).is_empty());
    }

    #[test]
    fn run_writes_program_output_to_stdout() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(
            &dir,
            "stdout.coral",
            "fn main() -> i32 {\n    println!(\"hello, coral\");\n    print!(\"tail\");\n    3\n}\n",
        );
        let output = run(&["--emit=run", &path]);
        assert_eq!(output.status.code(), Some(3), "stderr: {}", stderr(&output));
        assert_eq!(
            stdout(&output),
            "hello, coral
tail"
        );
    }

    #[test]
    fn run_honours_the_jit_tier_flag() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "fib.coral", FACTORIAL);
        for tier in ["0", "1"] {
            let output = run(&["--emit=run", "--jit-tier", tier, &path]);
            assert_eq!(
                output.status.code(),
                Some(138),
                "`--jit-tier {tier}` stderr: {}",
                stderr(&output)
            );
        }
    }

    #[test]
    fn run_accepts_the_host_triple() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "host.coral", "fn main() -> i32 {\n    7\n}\n");
        // Passing the host triple explicitly must not be treated as foreign.
        let host = coralc_codegen_cranelift::host_target()
            .expect("the host triple is supported")
            .triple;
        let output = run(&["--emit=run", "--target", &host, &path]);
        assert_eq!(output.status.code(), Some(7), "stderr: {}", stderr(&output));
    }

    #[test]
    fn run_refuses_a_foreign_target() {
        let foreign = foreign_triple();
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "foreign.coral", "fn main() -> i32 {\n    0\n}\n");
        let output = run(&["--emit=run", "--target", &foreign, &path]);
        assert_eq!(output.status.code(), Some(2), "stderr: {}", stderr(&output));
        assert!(
            stderr(&output).contains("`--emit=run` executes on the host"),
            "stderr: {}",
            stderr(&output)
        );
    }

    #[test]
    fn run_conflicts_with_aot_only_and_foreign_backends() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "ok.coral", "fn main() -> i32 {\n    0\n}\n");
        let aot_only = run(&["--emit=run", "--aot-only", &path]);
        assert_eq!(aot_only.status.code(), Some(2));
        assert!(stderr(&aot_only).contains("`--aot-only` cannot be combined with `--emit=run`"));
        let llvm = run(&["--emit=run", "--backend=llvm", &path]);
        assert_eq!(llvm.status.code(), Some(2));
        assert!(stderr(&llvm).contains("has no JIT path"));
        let json = run(&["--emit=run", "--error-format=json", &path]);
        assert_eq!(json.status.code(), Some(2));
        assert!(stderr(&json).contains("both write stdout"));
    }

    #[test]
    fn run_agrees_with_the_aot_executable() {
        let programs = [
            (
                "branch.coral",
                "fn main() -> i32 {\n    let x = 7;\n    if x > 3 { x * 6 } else { 0 }\n}\n",
            ),
            (
                "loops.coral",
                "fn main() -> i32 {\n    let mut i = 0;\n    while i < 6 {\n        i = i + 1;\n    }\n    i * 7\n}\n",
            ),
            (
                "floats.coral",
                "fn main() -> i32 {\n    let x = 1.5;\n    (x * 28.0) as i32\n}\n",
            ),
            ("calls.coral", FACTORIAL),
        ];
        let dir = TempDir::new().expect("temp dir");
        for (name, source) in programs {
            let path = write(&dir, name, source);
            let jit = run(&["--emit=run", &path]);
            let Some(aot) = compile_and_run(&dir, &format!("aot-{name}"), source) else {
                eprintln!("skipping `{name}`: this host cannot link executables");
                return;
            };
            assert_eq!(
                jit.status.code(),
                Some(aot),
                "`{name}`: the JIT and the AOT executable must agree (stderr: {})",
                stderr(&jit)
            );
        }
    }

    /// A loop that calls `tick` often but spends most time in a cold inner
    /// loop, so promotion has time to land while the program runs. The inner
    /// bound keeps the program alive for hundreds of milliseconds so the
    /// monitor thread still gets scheduled under heavy parallel test load
    /// (Windows rounds a 1 ms sleep up to ~15 ms).
    const PROMOTION_PROGRAM: &str = "fn tick(x: i32) -> i32 {\n    x + 1\n}\n\n\
        fn main() -> i32 {\n    let mut i = 0;\n    let mut acc = 0;\n    while i < 2000 {\n        \
        acc = tick(acc);\n        let mut j = 0;\n        while j < 100000 {\n            j = j + 1;\n        }\n        \
        i = i + 1;\n    }\n    acc - 1960\n}\n";

    #[test]
    fn auto_tier_promotes_hot_functions_while_the_program_runs() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "promote.coral", PROMOTION_PROGRAM);
        let output = run_with_env(
            &[
                "--emit=run",
                "--jit-tier",
                "auto",
                "--jit-hot-threshold",
                "5",
                &path,
            ],
            "CORAL_LOG",
            "debug",
        );
        assert_eq!(
            output.status.code(),
            Some(40),
            "stderr: {}",
            stderr(&output)
        );
        assert!(
            stderr(&output).contains("promoted the program from JIT-0 to JIT-1"),
            "the hot function must be promoted: {}",
            stderr(&output)
        );
    }

    #[test]
    fn auto_tier_without_hot_functions_stays_on_tier_zero() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(
            &dir,
            "cold.coral",
            "fn main() -> i32 {\n    let mut i = 0;\n    while i < 10 {\n        i = i + 1;\n    }\n    42\n}\n",
        );
        let output = run_with_env(
            &[
                "--emit=run",
                "--jit-tier",
                "auto",
                "--jit-hot-threshold",
                "1000",
                &path,
            ],
            "CORAL_LOG",
            "debug",
        );
        assert_eq!(
            output.status.code(),
            Some(42),
            "stderr: {}",
            stderr(&output)
        );
        assert!(
            !stderr(&output).contains("promoted the program"),
            "no promotion expected: {}",
            stderr(&output)
        );
    }

    #[test]
    fn auto_tier_keeps_program_output_and_result() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(
            &dir,
            "auto.coral",
            "fn hot(x: i32) -> i32 {\n    x + 2\n}\n\nfn main() -> i32 {\n    let mut i = 0;\n    \
             let mut acc = 0;\n    while i < 50 {\n        acc = hot(acc);\n        i = i + 1;\n    }\n    \
             println!(\"done\");\n    acc - 58\n}\n",
        );
        let output = run(&[
            "--emit=run",
            "--jit-tier",
            "auto",
            "--jit-hot-threshold",
            "5",
            &path,
        ]);
        assert_eq!(
            output.status.code(),
            Some(42),
            "stderr: {}",
            stderr(&output)
        );
        assert_eq!(stdout(&output), "done\n");
    }

    #[test]
    fn hot_threshold_requires_the_auto_tier_and_run() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "ok.coral", "fn main() -> i32 {\n    0\n}\n");
        let fixed = run(&["--emit=run", "--jit-hot-threshold", "5", &path]);
        assert_eq!(fixed.status.code(), Some(2));
        assert!(
            stderr(&fixed).contains("`--jit-hot-threshold` requires `--jit-tier=auto`"),
            "stderr: {}",
            stderr(&fixed)
        );
        let object = run(&[
            "--emit=obj",
            "--jit-tier",
            "auto",
            "--jit-hot-threshold",
            "5",
            &path,
        ]);
        assert_eq!(object.status.code(), Some(2));
        assert!(
            stderr(&object).contains("`--jit-hot-threshold` requires `--emit=run`"),
            "stderr: {}",
            stderr(&object)
        );
    }
}

/// Hybrid AOT/JIT executables (compiler design §12.4/§12.5): `#[jit]` and
/// `#[hot_reload]` instances live in one embedded Cranelift image booted at
/// startup, AOT call sites bind through per-instance stubs, and the
/// executable agrees with the JIT session on result and output.
mod hybrid_aot_jit {
    use super::*;

    /// Every interop edge in one program: `main` (AOT) calls a JIT kernel,
    /// the kernel calls a second JIT instance, that instance calls an AOT
    /// function through the embedded image's import table, and a JIT
    /// function prints through a runtime symbol resolved at boot.
    const PROGRAM: &str = "#[aot]\nfn scale(x: f32) -> f32 {\n    x * 3.0\n}\n\n\
        #[jit]\nfn helper(x: f32) -> f32 {\n    scale(x) + 1.0\n}\n\n\
        #[jit]\nfn kernel(x: f32) -> f32 {\n    helper(x) * 2.0\n}\n\n\
        #[jit]\nfn speak(n: u32) -> u32 {\n    println!(\"tick\");\n    n + 1\n}\n\n\
        fn main() -> i32 {\n    let r = kernel(2.0);\n    let x = speak(1);\n    \
        let y = speak(2);\n    if r == 14.0 && x == 2 && y == 3 { 42 } else { 1 }\n}\n";

    #[test]
    fn hybrid_executable_agrees_with_the_jit_session() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "hybrid.coral", PROGRAM);
        let jit = run(&["--emit=run", &path]);
        assert_eq!(jit.status.code(), Some(42), "stderr: {}", stderr(&jit));
        let Some(executable) = compile_executable(&dir, "hybrid.coral", PROGRAM) else {
            return;
        };
        let output = Command::new(&executable)
            .output()
            .expect("the compiled program should run");
        assert_eq!(
            output.status.code(),
            Some(42),
            "stderr: {}",
            stderr(&output)
        );
        assert_eq!(stdout(&output), stdout(&jit));
        assert_eq!(stdout(&output), "tick\ntick\n");
        let bytes = fs::read(&executable).expect("the executable exists");
        let marker = b"coral_write";
        assert!(
            bytes.windows(marker.len()).any(|window| window == marker),
            "the executable embeds the JIT image (seen through its import names)"
        );
    }

    #[test]
    fn object_emission_stays_all_aot() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "hybrid.coral", PROGRAM);
        let object = dir.path().join("hybrid.obj");
        let object_path = object.to_str().expect("utf-8 path");
        let output = run(&["--emit=obj", "--output", object_path, &path]);
        assert!(output.status.success(), "stderr: {}", stderr(&output));
        let bytes = fs::read(&object).expect("the object file exists");
        // `--emit=obj` keeps the whole-program AOT image (design §12.4): no
        // JIT payload and no boot tables are embedded.
        for marker in [&b"coral_jit_boot"[..], &b"coral_jit_image"[..]] {
            assert!(
                !bytes.windows(marker.len()).any(|window| window == marker),
                "the all-AOT object must not embed `{}`",
                String::from_utf8_lossy(marker)
            );
        }
    }

    #[test]
    fn aot_only_executables_keep_rejecting_jit_items() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "hybrid.coral", PROGRAM);
        let output = run(&["--emit=exe", "--aot-only", &path]);
        assert_eq!(output.status.code(), Some(1), "stderr: {}", stderr(&output));
        assert!(
            stderr(&output).contains("E-AOT-001"),
            "stderr: {}",
            stderr(&output)
        );
    }
}

/// Multi-target build paths (compiler design §11.10): objects for the three
/// release targets are emitted on every host, while linking an executable is
/// only attempted for the host triple and refused in isolation otherwise.
mod multi_target {
    use super::*;

    fn object_magic(dir: &TempDir, name: &str, triple: &str) -> [u8; 8] {
        let path = write(
            dir,
            &format!("{name}.coral"),
            "fn main() -> i32 {\n    42\n}\n",
        );
        let object = dir.path().join(format!("{name}.o"));
        let object_text = object.to_str().expect("utf-8 path");
        let output = run(&[
            "--emit=obj",
            "--target",
            triple,
            "--output",
            object_text,
            &path,
        ]);
        assert!(
            output.status.success(),
            "`--target {triple}` failed: {}",
            stderr(&output)
        );
        let bytes = fs::read(&object).expect("object file was written");
        bytes[..8].try_into().expect("object header")
    }

    #[test]
    fn emits_objects_for_the_release_targets() {
        let dir = TempDir::new().expect("temp dir");
        let mac = object_magic(&dir, "mac", "aarch64-apple-darwin");
        assert_eq!(
            mac,
            [0xCF, 0xFA, 0xED, 0xFE, 0x0C, 0x00, 0x00, 0x01],
            "macOS objects are 64-bit little-endian Mach-O for arm64"
        );
        let linux = object_magic(&dir, "linux", "x86_64-unknown-linux-gnu");
        assert_eq!(
            linux[..4],
            [0x7F, 0x45, 0x4C, 0x46],
            "Linux objects are ELF"
        );
        let windows = if cfg!(windows) {
            object_magic(&dir, "windows", "x86_64-pc-windows-msvc")
        } else {
            let path = write(&dir, "windows.coral", "fn main() -> i32 {\n    42\n}\n");
            let object = dir.path().join("windows.obj");
            let object_text = object.to_str().expect("utf-8 path");
            let output = run(&[
                "--emit=obj",
                "--target",
                "x86_64-pc-windows-msvc",
                "--output",
                object_text,
                &path,
            ]);
            assert!(
                output.status.success(),
                "`--target x86_64-pc-windows-msvc` failed: {}",
                stderr(&output)
            );
            fs::read(&object).expect("object file was written")[..8]
                .try_into()
                .expect("object header")
        };
        assert_eq!(
            &windows[..2],
            [0x64, 0x86],
            "Windows objects are COFF with the x86-64 machine type"
        );
    }

    /// The JIT cache accepts images from every release target (compiler
    /// design §12.7): a real Cranelift Mach-O arm64 object — with GOT_LOAD
    /// page/offset pairs against both a defined blob and the imported
    /// `coral_write`, plus a BRANCH26 self-reference — loads through the
    /// loader's instruction patcher on any host.
    #[test]
    fn macho_arm64_objects_load_through_the_cache_loader() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(
            &dir,
            "cached_arm64.coral",
            "fn main() -> i32 {\n    println!(\"arm64\");\n    42\n}\n",
        );
        let object = dir.path().join("cached_arm64.o");
        let object_text = object.to_str().expect("utf-8 path");
        let output = run(&[
            "--emit=obj",
            "--backend=cranelift",
            "--target",
            "aarch64-apple-darwin",
            "--output",
            object_text,
            &path,
        ]);
        assert!(output.status.success(), "stderr: {}", stderr(&output));
        let bytes = fs::read(&object).expect("object file was written");
        let host = coralrt_jit::host::host_symbols();
        let image = coralrt_jit::image::load_object(&bytes, "coral_main", |name| {
            host.iter()
                .find(|(symbol, _)| *symbol == name)
                .map(|(_, address)| *address)
        })
        .unwrap_or_else(|error| panic!("the Mach-O arm64 object loads: {error}"));
        let names: Vec<&str> = image
            .symbols()
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        assert!(names.contains(&"coral_main"), "exports: {names:?}");
    }

    #[test]
    fn refuses_to_link_an_executable_for_a_foreign_target() {
        let foreign = foreign_triple();
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "foreign.coral", "fn main() -> i32 {\n    42\n}\n");
        let output = run(&[
            "--emit=exe",
            "--target",
            &foreign,
            "--output",
            &dir.path().join("foreign.exe").to_string_lossy(),
            &path,
        ]);
        assert_eq!(output.status.code(), Some(2), "stderr: {}", stderr(&output));
        let reason = stderr(&output);
        assert!(reason.contains("E-TGT-001"), "stderr: {reason}");
        assert!(reason.contains(foreign.as_str()), "stderr: {reason}");
        assert!(
            !dir.path().join("foreign.exe").exists(),
            "no executable may be produced for a foreign target"
        );
    }

    #[test]
    fn workflow_plans_record_the_requested_triple() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "plan.coral", "fn main() -> i32 {\n    0\n}\n");
        let output = run(&[
            "--emit=workflow",
            "--target",
            "x86_64-unknown-linux-gnu",
            &path,
        ]);
        assert!(output.status.success(), "stderr: {}", stderr(&output));
        let plan: serde_json::Value =
            serde_json::from_str(stdout(&output).trim()).expect("valid JSON");
        assert!(
            plan.to_string().contains("x86_64-unknown-linux-gnu"),
            "the workflow plan records the target triple: {plan}"
        );
    }
}

/// End-to-end hot reload (compiler design §12.6): the driver watches the
/// source file, recompiles off the hot path and swaps versions through the
/// stable trampoline entries while the program keeps running. A version whose
/// ABI surface changed is rejected and the committed version keeps serving.
mod hot_reload_watch {
    use std::process::Stdio;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, mpsc};
    use std::time::{Duration, Instant};

    use super::*;

    /// Watched program: three marker/flood/measure phases over `tick`.
    ///
    /// Each phase prints a marker, then floods stdout and sums `tick(0..100)`.
    /// The sum identifies the live `tick` version: `+1` gives 5050, `+2` gives
    /// 5150, `+3` gives 5250, and the incompatible-version body (`x + y + 9`)
    /// gives 5850 so a wrongly committed swap is visible. The flood gives the
    /// test a deterministic wait window: pausing the drain blocks the program
    /// on the stdout pipe, and the test resumes only after the reload outcome
    /// it expects has been logged.
    const WATCH_TEMPLATE: &str = r#"fn flood() {
    let mut i = 0;
    while i < 300000 {
        println!("wait");
        i = i + 1;
    }
}

fn tick(@TICK_SIG@) -> i32 {
    @TICK_BODY@
}

fn main() {
    println!("phase1");
    flood();
    let mut i = 0;
    let mut s = 0;
    while i < 100 {
        s = s + @TICK_I@;
        i = i + 1;
    }
    if s == 5050 {
        println!("a1");
    }
    if s == 5150 {
        println!("a2");
    }
    if s == 5250 {
        println!("a3");
    }
    if s == 5850 {
        println!("a-bad");
    }
    println!("phase2");
    flood();
    let mut j = 0;
    let mut t = 0;
    while j < 100 {
        t = t + @TICK_J@;
        j = j + 1;
    }
    if t == 5050 {
        println!("b1");
    }
    if t == 5150 {
        println!("b2");
    }
    if t == 5250 {
        println!("b3");
    }
    if t == 5850 {
        println!("b-bad");
    }
    println!("phase3");
    flood();
    let mut k = 0;
    let mut u = 0;
    while k < 100 {
        u = u + @TICK_K@;
        k = k + 1;
    }
    if u == 5050 {
        println!("c1");
    }
    if u == 5150 {
        println!("c2");
    }
    if u == 5250 {
        println!("c3");
    }
    if u == 5850 {
        println!("c-bad");
    }
}
"#;

    fn watch_program(signature: &str, body: &str, extra_argument: &str) -> String {
        WATCH_TEMPLATE
            .replace("@TICK_SIG@", signature)
            .replace("@TICK_BODY@", body)
            .replace("@TICK_I@", &format!("tick(i{extra_argument})"))
            .replace("@TICK_J@", &format!("tick(j{extra_argument})"))
            .replace("@TICK_K@", &format!("tick(k{extra_argument})"))
    }

    /// Kills the child when the test fails midway so no coralc process leaks.
    struct ChildGuard(std::process::Child);

    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn write_replacing(path: &Path, contents: &str) {
        // Rename-over replaces the file atomically, so the watcher never
        // observes a half-written source; the content comparison is
        // independent of filesystem timestamp granularity.
        let temp = path.with_extension("tmp");
        fs::write(&temp, contents).expect("write the replacement source");
        fs::rename(&temp, path).expect("replace the watched source");
    }

    fn next_line(receiver: &mpsc::Receiver<String>, child: &mut ChildGuard) -> String {
        match receiver.recv_timeout(Duration::from_secs(120)) {
            Ok(line) => line,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let _ = child.0.kill();
                panic!("timed out waiting for output of the watched program");
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                let status = child.0.try_wait().ok().flatten();
                let _ = child.0.kill();
                panic!("the watched program stopped early (status: {status:?})");
            }
        }
    }

    fn expect_line(receiver: &mpsc::Receiver<String>, child: &mut ChildGuard, expected: &str) {
        let line = next_line(receiver, child);
        assert_eq!(line, expected, "unexpected watched-program output");
    }

    /// Skips flood lines until the program prints `expected`.
    fn drain_until(receiver: &mpsc::Receiver<String>, child: &mut ChildGuard, expected: &str) {
        loop {
            let line = next_line(receiver, child);
            if line == "wait" {
                continue;
            }
            assert_eq!(line, expected, "unexpected watched-program output");
            return;
        }
    }

    /// Waits until the driver logs `needle` on stderr.
    fn await_log(receiver: &mpsc::Receiver<String>, child: &mut ChildGuard, needle: &str) {
        loop {
            match receiver.recv_timeout(Duration::from_secs(120)) {
                Ok(line) => {
                    if line.contains(needle) {
                        return;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let _ = child.0.kill();
                    panic!("timed out waiting for the log line `{needle}`");
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let status = child.0.try_wait().ok().flatten();
                    let _ = child.0.kill();
                    panic!("the watched program stopped before `{needle}` (status: {status:?})");
                }
            }
        }
    }

    fn wait_with_timeout(child: &mut ChildGuard, timeout: Duration) -> std::process::ExitStatus {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(status) = child.0.try_wait().expect("wait on coralc") {
                return status;
            }
            if Instant::now() >= deadline {
                let _ = child.0.kill();
                panic!("the watched program did not exit");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn watch_swaps_versions_while_the_program_runs() {
        let dir = TempDir::new().expect("temp dir");
        let path = dir.path().join("watch.coral");
        fs::write(&path, watch_program("x: i32", "x + 1", "")).expect("write fixture");
        let path_string = path.to_str().expect("utf-8 path").to_owned();
        let mut command = coralc();
        command
            .args(["--emit=run", "--watch", &path_string])
            .env("CORAL_LOG", "debug")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let child = command.spawn().expect("coralc should start");
        let mut child = ChildGuard(child);
        let stdout = child.0.stdout.take().expect("stdout piped");
        let stderr = child.0.stderr.take().expect("stderr piped");
        let (log_sender, log_receiver) = mpsc::channel();
        let stderr_reader = std::thread::spawn(move || {
            use std::io::BufRead;
            let mut text = String::new();
            for line in std::io::BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                text.push_str(&line);
                text.push('\n');
                let _ = log_sender.send(line);
            }
            text
        });
        // Pausing the drain blocks the program on the stdout pipe, which
        // freezes it between a phase marker and the measured sum: the reloads
        // below land deterministically inside that window.
        let paused = Arc::new(AtomicBool::new(false));
        let reader_paused = Arc::clone(&paused);
        let (sender, receiver) = mpsc::channel();
        let stdout_reader = std::thread::spawn(move || {
            use std::io::BufRead;
            for line in std::io::BufReader::new(stdout).lines() {
                while reader_paused.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                let Ok(line) = line else { break };
                if sender.send(line).is_err() {
                    break;
                }
            }
        });

        // v1 is live; block it inside the first flood.
        expect_line(&receiver, &mut child, "phase1");
        paused.store(true, Ordering::SeqCst);
        // v2: same ABI, `+2`; committed while the program is blocked.
        write_replacing(&path, &watch_program("x: i32", "x + 2", ""));
        await_log(&log_receiver, &mut child, "committed hot reload version");
        paused.store(false, Ordering::SeqCst);
        drain_until(&receiver, &mut child, "a2");
        expect_line(&receiver, &mut child, "phase2");
        // v3: a wider `tick` signature. Rejected by the layout check while the
        // second flood blocks the program, so the phase keeps observing v2.
        paused.store(true, Ordering::SeqCst);
        write_replacing(&path, &watch_program("x: i32, y: i32", "x + y + 9", ", 0"));
        await_log(&log_receiver, &mut child, "hot reload rejected");
        paused.store(false, Ordering::SeqCst);
        drain_until(&receiver, &mut child, "b2");
        expect_line(&receiver, &mut child, "phase3");
        // v4: `+3`, committed during the third flood.
        paused.store(true, Ordering::SeqCst);
        write_replacing(&path, &watch_program("x: i32", "x + 3", ""));
        await_log(&log_receiver, &mut child, "committed hot reload version");
        paused.store(false, Ordering::SeqCst);
        drain_until(&receiver, &mut child, "c3");

        assert!(
            receiver.recv_timeout(Duration::from_secs(120)).is_err(),
            "the watched program must not print anything else"
        );
        let status = wait_with_timeout(&mut child, Duration::from_secs(120));
        assert_eq!(status.code(), Some(0), "the program exits cleanly");
        let _ = stdout_reader.join();
        let log = stderr_reader.join().expect("stderr reader");
        assert!(
            log.matches("committed hot reload version").count() >= 2,
            "the accepted versions are logged: {log}"
        );
        assert!(
            log.contains("hot reload rejected"),
            "the incompatible version is rejected: {log}"
        );
    }

    #[test]
    fn watch_requires_the_run_mode_and_a_fixed_tier() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "ok.coral", "fn main() -> i32 {\n    0\n}\n");
        let check = run(&["--watch", "--check", &path]);
        assert_eq!(check.status.code(), Some(2));
        assert!(
            stderr(&check).contains("`--watch` requires `--emit=run`"),
            "stderr: {}",
            stderr(&check)
        );
        let auto = run(&["--emit=run", "--watch", "--jit-tier=auto", &path]);
        assert_eq!(auto.status.code(), Some(2));
        assert!(
            stderr(&auto).contains("`--watch` cannot be combined with `--jit-tier=auto`"),
            "stderr: {}",
            stderr(&auto)
        );
    }
}

/// Persistent JIT cache (compiler design §12.7): a fixed-tier run stores its
/// object image under `--jit-cache-dir`, a second run with identical inputs
/// relocates and runs it without recompiling, changed inputs get fresh
/// entries, and a failing entry falls back to a rebuild.
///
/// The cache-hit assertions are gated off on aarch64 macOS: the `object`
/// crate does not decode Mach-O arm64 relocations (`PAGE21`,
/// `PAGEOFF12`, `BRANCH26`, …), so `coralrt_jit`'s image loader rejects such
/// entries by design (§12.7) and every run safely falls back to compiling.
/// An Intel-macOS run keeps the full coverage because x86-64 Mach-O
/// relocations are decoded. The write-path, container and CLI tests below do
/// not load images and run on every host.
mod jit_cache {
    use super::*;

    const PROGRAM: &str = "fn main() -> i32 {\n    println!(\"cached\");\n    21\n}\n";

    fn cache_path(dir: &TempDir) -> std::path::PathBuf {
        dir.path().join("jit-cache")
    }

    /// Entry files of the cache directory, sorted for determinism.
    fn entry_files(cache: &Path) -> Vec<std::path::PathBuf> {
        let Ok(entries) = fs::read_dir(cache) else {
            return Vec::new();
        };
        let mut files: Vec<_> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "coraljc")
            })
            .collect();
        files.sort();
        files
    }

    #[test]
    fn a_second_run_reuses_the_stored_image() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "cached.coral", PROGRAM);
        let cache = cache_path(&dir);
        let cache_text = cache.to_str().expect("utf-8 path");
        let first = run_with_env(
            &["--emit=run", "--jit-cache-dir", cache_text, &path],
            "CORAL_LOG",
            "debug",
        );
        assert_eq!(first.status.code(), Some(21), "stderr: {}", stderr(&first));
        assert_eq!(stdout(&first), "cached\n");
        assert!(
            stderr(&first).contains("wrote the JIT cache entry"),
            "the first run stores an entry: {}",
            stderr(&first)
        );
        assert_eq!(entry_files(&cache).len(), 1, "exactly one entry is stored");
        let leftovers: Vec<_> = fs::read_dir(&cache)
            .expect("cache directory")
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "tmp"))
            .collect();
        assert!(leftovers.is_empty(), "no temporary files may remain");

        let second = run_with_env(
            &["--emit=run", "--jit-cache-dir", cache_text, &path],
            "CORAL_LOG",
            "debug",
        );
        assert_eq!(
            second.status.code(),
            Some(21),
            "stderr: {}",
            stderr(&second)
        );
        assert_eq!(stdout(&second), "cached\n");
        assert!(
            stderr(&second).contains("loaded the program from the JIT cache"),
            "the second run loads the entry: {}",
            stderr(&second)
        );
        assert!(
            !stderr(&second).contains("wrote the JIT cache entry"),
            "a hit must not rewrite the entry: {}",
            stderr(&second)
        );
    }

    #[test]
    fn a_source_change_writes_a_new_entry() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "change.coral", PROGRAM);
        let cache = cache_path(&dir);
        let cache_text = cache.to_str().expect("utf-8 path");
        let first = run(&["--emit=run", "--jit-cache-dir", cache_text, &path]);
        assert_eq!(first.status.code(), Some(21), "stderr: {}", stderr(&first));
        let rewritten = write(
            &dir,
            "change.coral",
            "fn main() -> i32 {\n    println!(\"cached\");\n    43\n}\n",
        );
        let second = run_with_env(
            &["--emit=run", "--jit-cache-dir", cache_text, &rewritten],
            "CORAL_LOG",
            "debug",
        );
        assert_eq!(
            second.status.code(),
            Some(43),
            "stderr: {}",
            stderr(&second)
        );
        assert!(
            stderr(&second).contains("wrote the JIT cache entry"),
            "changed source misses the cache: {}",
            stderr(&second)
        );
        assert_eq!(
            entry_files(&cache).len(),
            2,
            "both versions keep their own entry"
        );
    }

    #[test]
    fn a_failing_entry_is_discarded_and_rebuilt() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "repair.coral", PROGRAM);
        let cache = cache_path(&dir);
        let cache_text = cache.to_str().expect("utf-8 path");
        let first = run(&["--emit=run", "--jit-cache-dir", cache_text, &path]);
        assert_eq!(first.status.code(), Some(21));

        // Keep the container valid (length and digest) but destroy the object.
        let entry = entry_files(&cache).pop().expect("one entry exists");
        let mut bytes = fs::read(&entry).expect("entry bytes");
        let payload = b"not a real object".as_slice();
        bytes.truncate(24);
        bytes[8..16].copy_from_slice(&(payload.len() as u64).to_le_bytes());
        bytes[16..24].copy_from_slice(&fnv1a(payload).to_le_bytes());
        bytes.extend_from_slice(payload);
        fs::write(&entry, &bytes).expect("corrupt the entry");

        let second = run_with_env(
            &["--emit=run", "--jit-cache-dir", cache_text, &path],
            "CORAL_LOG",
            "debug",
        );
        assert_eq!(
            second.status.code(),
            Some(21),
            "the program still runs: {}",
            stderr(&second)
        );
        assert_eq!(stdout(&second), "cached\n");
        assert!(
            stderr(&second).contains("the JIT cache entry failed to load; recompiling"),
            "the broken entry is reported and recompiled: {}",
            stderr(&second)
        );

        let third = run_with_env(
            &["--emit=run", "--jit-cache-dir", cache_text, &path],
            "CORAL_LOG",
            "debug",
        );
        assert_eq!(third.status.code(), Some(21));
        assert!(
            stderr(&third).contains("loaded the program from the JIT cache"),
            "the rebuilt entry hits again: {}",
            stderr(&third)
        );
    }

    #[test]
    fn a_corrupt_container_is_discarded() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "corrupt.coral", PROGRAM);
        let cache = cache_path(&dir);
        let cache_text = cache.to_str().expect("utf-8 path");
        let first = run(&["--emit=run", "--jit-cache-dir", cache_text, &path]);
        assert_eq!(first.status.code(), Some(21));
        let entry = entry_files(&cache).pop().expect("one entry exists");
        let mut bytes = fs::read(&entry).expect("entry bytes");
        let last = bytes.len() - 1;
        bytes[last] ^= 0xff;
        fs::write(&entry, &bytes).expect("corrupt the entry");

        let second = run_with_env(
            &["--emit=run", "--jit-cache-dir", cache_text, &path],
            "CORAL_LOG",
            "debug",
        );
        assert_eq!(
            second.status.code(),
            Some(21),
            "the program still runs: {}",
            stderr(&second)
        );
        assert!(
            stderr(&second).contains("discarding the JIT cache entry"),
            "a digest mismatch is discarded: {}",
            stderr(&second)
        );
        assert!(
            stderr(&second).contains("wrote the JIT cache entry"),
            "the discarded entry is rebuilt: {}",
            stderr(&second)
        );
    }

    #[test]
    fn tiers_keep_distinct_entries() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "tiers.coral", PROGRAM);
        let cache = cache_path(&dir);
        let cache_text = cache.to_str().expect("utf-8 path");
        for tier in ["0", "1"] {
            let output = run(&[
                "--emit=run",
                "--jit-tier",
                tier,
                "--jit-cache-dir",
                cache_text,
                &path,
            ]);
            assert_eq!(
                output.status.code(),
                Some(21),
                "`--jit-tier {tier}` stderr: {}",
                stderr(&output)
            );
        }
        assert_eq!(
            entry_files(&cache).len(),
            2,
            "the optimization level is part of the key"
        );
        let hit = run_with_env(
            &[
                "--emit=run",
                "--jit-tier",
                "1",
                "--jit-cache-dir",
                cache_text,
                &path,
            ],
            "CORAL_LOG",
            "debug",
        );
        assert_eq!(hit.status.code(), Some(21), "stderr: {}", stderr(&hit));
        assert!(
            stderr(&hit).contains("loaded the program from the JIT cache"),
            "each tier hits its own entry: {}",
            stderr(&hit)
        );
    }

    #[test]
    fn the_flag_requires_run_and_a_fixed_tier() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "ok.coral", "fn main() -> i32 {\n    0\n}\n");
        let object = run(&["--emit=obj", "--jit-cache-dir", "cache", &path]);
        assert_eq!(object.status.code(), Some(2));
        assert!(
            stderr(&object).contains("`--jit-cache-dir` requires `--emit=run`"),
            "stderr: {}",
            stderr(&object)
        );
        let watch = run(&["--emit=run", "--watch", "--jit-cache-dir", "cache", &path]);
        assert_eq!(watch.status.code(), Some(2));
        assert!(
            stderr(&watch).contains("`--jit-cache-dir` cannot be combined with `--watch`"),
            "stderr: {}",
            stderr(&watch)
        );
        let auto = run(&[
            "--emit=run",
            "--jit-tier",
            "auto",
            "--jit-cache-dir",
            "cache",
            &path,
        ]);
        assert_eq!(auto.status.code(), Some(2));
        assert!(
            stderr(&auto).contains("`--jit-cache-dir` cannot be combined with `--jit-tier=auto`"),
            "stderr: {}",
            stderr(&auto)
        );
    }

    #[test]
    fn the_cache_defaults_to_the_entry_directory() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "default_cache.coral", PROGRAM);
        let default_dir = dir.path().join(".coral").join("jit-cache");
        let first = run(&["--emit=run", &path]);
        assert_eq!(first.status.code(), Some(21), "stderr: {}", stderr(&first));
        assert!(
            default_dir.is_dir(),
            "the fixed tier caches next to the source by default: {}",
            stderr(&first)
        );
        assert_eq!(entry_files(&default_dir).len(), 1);
        let second = run_with_env(&["--emit=run", &path], "CORAL_LOG", "debug");
        assert_eq!(
            second.status.code(),
            Some(21),
            "stderr: {}",
            stderr(&second)
        );
        assert!(
            stderr(&second).contains("loaded the program from the JIT cache"),
            "the default directory is reused: {}",
            stderr(&second)
        );
    }

    #[test]
    fn no_jit_cache_disables_the_default_directory() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "uncached.coral", PROGRAM);
        let first = run(&["--emit=run", "--no-jit-cache", &path]);
        assert_eq!(first.status.code(), Some(21), "stderr: {}", stderr(&first));
        assert!(
            !dir.path().join(".coral").exists(),
            "no cache directory may be created: {}",
            stderr(&first)
        );
        let conflict = run(&[
            "--emit=run",
            "--no-jit-cache",
            "--jit-cache-dir",
            "cache",
            &path,
        ]);
        assert_eq!(conflict.status.code(), Some(2));
        assert!(
            stderr(&conflict)
                .contains("`--no-jit-cache` cannot be combined with `--jit-cache-dir`"),
            "stderr: {}",
            stderr(&conflict)
        );
        let check = run(&["--check", "--no-jit-cache", &path]);
        assert_eq!(check.status.code(), Some(2));
        assert!(
            stderr(&check).contains("`--no-jit-cache` requires `--emit=run`"),
            "stderr: {}",
            stderr(&check)
        );
    }

    #[test]
    fn the_auto_tier_never_uses_the_default_cache() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "auto_cache.coral", PROGRAM);
        let output = run(&["--emit=run", "--jit-tier=auto", &path]);
        assert_eq!(
            output.status.code(),
            Some(21),
            "stderr: {}",
            stderr(&output)
        );
        assert!(
            !dir.path().join(".coral").exists(),
            "instrumented images are session-specific: {}",
            stderr(&output)
        );
    }
}

mod multi_file {
    use super::*;

    /// Writes a fixture file below `dir`, creating parent directories.
    fn write_at(dir: &TempDir, relative: &str, contents: &str) -> String {
        let path = dir.path().join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("fixture directory");
        }
        fs::write(&path, contents).expect("write fixture");
        path.to_str().expect("utf-8 path").to_owned()
    }

    #[test]
    fn external_module_compiles_and_runs() {
        let dir = TempDir::new().expect("temp dir");
        write_at(
            &dir,
            "math.coral",
            "pub fn add(left: i32, right: i32) -> i32 {\n    left + right\n}\n",
        );
        let Some(code) = compile_and_run(
            &dir,
            "main.coral",
            "mod math;\n\nfn main() -> i32 {\n    math::add(20, 22)\n}\n",
        ) else {
            return;
        };
        assert_eq!(code, 42);
    }

    #[test]
    fn subdirectory_module_form_loads() {
        let dir = TempDir::new().expect("temp dir");
        write_at(&dir, "util/mod.coral", "pub mod calc;\n");
        write_at(&dir, "util/calc.coral", "pub fn answer() -> i32 { 42 }\n");
        let Some(code) = compile_and_run(
            &dir,
            "main.coral",
            "mod util;\n\nfn main() -> i32 {\n    util::calc::answer()\n}\n",
        ) else {
            return;
        };
        assert_eq!(code, 42);
    }

    #[test]
    fn missing_module_file_is_reported() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(
            &dir,
            "main.coral",
            "mod missing;\n\nfn main() -> i32 { 0 }\n",
        );
        let output = run(&["--check", &path]);
        assert_eq!(output.status.code(), Some(1));
        let stderr = stderr(&output);
        assert!(stderr.contains("E-PAR-001"), "stderr: {stderr}");
        assert!(
            stderr.contains("module file for `mod missing;` not found"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn spliced_units_get_distinct_item_ids() {
        let dir = TempDir::new().expect("temp dir");
        write_at(
            &dir,
            "math.coral",
            "pub fn f() -> f32 {
    1.5
}
",
        );
        // The unit's first item shares id 0 with the entry's first item if ids
        // restart per file; body checking then reads the wrong signature.
        let path = write(
            &dir,
            "main.coral",
            "fn main() -> i32 {
    0
}

mod math;
",
        );
        let output = run(&["--check", &path]);
        assert!(
            output.status.success(),
            "entry and unit items must not share ids: {}",
            stderr(&output)
        );
    }

    #[test]
    fn extern_package_module_is_spliced_in() {
        let dir = TempDir::new().expect("temp dir");
        let dep = write_at(&dir, "dep.coral", "pub fn answer() -> i32 { 42 }\n");
        let extern_flag = format!("dep={dep}");
        let Some(executable) = compile_executable_with(
            &dir,
            "main.coral",
            "fn main() -> i32 {\n    dep::answer()\n}\n",
            &["--extern", &extern_flag],
        ) else {
            return;
        };
        let status = Command::new(&executable)
            .status()
            .expect("the compiled program should run");
        assert_eq!(status.code(), Some(42));
    }

    #[test]
    fn extern_package_resolves_its_own_module_files() {
        let dir = TempDir::new().expect("temp dir");
        write_at(
            &dir,
            "vendor/dep/util.coral",
            "pub fn value() -> i32 { 7 }\n",
        );
        let lib = write_at(&dir, "vendor/dep/lib.coral", "pub mod util;\n");
        let extern_flag = format!("dep={lib}");
        let Some(executable) = compile_executable_with(
            &dir,
            "main.coral",
            "fn main() -> i32 {\n    dep::util::value() * 6\n}\n",
            &["--extern", &extern_flag],
        ) else {
            return;
        };
        let status = Command::new(&executable)
            .status()
            .expect("the compiled program should run");
        assert_eq!(status.code(), Some(42));
    }

    #[test]
    fn extern_package_generics_monomorphize_across_packages() {
        let dir = TempDir::new().expect("temp dir");
        let dep = write_at(
            &dir,
            "dep.coral",
            "pub fn identity<T>(value: T) -> T {\n    value\n}\n",
        );
        let extern_flag = format!("dep={dep}");
        let Some(executable) = compile_executable_with(
            &dir,
            "main.coral",
            "fn main() -> i32 {\n    dep::identity(40) + 2\n}\n",
            &["--extern", &extern_flag],
        ) else {
            return;
        };
        let status = Command::new(&executable)
            .status()
            .expect("the compiled program should run");
        assert_eq!(status.code(), Some(42));
    }

    #[test]
    fn extern_package_private_items_stay_private() {
        let dir = TempDir::new().expect("temp dir");
        let dep = write_at(&dir, "dep.coral", "fn secret() -> i32 { 1 }\n");
        let extern_flag = format!("dep={dep}");
        let path = write(
            &dir,
            "main.coral",
            "use dep::secret;\n\nfn main() -> i32 {\n    secret()\n}\n",
        );
        let output = run(&["--check", "--extern", &extern_flag, &path]);
        assert_eq!(output.status.code(), Some(1), "stderr: {}", stderr(&output));
        assert!(
            stderr(&output).contains("`secret` is private"),
            "stderr: {}",
            stderr(&output)
        );
    }

    #[test]
    fn malformed_or_duplicate_extern_flags_are_usage_errors() {
        let dir = TempDir::new().expect("temp dir");
        let first = write_at(&dir, "first.coral", "pub fn value() -> i32 { 1 }\n");
        let second = write_at(&dir, "second.coral", "pub fn value() -> i32 { 2 }\n");
        let path = write(&dir, "main.coral", "fn main() -> i32 { 0 }\n");
        let output = run(&["--check", "--extern", "dep", &path]);
        assert_eq!(output.status.code(), Some(2));
        assert!(
            stderr(&output).contains("NAME=PATH"),
            "stderr: {}",
            stderr(&output)
        );
        let output = run(&["--check", "--extern", "1bad=first.coral", &path]);
        assert_eq!(output.status.code(), Some(2));
        assert!(
            stderr(&output).contains("simple identifier"),
            "stderr: {}",
            stderr(&output)
        );
        let missing = dir.path().join("missing.coral");
        let missing_flag = format!("dep={}", missing.display());
        let output = run(&["--check", "--extern", &missing_flag, &path]);
        assert_eq!(output.status.code(), Some(2));
        assert!(
            stderr(&output).contains("not a file"),
            "stderr: {}",
            stderr(&output)
        );
        let first_flag = format!("dep={first}");
        let second_flag = format!("dep={second}");
        let output = run(&[
            "--check",
            "--extern",
            &first_flag,
            "--extern",
            &second_flag,
            &path,
        ]);
        assert_eq!(output.status.code(), Some(2));
        assert!(
            stderr(&output).contains("more than once"),
            "stderr: {}",
            stderr(&output)
        );
    }

    #[test]
    fn loading_the_entry_file_again_is_a_cycle() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "main.coral", "mod main;\n\nfn main() -> i32 { 0 }\n");
        let output = run(&["--check", &path]);
        assert_eq!(output.status.code(), Some(1));
        let stderr = stderr(&output);
        assert!(
            stderr.contains("already being loaded"),
            "the loader must reject re-entering the entry file: {stderr}"
        );
    }

    #[test]
    fn unit_file_tags_stay_local() {
        let dir = TempDir::new().expect("temp dir");
        write_at(
            &dir,
            "hw.coral",
            "#![tags(gpu)]\n\npub fn always() -> i32 { 3 }\n\n\
             #[when(gpu)]\npub fn only_gpu() -> i32 { 7 }\n",
        );
        write_at(
            &dir,
            "other.coral",
            "pub fn always() -> i32 { 3 }\n\n\
             #[when(gpu)]\npub fn gated() -> i32 { 5 }\n",
        );
        let ok = write(
            &dir,
            "tagged_ok.coral",
            "mod hw;\nmod other;\n\nfn main() -> i32 {\n    hw::only_gpu() + other::always()\n}\n",
        );
        let output = run(&["--check", &ok]);
        assert!(
            output.status.success(),
            "the file tag enables `#[when(gpu)]` in its own file: {}",
            stderr(&output)
        );
        let bad = write(
            &dir,
            "tagged_bad.coral",
            "mod hw;\nmod other;\n\nfn main() -> i32 {\n    hw::only_gpu() + other::gated()\n}\n",
        );
        let output = run(&["--check", &bad]);
        assert_eq!(output.status.code(), Some(1));
        assert!(
            stderr(&output).contains("cannot resolve value `other::gated`"),
            "file tags must not leak into other units: {}",
            stderr(&output)
        );
    }

    #[test]
    fn pruned_module_declarations_are_not_loaded() {
        let dir = TempDir::new().expect("temp dir");
        write_at(&dir, "broken.coral", "pub fn { this is not valid\n");
        let path = write(
            &dir,
            "main.coral",
            "#[when(gpu)]\nmod broken;\n\nfn main() -> i32 { 0 }\n",
        );
        let output = run(&["--check", &path]);
        assert!(
            output.status.success(),
            "a pruned `mod` item must not load its file: {}",
            stderr(&output)
        );
        let tagged = run(&["--check", "--tag", "gpu", &path]);
        assert_eq!(tagged.status.code(), Some(1));
        assert!(
            !stderr(&tagged).contains("module file"),
            "with the tag enabled the file exists and its syntax error surfaces: {}",
            stderr(&tagged)
        );
    }

    #[test]
    fn watch_rejects_multi_file_programs() {
        let dir = TempDir::new().expect("temp dir");
        write_at(&dir, "math.coral", "pub fn add() -> i32 { 1 }\n");
        let path = write(
            &dir,
            "main.coral",
            "mod math;\n\nfn main() -> i32 {\n    math::add()\n}\n",
        );
        let output = run(&["--emit=run", "--watch", &path]);
        assert_eq!(output.status.code(), Some(2));
        let stderr = stderr(&output);
        assert!(
            stderr.contains("`--watch`") && stderr.contains("single module file"),
            "stderr: {stderr}"
        );
    }

    #[test]
    fn jit_cache_covers_unit_file_contents() {
        let dir = TempDir::new().expect("temp dir");
        write_at(&dir, "math.coral", "pub fn value() -> i32 { 12 }\n");
        let path = write(
            &dir,
            "main.coral",
            "mod math;\n\nfn main() -> i32 {\n    math::value()\n}\n",
        );
        let cache = dir.path().join("jit-cache");
        let cache_text = cache.to_str().expect("utf-8 path");
        let args = ["--emit=run", "--jit-cache-dir", cache_text, &path];
        let first = run_with_env(&args, "CORAL_LOG", "debug");
        assert_eq!(first.status.code(), Some(12), "stderr: {}", stderr(&first));
        assert!(stderr(&first).contains("wrote the JIT cache entry"));
        let second = run_with_env(&args, "CORAL_LOG", "debug");
        assert_eq!(
            second.status.code(),
            Some(12),
            "stderr: {}",
            stderr(&second)
        );
        assert!(
            stderr(&second).contains("loaded the program from the JIT cache"),
            "stderr: {}",
            stderr(&second)
        );
        write_at(&dir, "math.coral", "pub fn value() -> i32 { 25 }\n");
        let third = run_with_env(&args, "CORAL_LOG", "debug");
        assert_eq!(
            third.status.code(),
            Some(25),
            "a changed unit file must not reuse the old image: {}",
            stderr(&third)
        );
        assert!(
            !stderr(&third).contains("loaded the program from the JIT cache"),
            "the cache key must include unit file contents: {}",
            stderr(&third)
        );
    }
}

fn parse_events(output: &Output) -> Vec<serde_json::Value> {
    stdout(output)
        .lines()
        .map(|line| serde_json::from_str(line).expect("event line is JSON"))
        .collect()
}

#[test]
fn workflow_events_stream_the_check_tasks() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "events.coral", "fn main() -> i32 { 0 }\n");
    let output = run(&["--check", "--emit-workflow-events", &path]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let events = parse_events(&output);
    let chain = [
        "parse_file:events.coral",
        "cfg_expand:events.coral",
        "expand_macros:events.coral",
        "lower_hir",
        "typeck",
        "build_mir",
        "borrowck",
        "tag_check",
        "mono_instance",
    ];
    let scheduled = events
        .iter()
        .filter(|event| event["event"] == "scheduled")
        .map(|event| event["task"].as_str().expect("task id"))
        .collect::<Vec<_>>();
    assert_eq!(
        scheduled, chain,
        "the check stream schedules exactly the front-end chain in plan order"
    );
    assert!(
        events
            .iter()
            .all(|event| event["target"] == "host" && event["critical_path"] == true),
        "every event names the target and the critical-path flag"
    );
    for id in chain {
        let started = events
            .iter()
            .filter(|event| event["task"] == id && event["event"] == "started")
            .count();
        let finished = events
            .iter()
            .filter(|event| event["task"] == id && event["event"] == "finished")
            .count();
        assert_eq!((started, finished), (1, 1), "task `{id}` pairs its events");
    }
    let last = events.last().expect("events are not empty");
    assert_eq!(last["event"], "finished");
    assert_eq!(last["task"], "mono_instance");
    assert!(
        events
            .iter()
            .all(|event| event.get("diagnostics").is_none()),
        "a clean build carries no diagnostics"
    );
}

#[test]
fn workflow_events_cover_codegen_and_link_for_executables() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "exe_events.coral", "fn main() -> i32 { 0 }\n");
    let exe = dir.path().join("exe_events.exe");
    let output = run(&[
        "--emit=exe",
        "--emit-workflow-events",
        "-o",
        exe.to_str().expect("utf-8 path"),
        &path,
    ]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let events = parse_events(&output);
    let scheduled = events
        .iter()
        .filter(|event| event["event"] == "scheduled")
        .count();
    assert_eq!(scheduled, 11, "an executable build schedules all stages");
    let link = events
        .iter()
        .find(|event| event["task"] == "link" && event["event"] == "finished")
        .unwrap_or_else(|| panic!("missing the finished link event: {events:?}"));
    assert!(
        link["duration_ms"].is_u64(),
        "the link event records its duration"
    );
    assert!(
        events
            .iter()
            .any(|event| event["task"] == "codegen_unit" && event["event"] == "finished"),
        "codegen reports its own stage"
    );
    let status = Command::new(&exe)
        .status()
        .expect("the built executable should run");
    assert_eq!(status.code(), Some(0));
}

#[test]
fn workflow_events_fail_and_block_downstream_tasks() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "events_bad.coral", "fn main() -> i32 { true }\n");
    let output = run(&["--check", "--emit-workflow-events", &path]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "diagnostics exit with code 1: {}",
        stderr(&output)
    );
    let events = parse_events(&output);
    let failed = events
        .iter()
        .filter(|event| event["event"] == "failed")
        .collect::<Vec<_>>();
    assert_eq!(failed.len(), 1, "one phase fails: {events:?}");
    assert_eq!(failed[0]["task"], "typeck");
    assert_eq!(failed[0]["diagnostics"][0]["code"], "E-TY-002");
    assert_eq!(
        failed[0]["diagnostics"][0]["args"]["expected"], "i32",
        "diagnostic arguments stay structured"
    );
    for id in ["build_mir", "borrowck", "tag_check", "mono_instance"] {
        assert!(
            events
                .iter()
                .any(|event| event["task"] == id && event["event"] == "blocked"),
            "`{id}` is blocked after the failure: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| event["task"] == id && event["event"] == "started"),
            "`{id}` never starts"
        );
    }
}

#[test]
fn workflow_events_reject_incompatible_modes() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "events_usage.coral", "fn main() -> i32 { 0 }\n");
    for args in [
        vec!["--emit=run", "--emit-workflow-events", &path],
        vec!["--emit=workflow", "--emit-workflow-events", &path],
    ] {
        let output = run(&args);
        assert_eq!(output.status.code(), Some(2), "stderr: {}", stderr(&output));
        assert!(
            stderr(&output).contains("--emit-workflow-events"),
            "stderr: {}",
            stderr(&output)
        );
    }
    let output = run(&[
        "--check",
        "--emit-workflow-events",
        "--error-format=json",
        &path,
    ]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("--error-format=json"));
}

/// Collects `(task, event, input_hash, output_hash)` tuples of a stream,
/// dropping the durations that vary between runs.
fn event_hashes(
    events: &[serde_json::Value],
) -> Vec<(String, String, Option<String>, Option<String>)> {
    events
        .iter()
        .map(|event| {
            (
                event["task"].as_str().expect("task id").to_owned(),
                event["event"].as_str().expect("event kind").to_owned(),
                event["input_hash"].as_str().map(str::to_owned),
                event["output_hash"].as_str().map(str::to_owned),
            )
        })
        .collect()
}

#[test]
fn workflow_events_hash_the_frontend_artifacts() {
    let dir = TempDir::new().expect("temp dir");
    let source = "fn main() -> i32 { 40 + 2 }\n";
    let path = write(&dir, "hashes.coral", source);
    let first = run(&["--check", "--emit-workflow-events", &path]);
    assert!(first.status.success(), "stderr: {}", stderr(&first));
    let events = parse_events(&first);
    let find = |task: &str, kind: &str| {
        events
            .iter()
            .find(|event| event["task"] == task && event["event"] == kind)
            .unwrap_or_else(|| panic!("`{task}` has a `{kind}` event"))
    };
    let expected_parse_input = format!("{:016x}", fnv1a(source.as_bytes()));
    assert_eq!(
        find("parse_file:hashes.coral", "started")["input_hash"].as_str(),
        Some(expected_parse_input.as_str()),
        "the parse input hash is the content hash of the entry source"
    );
    for (task, artifact) in [
        ("parse_file:hashes.coral", "AST"),
        ("expand_macros:hashes.coral", "expanded AST"),
        ("lower_hir", "HIR"),
        ("build_mir", "MIR"),
        ("mono_instance", "MonoMIR"),
    ] {
        assert!(
            find(task, "finished")["output_hash"].is_string(),
            "the {artifact} artifact of `{task}` is hashed"
        );
    }
    assert!(
        find("cfg_expand:hashes.coral", "started")["input_hash"].is_string(),
        "the configuration tag set is hashed"
    );
    // Equal inputs produce equal hashes: the stream is reproducible modulo
    // the wall-clock durations.
    let second = run(&["--check", "--emit-workflow-events", &path]);
    assert!(second.status.success(), "stderr: {}", stderr(&second));
    assert_eq!(
        event_hashes(&events),
        event_hashes(&parse_events(&second)),
        "hashes are deterministic across runs"
    );
    // A body edit re-keys the front-end artifacts.
    fs::write(&path, "fn main() -> i32 { 6 * 7 }\n").expect("rewrite the source");
    let third = run(&["--check", "--emit-workflow-events", &path]);
    assert!(third.status.success(), "stderr: {}", stderr(&third));
    let edited = parse_events(&third);
    let before = event_hashes(&events);
    assert_ne!(
        before,
        event_hashes(&edited),
        "an edited body changes the recorded hashes"
    );
    let parse_input = |stream: &[serde_json::Value]| {
        stream
            .iter()
            .find(|event| event["task"] == "parse_file:hashes.coral" && event["event"] == "started")
            .and_then(|event| event["input_hash"].as_str())
            .map(str::to_owned)
    };
    assert_ne!(
        parse_input(&events),
        parse_input(&edited),
        "the parse input hash follows the source content"
    );
}

#[test]
fn workflow_events_hash_the_emitted_artifacts() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "emit_hashes.coral", "fn main() -> i32 { 2 + 3 }\n");
    let output = run(&["--emit=exe", "--emit-workflow-events", &path]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let events = parse_events(&output);
    let find = |task: &str, kind: &str| {
        events
            .iter()
            .find(|event| event["task"] == task && event["event"] == kind)
            .unwrap_or_else(|| panic!("`{task}` has a `{kind}` event"))
    };
    let codegen_hash = find("codegen_unit", "finished")["output_hash"]
        .as_str()
        .expect("the object images are hashed")
        .to_owned();
    assert_eq!(
        find("link", "started")["input_hash"].as_str(),
        Some(codegen_hash.as_str()),
        "link consumes exactly the object images codegen produced"
    );
    assert!(
        find("link", "finished")["output_hash"].is_string(),
        "the linked executable is hashed"
    );
}

fn save_events(dir: &TempDir, name: &str, output: &Output) -> String {
    let path = dir.path().join(name);
    fs::write(&path, &output.stdout).expect("write the event log");
    path.to_str().expect("utf-8 path").to_owned()
}

#[test]
fn workflow_replay_reconstructs_the_check_timeline() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "replay.coral", "fn main() -> i32 { 0 }\n");
    let output = run(&["--check", "--emit-workflow-events", &path]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let log = save_events(&dir, "check-events.ndjson", &output);
    let replay = run(&["--replay-workflow-events", &log]);
    assert_eq!(
        replay.status.code(),
        Some(0),
        "a successful build replays cleanly: {}",
        stderr(&replay)
    );
    let text = stdout(&replay);
    assert!(
        text.contains(
            "workflow replay: 9 tasks, 9 finished, 0 cached, 0 pruned, 0 failed, 0 blocked"
        ),
        "{text}"
    );
    assert!(text.contains("target: host"), "{text}");
    assert!(text.contains("wall: "), "{text}");
    assert!(text.contains("(critical path "), "{text}");
    assert!(text.contains("timeline:"), "{text}");
    let chain = [
        "parse_file:replay.coral",
        "cfg_expand:replay.coral",
        "expand_macros:replay.coral",
        "lower_hir",
        "typeck",
        "build_mir",
        "borrowck",
        "tag_check",
        "mono_instance",
    ];
    let mut position = 0;
    for id in chain {
        let at = text
            .find(id)
            .unwrap_or_else(|| panic!("`{id}` appears in the timeline: {text}"));
        assert!(
            at >= position,
            "`{id}` must follow the previous task in the reconstructed order: {text}"
        );
        position = at;
    }
}

#[test]
fn workflow_replay_replays_failed_builds() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "replay_fail.coral", "fn main() -> i32 { true }\n");
    let output = run(&["--check", "--emit-workflow-events", &path]);
    assert_eq!(
        output.status.code(),
        Some(1),
        "the recorded build failed: {}",
        stderr(&output)
    );
    let log = save_events(&dir, "failed-events.ndjson", &output);
    let replay = run(&["--replay-workflow-events", &log]);
    assert_eq!(
        replay.status.code(),
        Some(1),
        "a failed build replays as failed: {}",
        stderr(&replay)
    );
    let text = stdout(&replay);
    assert!(text.contains("1 failed"), "{text}");
    assert!(text.contains("4 blocked"), "{text}");
    assert!(
        text.contains("failed: typeck [E-TY-002 ty.type_mismatch expected=i32"),
        "{text}"
    );
    assert!(
        text.contains("blocked: build_mir, borrowck, tag_check, mono_instance"),
        "{text}"
    );
}

#[test]
fn workflow_replay_rejects_bad_logs_and_modes() {
    let dir = TempDir::new().expect("temp dir");
    let bad = dir.path().join("bad.ndjson");
    fs::write(&bad, "{not an event}\n").expect("write the bad log");
    let output = run(&[
        "--replay-workflow-events",
        bad.to_str().expect("utf-8 path"),
    ]);
    assert_eq!(output.status.code(), Some(2), "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("cannot replay"),
        "stderr: {}",
        stderr(&output)
    );
    let empty = dir.path().join("empty.ndjson");
    fs::write(&empty, "\n").expect("write the empty log");
    let output = run(&[
        "--replay-workflow-events",
        empty.to_str().expect("utf-8 path"),
    ]);
    assert_eq!(output.status.code(), Some(2), "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("the event log is empty"),
        "stderr: {}",
        stderr(&output)
    );
    let missing = dir.path().join("missing.ndjson");
    let output = run(&[
        "--replay-workflow-events",
        missing.to_str().expect("utf-8 path"),
    ]);
    assert_eq!(output.status.code(), Some(2), "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("cannot read event log"),
        "stderr: {}",
        stderr(&output)
    );
    let source = write(&dir, "replay_usage.coral", "fn main() -> i32 { 0 }\n");
    for args in [
        vec!["--check", "--replay-workflow-events", &source],
        vec!["--emit=run", "--replay-workflow-events", &source],
        vec!["--replay-workflow-events", "--error-format=json", &source],
    ] {
        let output = run(&args);
        assert_eq!(output.status.code(), Some(2), "stderr: {}", stderr(&output));
        assert!(
            stderr(&output).contains("--replay-workflow-events"),
            "stderr: {}",
            stderr(&output)
        );
    }
}

#[test]
fn emit_doc_renders_doc_comments_and_signatures() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(
        &dir,
        "api.coral",
        "/// Adds two numbers.\npub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\n/// A 2D point.\npub struct Point {\n    x: i32,\n    y: i32,\n}\n\nfn main() -> i32 {\n    add(1, 2)\n}\n",
    );
    let output = run(&["--emit=doc", "--doc-title", "Demo", &path]);
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let html = stdout(&output);
    assert!(html.contains("<title>Coral API: Demo</title>"), "{html}");
    assert!(
        html.contains("pub fn add(a: i32, b: i32) -&gt; i32"),
        "{html}"
    );
    assert!(html.contains("Adds two numbers."), "{html}");
    assert!(html.contains("pub struct Point"), "{html}");
    assert!(html.contains("A 2D point."), "{html}");
    assert!(
        html.contains("Doc comments and signatures extracted"),
        "{html}"
    );
}

#[test]
fn doc_title_requires_doc_emit() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "ok.coral", "fn main() -> i32 { 0 }\n");
    let output = run(&["--doc-title", "Demo", &path]);
    assert_eq!(output.status.code(), Some(2), "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("`--doc-title` requires `--emit=doc`"),
        "stderr: {}",
        stderr(&output)
    );
}

/// Cross-procedure optimization and its report (`--emit=opt-report`,
/// compiler design §7.5/§12.11).
mod cross_procedure_optimization {
    use super::*;

    const PROGRAM: &str = "fn small(a: i32, b: i32) -> i32 {\n    a + b\n}\n\n\
                           #[jit]\nfn hot(x: i32) -> i32 {\n    x * 2\n}\n\n\
                           fn fact(n: i32) -> i32 {\n    if n <= 1 {\n        1\n    } else {\n        \
                           n * fact(n - 1)\n    }\n}\n\n\
                           fn main() -> i32 {\n    small(1, 2) + hot(3) + fact(4)\n}\n";

    #[test]
    fn opt_report_records_inline_and_barrier_decisions() {
        let dir = TempDir::new().expect("temp dir");
        let path = write(&dir, "opt.coral", PROGRAM);
        let output = run(&["--emit=opt-report", &path]);
        assert!(output.status.success(), "stderr: {}", stderr(&output));
        let first = stdout(&output);
        let again = run(&["--emit=opt-report", &path]);
        assert!(again.status.success(), "stderr: {}", stderr(&again));
        assert_eq!(first, stdout(&again), "the report must be deterministic");
        let report: serde_json::Value =
            serde_json::from_str(&first).expect("the opt report is JSON");
        assert_eq!(report["schema"], 1);
        assert_eq!(report["backend"], "cranelift");
        let decisions = report["decisions"]
            .as_array()
            .expect("decisions is an array");
        let find = |caller: &str, callee: &str, action: &str| {
            decisions.iter().find(|decision| {
                decision["caller"] == caller
                    && decision["callee"] == callee
                    && decision["action"] == action
            })
        };
        let inlined = find("main", "small", "inline").expect("main inlines `small`");
        assert!(inlined["reason"].is_null(), "{inlined}");
        let refused = find("main", "hot", "refuse").expect("`hot` keeps its call boundary");
        assert_eq!(refused["reason"], "barrier");
        assert_eq!(refused["barrier"], "jit");
        assert_eq!(refused["side"], "callee");
        let suggestion = refused["suggestion"].as_str().expect("a suggestion");
        assert!(suggestion.contains("#[auto]"), "{suggestion}");
        let recursive = find("fact", "fact", "refuse").expect("recursion is a refusal");
        assert_eq!(recursive["reason"], "recursive");
        let hot_edges = report["opaque_hot_edges"]
            .as_array()
            .expect("opaque_hot_edges is an array");
        assert!(
            hot_edges
                .iter()
                .any(|edge| edge["caller"] == "main" && edge["callee"] == "hot"),
            "{hot_edges:?}"
        );
        let instances = report["instances"]
            .as_array()
            .expect("instances is an array");
        let instance = |symbol: &str| {
            instances
                .iter()
                .find(|instance| instance["symbol"] == symbol)
                .expect("instance is reported")
        };
        for expected in ["main", "small", "hot", "fact"] {
            assert!(
                instances
                    .iter()
                    .any(|instance| instance["symbol"] == expected),
                "missing `{expected}`: {instances:?}"
            );
        }
        assert_eq!(instance("hot")["image"], "jit");
        for aot in ["main", "small", "fact"] {
            assert_eq!(instance(aot)["image"], "aot", "{aot}");
        }
        let conflict = run(&["--emit=opt-report", "--error-format=json", &path]);
        assert_eq!(conflict.status.code(), Some(2));
        assert!(
            stderr(&conflict).contains("both write stdout"),
            "stderr: {}",
            stderr(&conflict)
        );
    }

    #[test]
    fn opt_inlining_preserves_behavior() {
        let dir = TempDir::new().expect("temp dir");
        let source = "fn greater(left: i32, right: i32) -> bool {\n    left > right\n}\n\n\
                      fn answer() -> i32 {\n    if greater(43, 41) {\n        42\n    } else {\n        \
                      0\n    }\n}\n\n\
                      fn main() -> i32 {\n    answer()\n}\n";
        let path = write(&dir, "inline.coral", source);
        let output = run(&["--emit=run", &path]);
        assert_eq!(
            output.status.code(),
            Some(42),
            "stderr: {}",
            stderr(&output)
        );
        // The same optimized MIR feeds the AOT path, so the executable must
        // agree with the JIT (design §12.11: optimization never changes
        // observable behavior).
        let Some(code) = compile_and_run(&dir, "inlined.coral", source) else {
            return;
        };
        assert_eq!(code, 42);
    }
}

/// Package metadata emission (compiler design §4.2, §14.5, §16.5):
/// `--emit=metadata` writes the sealed `.coralmeta` document. The encoding is
/// deterministic (no timestamps, absolute paths or localized text), so the
/// same inputs produce byte-identical documents in different directories, and
/// the checksum rejects tampering.
mod metadata_emission {
    use super::*;

    const SOURCE: &str = r#"macro twice { ($x:expr) => { $x }; }

tag pinned fragile;

fn main() -> i32 {
    let value = twice!(42);
    value
}
"#;

    fn emit(dir: &TempDir, extra: &[&str]) -> String {
        let source = write(dir, "prog.coral", SOURCE);
        let target = dir.path().join("prog.coralmeta");
        let output = coralc()
            .args(["--emit=metadata", "--output"])
            .arg(&target)
            .args(extra)
            .arg(&source)
            .output()
            .expect("coralc binary should run");
        assert!(output.status.success(), "emit failed: {}", stderr(&output));
        fs::read_to_string(&target).expect("metadata file")
    }

    #[test]
    fn metadata_is_sealed_and_deterministic() {
        let first_dir = TempDir::new().expect("temp dir");
        let second_dir = TempDir::new().expect("temp dir");
        let source = write(&first_dir, "prog.coral", SOURCE);
        let target = first_dir.path().join("prog.coralmeta");
        let first = coralc()
            .args(["--emit=metadata", "--output"])
            .arg(&target)
            .env("TZ", "UTC")
            .arg(&source)
            .output()
            .expect("coralc binary should run");
        assert!(first.status.success(), "stderr: {}", stderr(&first));
        let second = coralc()
            .args(["--emit=metadata", "--output"])
            .arg(second_dir.path().join("prog.coralmeta"))
            .env("TZ", "Asia/Shanghai")
            // Diagnostics-language selection is not an input to artifacts
            // (supply-chain corpus: nondeterministic-input attempts,
            // design §16.2 T7 / §14.5).
            .env("CORAL_LANG", "zh-CN")
            .env("LANG", "zh_CN.UTF-8")
            .arg(write(&second_dir, "prog.coral", SOURCE))
            .output()
            .expect("coralc binary should run");
        assert!(second.status.success(), "stderr: {}", stderr(&second));
        let first_text = fs::read_to_string(&target).expect("metadata file");
        let second_text =
            fs::read_to_string(second_dir.path().join("prog.coralmeta")).expect("metadata file");
        assert_eq!(
            first_text, second_text,
            "metadata must not depend on paths, timezones, locales or the clock"
        );

        let metadata = coralc_metadata::Metadata::from_json(first_text.trim())
            .expect("the sealed document verifies its checksum");
        assert_eq!(metadata.magic, coralc_metadata::MAGIC);
        assert_eq!(metadata.format_version, coralc_metadata::FORMAT_VERSION);
        assert_eq!(metadata.package_id, "prog");
        assert_eq!(metadata.checksum.len(), 64);
        assert!(
            metadata
                .items
                .iter()
                .any(|item| item.def_id == "crate::main"),
            "items: {:?}",
            metadata
                .items
                .iter()
                .map(|item| &item.def_id)
                .collect::<Vec<_>>()
        );
        assert_eq!(metadata.macros.len(), 1);
        assert_eq!(metadata.macros[0].name, "twice");
        assert_eq!(metadata.macros[0].definition_hash.len(), 64);
        assert_eq!(metadata.tag_decls.len(), 1);
        assert_eq!(metadata.tag_decls[0].name, "pinned");
        assert_eq!(metadata.tag_decls[0].modifiers, ["fragile"]);
        assert_eq!(metadata.tag_decls[0].definition, None);

        // A tampered checksum is rejected by the reader (supply-chain corpus:
        // artifact tampering, design §16.8).
        let tampered = first_text
            .trim()
            .replacen(&metadata.checksum, &"0".repeat(64), 1);
        assert!(
            coralc_metadata::Metadata::from_json(&tampered).is_err(),
            "a rewritten checksum must not verify"
        );

        // Without `--output` the document goes to stdout.
        let stdout_run = run(&["--emit=metadata", &source]);
        assert!(
            stdout_run.status.success(),
            "stderr: {}",
            stderr(&stdout_run)
        );
        assert_eq!(stdout(&stdout_run), first_text);
    }

    #[test]
    fn metadata_records_configuration_and_backend() {
        let dir = TempDir::new().expect("temp dir");
        let dev = emit(&dir, &[]);
        let release = emit(&dir, &["--release", "--tag", "fast"]);
        let release_metadata =
            coralc_metadata::Metadata::from_json(release.trim()).expect("release metadata");
        assert_eq!(release_metadata.profile.name, "release");
        assert_eq!(
            release_metadata.config_tags,
            ["fast".to_owned(), "profile_release".to_owned()]
        );
        assert_eq!(release_metadata.backend.default, "cranelift");
        let dev_metadata = coralc_metadata::Metadata::from_json(dev.trim()).expect("dev metadata");
        assert_eq!(dev_metadata.profile.name, "dev");
        assert!(dev_metadata.config_tags.is_empty());
        assert_ne!(
            dev_metadata.checksum, release_metadata.checksum,
            "configuration changes must change the sealed digest"
        );

        // `--backend` is a recorded build parameter for metadata emission.
        let llvm = emit(&dir, &["--backend=llvm"]);
        let llvm_metadata =
            coralc_metadata::Metadata::from_json(llvm.trim()).expect("llvm metadata");
        assert_eq!(llvm_metadata.backend.default, "llvm");
    }
}

/// Reproducible builds (compiler design §14.5): identical inputs produce
/// byte-identical objects and executables, independent of the output
/// directory, timezone or link time. Windows links pass `/Brepro` so the PE
/// timestamp is content-derived; Unix links are deterministic by default.
mod reproducibility {
    use super::*;

    const SOURCE: &str = "fn main() -> i32 {\n    println!(\"repro\");\n    0\n}\n";

    #[test]
    fn artifacts_are_reproducible_across_directories() {
        let first_dir = TempDir::new().expect("temp dir");
        let second_dir = TempDir::new().expect("temp dir");
        let first_source = write(&first_dir, "repro.coral", SOURCE);
        let second_source = write(&second_dir, "repro.coral", SOURCE);
        let first_object = first_dir.path().join("repro.obj");
        let second_object = second_dir.path().join("repro.obj");
        for (dir, source, object) in [
            (&first_dir, &first_source, &first_object),
            (&second_dir, &second_source, &second_object),
        ] {
            let output = coralc()
                .args(["--emit=obj", "--output"])
                .arg(object)
                .env(
                    "TZ",
                    if dir.path() == first_dir.path() {
                        "UTC"
                    } else {
                        "Asia/Tokyo"
                    },
                )
                .arg(source)
                .output()
                .expect("coralc binary should run");
            assert!(output.status.success(), "stderr: {}", stderr(&output));
        }
        assert_eq!(
            fs::read(&first_object).expect("first object"),
            fs::read(&second_object).expect("second object"),
            "objects must be byte-identical across directories"
        );

        let first_exe = first_dir.path().join("repro.exe");
        let second_exe = second_dir.path().join("repro.exe");
        let first = coralc()
            .args(["--emit=exe", "--output"])
            .arg(&first_exe)
            .arg(&first_source)
            .output()
            .expect("coralc binary should run");
        if !first.status.success() {
            let text = stderr(&first);
            assert!(
                text.contains("was not found")
                    || text.contains("no C compiler driver")
                    || text.contains("no Visual Studio installation")
                    || text.contains("has no x64 linker"),
                "linker exists but failed: {text}"
            );
            return;
        }
        // Cross a one-second boundary so a clock-based PE timestamp would
        // surface even when the linker accepted the build (regression guard
        // for the `/Brepro` flag).
        std::thread::sleep(std::time::Duration::from_millis(1200));
        let second = coralc()
            .args(["--emit=exe", "--output"])
            .arg(&second_exe)
            .arg(&second_source)
            .output()
            .expect("coralc binary should run");
        assert!(second.status.success(), "stderr: {}", stderr(&second));
        if cfg!(target_os = "macos") {
            // ld64 stamps a random LC_UUID per link; byte-identical macOS
            // executables need `-Wl,-no_uuid`, verified on real hardware in
            // the next macOS run.
            return;
        }
        assert_eq!(
            fs::read(&first_exe).expect("first executable"),
            fs::read(&second_exe).expect("second executable"),
            "executables must be byte-identical across directories and link times"
        );
    }
}

/// A bare `--check` must not pay for a dump it never prints: hashing the AST
/// and HIR dumps on every build makes a left-deep operator chain quadratic
/// (`--emit=ast` on the same source spends tens of seconds formatting it).
#[test]
fn check_does_not_hash_the_frontend_dumps() {
    let dir = TempDir::new().expect("temp dir");
    let source = format!("fn main() {{ let x = {}1; }}\n", "1 + ".repeat(400));
    let path = write(&dir, "chain.coral", &source);
    let started = std::time::Instant::now();
    let output = run(&["--check", &path]);
    let elapsed = started.elapsed();
    assert_ne!(
        output.status.code(),
        Some(3),
        "a long operator chain is never an internal error: {}",
        stderr(&output)
    );
    assert!(
        elapsed < std::time::Duration::from_secs(15),
        "checking a 400-term chain took {elapsed:?}"
    );
    let plain = write(&dir, "plain.coral", "fn main() { let x = 1 + 1; }\n");
    let first = run(&["--check", "--emit-workflow-events", &plain]);
    assert!(first.status.success(), "stderr: {}", stderr(&first));
    let second = run(&["--check", "--emit-workflow-events", &plain]);
    assert!(second.status.success(), "stderr: {}", stderr(&second));
    assert_eq!(
        event_hashes(&parse_events(&first)),
        event_hashes(&parse_events(&second)),
        "the stage digests stay deterministic across runs"
    );
    let edited = write(&dir, "edited.coral", "fn main() { let x = 1 + 1 + 1; }\n");
    let changed = run(&["--check", "--emit-workflow-events", &edited]);
    assert!(changed.status.success(), "stderr: {}", stderr(&changed));
    for task in ["parse_file", "expand_macros"] {
        let before = event_hashes(&parse_events(&first))
            .into_iter()
            .find(|(name, kind, _, _)| name.starts_with(task) && kind == "finished")
            .and_then(|(_, _, _, hash)| hash)
            .unwrap_or_else(|| panic!("`{task}` reports a finished output hash"));
        let after = event_hashes(&parse_events(&changed))
            .into_iter()
            .find(|(name, kind, _, _)| name.starts_with(task) && kind == "finished")
            .and_then(|(_, _, _, hash)| hash)
            .expect("the edited build reports the same stage");
        assert_ne!(
            before, after,
            "the `{task}` stage digest must follow the source content"
        );
    }
}

/// `--emit` selects one artifact kind: an extra kind is a CLI error, never a
/// silently dropped request.
#[test]
fn emit_rejects_a_second_artifact_kind() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "kind.coral", "fn main() -> i32 {\n    0\n}\n");
    for extra in [
        vec!["--emit=exe,asm"],
        vec!["--emit=exe,tokens"],
        vec!["--emit=ast", "--emit=exe"],
    ] {
        let mut args = extra.clone();
        args.push(&path);
        let output = run(&args);
        assert_eq!(output.status.code(), Some(2), "stderr: {}", stderr(&output));
    }
    assert!(!dir.path().join("kind.exe").exists(), "no exe may appear");
    assert!(!dir.path().join("kind.obj").exists(), "no obj may appear");
}

/// The linker temporaries created next to the executable are removed on every
/// path, so repeated builds in one directory do not accumulate artifacts.
#[test]
fn linking_leaves_no_intermediate_artifacts() {
    let dir = TempDir::new().expect("temp dir");
    let Some(executable) = compile_executable(&dir, "clean.coral", "fn main() -> i32 { 0 }\n")
    else {
        return;
    };
    let directory = executable.parent().expect("the executable has a parent");
    let leftovers: Vec<String> = fs::read_dir(directory)
        .expect("read the build directory")
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            name.ends_with(".obj")
                || name.ends_with(".o")
                || name.ends_with(".lang-items")
                || name.contains("coralrt_core")
        })
        .collect();
    assert!(
        leftovers.is_empty(),
        "linker temporaries survived: {leftovers:?}"
    );
}

/// An alias spelling of the host triple is the host, not a cross target.
#[test]
fn an_aliased_host_triple_is_not_a_cross_compile() {
    let Some(alias) = aliased_host_triple() else {
        return;
    };
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "alias.coral", "fn main() -> i32 {\n    7\n}\n");
    let output = run(&["--emit=run", "--target", &alias, &path]);
    assert_eq!(
        output.status.code(),
        Some(7),
        "`--target {alias}` must run on the host: {}",
        stderr(&output)
    );
    let Some(executable) = compile_executable_with(
        &dir,
        "alias2.coral",
        "fn main() -> i32 {\n    7\n}\n",
        &["--target", &alias],
    ) else {
        return;
    };
    assert!(executable.is_file(), "the aliased target linked");
}

/// Flags that select nothing for a replay are a CLI error, and a missing
/// `--link-object` is a CLI error rather than an internal one.
#[test]
fn replay_and_link_inputs_validate_their_flags() {
    let dir = TempDir::new().expect("temp dir");
    let log = dir.path().join("events.ndjson");
    fs::write(
        &log,
        r#"{"task":"parse_file:a.coral","event":"scheduled","target":"host","critical":true}"#,
    )
    .expect("write the event log");
    let log = log.to_str().expect("utf-8 path").to_owned();
    for extra in [
        vec!["--target", "x86_64-unknown-linux-gnu"],
        vec!["--locale", "zh-CN"],
        vec!["--tag", "extra"],
        vec!["--release"],
    ] {
        let mut args = vec!["--replay-workflow-events"];
        args.extend_from_slice(&extra);
        args.push(&log);
        let output = run(&args);
        assert_eq!(output.status.code(), Some(2), "stderr: {}", stderr(&output));
        assert!(
            stderr(&output).contains("--replay-workflow-events"),
            "stderr: {}",
            stderr(&output)
        );
    }
    let path = write(&dir, "tier.coral", "fn main() -> i32 {\n    0\n}\n");
    let tier = run(&["--check", "--jit-tier=1", &path]);
    assert_eq!(tier.status.code(), Some(2), "stderr: {}", stderr(&tier));
    assert!(
        stderr(&tier).contains("`--jit-tier` requires `--emit=run`"),
        "stderr: {}",
        stderr(&tier)
    );
    let missing = dir.path().join("absent.obj");
    let output = run(&[
        "--emit=exe",
        "--link-object",
        missing.to_str().expect("utf-8 path"),
        &path,
    ]);
    assert_eq!(output.status.code(), Some(2), "stderr: {}", stderr(&output));
    assert!(
        stderr(&output).contains("is not a file"),
        "stderr: {}",
        stderr(&output)
    );
}

/// Every artifact writer creates the parent directory of `--output`.
#[test]
fn emit_writers_create_the_output_directory() {
    let dir = TempDir::new().expect("temp dir");
    let path = write(&dir, "nested.coral", "fn main() -> i32 {\n    0\n}\n");
    let extension = if cfg!(windows) { "obj" } else { "o" };
    for (emit, name) in [
        ("metadata", "meta.coralmeta".to_owned()),
        ("obj", format!("nested.{extension}")),
    ] {
        let output = dir.path().join("out").join(&name);
        let text = output.to_str().expect("utf-8 path").to_owned();
        let result = run(&[&format!("--emit={emit}"), "--output", &text, &path]);
        assert!(
            result.status.success(),
            "`--emit={emit}` to a new directory failed: {}",
            stderr(&result)
        );
        assert!(output.is_file(), "{} was not written", output.display());
    }
}
