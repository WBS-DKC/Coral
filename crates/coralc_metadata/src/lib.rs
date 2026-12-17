//! Versioned package metadata (`.coralmeta`) for the Coral compiler.
//!
//! The D2 skeleton emits canonical item signatures, trait impl headers, tag
//! declarations, macro hashes and the message catalog identity. Later stages
//! add layouts, effect summaries, MIR blobs and AOT mirrors under new
//! `format_version` values. Encoded metadata contains no timestamps, absolute
//! paths or localized text; the checksum covers the canonical JSON encoding.

mod render;

use std::collections::BTreeMap;

use coralc_hir::hir::{HirCrate, HirItem, HirItemKind, HirModuleBody};
use coralc_query::hash::sha256_hex;
use coralc_span::{SourceFile, Sources};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Magic string at the start of every metadata document.
pub const MAGIC: &str = "CORALMETA";
/// Metadata schema version emitted by this crate.
pub const FORMAT_VERSION: u32 = 1;

/// Package metadata document.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Metadata {
    /// Always [`MAGIC`].
    pub magic: String,
    /// Always [`FORMAT_VERSION`] for documents produced here.
    pub format_version: u32,
    /// Version of the producing toolchain.
    pub toolchain_version: String,
    /// Toolchain component versions participating in ABI and cache keys.
    pub toolchain: Toolchain,
    /// Stable package identifier.
    pub package_id: String,
    /// Package version.
    pub package_version: String,
    /// Language edition.
    pub edition: String,
    /// Hash of the package source inputs.
    pub source_hash: String,
    /// Active configuration tags, sorted and deduplicated.
    pub config_tags: Vec<String>,
    /// Target description.
    pub target: Target,
    /// Build profile.
    pub profile: Profile,
    /// Backend selection.
    pub backend: Backend,
    /// Enabled runtime features, sorted and deduplicated.
    pub runtime_features: Vec<String>,
    /// Module-level item signatures in source order.
    pub items: Vec<ItemMetadata>,
    /// Trait impl headers in source order.
    pub trait_impls: Vec<TraitImplMetadata>,
    /// User tag declarations in source order.
    pub tag_decls: Vec<TagDeclMetadata>,
    /// Declarative macro inventory in source order.
    pub macros: Vec<MacroMetadata>,
    /// Message catalog identity.
    pub message_catalog: MessageCatalog,
    /// Lower-case hexadecimal SHA-256 of the canonical encoding with an empty
    /// checksum field.
    pub checksum: String,
}

impl Metadata {
    /// Recomputes and stores the checksum over the canonical encoding.
    pub fn seal(&mut self) -> Result<(), MetadataError> {
        self.checksum.clear();
        let canonical = serde_json::to_string(self)?;
        self.checksum = sha256_hex(canonical.as_bytes());
        Ok(())
    }

    /// Serializes the document, sealing the checksum first.
    pub fn to_json(&self) -> Result<String, MetadataError> {
        let mut sealed = self.clone();
        sealed.seal()?;
        Ok(serde_json::to_string(&sealed)?)
    }

    /// Parses and validates a metadata document.
    pub fn from_json(json: &str) -> Result<Self, MetadataError> {
        let mut metadata: Self = serde_json::from_str(json)?;
        if metadata.magic != MAGIC {
            return Err(MetadataError::MagicMismatch {
                found: metadata.magic,
            });
        }
        if metadata.format_version != FORMAT_VERSION {
            return Err(MetadataError::UnsupportedVersion {
                found: metadata.format_version,
                supported: FORMAT_VERSION,
            });
        }
        let expected = std::mem::take(&mut metadata.checksum);
        let canonical = serde_json::to_string(&metadata)?;
        let actual = sha256_hex(canonical.as_bytes());
        if expected != actual {
            return Err(MetadataError::ChecksumMismatch { expected, actual });
        }
        metadata.checksum = expected;
        Ok(metadata)
    }
}

/// Toolchain component versions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Toolchain {
    /// Rust compiler version used for the toolchain build.
    pub rustc: String,
    /// LLVM version, when relevant.
    pub llvm: String,
    /// Cranelift version, when relevant.
    pub cranelift: String,
    /// Metadata schema version.
    pub metadata_schema: u32,
}

