//! Module graph construction and name resolution for the Coral compiler.
//!
//! The resolver runs after configuration pruning, macro expansion and HIR
//! lowering. It builds the module tree, records module-level definitions in
//! the type, value, macro and tag namespaces, and resolves `use` imports with
//! visibility checks and NFC-normalized name comparison. Body expressions,
//! patterns, associated items and tag flow analysis are checked by later
//! stages.
//!
//! External module declarations create placeholder modules. A [`ModuleUnit`]
//! supplies the HIR of one external module file; units that do not match an
//! external declaration are reported as orphans. Placeholder modules that
//! never receive a unit defer name lookups to the loader, which reports the
//! missing file. The `std`, `core` and `alloc` roots are treated as opaque
//! external crates so that library imports resolve without a bundled prelude.

mod imports;
mod names;

pub use names::{Namespace, VisibilityClass};

use std::collections::BTreeMap;

use coralc_ast::items::{ExternItemKind, Use};
use coralc_ast::node::Ident;
use coralc_diag::{Diagnostic, messages};
use coralc_hir::hir::{
    HirCrate, HirFunction, HirItem, HirItemKind, HirModuleBody, HirProc, HirTrait,
};
use coralc_span::{FileId, Span};

use self::names::normalize;

/// Opaque external crate roots recognised without a local definition.
const EXTERNAL_ROOTS: &[&str] = &["std", "core", "alloc"];

/// Stable identity of one definition within a resolve run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DefId(u32);

impl DefId {
    /// Creates an identifier from its raw value.
    #[must_use]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns the raw value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl std::fmt::Display for DefId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "def{}", self.0)
    }
}

/// Stable identity of one module within a resolve run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModuleId(u32);

impl ModuleId {
    /// The crate root module.
    pub const ROOT: ModuleId = ModuleId(0);

    /// Creates an identifier from its raw value.
    #[must_use]
    pub const fn new(raw: u32) -> Self {
        Self(raw)
    }

    /// Returns the raw value.
    #[must_use]
    pub const fn get(self) -> u32 {
        self.0
    }
}

impl std::fmt::Display for ModuleId {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "mod{}", self.0)
    }
}

/// Kind of a module-level definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DefKind {
    /// `fn` item.
    Function,
    /// `proc` item.
    Proc,
    /// `struct` item.
    Struct,
    /// `enum` item.
    Enum,
    /// `union` item.
    Union,
    /// `trait` item.
    Trait,
    /// `type` alias.
    TypeAlias,
    /// `const` item.
    Const,
    /// `static` item.
    Static,
    /// `tag` definition.
    Tag,
    /// `mod` item.
    Module,
    /// Declarative macro definition.
    Macro,
}

impl DefKind {
    /// Namespace this kind belongs to.
    #[must_use]
    pub const fn namespace(self) -> Namespace {
        match self {
            DefKind::Struct
            | DefKind::Enum
            | DefKind::Union
            | DefKind::Trait
            | DefKind::TypeAlias
            | DefKind::Module => Namespace::Type,
            DefKind::Function | DefKind::Proc | DefKind::Const | DefKind::Static => {
                Namespace::Value
            }
            DefKind::Tag => Namespace::Tag,
            DefKind::Macro => Namespace::Macro,
        }
    }

    /// Returns whether the kind introduces a module.
    #[must_use]
    pub const fn is_module(self) -> bool {
        matches!(self, DefKind::Module)
    }
}

/// One module-level definition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Definition {
    /// Stable identity.
    pub id: DefId,
    /// Definition kind.
    pub kind: DefKind,
    /// Source spelling of the name.
    pub name: String,
    /// Span of the defining identifier.
    pub span: Span,
    /// Module containing the definition.
    pub module: ModuleId,
    /// Effective visibility.
    pub visibility: VisibilityClass,
    /// Whether the definition declares generic parameters.
    pub has_generics: bool,
    /// Whether the definition declares a compile-time contract.
    pub has_contract: bool,
}

