//! `coral doctor`: checks the toolchain, host target and locale packs
//! (design §14.3 `coral doctor` row, §15.2 locale-completeness reporting).
//!
//! The report is deterministic text on stdout; exit code 0 means every check
//! passed and 1 means at least one did not. Doctor never needs a `Coral.toml`.

use std::env;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Result, bail};
use coralc_diag::locale::Localizer;

use crate::pipeline;

const EXIT_SUCCESS: u8 = 0;
const EXIT_PROBLEMS: u8 = 1;

/// Runs every check, prints the report and returns the exit code.
///
/// # Errors
///
/// Propagates I/O errors from writing the report.
pub(crate) fn run() -> Result<u8> {
    let mut problems = 0_usize;

    println!("coral doctor");
    println!("toolchain:");
    println!("  coral {}", env!("CARGO_PKG_VERSION"));
    match coralc_version() {
        Ok((path, version)) => println!("  coralc: {} ({version})", path.display()),
        Err(error) => {
            problems += 1;
            println!("  coralc: FAILED — {error}");
        }
    }
    println!("host: {}", target_lexicon::HOST);
    println!("locales:");
    match Localizer::builtin() {
        Ok(localizer) => {
            let catalog_size = localizer.catalog().ids().count();
            for locale in localizer.locales() {
                let missing = localizer.missing_messages(locale);
                if missing.is_empty() {
                    println!("  {locale}: {catalog_size} messages, 0 missing");
                } else {
                    problems += 1;
                    println!(
                        "  {locale}: {catalog_size} messages, {} missing ({})",
                        missing.len(),
                        missing.join(", ")
                    );
                }
            }
        }
        Err(error) => {
            problems += 1;
            println!("  FAILED — {error}");
        }
    }
    if problems == 0 {
        println!("doctor: all checks passed");
        Ok(EXIT_SUCCESS)
    } else {
        println!("doctor: {problems} check(s) failed");
        Ok(EXIT_PROBLEMS)
    }
}

/// Probes `coralc --version` through the same discovery as builds.
fn coralc_version() -> Result<(PathBuf, String)> {
    let path = pipeline::coralc_command();
    let output = Command::new(&path)
        .arg("--version")
        .output()
        .map_err(|error| anyhow::anyhow!("`{}` did not run: {error}", path.display()))?;
    if !output.status.success() {
        bail!(
            "`{} --version` exited with {}",
            path.display(),
            output.status
        );
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let version = stdout
        .lines()
        .next()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .unwrap_or("unknown version")
        .to_owned();
    Ok((path, version))
}
