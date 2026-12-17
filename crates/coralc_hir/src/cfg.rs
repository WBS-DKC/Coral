//! Conditional compilation: configuration tag sets and `#[when]` evaluation.
//!
//! Configuration tags decide whether an item is compiled at all; they are
//! disjoint from value tags such as `sorted` or `dirty`. Evaluation happens
//! after parsing and before macro expansion. Excluded items stay in the AST
//! for IDE support but are never lowered into the HIR.

use std::collections::BTreeSet;

use coralc_ast::attr::{Attribute, AttributeInput};
use coralc_ast::items::{File, Item, ItemKind};
use coralc_ast::path::{PathIdentKind, SimplePath};
use coralc_diag::{Diagnostic, messages};
use coralc_lexer::token::{Delimiter, Punct, TokenKind, TokenTree};
use coralc_span::{SourceFile, Span};

/// A set of enabled configuration tags.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CfgSet {
    tags: BTreeSet<String>,
}

impl CfgSet {
    /// Creates an empty configuration tag set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts a tag and returns whether it was not already present.
    pub fn insert(&mut self, tag: impl Into<String>) -> bool {
        self.tags.insert(tag.into())
    }

    /// Inserts a tag, consuming and returning the set.
    #[must_use]
    pub fn with_tag(mut self, tag: impl Into<String>) -> Self {
        self.insert(tag);
        self
    }

    /// Returns whether `tag` is enabled.
    #[must_use]
    pub fn contains(&self, tag: &str) -> bool {
        self.tags.contains(tag)
    }

    /// Iterates over enabled tags in sorted order.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.tags.iter().map(String::as_str)
    }

    /// Returns whether no tag is enabled.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tags.is_empty()
    }

    /// Builds the built-in configuration tags for a target triple and profile.
    ///
    /// Target detection is intentionally conservative: an unrecognized triple
    /// contributes no target or architecture tag. GPU capability tags are not
    /// derived and must be supplied by the build configuration.
    #[must_use]
    pub fn from_target(triple: Option<&str>, release: bool) -> Self {
        let mut set = Self::new();
        if let Some(triple) = triple {
            if triple.contains("windows") {
                set.insert("target_windows");
            } else if triple.contains("linux") {
                set.insert("target_linux");
            } else if triple.contains("darwin") || triple.contains("macos") {
                set.insert("target_macos");
            }
            if triple.starts_with("x86_64") {
                set.insert("arch_x86_64");
            } else if triple.starts_with("aarch64") || triple.starts_with("arm64") {
                // `arm64` is Apple's spelling of `aarch64`.
                set.insert("arch_aarch64");
            }
        }
        if release {
            set.insert("profile_release");
        }
        set
    }
}

/// Configuration tag expression.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CfgExpr {
    /// A single configuration tag.
    Tag(String),
    /// Logical negation.
    Not(Box<CfgExpr>),
    /// Both operands must hold.
    And(Box<CfgExpr>, Box<CfgExpr>),
    /// Either operand may hold.
    Or(Box<CfgExpr>, Box<CfgExpr>),
}

impl CfgExpr {
    /// Evaluates the expression against an enabled tag set.
    #[must_use]
    pub fn eval(&self, cfg: &CfgSet) -> bool {
        match self {
            Self::Tag(tag) => cfg.contains(tag),
            Self::Not(inner) => !inner.eval(cfg),
            Self::And(left, right) => left.eval(cfg) && right.eval(cfg),
            Self::Or(left, right) => left.eval(cfg) || right.eval(cfg),
        }
    }
}

/// Collects file tags from `#![tags(...)]` attributes in `file`.
///
/// Returns the declared tags in declaration order; duplicates collapse.
pub fn file_tags(file: &File, source: &SourceFile) -> Result<CfgSet, Vec<Diagnostic>> {
    let mut tags = CfgSet::new();
    let mut diagnostics = Vec::new();
    for item in &file.kind.items {
        let ItemKind::InnerAttribute(attribute) = &item.kind else {
            continue;
        };
        if !attribute_has_name(attribute, "tags") {
            continue;
        }
        match &attribute.kind.input {
            Some(AttributeInput::Paren(trees)) => {
                if let Err(span) = parse_tag_list(trees, source, &mut tags) {
                    diagnostics.push(Diagnostic::error(
                        messages::PARSE_CODE,
                        messages::CFG_INVALID_FILE_TAGS,
                        span,
                    ));
                }
            }
            _ => diagnostics.push(Diagnostic::error(
                messages::PARSE_CODE,
                messages::CFG_INVALID_FILE_TAGS,
                attribute.span,
            )),
        }
    }
    if diagnostics.is_empty() {
        Ok(tags)
    } else {
        Err(diagnostics)
    }
}

