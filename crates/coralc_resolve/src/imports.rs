//! `use` tree resolution, visibility checks and import binding.

use coralc_ast::items::{Use, UseAlias, UseSegment, UseTree};
use coralc_ast::node::Ident;
use coralc_ast::path::{PathIdent, PathIdentKind};
use coralc_diag::{Diagnostic, messages};
use coralc_span::Span;

use crate::{
    DefKind, Import, ImportTarget, ModuleId, Namespace, Resolver, VisibilityClass, names::normalize,
};

/// Flattened entry of a `use` tree.
struct Entry {
    /// Module path before the final segment.
    segments: Vec<PathIdent>,
    /// Whether the path begins with `::`.
    leading: bool,
    /// Final segment content.
    segment: EntrySegment,
    /// Span of the tree node that produced this entry.
    span: Span,
}

/// Final segment of a flattened entry.
enum EntrySegment {
    /// Named import with optional alias.
    Name {
        /// Imported name.
        name: Ident,
        /// Optional alias.
        alias: Option<UseAlias>,
    },
    /// Glob import.
    Glob,
}

/// One visible name candidate for an explicit import.
struct Candidate {
    namespace: Namespace,
    target: ImportTarget,
    visibility: VisibilityClass,
    def_module: ModuleId,
}

/// Failure while walking the module part of a `use` path.
enum UseError {
    /// A segment does not name a module.
    Unknown,
    /// A segment names an item that is not visible from the importer.
    Private(String),
}

/// Resolves all entries of one `use` item.
pub(crate) fn resolve_use(resolver: &mut Resolver, module: ModuleId, item: &Use) {
    let mut entries = Vec::new();
    flatten(&item.tree, &[], false, &mut entries);
    let visibility = VisibilityClass::from_visibility(item.visibility.as_ref());
    for entry in entries {
        match &entry.segment {
            EntrySegment::Name { name, alias } => {
                resolve_named(resolver, module, visibility, &entry, name, alias.clone());
            }
            EntrySegment::Glob => {
                resolve_glob(resolver, module, visibility, &entry);
            }
        }
    }
}

fn flatten(tree: &UseTree, inherited: &[PathIdent], inherited_leading: bool, out: &mut Vec<Entry>) {
    let prefix = tree.kind.prefix.as_ref();
    let inherited_empty = inherited.is_empty();
    let leading = inherited_leading
        || (inherited_empty && prefix.is_some_and(|prefix| prefix.kind.leading_colon));
    let mut segments = inherited.to_vec();
    if let Some(prefix) = prefix {
        segments.extend(prefix.kind.segments.iter().cloned());
    }
    match &tree.kind.segment {
        UseSegment::Name { name, alias } => out.push(Entry {
            segments,
            leading,
            segment: EntrySegment::Name {
                name: name.clone(),
                alias: alias.clone(),
            },
            span: tree.span,
        }),
        UseSegment::Glob => out.push(Entry {
            segments,
            leading,
            segment: EntrySegment::Glob,
            span: tree.span,
        }),
        UseSegment::Group(children) => {
            for child in children {
                flatten(child, &segments, leading, out);
            }
        }
    }
}

fn resolve_named(
    resolver: &mut Resolver,
    module: ModuleId,
    visibility: VisibilityClass,
    entry: &Entry,
    name: &Ident,
    alias: Option<UseAlias>,
) {
    let full_path = render_path(&entry.segments, entry.leading, Some(&name.kind.name));
    let module_path = match resolver.resolve_module(module, entry.leading, &entry.segments) {
        Ok(path) => path,
        Err(UseError::Unknown) => {
            report_unknown(resolver, entry.span, full_path);
            return;
        }
        Err(UseError::Private(private_name)) => {
            report_private(resolver, entry.span, private_name);
            return;
        }
    };

    let bind_name = match &alias {
        Some(UseAlias::Ident(ident)) => Some(ident.kind.name.clone()),
        Some(UseAlias::Underscore) => None,
        None => Some(name.kind.name.clone()),
    };

    let Some(target_module) = module_path else {
        bind_external(resolver, module, visibility, entry.span, bind_name);
        return;
    };

    let candidates = resolver.name_candidates(target_module, &name.kind.name);
    if candidates.is_empty() {
        if resolver.module(target_module).external {
            bind_external(resolver, module, visibility, entry.span, bind_name);
        } else {
            report_unknown(resolver, entry.span, full_path);
        }
        return;
    }

    let mut reported_private = false;
    let mut any_visible = false;
    for candidate in candidates {
        if !resolver.is_visible(module, candidate.def_module, candidate.visibility) {
            if !reported_private {
                report_private(resolver, entry.span, name.kind.name.clone());
                reported_private = true;
            }
            continue;
        }
        any_visible = true;
        if let Some(bind_name) = &bind_name {
            resolver.bind_explicit(
                module,
                candidate.namespace,
                bind_name.clone(),
                candidate.target,
                visibility,
                entry.span,
            );
        }
    }
    if !any_visible && !reported_private {
        report_unknown(resolver, entry.span, full_path);
    }
}