/// Target description.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    /// Target triple, absent when it is not fixed.
    pub triple: Option<String>,
    /// Enabled CPU features, sorted.
    pub cpu_features: Vec<String>,
    /// Enabled GPU backends, sorted.
    pub gpu_backends: Vec<String>,
}

/// Build profile description.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    /// Profile name.
    pub name: String,
    /// Optimization level.
    pub opt_level: String,
    /// Panic strategy.
    pub panic: String,
    /// Whether JIT is the default execution mode.
    pub jit_default: bool,
}

/// Backend selection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Backend {
    /// Default backend name.
    pub default: String,
    /// Per-module backend overrides keyed by module path.
    pub by_module: BTreeMap<String, String>,
}

/// Signature of one item, reduced to canonical strings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureMetadata {
    /// Type and const parameters with bounds.
    pub generics: Vec<String>,
    /// Lifetime parameters with bounds.
    pub lifetimes: Vec<String>,
    /// Parameter declarations or structural members.
    pub params: Vec<String>,
    /// Return or value type.
    pub ret: Option<String>,
    /// Compile-time contracts.
    pub contracts: Option<String>,
    /// Where clause without the trailing block.
    pub where_clause: Option<String>,
    /// Supertraits of a trait.
    pub supertraits: Vec<String>,
}

/// One module-level item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemMetadata {
    /// Stable textual definition id, such as `crate::math::norm`.
    pub def_id: String,
    /// Full path including the crate root and item name.
    pub path: Vec<String>,
    /// Item kind: `fn`, `proc`, `struct`, `enum`, `union`, `trait`, `type`,
    /// `const`, `static` or `mod`.
    pub kind: String,
    /// Effective visibility.
    pub visibility: String,
    /// Canonical signature.
    pub signature: SignatureMetadata,
    /// Outer attributes in source order.
    pub attributes: Vec<String>,
    /// ABI string for foreign or extern-qualified items.
    pub abi: Option<String>,
    /// Whether the item requests C layout.
    pub repr_c: bool,
    /// Whether a static is mutable.
    pub mutable: bool,
}

/// Trait impl header.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TraitImplMetadata {
    /// Stable textual impl id.
    pub impl_id: String,
    /// Rendered implemented trait.
    pub trait_id: String,
    /// Rendered self type.
    pub self_ty: String,
    /// Generic parameters of the impl, lifetime parameters first.
    pub generics: Vec<String>,
    /// Where clause of the impl.
    pub where_clause: Option<String>,
    /// Associated item ids defined by the impl.
    pub method_ids: Vec<String>,
}

/// User tag declaration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagDeclMetadata {
    /// Tag name.
    pub name: String,
    /// Full declaration path.
    pub path: Vec<String>,
    /// Effective visibility.
    pub visibility: String,
    /// Modifiers such as `fragile` and `infectious`.
    pub modifiers: Vec<String>,
    /// Set definition, when written.
    pub definition: Option<String>,
    /// Whether the tag is compiler-provided.
    pub builtin: bool,
}

/// Declarative macro inventory entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacroMetadata {
    /// Macro name.
    pub name: String,
    /// Full declaration path.
    pub path: Vec<String>,
    /// Effective visibility.
    pub visibility: String,
    /// Number of rules.
    pub arms: usize,
    /// Macro kind; currently always `declarative`.
    pub kind: String,
    /// SHA-256 over the macro name and rule source text.
    pub definition_hash: String,
}

/// Message catalog identity carried by metadata.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageCatalog {
    /// Catalog version.
    pub version: u32,
    /// Default locale tag.
    pub default_locale: String,
    /// Available locale tags, sorted.
    pub locales: Vec<String>,
}

