//! Type-level item table built from one lowered crate.

use std::collections::{BTreeMap, BTreeSet};

use coralc_ast::items::{UseAlias, UseSegment, UseTree};
use coralc_ast::path::PathIdentKind;
use coralc_hir::hir::{HirCrate, HirItem, HirItemKind, HirModuleBody};

use crate::ty::LocalDefId;

/// Type-level names visible in one module.
#[derive(Clone, Debug, Default)]
pub(crate) struct ModuleScope {
    /// Type definitions declared in the module.
    pub types: BTreeMap<String, LocalDefId>,
    /// Child module names.
    pub children: BTreeSet<String>,
    /// Names bound by `use` items, including aliases.
    pub imports: BTreeSet<String>,
    /// Aliases of `use` items that resolve to a type in this crate.
    pub import_defs: BTreeMap<String, LocalDefId>,
    /// Whether a glob import makes unknown names deferred.
    pub has_glob: bool,
    /// Whether the module is declared without a loaded file.
    pub external: bool,
}

/// Result of a qualified local lookup.
pub(crate) enum Lookup {
    /// The final name is a type definition in this crate.
    Def(LocalDefId),
    /// The path crosses an external or unloaded module.
    External,
    /// The path does not resolve locally.
    Missing,
}

/// Result of resolving a module-only path.
pub(crate) enum ModuleLookup {
    /// The module exists in this crate.
    Found(Vec<String>),
    /// The path crosses an external or unloaded module.
    External,
    /// The path does not resolve locally.
    Missing,
}

struct PendingImport {
    module: Vec<String>,
    prefix: Vec<String>,
    leading: bool,
    name: String,
    bound: String,
}

/// Type-level definitions and module scopes of one crate.
pub(crate) struct ItemTable {
    scopes: BTreeMap<Vec<String>, ModuleScope>,
    def_names: Vec<String>,
    pending_imports: Vec<PendingImport>,
}

impl ItemTable {
    /// Collects modules, type definitions and imports in source order.
    pub(crate) fn build(krate: &HirCrate) -> Self {
        let mut table = Self {
            scopes: BTreeMap::new(),
            def_names: Vec::new(),
            pending_imports: Vec::new(),
        };
        table.scopes.insert(Vec::new(), ModuleScope::default());
        table.collect_items(&[], &krate.items);
        table.resolve_imports();
        table
    }

    /// Returns the scope of a module path.
    pub(crate) fn scope(&self, path: &[String]) -> Option<&ModuleScope> {
        self.scopes.get(path)
    }

    /// Looks up a possibly qualified name starting at `base`.
    pub(crate) fn lookup_qualified(&self, base: &[String], names: &[String]) -> Lookup {
        let Some((last, modules)) = names.split_last() else {
            return Lookup::Missing;
        };
        let mut path = base.to_vec();
        let mut external = false;
        for segment in modules {
            let Some(scope) = self.scopes.get(&path) else {
                return Lookup::Missing;
            };
            if scope.external {
                external = true;
            }
            if !scope.children.contains(segment) {
                return if external {
                    Lookup::External
                } else {
                    Lookup::Missing
                };
            }
            path.push(segment.clone());
        }
        let Some(scope) = self.scopes.get(&path) else {
            return if external {
                Lookup::External
            } else {
                Lookup::Missing
            };
        };
        if scope.external {
            return Lookup::External;
        }
        match scope.types.get(last) {
            Some(id) => Lookup::Def(*id),
            None if external => Lookup::External,
            None => Lookup::Missing,
        }
    }

    /// Resolves a path whose segments are all module names.
    pub(crate) fn lookup_module(&self, base: &[String], names: &[String]) -> ModuleLookup {
        let mut path = base.to_vec();
        let mut external = false;
        for segment in names {
            let Some(scope) = self.scopes.get(&path) else {
                return if external {
                    ModuleLookup::External
                } else {
                    ModuleLookup::Missing
                };
            };
            if scope.external {
                external = true;
            }
            if !scope.children.contains(segment) {
                return if external {
                    ModuleLookup::External
                } else {
                    ModuleLookup::Missing
                };
            }
            path.push(segment.clone());
        }
        if self.scopes.get(&path).is_some_and(|scope| scope.external) {
            return ModuleLookup::External;
        }
        ModuleLookup::Found(path)
    }

    /// Returns the source name of a definition.
    pub(crate) fn def_name(&self, id: LocalDefId) -> &str {
        &self.def_names[id.get() as usize]
    }