impl Definition {
    /// Namespace this definition belongs to.
    #[must_use]
    pub const fn namespace(&self) -> Namespace {
        self.kind.namespace()
    }
}

/// Target of a resolved import.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportTarget {
    /// A definition in this crate.
    Def(DefId),
    /// A name inside an opaque external crate or an unloaded module.
    External,
}

/// One resolved import binding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Import {
    /// Bound name in source spelling.
    pub name: String,
    /// Namespace of the bound name.
    pub namespace: Namespace,
    /// Resolved target.
    pub target: ImportTarget,
    /// Visibility of the `use` item, used for re-exports.
    pub visibility: VisibilityClass,
    /// Span of the `use` tree entry.
    pub span: Span,
    /// Whether the binding came from a glob import.
    pub glob: bool,
}

/// One module of the graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleData {
    /// Stable identity; equals the index in [`ResolveOutput::modules`].
    pub id: ModuleId,
    /// Module path in source spelling, excluding the crate root name.
    pub path: Vec<String>,
    /// Parent module, absent for the root.
    pub parent: Option<ModuleId>,
    /// Child modules keyed by NFC-normalized name.
    pub children: BTreeMap<String, ModuleId>,
    /// Definitions declared directly in this module, in source order.
    pub definitions: Vec<DefId>,
    /// Resolved imports in source order.
    pub imports: Vec<Import>,
    /// Whether this is an external module declaration still awaiting its unit.
    pub external: bool,
}

/// HIR of one external module file.
#[derive(Clone, Debug)]
pub struct ModuleUnit {
    /// Module path relative to the crate root, in source spelling.
    pub path: Vec<String>,
    /// Lowered and expanded items of the module file.
    pub krate: HirCrate,
}

/// Result of resolving one crate.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolveOutput {
    /// Modules in creation order; the root is always index zero.
    pub modules: Vec<ModuleData>,
    /// Definitions in creation order; [`DefId`] indexes this vector.
    pub definitions: Vec<Definition>,
    /// Name resolution diagnostics in production order.
    pub diagnostics: Vec<Diagnostic>,
}

impl ResolveOutput {
    /// Returns a module by identity.
    #[must_use]
    pub fn module(&self, id: ModuleId) -> Option<&ModuleData> {
        self.modules.get(id.get() as usize)
    }

    /// Returns a definition by identity.
    #[must_use]
    pub fn definition(&self, id: DefId) -> Option<&Definition> {
        self.definitions.get(id.get() as usize)
    }

    /// Looks up a module-level definition by name and namespace.
    #[must_use]
    pub fn find_definition(
        &self,
        module: ModuleId,
        namespace: Namespace,
        name: &str,
    ) -> Option<&Definition> {
        let key = normalize(name);
        self.module(module)?.definitions.iter().find_map(|id| {
            let definition = self.definition(*id)?;
            (definition.namespace() == namespace && normalize(&definition.name) == key)
                .then_some(definition)
        })
    }
}

/// Builds the module graph and resolves imports.
#[must_use]
pub fn resolve(krate: &HirCrate, units: &[ModuleUnit]) -> ResolveOutput {
    let mut resolver = Resolver::new();
    resolver.collect_items(ModuleId::ROOT, &krate.items);
    resolver.attach_units(units);
    resolver.resolve_pending_imports();
    ResolveOutput {
        modules: resolver.modules,
        definitions: resolver.definitions,
        diagnostics: resolver.diagnostics,
    }
}

struct Resolver {
    modules: Vec<ModuleData>,
    definitions: Vec<Definition>,
    diagnostics: Vec<Diagnostic>,
    pending_uses: Vec<(ModuleId, Use)>,
}

impl Resolver {
    fn new() -> Self {
        Self {
            modules: vec![ModuleData {
                id: ModuleId::ROOT,
                path: Vec::new(),
                parent: None,
                children: BTreeMap::new(),
                definitions: Vec::new(),
                imports: Vec::new(),
                external: false,
            }],
            definitions: Vec::new(),
            diagnostics: Vec::new(),
            pending_uses: Vec::new(),
        }
    }