/// Inputs controlling metadata construction that are not derived from the HIR.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildOptions {
    /// Stable package identifier.
    pub package_id: String,
    /// Package version.
    pub package_version: String,
    /// Language edition.
    pub edition: String,
    /// Toolchain description.
    pub toolchain: Toolchain,
    /// Active configuration tags.
    pub config_tags: Vec<String>,
    /// Target description.
    pub target: Target,
    /// Build profile.
    pub profile: Profile,
    /// Backend selection.
    pub backend: Backend,
    /// Enabled runtime features.
    pub runtime_features: Vec<String>,
    /// Message catalog identity.
    pub message_catalog: MessageCatalog,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            package_id: "coral.package".to_owned(),
            package_version: "0.1.0".to_owned(),
            edition: "2024".to_owned(),
            toolchain: Toolchain {
                rustc: "unknown".to_owned(),
                llvm: "unknown".to_owned(),
                cranelift: "unknown".to_owned(),
                metadata_schema: FORMAT_VERSION,
            },
            config_tags: Vec::new(),
            target: Target {
                triple: None,
                cpu_features: Vec::new(),
                gpu_backends: Vec::new(),
            },
            profile: Profile {
                name: "dev".to_owned(),
                opt_level: "0".to_owned(),
                panic: "unwind".to_owned(),
                jit_default: false,
            },
            backend: Backend {
                default: "aot".to_owned(),
                by_module: BTreeMap::new(),
            },
            runtime_features: Vec::new(),
            message_catalog: MessageCatalog {
                version: 1,
                default_locale: "en-US".to_owned(),
                locales: vec!["en-US".to_owned(), "zh-CN".to_owned()],
            },
        }
    }
}

/// Metadata construction and validation failures.
#[derive(Debug, Error)]
pub enum MetadataError {
    /// The magic prefix does not match.
    #[error("metadata magic mismatch: found `{found}`")]
    MagicMismatch {
        /// Magic string found in the document.
        found: String,
    },
    /// The format version is not supported by this toolchain.
    #[error("unsupported metadata format version {found}; this toolchain supports {supported}")]
    UnsupportedVersion {
        /// Version found in the document.
        found: u32,
        /// Version supported by this toolchain.
        supported: u32,
    },
    /// The stored checksum does not match the canonical encoding.
    #[error("metadata checksum mismatch: expected {expected}, computed {actual}")]
    ChecksumMismatch {
        /// Checksum stored in the document.
        expected: String,
        /// Checksum recomputed from the canonical encoding.
        actual: String,
    },
    /// The document is not valid JSON for this schema.
    #[error("invalid metadata JSON: {0}")]
    Json(#[from] serde_json::Error),
}

/// Builds metadata for one crate.
///
/// `sources` resolves every span in the crate: pass the whole
/// [`coralc_span::SourceMap`] for a program whose modules are loaded from
/// separate files, so item text and the source digest cover those files too.
/// External-module payloads (layouts, effect summaries, MIR) are added by later
/// compiler stages under new format versions.
pub fn build<'a>(
    krate: &HirCrate,
    sources: impl Into<Sources<'a>>,
    options: &BuildOptions,
) -> Result<Metadata, MetadataError> {
    let sources = sources.into();
    let mut builder = Builder {
        sources,
        items: Vec::new(),
        trait_impls: Vec::new(),
        tag_decls: Vec::new(),
        macros: Vec::new(),
    };
    let mut module_path = vec!["crate".to_owned()];
    builder.walk(&krate.items, &mut module_path);

    let mut config_tags = options.config_tags.clone();
    config_tags.sort();
    config_tags.dedup();
    let mut runtime_features = options.runtime_features.clone();
    runtime_features.sort();
    runtime_features.dedup();
    let mut target = options.target.clone();
    target.cpu_features.sort();
    target.cpu_features.dedup();
    target.gpu_backends.sort();
    target.gpu_backends.dedup();
    let mut message_catalog = options.message_catalog.clone();
    message_catalog.locales.sort();
    message_catalog.locales.dedup();

    let mut metadata = Metadata {
        magic: MAGIC.to_owned(),
        format_version: FORMAT_VERSION,
        toolchain_version: env!("CARGO_PKG_VERSION").to_owned(),
        toolchain: options.toolchain.clone(),
        package_id: options.package_id.clone(),
        package_version: options.package_version.clone(),
        edition: options.edition.clone(),
        source_hash: source_hash(sources),
        config_tags,
        target,
        profile: options.profile.clone(),
        backend: options.backend.clone(),
        runtime_features,
        items: builder.items,
        trait_impls: builder.trait_impls,
        tag_decls: builder.tag_decls,
        macros: builder.macros,
        message_catalog,
        checksum: String::new(),
    };
    metadata.seal()?;
    Ok(metadata)
}

