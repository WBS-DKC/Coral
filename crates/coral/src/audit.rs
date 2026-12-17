//! `coral audit`: read-only supply-chain report (compiler design §16.5).
//!
//! The report aggregates what v1 can observe without building: the resolved
//! dependency graph and its `Coral.lock` pin status, the macro inventory,
//! tag declarations and the metadata checksum recovered from the sealed
//! `.coralmeta` document. v1 macros are purely declarative with no host
//! capabilities, so capabilities are reported as none (design §16.3–16.4).
//! The audit never writes `Coral.lock`; drift or invalid metadata exits
//! non-zero.

use std::io::Write as _;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result};
use coralc_metadata::Metadata;

use crate::deps::{self, LockStatus};
use crate::manifest::{Backend, Manifest, Overrides};
use crate::pipeline;

/// Outcome of the metadata probe.
enum Probe {
    /// The document parsed and its checksum verified.
    Valid(Box<Metadata>),
    /// Emission failed (diagnostics forwarded) or the document did not
    /// validate; the string explains why.
    Invalid(String),
}

/// Runs the audit and prints the report; returns the process exit code.
pub(crate) fn run(
    manifest_path: &Path,
    profile: &str,
    target: Option<&str>,
    tags: &[String],
) -> Result<u8> {
    let source = Manifest::load(manifest_path)?;
    let root = source.root();
    let overrides = Overrides {
        profile,
        target,
        backend: None,
        aot_only: false,
        output: None,
        tags,
        locked: false,
        offline: false,
    };
    let resolved = source.resolve(&overrides)?;
    let packages = deps::plan(&root, &source.manifest, resolved.offline)?;
    let lock = deps::lock_status(&root, &packages);
    let probe = probe_metadata(&resolved, &packages)?;

    let mut report = String::new();
    report.push_str("coral audit\n");
    report.push_str(&format!(
        "package: {}\n",
        source.manifest.package.name.trim()
    ));
    report.push_str(&format!("manifest: {}\n", resolved.manifest.display()));
    report.push_str(&format!("profile: {profile}\n"));
    report.push_str(&format!("tags: {}\n", tags_line(&resolved.tags)));
    match &lock {
        LockStatus::UpToDate => report.push_str("lock: up-to-date\n"),
        LockStatus::Missing => report.push_str("lock: missing (run `coral build` to create it)\n"),
        LockStatus::Drifted(drift) => {
            report.push_str("lock: out of date\n");
            for line in drift {
                report.push_str(&format!("  - {line}\n"));
            }
        }
    }
    report.push_str(&format!("dependencies ({}):\n", packages.len()));
    if packages.is_empty() {
        report.push_str("  (none)\n");
    }
    for package in &packages {
        report.push_str(&format!(
            "  {} {} {} {}\n",
            package.name,
            package.version.as_deref().unwrap_or("-"),
            package.source,
            package.checksum
        ));
    }
    if let Probe::Valid(metadata) = &probe {
        report.push_str(&format!(
            "config tags: {}\n",
            if metadata.config_tags.is_empty() {
                "(none)".to_owned()
            } else {
                metadata.config_tags.join(", ")
            }
        ));
        let mut macros: Vec<_> = metadata.macros.iter().collect();
        macros.sort_by(|left, right| {
            left.path
                .cmp(&right.path)
                .then_with(|| left.name.cmp(&right.name))
        });
        report.push_str(&format!("macros ({}):\n", macros.len()));
        if macros.is_empty() {
            report.push_str("  (none)\n");
        }
        for entry in macros {
            let mut path = entry.path.clone();
            if path.last().map(String::as_str) != Some(entry.name.as_str()) {
                path.push(entry.name.clone());
            }
            report.push_str(&format!(
                "  {} kind={} arms={} sha256={}\n",
                path.join("::"),
                entry.kind,
                entry.arms,
                entry.definition_hash
            ));
        }
        let mut tags: Vec<_> = metadata.tag_decls.iter().collect();
        tags.sort_by(|left, right| left.name.cmp(&right.name));
        report.push_str(&format!("tag declarations ({}):\n", tags.len()));
        if tags.is_empty() {
            report.push_str("  (none)\n");
        }
        for entry in tags {
            let modifiers = if entry.modifiers.is_empty() {
                "-".to_owned()
            } else {
                entry.modifiers.join(",")
            };
            let definition = entry.definition.as_deref().unwrap_or("(atomic)");
            report.push_str(&format!(
                "  {} modifiers={modifiers} definition={definition} builtin={}\n",
                entry.name, entry.builtin
            ));
        }
    }
    report.push_str(
        "capabilities: none (v1 macros are declarative; host effects are not reachable, \
         design §16.3/§16.4)\n",
    );
    match &probe {
        Probe::Valid(metadata) => {
            report.push_str(&format!(
                "metadata: valid (format {} package {} {} checksum {})\n",
                metadata.format_version,
                metadata.package_id,
                metadata.package_version,
                metadata.checksum
            ));
        }
        Probe::Invalid(reason) => report.push_str(&format!("metadata: invalid: {reason}\n")),
    }
    print!("{report}");

    let lock_ok = lock == LockStatus::UpToDate;
    let metadata_ok = matches!(probe, Probe::Valid(_));
    if lock_ok && metadata_ok {
        println!("audit: OK (lock up to date, metadata valid)");
        Ok(0)
    } else {
        println!(
            "audit: FAILED ({}; {})",
            if lock_ok {
                "lock up to date"
            } else {
                "lock stale"
            },
            if metadata_ok {
                "metadata valid"
            } else {
                "metadata invalid or unavailable"
            }
        );
        Ok(1)
    }
}

fn tags_line(tags: &[String]) -> String {
    if tags.is_empty() {
        "(none)".to_owned()
    } else {
        tags.join(", ")
    }
}

/// Emits `.coralmeta` for the resolved program and validates it.
fn probe_metadata(
    resolved: &crate::manifest::Resolved,
    packages: &[deps::DepPackage],
) -> Result<Probe> {
    let coralc = pipeline::coralc_command();
    let mut command = Command::new(&coralc);
    command.arg(&resolved.entry).arg("--emit=metadata");
    match resolved.backend {
        // `--backend-map` needs `--backend=mixed`, and `mixed` needs `--emit=exe`,
        // so a metadata probe cannot carry the map; the module names alone decide
        // metadata, only the availability of `llvm` does not.
        Backend::Mixed => {
            let required = if resolved
                .backend_map
                .values()
                .any(|backend| backend == "llvm")
            {
                "llvm"
            } else {
                "cranelift"
            };
            command.arg("--backend").arg(required);
        }
        backend => {
            command.arg("--backend").arg(backend.as_str());
        }
    }
    if resolved.release {
        command.arg("--release");
    }
    if let Some(target) = &resolved.target {
        command.arg("--target").arg(target);
    }
    for tag in &resolved.tags {
        command.arg("--tag").arg(tag);
    }
    for package in packages {
        command
            .arg("--extern")
            .arg(format!("{}={}", package.module, package.lib.display()));
    }
    let output = command.output().with_context(|| {
        format!(
            "failed to spawn `{}`; build it with `cargo build -p coralc_driver` or set `CORALC`",
            coralc.display()
        )
    })?;
    if !output.status.success() {
        std::io::stderr()
            .write_all(&output.stderr)
            .context("forwarding compiler diagnostics")?;
        return Ok(Probe::Invalid(
            "compilation failed before metadata emission".to_owned(),
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(match Metadata::from_json(&text) {
        Ok(metadata) => Probe::Valid(Box::new(metadata)),
        Err(error) => Probe::Invalid(error.to_string()),
    })
}