/// Builds the configuration tag set for one file: `base` plus its file tags.
pub fn cfg_for_file(
    base: &CfgSet,
    file: &File,
    source: &SourceFile,
) -> Result<CfgSet, Vec<Diagnostic>> {
    let mut set = base.clone();
    for tag in file_tags(file, source)?.iter() {
        set.insert(tag);
    }
    Ok(set)
}

/// Evaluates all `#[when(...)]` attributes in `attrs`.
///
/// Absent conditions are enabled. Multiple conditions are conjunctive.
pub fn when_enabled(
    attrs: &[Attribute],
    cfg: &CfgSet,
    source: &SourceFile,
) -> Result<bool, Vec<Diagnostic>> {
    let mut enabled = true;
    let mut diagnostics = Vec::new();
    for attribute in attrs {
        if !attribute_has_name(attribute, "when") {
            continue;
        }
        match when_expression(attribute, source) {
            Ok(expression) => enabled &= expression.eval(cfg),
            Err(error) => diagnostics.push(match error {
                TagError::InvalidWhen => Diagnostic::error(
                    messages::PARSE_CODE,
                    messages::CFG_INVALID_WHEN,
                    attribute.span,
                ),
                TagError::InvalidExpression(span) => {
                    Diagnostic::error(messages::PARSE_CODE, messages::CFG_INVALID_EXPRESSION, span)
                }
                TagError::DepthExceeded(span) => {
                    Diagnostic::error(messages::PARSE_CODE, messages::CFG_DEPTH_LIMIT, span)
                        .with_arg("limit", i64::from(NESTING_LIMIT))
                }
            }),
        }
    }
    if diagnostics.is_empty() {
        Ok(enabled)
    } else {
        Err(diagnostics)
    }
}

/// Returns the outer attributes carried by an item, if any.
///
/// Inner attributes are directives rather than items and yield `None`.
#[must_use]
pub fn item_attributes(item: &Item) -> Option<&[Attribute]> {
    match &item.kind {
        ItemKind::Function(item) => Some(&item.attrs),
        ItemKind::Proc(item) => Some(&item.attrs),
        ItemKind::Struct(item) => Some(&item.attrs),
        ItemKind::Enum(item) => Some(&item.attrs),
        ItemKind::Union(item) => Some(&item.attrs),
        ItemKind::Trait(item) => Some(&item.attrs),
        ItemKind::Impl(item) => Some(&item.attrs),
        ItemKind::TypeAlias(item) => Some(&item.attrs),
        ItemKind::Const(item) => Some(&item.attrs),
        ItemKind::Static(item) => Some(&item.attrs),
        ItemKind::Tag(item) => Some(&item.attrs),
        ItemKind::Module(item) => Some(&item.attrs),
        ItemKind::Use(item) => Some(&item.attrs),
        ItemKind::ExternBlock(item) => Some(&item.attrs),
        ItemKind::MacroDef(item) => Some(&item.attrs),
        ItemKind::MacroInvocation(item) => Some(&item.attrs),
        ItemKind::InnerAttribute(_) => None,
    }
}

/// Returns whether an item participates in compilation under `cfg`.
pub fn item_enabled(
    item: &Item,
    cfg: &CfgSet,
    source: &SourceFile,
) -> Result<bool, Vec<Diagnostic>> {
    match item_attributes(item) {
        Some(attrs) => when_enabled(attrs, cfg, source),
        None => Ok(true),
    }
}

/// Returns whether `attribute` names the simple identifier `name`.
#[must_use]
pub fn attribute_has_name(attribute: &Attribute, name: &str) -> bool {
    simple_ident(&attribute.kind.path) == Some(name)
}

fn simple_ident(path: &SimplePath) -> Option<&str> {
    if path.kind.leading_colon || path.kind.segments.len() != 1 {
        return None;
    }
    match &path.kind.segments[0].kind {
        PathIdentKind::Ident(name) => Some(name),
        _ => None,
    }
}

fn parse_tag_list(trees: &[TokenTree], source: &SourceFile, tags: &mut CfgSet) -> Result<(), Span> {
    let mut index = 0;
    while index < trees.len() {
        let tree = &trees[index];
        let TokenTree::Token(token) = tree else {
            return Err(tree.span());
        };
        if !matches!(token.kind, TokenKind::Ident) {
            return Err(token.span);
        }
        tags.insert(token.text(source));
        index += 1;
        if index == trees.len() {
            break;
        }
        let separator = &trees[index];
        if !is_punct(separator, Punct::Comma) {
            return Err(separator.span());
        }
        index += 1;
    }
    Ok(())
}