struct Builder<'a> {
    sources: Sources<'a>,
    items: Vec<ItemMetadata>,
    trait_impls: Vec<TraitImplMetadata>,
    tag_decls: Vec<TagDeclMetadata>,
    macros: Vec<MacroMetadata>,
}

/// Digests every participating source file, length-framed in registration order.
///
/// File paths stay out of the digest: the same sources hash identically from any
/// directory and on any host (engineering spec §10.1).
fn source_hash(sources: Sources<'_>) -> String {
    let mut bundle = Vec::new();
    for file in participating_files(sources) {
        bundle.extend_from_slice(&(file.len() as u64).to_le_bytes());
        bundle.extend_from_slice(file.text().as_bytes());
    }
    sha256_hex(&bundle)
}

/// Returns the files whose text feeds the source digest.
fn participating_files<'a>(sources: Sources<'a>) -> Vec<&'a SourceFile> {
    match sources {
        Sources::Single(file) => vec![file],
        Sources::Map(map) => map.files().collect(),
    }
}

struct ItemDetails {
    attributes: Vec<String>,
    abi: Option<String>,
    repr_c: bool,
    mutable: bool,
}

impl Builder<'_> {
    fn walk(&mut self, items: &[HirItem], module_path: &mut Vec<String>) {
        for item in items {
            match &item.kind {
                HirItemKind::Function(function) => {
                    let attributes = render::render_attributes(&function.attrs, self.sources);
                    let signature = render::function_signature(
                        function.generics.as_ref(),
                        &function.params,
                        function.ret.as_ref(),
                        function.contract.as_ref(),
                        function.where_clause.as_ref(),
                        self.sources,
                    );
                    let abi = render::render_abi(&function.qualifiers, self.sources);
                    self.push_item(
                        module_path,
                        &function.name.kind.name,
                        "fn",
                        &render::render_visibility(&function.visibility),
                        signature,
                        ItemDetails {
                            attributes,
                            abi,
                            repr_c: false,
                            mutable: false,
                        },
                    );
                }
                HirItemKind::Proc(proc) => {
                    let attributes = render::render_attributes(&proc.attrs, self.sources);
                    let signature = render::function_signature(
                        proc.generics.as_ref(),
                        &proc.params,
                        proc.ret.as_ref(),
                        proc.contract.as_ref(),
                        proc.where_clause.as_ref(),
                        self.sources,
                    );
                    self.push_item(
                        module_path,
                        &proc.name.kind.name,
                        "proc",
                        &render::render_visibility(&proc.visibility),
                        signature,
                        ItemDetails {
                            attributes,
                            abi: None,
                            repr_c: false,
                            mutable: false,
                        },
                    );
                }
                HirItemKind::Struct(item) => {
                    let attributes = render::render_attributes(&item.attrs, self.sources);
                    let signature =
                        render::struct_signature(item.generics.as_ref(), &item.kind, self.sources);
                    let repr_c = render::has_repr_c(&item.attrs, self.sources);
                    self.push_item(
                        module_path,
                        &item.name.kind.name,
                        "struct",
                        &render::render_visibility(&item.visibility),
                        signature,
                        ItemDetails {
                            attributes,
                            abi: None,
                            repr_c,
                            mutable: false,
                        },
                    );
                }
                HirItemKind::Enum(item) => {
                    let attributes = render::render_attributes(&item.attrs, self.sources);
                    let signature = render::enum_signature(
                        item.generics.as_ref(),
                        &item.variants,
                        self.sources,
                    );
                    let repr_c = render::has_repr_c(&item.attrs, self.sources);
                    self.push_item(
                        module_path,
                        &item.name.kind.name,
                        "enum",
                        &render::render_visibility(&item.visibility),
                        signature,
                        ItemDetails {
                            attributes,
                            abi: None,
                            repr_c,
                            mutable: false,
                        },
                    );
                }
                HirItemKind::Union(item) => {
                    let attributes = render::render_attributes(&item.attrs, self.sources);
                    let signature =
                        render::union_signature(item.generics.as_ref(), &item.fields, self.sources);
                    let repr_c = render::has_repr_c(&item.attrs, self.sources);
                    self.push_item(
                        module_path,
                        &item.name.kind.name,
                        "union",
                        &render::render_visibility(&item.visibility),
                        signature,
                        ItemDetails {
                            attributes,
                            abi: None,
                            repr_c,
                            mutable: false,
                        },
                    );
                }
                HirItemKind::Trait(item) => {
                    let attributes = render::render_attributes(&item.attrs, self.sources);
                    let signature = render::trait_signature(
                        item.generics.as_ref(),
                        item.supertraits.as_ref(),
                        &item.items,
                        self.sources,
                    );
                    self.push_item(
                        module_path,
                        &item.name.kind.name,
                        "trait",
                        &render::render_visibility(&item.visibility),
                        signature,
                        ItemDetails {
                            attributes,
                            abi: None,
                            repr_c: false,
                            mutable: false,
                        },
                    );
                }
                HirItemKind::TypeAlias(item) => {
                    let attributes = render::render_attributes(&item.attrs, self.sources);
                    let signature = render::alias_signature(
                        item.generics.as_ref(),
                        &item.ty,
                        item.where_clause.as_ref(),
                        self.sources,
                    );
                    self.push_item(
                        module_path,
                        &item.name.kind.name,
                        "type",
                        &render::render_visibility(&item.visibility),
                        signature,
                        ItemDetails {
                            attributes,
                            abi: None,
                            repr_c: false,
                            mutable: false,
                        },
                    );
                }
                HirItemKind::Const(item) => {
                    let attributes = render::render_attributes(&item.attrs, self.sources);
                    let signature = render::value_signature(&item.ty, self.sources);
                    self.push_item(
                        module_path,
                        &item.name.kind.name,
                        "const",
                        &render::render_visibility(&item.visibility),
                        signature,
                        ItemDetails {
                            attributes,
                            abi: None,
                            repr_c: false,
                            mutable: false,
                        },
                    );
                }
                HirItemKind::Static(item) => {
                    let attributes = render::render_attributes(&item.attrs, self.sources);
                    let signature = render::value_signature(&item.ty, self.sources);
                    self.push_item(
                        module_path,
                        &item.name.kind.name,
                        "static",
                        &render::render_visibility(&item.visibility),
                        signature,
                        ItemDetails {
                            attributes,
                            abi: None,
                            repr_c: false,
                            mutable: item.mutable,
                        },
                    );
                }
                HirItemKind::Tag(item) => {
                    let mut modifiers = Vec::new();
                    if item.fragile {
                        modifiers.push("fragile".to_owned());
                    }
                    if item.infectious {
                        modifiers.push("infectious".to_owned());
                    }
                    let mut path = module_path.clone();
                    path.push(item.name.kind.name.clone());
                    self.tag_decls.push(TagDeclMetadata {
                        name: item.name.kind.name.clone(),
                        path,
                        visibility: render::render_visibility(&item.visibility),
                        modifiers,
                        definition: item.definition.as_ref().map(render::render_tag),
                        builtin: false,
                    });
                }
                HirItemKind::Module(item) => {
                    let attributes = render::render_attributes(&item.attrs, self.sources);
                    self.push_item(
                        module_path,
                        &item.name.kind.name,
                        "mod",
                        &render::render_visibility(&item.visibility),
                        render::empty_signature(),
                        ItemDetails {
                            attributes,
                            abi: None,
                            repr_c: false,
                            mutable: false,
                        },
                    );
                    if let HirModuleBody::Inline(items) = &item.body {
                        module_path.push(item.name.kind.name.clone());
                        self.walk(items, module_path);
                        module_path.pop();
                    }
                }
                HirItemKind::ExternBlock(block) => {
                    let abi = block
                        .abi
                        .as_ref()
                        .and_then(|abi| render::abi_text(abi, self.sources));
                    for item in &block.items {
                        match &item.kind {
                            coralc_ast::items::ExternItemKind::Function(function) => {
                                let attributes =
                                    render::render_attributes(&function.attrs, self.sources);
                                let signature = render::function_signature(
                                    None,
                                    &function.params,
                                    function.ret.as_ref(),
                                    function.contract.as_ref(),
                                    None,
                                    self.sources,
                                );
                                self.push_item(
                                    module_path,
                                    &function.name.kind.name,
                                    "fn",
                                    "private",
                                    signature,
                                    ItemDetails {
                                        attributes,
                                        abi: abi.clone(),
                                        repr_c: false,
                                        mutable: false,
                                    },
                                );
                            }
                            coralc_ast::items::ExternItemKind::Static(item) => {
                                let attributes =
                                    render::render_attributes(&item.attrs, self.sources);
                                let signature = render::value_signature(&item.ty, self.sources);
                                self.push_item(
                                    module_path,
                                    &item.name.kind.name,
                                    "static",
                                    "private",
                                    signature,
                                    ItemDetails {
                                        attributes,
                                        abi: abi.clone(),
                                        repr_c: false,
                                        mutable: item.mutable,
                                    },
                                );
                            }
                            coralc_ast::items::ExternItemKind::InnerAttribute(_) => {}
                        }
                    }
                }
                HirItemKind::MacroDef(item) => {
                    let mut material = item.name.kind.name.clone();
                    for arm in &item.arms {
                        material.push('\u{0}');
                        if let Some(text) = self.sources.span_text(arm.span) {
                            material.push_str(text);
                        }
                    }
                    let mut path = module_path.clone();
                    path.push(item.name.kind.name.clone());
                    self.macros.push(MacroMetadata {
                        name: item.name.kind.name.clone(),
                        path,
                        visibility: render::render_visibility(&item.visibility),
                        arms: item.arms.len(),
                        kind: "declarative".to_owned(),
                        definition_hash: sha256_hex(material.as_bytes()),
                    });
                }
                HirItemKind::Impl(item) => {
                    self.push_trait_impl(item, module_path);
                }
                HirItemKind::Use(_) | HirItemKind::InnerAttribute(_) => {}
            }
        }
    }

    fn push_item(
        &mut self,
        module_path: &[String],
        name: &str,
        kind: &str,
        visibility: &str,
        signature: SignatureMetadata,
        details: ItemDetails,
    ) {
        let mut path = module_path.to_vec();
        path.push(name.to_owned());
        self.items.push(ItemMetadata {
            def_id: path.join("::"),
            path,
            kind: kind.to_owned(),
            visibility: visibility.to_owned(),
            signature,
            attributes: details.attributes,
            abi: details.abi,
            repr_c: details.repr_c,
            mutable: details.mutable,
        });
    }

    fn push_trait_impl(&mut self, item: &coralc_hir::hir::HirImpl, module_path: &[String]) {
        let Some(trait_path) = &item.trait_path else {
            return;
        };
        let trait_id = render::render_type_path(trait_path, self.sources);
        let self_ty = render::render_type(&item.self_ty, self.sources);
        let impl_id = format!(
            "{}::<impl {trait_id} for {self_ty}>",
            module_path.join("::")
        );
        // Appendix B gives `trait_impls` no lifetime slot, so the lifetime
        // parameters lead the generic list exactly as an impl header renders them.
        let (parameters, lifetimes) = render::generics_parts(item.generics.as_ref(), self.sources);
        let generics: Vec<String> = lifetimes.into_iter().chain(parameters).collect();
        let method_ids = item
            .items
            .iter()
            .map(|item| match &item.kind {
                coralc_hir::hir::HirImplItemKind::Method(method) => {
                    format!("{impl_id}::{}", method.name.kind.name)
                }
                coralc_hir::hir::HirImplItemKind::AssocType(definition) => {
                    format!("{impl_id}::{}", definition.name.kind.name)
                }
            })
            .collect();
        self.trait_impls.push(TraitImplMetadata {
            impl_id,
            trait_id,
            self_ty,
            generics,
            where_clause: item
                .where_clause
                .as_ref()
                .map(|clause| render::render_where(clause, self.sources)),
            method_ids,
        });
    }
}
