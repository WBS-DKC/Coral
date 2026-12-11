//! SPIR-V backend for the Vulkan family (D9 slice 5).
//!
//! The backend emits SPIR-V 1.6 binaries directly (the Vulkan 1.3 baseline)
//! without going through LLVM: the device lowering of [`lower`] writes
//! binary words per module section with no external toolchain, so the
//! backend works in every build of this crate. Entry points carry a fixed
//! `LocalSize` workgroup (see [`SpirvOptions`]); kernels read scalar
//! parameters from a push-constant block and `&gpu::DeviceSlice<T>`
//! parameters from storage-buffer descriptors (`DescriptorSet 0`, bindings
//! numbered in parameter order).
//!
//! # Coverage
//!
//! Scalars of 32 and 64 bits (`bool` included for locals and computation),
//! locals, arithmetic, comparisons, casts, direct device calls,
//! `goto`/`switch` control flow, execution-model builtins and device-slice
//! element read/write. Aggregates, tensor operations, shared memory and
//! `gpu::Constant` report [`CodegenError`].

mod asm;
mod lower;

use std::collections::{BTreeMap, BTreeSet};

use coralc_codegen::CodegenError;
use coralc_codegen::symbols::mangle;
use coralc_device::Family;
use coralc_mono::MonoOutput;
use coralc_typeck::CheckOutput;

use crate::{DeviceFormat, DeviceImage, select};

use asm::Module;

/// Options of the SPIR-V backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpirvOptions {
    /// Workgroup size encoded as `LocalSize` on every kernel; the values must
    /// be non-zero.
    pub workgroup: [u32; 3],
}

impl Default for SpirvOptions {
    fn default() -> Self {
        Self {
            workgroup: [64, 1, 1],
        }
    }
}

/// Builds a backend error for `instance`.
fn backend_error(instance: &str, detail: impl Into<String>) -> CodegenError {
    CodegenError::Backend {
        backend: "spirv",
        instance: instance.to_owned(),
        detail: detail.into(),
    }
}

/// SPIR-V device backend for the Vulkan family.
pub struct SpirvBackend {
    options: SpirvOptions,
}

impl SpirvBackend {
    /// Creates a backend with the given options.
    #[must_use]
    pub fn new(options: SpirvOptions) -> Self {
        Self { options }
    }

    /// Compiles the device instances of a monomorphized crate into one
    /// SPIR-V image for the Vulkan family.
    ///
    /// # Errors
    ///
    /// Returns [`CodegenError::Backend`] when no kernel is present for the
    /// family or when the workgroup size is zero; and type/shape errors for
    /// instances outside the scalar slice.
    pub fn compile(
        &self,
        output: &MonoOutput,
        checked: &CheckOutput,
    ) -> Result<DeviceImage, CodegenError> {
        self.compile_for_family(output, checked, Family::Vulkan)
    }

    /// Compiles the device instances admitted by `family`.
    ///
    /// Only the Vulkan family (SPIR-V) is implemented; other families report
    /// [`CodegenError::Backend`].
    ///
    /// # Errors
    ///
    /// See [`SpirvBackend::compile`].
    pub fn compile_for_family(
        &self,
        output: &MonoOutput,
        checked: &CheckOutput,
        family: Family,
    ) -> Result<DeviceImage, CodegenError> {
        compiled(self, output, checked, family)
    }
}

/// Usage of module globals by one lowered function; entry-point interfaces
/// take the transitive closure over the call graph.
pub(crate) struct FnUsage {
    pub(crate) builtin_vars: BTreeSet<u32>,
    pub(crate) callees: Vec<u32>,
    pub(crate) globals: Vec<u32>,
}

fn compiled(
    backend: &SpirvBackend,
    output: &MonoOutput,
    checked: &CheckOutput,
    family: Family,
) -> Result<DeviceImage, CodegenError> {
    if family != Family::Vulkan {
        return Err(backend_error(
            "<module>",
            format!(
                "the SPIR-V backend emits the `vulkan` family only, not `{}`",
                family.name()
            ),
        ));
    }
    let workgroup = backend.options.workgroup;
    if workgroup.contains(&0) {
        return Err(backend_error(
            "<module>",
            "workgroup dimensions must be non-zero",
        ));
    }
    let selected = select(output, checked, Family::Vulkan)?;
    let mut module = Module::new(workgroup);
    let mut seen = BTreeSet::new();
    let mut symbols = Vec::with_capacity(selected.instances.len());
    let mut fn_ids = BTreeMap::new();
    for instance in &selected.instances {
        let symbol = mangle(&instance.symbol);
        if !seen.insert(symbol.clone()) {
            return Err(backend_error(
                &instance.symbol,
                format!("mangled symbol `{symbol}` is not unique in the device module"),
            ));
        }
        let id = module.id();
        fn_ids.insert(symbol.clone(), id);
        symbols.push(symbol);
    }
    let mut kernels = Vec::new();
    let mut device_functions = Vec::new();
    let mut usage: BTreeMap<u32, FnUsage> = BTreeMap::new();
    for (index, instance) in selected.instances.iter().enumerate() {
        let is_kernel = selected.kernels.contains(&index);
        let symbol = &symbols[index];
        let fn_id = fn_ids[symbol];
        let info = lower::lower_instance(
            &mut module,
            instance,
            &selected.instances,
            symbol,
            fn_id,
            is_kernel,
            &fn_ids,
        )?;
        if is_kernel {
            kernels.push(symbol.clone());
        } else {
            device_functions.push(symbol.clone());
        }
        usage.insert(fn_id, info);
    }
    for (index, _) in selected.instances.iter().enumerate() {
        if !selected.kernels.contains(&index) {
            continue;
        }
        let symbol = &symbols[index];
        let fn_id = fn_ids[symbol];
        let mut interface = Vec::new();
        let mut builtins = BTreeSet::new();
        let mut queue = Vec::new();
        let mut visited = BTreeSet::new();
        if let Some(info) = usage.get(&fn_id) {
            interface.extend(info.globals.iter().copied());
            builtins.extend(info.builtin_vars.iter().copied());
            for callee in &info.callees {
                if visited.insert(*callee) {
                    queue.push(*callee);
                }
            }
        }
        while let Some(callee) = queue.pop() {
            if let Some(info) = usage.get(&callee) {
                builtins.extend(info.builtin_vars.iter().copied());
                for callee in &info.callees {
                    if visited.insert(*callee) {
                        queue.push(*callee);
                    }
                }
            }
        }
        interface.extend(builtins);
        module.entry_point(fn_id, symbol, &interface);
        module.execution_mode(fn_id, workgroup);
    }
    let bytes = module.finish();
    Ok(DeviceImage {
        format: DeviceFormat::Spirv,
        bytes,
        kernels,
        device_functions,
    })
}
