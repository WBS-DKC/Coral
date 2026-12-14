//! In-process Cranelift JIT path (compiler design §11.5, §12.3).
//!
//! The JIT reuses the exact lowering of the AOT backend ([`crate::lower`]):
//! one function per mono instance, the same entry wrapper and the same ABI.
//! The only differences are the module backing (executable memory instead of
//! an object file) and the optimization level — JIT-0 compiles with
//! `opt_level=none` for load speed, JIT-1 with `opt_level=speed` (§12.3).
//! Because both tiers lower the same MonoMIR, tier output and side effects
//! are identical by construction; the differential tests compare the entry
//! results of both tiers and of the AOT executable.

use coralc_codegen::symbols::{ENTRY_SYMBOL, mangle};
use coralc_codegen::{CodegenError, MonoOutput, ObjectImage, Target};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::FunctionBuilderContext;
use cranelift_jit::{JITBuilder, JITModule};
use cranelift_module::{Module, default_libcall_names};

use crate::isa;
use crate::lower::{
    LowerOptions, backend_error, emit_entry_wrapper, is_program_entry, lower_instance,
};

/// Optimization tier of one JIT compilation (§12.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JitTier {
    /// JIT-0: minimal optimization, fastest load; the semantic baseline.
    Baseline,
    /// JIT-1: optimized compilation of the same MIR.
    Optimized,
}

impl JitTier {
    /// Cranelift `opt_level` setting of the tier.
    #[must_use]
    pub fn opt_level(self) -> &'static str {
        match self {
            JitTier::Baseline => "none",
            JitTier::Optimized => "speed",
        }
    }
}

/// One runtime symbol the JIT code links against.
#[derive(Clone, Copy, Debug)]
pub struct HostSymbol<'a> {
    /// Symbol name as referenced by lowered code (`coral_write`, ...).
    pub name: &'a str,
    /// Address of the host implementation.
    pub address: usize,
}

/// Instrumentation of one JIT compilation (compiler design §12.5, §12.8).
///
/// `indirect_calls` routes every call between program functions through its
/// registry trampoline alias, which is what makes a live image swap (tier
/// promotion or hot reload) affect already-running code. `profile` adds the
/// tier-0 entry hook that feeds hotness decisions. The caller must provision
/// the trampoline aliases (one per instance, pre-reserved) and the
/// `coral_profile_hit` hook in `host_symbols` when the matching switch is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JitOptions {
    /// Route program-internal calls through trampoline aliases.
    pub indirect_calls: bool,
    /// Report each function entry to `coral_profile_hit`.
    pub profile: bool,
}

/// A finalized JIT program: executable memory plus resolved addresses.
///
/// The code stays loaded until the program is dropped; the hot-reload
/// controller and registry only hand out addresses while this value is alive.
pub struct JitProgram {
    module: JITModule,
    entry: usize,
    symbols: Vec<(String, usize)>,
    profile_symbols: Vec<String>,
}

impl JitProgram {
    /// Address of the `coral_main` entry.
    #[must_use]
    pub fn entry(&self) -> usize {
        self.entry
    }

    /// Address of one compiled symbol, by mangled name.
    #[must_use]
    pub fn symbol(&self, name: &str) -> Option<usize> {
        self.symbols
            .iter()
            .find(|(symbol, _)| symbol == name)
            .map(|(_, address)| *address)
    }

    /// Every compiled symbol with its address, in emission order.
    #[must_use]
    pub fn symbols(&self) -> &[(String, usize)] {
        &self.symbols
    }

    /// Profile table of an instrumented tier-0 image: the mangled symbol of
    /// each profile id, `profile_symbols()[id]` being the function that
    /// reports id `id`. Empty for uninstrumented compilations.
    #[must_use]
    pub fn profile_symbols(&self) -> &[String] {
        &self.profile_symbols
    }

    /// Keeps the executable memory alive (drop frees it).
    #[must_use]
    pub fn module(&self) -> &JITModule {
        &self.module
    }
}