    fn module(&self, id: ModuleId) -> &ModuleData {
        &self.modules[id.get() as usize]
    }

    fn module_path(&self, id: ModuleId) -> &[String] {
        &self.module(id).path
    }

    fn collect_items(&mut self, module: ModuleId, items: &[HirItem]) {
        for item in items {
            match &item.kind {
                HirItemKind::Function(function) => {
                    self.define_function(module, function);
                }
                HirItemKind::Proc(proc) => {
                    self.define_proc(module, proc);
                }
                HirItemKind::Struct(item) => {
                    self.define(
                        module,
                        DefKind::Struct,
                        &item.name,
                        &item.visibility,
                        item.generics.is_some(),
                        false,
                    );
                }
                HirItemKind::Enum(item) => {
                    self.define(
                        module,
                        DefKind::Enum,
                        &item.name,
                        &item.visibility,
                        item.generics.is_some(),
                        false,
                    );
                }
                HirItemKind::Union(item) => {
                    self.define(
                        module,
                        DefKind::Union,
                        &item.name,
                        &item.visibility,
                        item.generics.is_some(),
                        false,
                    );
                }
                HirItemKind::Trait(item) => {
                    self.define_trait(module, item);
                }
                HirItemKind::TypeAlias(item) => {
                    self.define(
                        module,
                        DefKind::TypeAlias,
                        &item.name,
                        &item.visibility,
                        item.generics.is_some(),
                        false,
                    );
                }
                HirItemKind::Const(item) => {
                    self.define(
                        module,
                        DefKind::Const,
                        &item.name,
                        &item.visibility,
                        false,
                        false,
                    );
                }
                HirItemKind::Static(item) => {
                    self.define(
                        module,
                        DefKind::Static,
                        &item.name,
                        &item.visibility,
                        false,
                        false,
                    );
                }
                HirItemKind::Tag(item) => {
                    self.define(
                        module,
                        DefKind::Tag,
                        &item.name,
                        &item.visibility,
                        false,
                        false,
                    );
                }
                HirItemKind::Module(item) => {
                    let Some(_definition) = self.define(
                        module,
                        DefKind::Module,
                        &item.name,
                        &item.visibility,
                        false,
                        false,
                    ) else {
                        continue;
                    };
                    let external = matches!(item.body, HirModuleBody::External);
                    let child = self.add_child_module(module, &item.name, external);
                    if let HirModuleBody::Inline(items) = &item.body {
                        self.collect_items(child, items);
                    }
                }
                HirItemKind::Use(item) => {
                    self.pending_uses.push((module, item.clone()));
                }
                HirItemKind::ExternBlock(block) => {
                    for item in &block.items {
                        match &item.kind {
                            ExternItemKind::Function(function) => {
                                self.define(
                                    module,
                                    DefKind::Function,
                                    &function.name,
                                    &None,
                                    false,
                                    function.contract.is_some(),
                                );
                            }
                            ExternItemKind::Static(item) => {
                                self.define(
                                    module,
                                    DefKind::Static,
                                    &item.name,
                                    &None,
                                    false,
                                    false,
                                );
                            }
                            ExternItemKind::InnerAttribute(_) => {}
                        }
                    }
                }
                HirItemKind::MacroDef(item) => {
                    self.define(
                        module,
                        DefKind::Macro,
                        &item.name,
                        &item.visibility,
                        false,
                        false,
                    );
                }
                HirItemKind::Impl(_) | HirItemKind::InnerAttribute(_) => {}
            }
        }
    }

    fn define_function(&mut self, module: ModuleId, function: &HirFunction) {
        self.define(
            module,
            DefKind::Function,
            &function.name,
            &function.visibility,
            function.generics.is_some(),
            function.contract.is_some(),
        );
    }

