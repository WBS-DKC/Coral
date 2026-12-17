//! The W^X contract of the public mapping types (compiler design §12.7).
//!
//! These tests used to run the post-seal write in a child process because the
//! parent would take a SIGSEGV. The transition now closes the handle: sealing
//! needs `&mut self`, which the borrow checker enforces, and every later
//! `write` reports `false` without touching the mapping, so the rejection is
//! observable in-process and without `unsafe`.

use coralrt_jit::mem::page_size_bytes;
use coralrt_jit::{ExeMapping, ExePage};

#[test]
fn a_sealed_mapping_reports_rejection_instead_of_faulting() {
    let page = page_size_bytes().expect("page size");
    let mut mapping = ExeMapping::new(2 * page).expect("mapping");
    let code = [0xB8u8, 1, 0, 0, 0, 0xC3];
    assert!(mapping.write(0, &code), "a fresh mapping accepts code");
    assert!(!mapping.is_sealed(), "an open mapping still accepts writes");
    mapping.seal(page).expect("seal succeeds");

    // The dangerous sequence from the audit: publish, then write again.
    assert!(
        !mapping.write(0, &[0x90; 6]),
        "a sealed mapping rejects the write"
    );
    assert!(
        !mapping.write(page, &[0x90]),
        "the read-only half rejects the write"
    );
    assert!(mapping.is_sealed(), "the seal is recorded");
    assert_eq!(mapping.len() % page, 0, "the mapping stays page aligned");
}

#[test]
fn an_executable_page_reports_rejection_instead_of_faulting() {
    let mut page = ExePage::new().expect("page maps");
    assert!(page.write(0, &[0x90]), "a fresh page accepts writes");
    assert!(!page.is_executable(), "a fresh page is still writable");
    page.make_executable().expect("protect succeeds");
    assert!(
        !page.write(0, &[0xC3]),
        "an executable page rejects the write"
    );
    assert!(page.is_executable(), "the transition is recorded");
}

#[test]
fn unrepresentable_mapping_sizes_are_rejected() {
    // Pre-fix, the page rounding wrapped and mapped page 0 at a bogus offset.
    let error = ExeMapping::new(usize::MAX).expect_err("no such mapping exists");
    assert!(
        matches!(error, coralrt_jit::MemoryError::TooLarge(len) if len == usize::MAX),
        "unexpected report: {error}"
    );
}