/// Compiles all mono instances into executable memory.
///
/// With [`JitOptions::indirect_calls`] set, calls between program functions
/// go through their trampoline aliases
/// ([`coralc_codegen::symbols::trampoline_alias`]) instead of module-local
/// definitions, and with [`JitOptions::profile`] every function reports its
/// entry to `coral_profile_hit`. Together they form the tier-0 image of a
/// tiered session (compiler design §12.5, §12.8); the caller must pre-provision
/// those symbols in `host_symbols`.
///
/// # Errors
///
/// Returns [`CodegenError`] for the first instance that cannot be lowered, or
/// when the JIT module cannot finalize its definitions.
pub fn compile_jit(
    output: &MonoOutput,
    target: &Target,
    tier: JitTier,
    host_symbols: &[HostSymbol<'_>],
    options: JitOptions,
) -> Result<JitProgram, CodegenError> {
    let flags = jit_flags(tier)?;
    let isa = isa::host_isa(&flags)?;
    let mut builder = JITBuilder::with_isa(isa, default_libcall_names());
    for symbol in host_symbols {
        builder.symbol(symbol.name, symbol.address as *const u8);
    }
    let mut module = JITModule::new(builder);
    let mut context = module.make_context();
    let mut function_context = FunctionBuilderContext::new();
    let mut functions = Vec::with_capacity(output.instances.len());
    let mut profile_symbols = Vec::new();
    for (index, instance) in output.instances.iter().enumerate() {
        let symbol = mangle(&instance.symbol);
        let profile_id = if options.profile {
            let id =
                u64::try_from(index).map_err(|error| backend_error(&instance.symbol, error))?;
            profile_symbols.push(symbol.clone());
            Some(id)
        } else {
            None
        };
        let function = lower_instance(
            &mut module,
            &mut context,
            &mut function_context,
            instance,
            &output.instances,
            target,
            LowerOptions {
                indirect_calls: options.indirect_calls,
                profile_id,
            },
        )?;
        functions.push((symbol, function));
    }
    let entry_function = if let Some(main) = output
        .instances
        .iter()
        .find(|instance| is_program_entry(instance))
    {
        Some(emit_entry_wrapper(
            &mut module,
            &mut context,
            &mut function_context,
            main,
            target,
            None,
        )?)
    } else {
        None
    };
    module
        .finalize_definitions()
        .map_err(|error| backend_error("<finalize>", error))?;
    let mut symbols = Vec::with_capacity(functions.len() + 1);
    for (symbol, function) in functions {
        let address = module.get_finalized_function(function) as usize;
        symbols.push((symbol, address));
    }
    let entry = match entry_function {
        Some(function) => {
            let address = module.get_finalized_function(function) as usize;
            symbols.push((ENTRY_SYMBOL.to_owned(), address));
            address
        }
        None => 0,
    };
    Ok(JitProgram {
        module,
        entry,
        symbols,
        profile_symbols,
    })
}

/// Emits the program as a relocatable object for the host at a JIT tier's
/// optimization level (compiler design §12.7, the JIT cache).
///
/// The object carries the same mangled symbols and runtime imports as the
/// in-process JIT of the same tier, so the JIT runtime can relocate and run
/// it later without recompiling; imported symbols are resolved at load time.
/// The image is uninstrumented — cached images come from fixed tiers, which
/// route calls directly and carry no profile hook.
///
/// # Errors
///
/// Returns [`CodegenError`] for the first instance that cannot be lowered or
/// when the object writer fails.
pub fn compile_object_jit(
    output: &MonoOutput,
    target: &Target,
    tier: JitTier,
) -> Result<ObjectImage, CodegenError> {
    let all = (0..output.instances.len()).collect::<Vec<_>>();
    compile_object_jit_selected(output, target, tier, &all)
}

/// Emits the selected instances as a relocatable JIT image (design §12.5).
///
/// Hybrid executables embed the image of their `#[jit]` instances and boot it
/// through the JIT runtime; the selection then excludes the AOT instances the
/// executable defines itself.
///
/// # Errors
///
/// Returns [`CodegenError`] for the first instance that cannot be lowered or
/// when the object writer fails.
pub fn compile_object_jit_selected(
    output: &MonoOutput,
    target: &Target,
    tier: JitTier,
    selection: &[usize],
) -> Result<ObjectImage, CodegenError> {
    let flags = jit_flags(tier)?;
    let isa = isa::host_isa(&flags)?;
    crate::lower::compile_selected(isa, output, target, selection, LowerOptions::default())
}

fn jit_flags(tier: JitTier) -> Result<settings::Flags, CodegenError> {
    let mut flags = settings::builder();
    flags
        .set("opt_level", tier.opt_level())
        .map_err(|error| backend_error("<settings>", error))?;
    Ok(settings::Flags::new(flags))
}