/// Failure while reading a configuration condition.
enum TagError {
    /// The attribute did not have the required `(...)` shape.
    InvalidWhen,
    /// The condition tokens are not a valid tag expression.
    InvalidExpression(Span),
    /// The condition nests deeper than `NESTING_LIMIT`.
    DepthExceeded(Span),
}

/// Deepest operator or group nesting a condition may carry.
///
/// Each level costs native recursion, so the cap keeps a hostile attribute from
/// overflowing the compile thread instead of producing a diagnostic.
const NESTING_LIMIT: u32 = 64;

fn when_expression(attribute: &Attribute, source: &SourceFile) -> Result<CfgExpr, TagError> {
    match &attribute.kind.input {
        Some(AttributeInput::Paren(trees)) => {
            TagExprParser::new(trees, source).parse(attribute.span)
        }
        _ => Err(TagError::InvalidWhen),
    }
}

struct TagExprParser<'a> {
    source: &'a SourceFile,
    trees: &'a [TokenTree],
    position: usize,
    depth: u32,
}

impl<'a> TagExprParser<'a> {
    fn new(trees: &'a [TokenTree], source: &'a SourceFile) -> Self {
        Self {
            source,
            trees,
            position: 0,
            depth: 0,
        }
    }

    fn nested(trees: &'a [TokenTree], source: &'a SourceFile, depth: u32) -> Self {
        Self {
            source,
            trees,
            position: 0,
            depth,
        }
    }

    fn parse(mut self, fallback: Span) -> Result<CfgExpr, TagError> {
        let expression = self.parse_or(fallback)?;
        if self.position != self.trees.len() {
            return Err(invalid_expression(self.trees[self.position].span()));
        }
        Ok(expression)
    }

    fn parse_or(&mut self, fallback: Span) -> Result<CfgExpr, TagError> {
        let mut left = self.parse_and(fallback)?;
        while self.eat_punct(Punct::Pipe) {
            let right = self.parse_and(fallback)?;
            left = CfgExpr::Or(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_and(&mut self, fallback: Span) -> Result<CfgExpr, TagError> {
        let mut left = self.parse_diff(fallback)?;
        while self.eat_punct(Punct::Amp) {
            let right = self.parse_diff(fallback)?;
            left = CfgExpr::And(Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    fn parse_diff(&mut self, fallback: Span) -> Result<CfgExpr, TagError> {
        let mut left = self.parse_not(fallback)?;
        while self.eat_punct(Punct::Minus) {
            let right = self.parse_not(fallback)?;
            left = CfgExpr::And(Box::new(left), Box::new(CfgExpr::Not(Box::new(right))));
        }
        Ok(left)
    }

    fn parse_not(&mut self, fallback: Span) -> Result<CfgExpr, TagError> {
        let bang = match self.trees.get(self.position) {
            Some(tree) if is_punct(tree, Punct::Bang) => tree.span(),
            _ => return self.parse_atom(fallback),
        };
        if self.depth >= NESTING_LIMIT {
            return Err(TagError::DepthExceeded(bang));
        }
        self.position += 1;
        self.depth += 1;
        let inner = self.parse_not(fallback);
        self.depth -= 1;
        Ok(CfgExpr::Not(Box::new(inner?)))
    }

    fn parse_atom(&mut self, fallback: Span) -> Result<CfgExpr, TagError> {
        let Some(tree) = self.trees.get(self.position) else {
            return Err(invalid_expression(fallback));
        };
        match tree {
            TokenTree::Token(token) if matches!(token.kind, TokenKind::Ident) => {
                self.position += 1;
                Ok(CfgExpr::Tag(token.text(self.source).to_owned()))
            }
            TokenTree::Delimited {
                delimiter: Delimiter::Parenthesis,
                children,
                ..
            } => {
                if self.depth >= NESTING_LIMIT {
                    return Err(TagError::DepthExceeded(tree.span()));
                }
                self.position += 1;
                TagExprParser::nested(children, self.source, self.depth + 1).parse(tree.span())
            }
            other => Err(invalid_expression(other.span())),
        }
    }

    fn eat_punct(&mut self, punct: Punct) -> bool {
        if self
            .trees
            .get(self.position)
            .is_some_and(|tree| is_punct(tree, punct))
        {
            self.position += 1;
            true
        } else {
            false
        }
    }
}

fn is_punct(tree: &TokenTree, punct: Punct) -> bool {
    matches!(
        tree,
        TokenTree::Token(token)
            if matches!(token.kind, TokenKind::Punct(current) if current == punct)
    )
}

fn invalid_expression(span: Span) -> TagError {
    TagError::InvalidExpression(span)
}