    fn define_proc(&mut self, module: ModuleId, proc: &HirProc) {
        self.define(
            module,
            DefKind::Proc,
            &proc.name,
            &proc.visibility,
            proc.generics.is_some(),
            proc.contract.is_some(),
        );
    }

    fn define_trait(&mut self, module: ModuleId, item: &HirTrait) {
        self.define(
            module,
            DefKind::Trait,
            &item.name,
            &item.visibility,
            item.generics.is_some(),
            false,
        );
    }

    fn define(
        &mut self,
        module: ModuleId,
        kind: DefKind,
        name: &Ident,
        visibility: &Option<coralc_ast::attr::Visibility>,
        has_generics: bool,
        has_contract: bool,
    ) -> Option<DefId> {
        let namespace = kind.namespace();
        let key = normalize(&name.kind.name);
        let duplicate = self.module(module).definitions.iter().any(|id| {
            let existing = &self.definitions[id.get() as usize];
            existing.namespace() == namespace && normalize(&existing.name) == key
        });
        if duplicate {
            // The macro expander already owns duplicate reporting for the
            // macro namespace; the resolver still keeps the first definition.
            if namespace != Namespace::Macro {
                self.diagnostics.push(
                    Diagnostic::error(
                        messages::RESOLVE_CODE,
                        messages::RESOLVE_DUPLICATE,
                        name.span,
                    )
                    .with_arg("name", name.kind.name.clone())
                    .with_arg("namespace", namespace.as_str()),
                );
            }
            return None;
        }
        let id = DefId::new(
            u32::try_from(self.definitions.len()).expect("definition count fits in u32"),
        );
        self.definitions.push(Definition {
            id,
            kind,
            name: name.kind.name.clone(),
            span: name.span,
            module,
            visibility: VisibilityClass::from_visibility(visibility.as_ref()),
            has_generics,
            has_contract,
        });
        self.modules[module.get() as usize].definitions.push(id);
        Some(id)
    }

    fn add_child_module(&mut self, parent: ModuleId, name: &Ident, external: bool) -> ModuleId {
        let key = normalize(&name.kind.name);
        if let Some(existing) = self.module(parent).children.get(&key) {
            return *existing;
        }
        let id =
            ModuleId::new(u32::try_from(self.modules.len()).expect("module count fits in u32"));
        let mut path = self.module(parent).path.clone();
        path.push(name.kind.name.clone());
        self.modules.push(ModuleData {
            id,
            path,
            parent: Some(parent),
            children: BTreeMap::new(),
            definitions: Vec::new(),
            imports: Vec::new(),
            external,
        });
        self.modules[parent.get() as usize].children.insert(key, id);
        id
    }

    fn attach_units(&mut self, units: &[ModuleUnit]) {
        for unit in units {
            let mut current = ModuleId::ROOT;
            let mut found = true;
            for segment in &unit.path {
                let key = normalize(segment);
                match self.module(current).children.get(&key) {
                    Some(child) => current = *child,
                    None => {
                        found = false;
                        break;
                    }
                }
            }
            if !found || !self.module(current).external {
                let path = unit.path.join("::");
                let span = unit
                    .krate
                    .items
                    .first()
                    .map_or_else(|| Span::empty(FileId::new(0), 0), |item| item.span);
                self.diagnostics.push(
                    Diagnostic::error(
                        messages::RESOLVE_CODE,
                        messages::RESOLVE_ORPHAN_MODULE,
                        span,
                    )
                    .with_arg("path", path),
                );
                continue;
            }
            self.modules[current.get() as usize].external = false;
            self.collect_items(current, &unit.krate.items);
        }
    }

    fn resolve_pending_imports(&mut self) {
        let uses = std::mem::take(&mut self.pending_uses);
        for (module, item) in uses {
            imports::resolve_use(self, module, &item);
        }
    }

    fn is_visible(
        &self,
        origin: ModuleId,
        def_module: ModuleId,
        visibility: VisibilityClass,
    ) -> bool {
        visibility.visible_from(self.module_path(def_module), self.module_path(origin))
    }
}