fn bind_external(
    resolver: &mut Resolver,
    module: ModuleId,
    visibility: VisibilityClass,
    span: Span,
    bind_name: Option<String>,
) {
    let Some(bind_name) = bind_name else {
        return;
    };
    for namespace in [Namespace::Type, Namespace::Value] {
        resolver.bind_explicit(
            module,
            namespace,
            bind_name.clone(),
            ImportTarget::External,
            visibility,
            span,
        );
    }
}

fn resolve_glob(
    resolver: &mut Resolver,
    module: ModuleId,
    visibility: VisibilityClass,
    entry: &Entry,
) {
    let path = render_path(&entry.segments, entry.leading, Some("*"));
    if entry.segments.is_empty() {
        report_unknown(resolver, entry.span, path);
        return;
    }
    let target_module = match resolver.resolve_module(module, entry.leading, &entry.segments) {
        Ok(path) => path,
        Err(UseError::Unknown) => {
            report_unknown(resolver, entry.span, path);
            return;
        }
        Err(UseError::Private(private_name)) => {
            report_private(resolver, entry.span, private_name);
            return;
        }
    };
    let Some(target_module) = target_module else {
        return;
    };
    let mut bindings = Vec::new();
    for id in &resolver.module(target_module).definitions {
        let definition = &resolver.definitions[id.get() as usize];
        if resolver.is_visible(module, definition.module, definition.visibility) {
            bindings.push((
                definition.name.clone(),
                definition.namespace(),
                ImportTarget::Def(*id),
            ));
        }
    }
    for import in &resolver.module(target_module).imports {
        if !import.glob && resolver.is_visible(module, target_module, import.visibility) {
            bindings.push((import.name.clone(), import.namespace, import.target));
        }
    }
    for (name, namespace, target) in bindings {
        resolver.bind_glob(module, namespace, name, target, visibility, entry.span);
    }
}

fn report_unknown(resolver: &mut Resolver, span: Span, path: String) {
    resolver.diagnostics.push(
        Diagnostic::error(
            messages::RESOLVE_CODE,
            messages::RESOLVE_UNKNOWN_IMPORT,
            span,
        )
        .with_arg("path", path),
    );
}

fn report_private(resolver: &mut Resolver, span: Span, name: String) {
    resolver.diagnostics.push(
        Diagnostic::error(
            messages::RESOLVE_CODE,
            messages::RESOLVE_PRIVATE_IMPORT,
            span,
        )
        .with_arg("name", name),
    );
}

fn render_path(segments: &[PathIdent], leading: bool, tail: Option<&str>) -> String {
    let mut parts: Vec<String> = segments.iter().map(render_segment).collect();
    if let Some(tail) = tail {
        parts.push(tail.to_owned());
    }
    let joined = parts.join("::");
    if leading {
        format!("::{joined}")
    } else {
        joined
    }
}

fn render_segment(segment: &PathIdent) -> String {
    match &segment.kind {
        PathIdentKind::Ident(name) => name.clone(),
        PathIdentKind::SelfValue => "self".to_owned(),
        PathIdentKind::SelfType => "Self".to_owned(),
        PathIdentKind::Super => "super".to_owned(),
        PathIdentKind::Crate => "crate".to_owned(),
    }
}

impl Resolver {
    /// Resolves the module prefix of a `use` path. `Ok(None)` means the path
    /// enters an opaque external crate or an unloaded module.
    fn resolve_module(
        &self,
        origin: ModuleId,
        leading: bool,
        segments: &[PathIdent],
    ) -> Result<Option<ModuleId>, UseError> {
        let mut current;
        let mut index = 0;
        if leading {
            current = Some(ModuleId::ROOT);
        } else if let Some(first) = segments.first() {
            match &first.kind {
                PathIdentKind::Crate => {
                    current = Some(ModuleId::ROOT);
                    index = 1;
                }
                PathIdentKind::SelfValue => {
                    current = Some(origin);
                    index = 1;
                }
                PathIdentKind::Super => {
                    let mut module = origin;
                    while let Some(segment) = segments.get(index) {
                        if !matches!(segment.kind, PathIdentKind::Super) {
                            break;
                        }
                        let Some(parent) = self.module(module).parent else {
                            return Err(UseError::Unknown);
                        };
                        module = parent;
                        index += 1;
                    }
                    current = Some(module);
                }
                PathIdentKind::SelfType => return Err(UseError::Unknown),
                PathIdentKind::Ident(name) => {
                    current = self.module_binding(origin, origin, name)?;
                    index = 1;
                }
            }
        } else {
            current = Some(origin);
        }
        for segment in &segments[index..] {
            if let Some(module) = current {
                match &segment.kind {
                    PathIdentKind::Ident(name) => {
                        current = self.module_binding(origin, module, name)?;
                    }
                    PathIdentKind::Crate
                    | PathIdentKind::SelfValue
                    | PathIdentKind::Super
                    | PathIdentKind::SelfType => return Err(UseError::Unknown),
                }
            }
        }
        Ok(current)
    }

