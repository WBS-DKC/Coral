//! Stable-entry trampolines (compiler design §12.5).
//!
//! A [`Trampoline`] owns one executable page whose code loads the current
//! target pointer from a heap slot and tail-jumps to it, forwarding all
//! registers untouched so any internal ABI signature passes through. The
//! entry address never changes, which is what `fn` pointers and vtables
//! handed to other modules need: hot reload swaps the slot and every existing
//! caller keeps working (§12.6). Swaps are atomic stores into plain memory,
//! so executable pages are written once, before the W^X transition.
//!
//! Supported architectures: x86-64 and AArch64. Other targets report
//! [`TrampolineError::UnsupportedArchitecture`] instead of guessing.
//!
//! AArch64 note: this stub is written once, before the W^X transition, and
//! [`crate::mem`] ends that transition with an instruction-cache barrier
//! (`sys_icache_invalidate`/`__clear_cache`, `FlushInstructionCache` on
//! Windows), so the page is fetchable as soon as it is published. Invalidating
//! pages patched *after* first execution stays a D8 follow-up for the
//! self-modifying tiers; no path in this crate does it today. x86-64 needs no
//! barrier (the instruction cache snoops stores).

use std::sync::atomic::{AtomicU64, Ordering};

use crate::mem::{ExePage, MemoryError};

/// Maximum byte length of the generated stub.
const STUB_CAPACITY: usize = 24;
/// Length of the x86-64 stub: `movabs rax, imm64; mov rax, [rax]; jmp rax`.
#[cfg(target_arch = "x86_64")]
const X86_64_STUB_LEN: usize = 15;
/// Length of the AArch64 stub: `ldr x16, #8; b +12; .quad; ldr x16, [x16]; br x16`.
#[cfg(target_arch = "aarch64")]
const AARCH64_STUB_LEN: usize = 24;

/// Failure to build or use a trampoline.
#[derive(Debug, thiserror::Error)]
pub enum TrampolineError {
    /// Executable memory could not be mapped or protected.
    #[error(transparent)]
    Memory(#[from] MemoryError),
    /// The host architecture has no trampoline encoding here.
    #[error("no trampoline encoding for this architecture")]
    UnsupportedArchitecture,
}

/// A stable executable entry that jumps to a swappable target.
///
/// `target` may be changed at any time from any thread; callers that entered
/// through [`Trampoline::entry`] either observe the old or the new target,
/// both of which stay valid until the owner drops them (the hot-reload
/// controller keeps superseded code alive until active calls drain, §12.6).
#[derive(Debug)]
pub struct Trampoline {
    page: ExePage,
    slot: Box<AtomicU64>,
    entry: usize,
}

impl Trampoline {
    /// Builds a trampoline whose first target is `target`.
    ///
    /// # Errors
    ///
    /// Returns [`TrampolineError::Memory`] when executable memory is
    /// unavailable and [`TrampolineError::UnsupportedArchitecture`] on hosts
    /// without a stub encoding.
    pub fn new(target: usize) -> Result<Self, TrampolineError> {
        let slot = Box::new(AtomicU64::new(target as u64));
        let slot_address = (&raw const *slot) as usize;
        let mut page = ExePage::new()?;
        let stub = encode_stub(slot_address)?;
        debug_assert!(stub.len() <= STUB_CAPACITY);
        if !page.write(0, &stub) {
            // Cannot happen: the stub is smaller than any page size.
            return Err(TrampolineError::Memory(MemoryError::Map(
                std::io::Error::other("stub exceeds the executable page"),
            )));
        }
        page.make_executable()?;
        let entry = page.as_ptr() as usize;
        Ok(Self { page, slot, entry })
    }

    /// Stable entry address of the trampoline.
    #[must_use]
    pub fn entry(&self) -> usize {
        self.entry
    }

    /// Current jump target.
    #[must_use]
    pub fn target(&self) -> usize {
        self.slot.load(Ordering::Acquire) as usize
    }

    /// Points the trampoline at `target`.
    ///
    /// The store is a release operation paired with the acquire load in
    /// [`Trampoline::target`]; the stub itself reads the slot without a fence,
    /// which is the standard trampoline contract: the code behind `target` is
    /// fully initialized before the swap.
    pub fn swap(&self, target: usize) {
        self.slot.store(target as u64, Ordering::Release);
    }