    /// Consumes the table and returns definition names in creation order.
    pub(crate) fn into_def_names(self) -> Vec<String> {
        self.def_names
    }

    fn define(&mut self, module: &[String], name: &str) {
        let id = LocalDefId::new(
            u32::try_from(self.def_names.len()).expect("definition count fits in u32"),
        );
        self.def_names.push(name.to_owned());
        self.scope_mut(module)
            .types
            .entry(name.to_owned())
            .or_insert(id);
    }

    fn scope_mut(&mut self, path: &[String]) -> &mut ModuleScope {
        self.scopes.entry(path.to_vec()).or_default()
    }

    fn collect_items(&mut self, module: &[String], items: &[HirItem]) {
        for item in items {
            match &item.kind {
                HirItemKind::Struct(item) => self.define(module, &item.name.kind.name),
                HirItemKind::Enum(item) => self.define(module, &item.name.kind.name),
                HirItemKind::Union(item) => self.define(module, &item.name.kind.name),
                HirItemKind::Trait(item) => self.define(module, &item.name.kind.name),
                HirItemKind::TypeAlias(item) => self.define(module, &item.name.kind.name),
                HirItemKind::Module(item) => {
                    let mut path = module.to_vec();
                    path.push(item.name.kind.name.clone());
                    let external = matches!(item.body, HirModuleBody::External);
                    self.scope_mut(module)
                        .children
                        .insert(item.name.kind.name.clone());
                    self.scopes.insert(
                        path.clone(),
                        ModuleScope {
                            external,
                            ..ModuleScope::default()
                        },
                    );
                    if let HirModuleBody::Inline(items) = &item.body {
                        self.collect_items(&path, items);
                    }
                }
                HirItemKind::Use(item) => self.collect_use_tree(module, &item.tree, &[]),
                _ => {}
            }
        }
    }

    fn collect_use_tree(&mut self, module: &[String], tree: &UseTree, outer: &[String]) {
        let mut prefix = outer.to_vec();
        let mut leading = false;
        if let Some(path) = &tree.kind.prefix {
            leading = path.kind.leading_colon;
            for segment in &path.kind.segments {
                prefix.push(path_ident_name(&segment.kind));
            }
        }
        match &tree.kind.segment {
            UseSegment::Glob => {
                self.scope_mut(module).has_glob = true;
            }
            UseSegment::Group(items) => {
                for item in items {
                    self.collect_use_tree(module, item, &prefix);
                }
            }
            UseSegment::Name { name, alias } => {
                let bound = match alias {
                    Some(UseAlias::Underscore) => return,
                    Some(UseAlias::Ident(alias)) => alias.kind.name.clone(),
                    None => name.kind.name.clone(),
                };
                self.scope_mut(module).imports.insert(bound.clone());
                self.pending_imports.push(PendingImport {
                    module: module.to_vec(),
                    prefix,
                    leading,
                    name: name.kind.name.clone(),
                    bound,
                });
            }
        }
    }

    fn resolve_imports(&mut self) {
        let pending = std::mem::take(&mut self.pending_imports);
        for import in pending {
            if let Some(def) = self.resolve_import(&import) {
                self.scope_mut(&import.module)
                    .import_defs
                    .insert(import.bound.clone(), def);
            }
        }
    }

    fn resolve_import(&self, import: &PendingImport) -> Option<LocalDefId> {
        let mut base = if import.leading {
            Vec::new()
        } else {
            import.module.clone()
        };
        let mut start = 0;
        if let Some(first) = import.prefix.first() {
            match first.as_str() {
                "crate" => {
                    base = Vec::new();
                    start = 1;
                }
                "self" => start = 1,
                "super" => {
                    while start < import.prefix.len() && import.prefix[start] == "super" {
                        base.pop();
                        start += 1;
                    }
                }
                _ => {}
            }
        }
        let mut names = import.prefix[start..].to_vec();
        names.push(import.name.clone());
        match self.lookup_qualified(&base, &names) {
            Lookup::Def(def) => Some(def),
            _ => None,
        }
    }
}

/// Renders a path ident as its source name.
pub(crate) fn path_ident_name(ident: &PathIdentKind) -> String {
    match ident {
        PathIdentKind::Ident(name) => name.clone(),
        PathIdentKind::SelfValue => "self".to_owned(),
        PathIdentKind::SelfType => "Self".to_owned(),
        PathIdentKind::Crate => "crate".to_owned(),
        PathIdentKind::Super => "super".to_owned(),
    }
}