    /// Resolves a module name in `search`, checking visibility from `origin`.
    fn module_binding(
        &self,
        origin: ModuleId,
        search: ModuleId,
        name: &str,
    ) -> Result<Option<ModuleId>, UseError> {
        let key = normalize(name);
        for id in &self.module(search).definitions {
            let definition = &self.definitions[id.get() as usize];
            if definition.kind != DefKind::Module || normalize(&definition.name) != key {
                continue;
            }
            if !self.is_visible(origin, definition.module, definition.visibility) {
                return Err(UseError::Private(definition.name.clone()));
            }
            return Ok(self.module(definition.module).children.get(&key).copied());
        }
        for import in &self.module(search).imports {
            if import.namespace != Namespace::Type || normalize(&import.name) != key {
                continue;
            }
            if !self.is_visible(origin, search, import.visibility) {
                return Err(UseError::Private(import.name.clone()));
            }
            return match import.target {
                ImportTarget::External => Ok(None),
                ImportTarget::Def(id) => {
                    let definition = &self.definitions[id.get() as usize];
                    if definition.kind != DefKind::Module {
                        return Err(UseError::Unknown);
                    }
                    Ok(self
                        .module(definition.module)
                        .children
                        .get(&normalize(&definition.name))
                        .copied())
                }
            };
        }
        if self.module(search).external {
            return Ok(None);
        }
        if search == ModuleId::ROOT && crate::EXTERNAL_ROOTS.contains(&name) {
            return Ok(None);
        }
        Err(UseError::Unknown)
    }

    /// Collects visible name candidates across all namespaces in `search`.
    fn name_candidates(&self, search: ModuleId, name: &str) -> Vec<Candidate> {
        let key = normalize(name);
        let mut candidates = Vec::new();
        for namespace in Namespace::ALL {
            if let Some(definition) = self.module(search).definitions.iter().find_map(|id| {
                let definition = &self.definitions[id.get() as usize];
                (definition.namespace() == namespace && normalize(&definition.name) == key)
                    .then_some(definition)
            }) {
                candidates.push(Candidate {
                    namespace,
                    target: ImportTarget::Def(definition.id),
                    visibility: definition.visibility,
                    def_module: definition.module,
                });
                continue;
            }
            if let Some(import) = self
                .module(search)
                .imports
                .iter()
                .find(|import| import.namespace == namespace && normalize(&import.name) == key)
            {
                candidates.push(Candidate {
                    namespace,
                    target: import.target,
                    visibility: import.visibility,
                    def_module: search,
                });
            }
        }
        candidates
    }

    /// Binds an explicit import, diagnosing collisions.
    fn bind_explicit(
        &mut self,
        module: ModuleId,
        namespace: Namespace,
        name: String,
        target: ImportTarget,
        visibility: VisibilityClass,
        span: Span,
    ) {
        let key = normalize(&name);
        let collides_with_definition = self.module(module).definitions.iter().any(|id| {
            let definition = &self.definitions[id.get() as usize];
            definition.namespace() == namespace && normalize(&definition.name) == key
        });
        if collides_with_definition {
            report_duplicate(self, namespace, &name, span);
            return;
        }
        let existing = self
            .module(module)
            .imports
            .iter()
            .position(|import| import.namespace == namespace && normalize(&import.name) == key);
        if let Some(index) = existing {
            if self.module(module).imports[index].glob {
                self.modules[module.get() as usize].imports[index] = Import {
                    name,
                    namespace,
                    target,
                    visibility,
                    span,
                    glob: false,
                };
                return;
            }
            report_duplicate(self, namespace, &name, span);
            return;
        }
        self.modules[module.get() as usize].imports.push(Import {
            name,
            namespace,
            target,
            visibility,
            span,
            glob: false,
        });
    }

    /// Binds a glob import, silently keeping existing names.
    fn bind_glob(
        &mut self,
        module: ModuleId,
        namespace: Namespace,
        name: String,
        target: ImportTarget,
        visibility: VisibilityClass,
        span: Span,
    ) {
        let key = normalize(&name);
        let exists = self.module(module).definitions.iter().any(|id| {
            let definition = &self.definitions[id.get() as usize];
            definition.namespace() == namespace && normalize(&definition.name) == key
        }) || self
            .module(module)
            .imports
            .iter()
            .any(|import| import.namespace == namespace && normalize(&import.name) == key);
        if exists {
            return;
        }
        self.modules[module.get() as usize].imports.push(Import {
            name,
            namespace,
            target,
            visibility,
            span,
            glob: true,
        });
    }
}

fn report_duplicate(resolver: &mut Resolver, namespace: Namespace, name: &str, span: Span) {
    resolver.diagnostics.push(
        Diagnostic::error(messages::RESOLVE_CODE, messages::RESOLVE_DUPLICATE, span)
            .with_arg("name", name.to_owned())
            .with_arg("namespace", namespace.as_str()),
    );
}