    /// Whether the executable page still owns at least one full page.
    ///
    /// Kept for tests that assert the mapping contract without unsafety.
    #[must_use]
    pub fn page_len(&self) -> usize {
        self.page.len()
    }
}

fn encode_stub(slot_address: usize) -> Result<Vec<u8>, TrampolineError> {
    #[cfg(target_arch = "x86_64")]
    {
        let mut stub = Vec::with_capacity(X86_64_STUB_LEN);
        // 48 B8 imm64: movabs rax, slot_address
        stub.push(0x48);
        stub.push(0xB8);
        stub.extend_from_slice(&(slot_address as u64).to_le_bytes());
        // 48 8B 00: mov rax, [rax]
        stub.extend_from_slice(&[0x48, 0x8B, 0x00]);
        // FF E0: jmp rax
        stub.extend_from_slice(&[0xFF, 0xE0]);
        debug_assert_eq!(stub.len(), X86_64_STUB_LEN);
        Ok(stub)
    }
    #[cfg(target_arch = "aarch64")]
    {
        let mut stub = Vec::with_capacity(AARCH64_STUB_LEN);
        // ldr x16, #8: load the literal right after the branch.
        stub.extend_from_slice(&0x5800_0050_u32.to_le_bytes());
        // b +12: jump over the 8-byte literal to the load below.
        stub.extend_from_slice(&0x1400_0003_u32.to_le_bytes());
        stub.extend_from_slice(&(slot_address as u64).to_le_bytes());
        // ldr x16, [x16]; br x16.
        stub.extend_from_slice(&0xF940_0210_u32.to_le_bytes());
        stub.extend_from_slice(&0xD61F_0200_u32.to_le_bytes());
        debug_assert_eq!(stub.len(), AARCH64_STUB_LEN);
        Ok(stub)
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let _ = slot_address;
        Err(TrampolineError::UnsupportedArchitecture)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    extern "C" fn answer_one() -> i32 {
        1
    }

    extern "C" fn answer_two() -> i32 {
        2
    }

    fn call(entry: usize) -> i32 {
        // SAFETY: every trampoline in this test targets an `extern "C" fn()
        // -> i32`; the stub forwards registers untouched.
        let function: extern "C" fn() -> i32 = unsafe { std::mem::transmute(entry) };
        function()
    }

    #[test]
    fn trampoline_forwards_and_swaps() {
        let one = answer_one as *const () as usize;
        let two = answer_two as *const () as usize;
        let trampoline = Trampoline::new(one).expect("trampoline builds");
        assert_eq!(call(trampoline.entry()), 1);
        trampoline.swap(two);
        assert_eq!(trampoline.target(), two);
        assert_eq!(call(trampoline.entry()), 2);
        trampoline.swap(one);
        assert_eq!(call(trampoline.entry()), 1);
    }

    #[test]
    fn entry_is_stable_across_swaps() {
        let trampoline =
            Trampoline::new(answer_one as *const () as usize).expect("trampoline builds");
        let entry = trampoline.entry();
        trampoline.swap(answer_two as *const () as usize);
        assert_eq!(trampoline.entry(), entry);
        assert!(trampoline.page_len() >= STUB_CAPACITY);
    }

    #[test]
    fn arguments_pass_through_untouched() {
        extern "C" fn add(left: i64, right: i64) -> i64 {
            left + right
        }
        extern "C" fn sub(left: i64, right: i64) -> i64 {
            left - right
        }
        let trampoline = Trampoline::new(add as *const () as usize).expect("trampoline builds");
        // SAFETY: the trampoline targets a two-argument `extern "C"` body and
        // forwards all argument registers unchanged.
        let function: extern "C" fn(i64, i64) -> i64 =
            unsafe { std::mem::transmute(trampoline.entry()) };
        assert_eq!(function(40, 2), 42);
        trampoline.swap(sub as *const () as usize);
        assert_eq!(function(44, 2), 42);
    }

    #[test]
    fn publishing_a_stub_barriers_its_page() {
        // `Trampoline::new` writes the stub and then seals the page, so the
        // coherence barrier of `crate::mem` must run before the entry is handed
        // out; the tests above execute the entry, which is the same transition
        // a caller depends on.
        let before = crate::mem::icache_barriers();
        let trampoline =
            Trampoline::new(answer_one as *const () as usize).expect("trampoline builds");
        assert_eq!(
            crate::mem::icache_barriers(),
            before + 1,
            "the published stub went through exactly one barrier"
        );
        assert_eq!(call(trampoline.entry()), 1, "and the code fetches");
    }
}
