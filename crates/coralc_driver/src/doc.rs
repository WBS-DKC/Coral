//! `--emit=doc`: an HTML API reference built from doc comments and
//! signatures (design §14.3 `coral doc`; §14.4 “coraldoc extracts doc
//! comments and signatures; it does not execute code”).
//!
//! The page lists every kept item of the configured crate. Signatures are
//! source slices running from the end of the item's last attribute to the
//! body brace (or the declaration semicolon), so visibility, qualifiers,
//! generics and where clauses appear exactly as written. Doc comments become
//! paragraph text; everything else (types, contracts) is shown on the
//! signature line. Output is deterministic for identical sources.

use coralc_ast::attr::Attribute;
use coralc_hir::cfg;
use coralc_hir::hir::{
    HirCrate, HirImplItem, HirImplItemKind, HirItem, HirItemKind, HirModule, HirModuleBody,
    HirTraitItem, HirTraitItemKind,
};
use coralc_span::{Sources, Span};

/// Page style; inline so the document is a single self-contained file.
const STYLE: &str = "body{font-family:system-ui,sans-serif;max-width:52rem;margin:2rem auto;padding:0 1rem;color:#222;line-height:1.45}h1{font-size:1.55rem}h2{font-size:1.2rem;margin-top:2.4rem}.item{margin:1.1rem 0;padding-left:.85rem;border-left:3px solid #dcdfe3}.kind{font-size:.72rem;color:#666;text-transform:uppercase;letter-spacing:.06em}.sig{font-family:ui-monospace,Consolas,monospace;font-size:.92rem;background:#f4f5f7;padding:.35rem .55rem;margin:.2rem 0;overflow-x:auto}.doc{white-space:pre-wrap;margin:.3rem 0 0}.members{margin-left:1.1rem}";

/// Renders the whole crate as one stand-alone HTML page.
pub(crate) fn render(krate: &HirCrate, sources: Sources<'_>, title: &str) -> String {
    let mut renderer = Renderer {
        sources,
        out: String::new(),
    };
    renderer.head(title);
    renderer.crate_docs(&krate.items);
    renderer.items(&krate.items);
    renderer.out.push_str("</body>\n</html>\n");
    renderer.out
}

struct Renderer<'a> {
    sources: Sources<'a>,
    out: String,
}

/// Where a source-sliced signature stops.
#[derive(Clone, Copy)]
enum Stop {
    /// Before the body brace or the declaration semicolon.
    BodyOrSemi,
    /// Before the declaration semicolon only; initializer braces are kept.
    Semi,
}

impl Renderer<'_> {
    fn head(&mut self, title: &str) {
        self.out.push_str(
            "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<title>Coral API: ",
        );
        escape_into(&mut self.out, title);
        self.out.push_str("</title>\n<style>\n");
        self.out.push_str(STYLE);
        self.out
            .push_str("\n</style>\n</head>\n<body>\n<h1>Coral API: ");
        escape_into(&mut self.out, title);
        self.out.push_str(
            "</h1>\n<p>Doc comments and signatures extracted from the sources; no code was executed.</p>\n",
        );
    }

    /// Renders crate-level `//!` documentation ahead of the item list.
    fn crate_docs(&mut self, items: &[HirItem]) {
        let mut docs = Vec::new();
        for item in items {
            if let HirItemKind::InnerAttribute(attribute) = &item.kind
                && let Some(doc) = self.attribute_doc(attribute)
            {
                docs.push(doc);
            }
        }
        self.doc_block(&docs);
    }

    fn items(&mut self, items: &[HirItem]) {
        for item in items {
            self.item(item);
        }
    }

    fn item(&mut self, item: &HirItem) {
        match &item.kind {
            HirItemKind::Function(function) => {
                let end = function
                    .body
                    .as_ref()
                    .map_or(item.span.end, |body| body.span.start);
                let signature = self.signature(&function.attrs, item.span, end, Stop::BodyOrSemi);
                self.block(
                    "fn",
                    &signature,
                    &function.attrs,
                    function.visibility.is_some(),
                );
            }
            HirItemKind::Proc(procedure) => {
                let signature = self.signature(
                    &procedure.attrs,
                    item.span,
                    procedure.body.span.start,
                    Stop::BodyOrSemi,
                );
                self.block(
                    "proc",
                    &signature,
                    &procedure.attrs,
                    procedure.visibility.is_some(),
                );
            }
            HirItemKind::Struct(data) => {
                let signature =
                    self.signature(&data.attrs, item.span, item.span.end, Stop::BodyOrSemi);
                self.block("struct", &signature, &data.attrs, data.visibility.is_some());
            }
            HirItemKind::Enum(data) => {
                let signature =
                    self.signature(&data.attrs, item.span, item.span.end, Stop::BodyOrSemi);
                self.block("enum", &signature, &data.attrs, data.visibility.is_some());
            }
            HirItemKind::Union(data) => {
                let signature =
                    self.signature(&data.attrs, item.span, item.span.end, Stop::BodyOrSemi);
                self.block("union", &signature, &data.attrs, data.visibility.is_some());
            }
            HirItemKind::Trait(trait_item) => {
                let signature = self.signature(
                    &trait_item.attrs,
                    item.span,
                    item.span.end,
                    Stop::BodyOrSemi,
                );
                let docs = self.docs(&trait_item.attrs);
                self.open("trait", &signature, &docs, trait_item.visibility.is_some());
                self.out.push_str("<div class=\"members\">\n");
                self.trait_items(&trait_item.items);
                self.out.push_str("</div>\n");
                self.close();
            }
            HirItemKind::Impl(implementation) => {
                let signature = self.signature(
                    &implementation.attrs,
                    item.span,
                    item.span.end,
                    Stop::BodyOrSemi,
                );
                let docs = self.docs(&implementation.attrs);
                self.open("impl", &signature, &docs, false);
                self.out.push_str("<div class=\"members\">\n");
                self.impl_items(&implementation.items);
                self.out.push_str("</div>\n");
                self.close();
            }
            HirItemKind::TypeAlias(alias) => {
                self.flat("type", &alias.attrs, item.span, alias.visibility.is_some());
            }
            HirItemKind::Const(item_const) => {
                self.flat(
                    "const",
                    &item_const.attrs,
                    item.span,
                    item_const.visibility.is_some(),
                );
            }
            HirItemKind::Static(item_static) => {
                self.flat(
                    "static",
                    &item_static.attrs,
                    item.span,
                    item_static.visibility.is_some(),
                );
            }
            HirItemKind::Tag(tag) => {
                self.flat("tag", &tag.attrs, item.span, tag.visibility.is_some());
            }
            HirItemKind::Module(module) => self.module(module),
            HirItemKind::Use(_)
            | HirItemKind::ExternBlock(_)
            | HirItemKind::MacroDef(_)
            | HirItemKind::InnerAttribute(_) => {}
        }
    }

    /// Renders a module heading and, for inline modules, its items.
    fn module(&mut self, module: &HirModule) {
        self.out.push_str("<h2 class=\"mod\">mod ");
        escape_into(&mut self.out, &module.name.kind.name);
        if module.visibility.is_some() {
            self.out.push_str(" <span class=\"kind\">pub</span>");
        }
        self.out.push_str("</h2>\n");
        let docs = self.docs(&module.attrs);
        self.doc_block(&docs);
        if let HirModuleBody::Inline(items) = &module.body {
            self.items(items);
        }
    }

    fn trait_items(&mut self, items: &[HirTraitItem]) {
        for item in items {
            match &item.kind {
                HirTraitItemKind::Method(method) => {
                    let signature = self.signature(
                        &method.attrs,
                        item.span,
                        method.body.span.start,
                        Stop::BodyOrSemi,
                    );
                    self.block("fn", &signature, &method.attrs, false);
                }
                HirTraitItemKind::Signature(signature) => {
                    let text = self.signature(
                        &signature.attrs,
                        item.span,
                        item.span.end,
                        Stop::BodyOrSemi,
                    );
                    self.block("fn", &text, &signature.attrs, false);
                }
                HirTraitItemKind::AssocType(_) => {}
            }
        }
    }

    fn impl_items(&mut self, items: &[HirImplItem]) {
        for item in items {
            match &item.kind {
                HirImplItemKind::Method(method) => {
                    let signature = self.signature(
                        &method.attrs,
                        item.span,
                        method.body.span.start,
                        Stop::BodyOrSemi,
                    );
                    self.block("fn", &signature, &method.attrs, method.visibility.is_some());
                }
                HirImplItemKind::AssocType(_) => {}
            }
        }
    }

    /// Renders an item whose signature stops at the declaration semicolon.
    fn flat(&mut self, kind: &str, attrs: &[Attribute], span: Span, public: bool) {
        let signature = self.signature(attrs, span, span.end, Stop::Semi);
        self.block(kind, &signature, attrs, public);
    }

    fn block(&mut self, kind: &str, signature: &str, attrs: &[Attribute], public: bool) {
        let docs = self.docs(attrs);
        self.open(kind, signature, &docs, public);
        self.close();
    }

    fn open(&mut self, kind: &str, signature: &str, docs: &[String], public: bool) {
        self.out
            .push_str("<section class=\"item\">\n<div class=\"kind\">");
        self.out.push_str(kind);
        if public {
            self.out.push_str(" · pub");
        }
        self.out.push_str("</div>\n<pre class=\"sig\">");
        escape_into(&mut self.out, signature);
        self.out.push_str("</pre>\n");
        self.doc_block(docs);
    }

    fn close(&mut self) {
        self.out.push_str("</section>\n");
    }

    fn doc_block(&mut self, docs: &[String]) {
        if docs.is_empty() {
            return;
        }
        self.out.push_str("<div class=\"doc\">");
        escape_into(&mut self.out, &docs.join("\n"));
        self.out.push_str("</div>\n");
    }

    /// Extracts the doc text of `///` / `//!` attributes in source order.
    fn docs(&self, attrs: &[Attribute]) -> Vec<String> {
        let mut docs = Vec::new();
        for attribute in attrs {
            if let Some(doc) = self.attribute_doc(attribute) {
                docs.push(doc);
            }
        }
        docs
    }

    fn attribute_doc(&self, attribute: &Attribute) -> Option<String> {
        if !cfg::attribute_has_name(attribute, "doc") {
            return None;
        }
        let text = self.sources.text(attribute.span).trim();
        if let Some(body) = text
            .strip_prefix("///")
            .or_else(|| text.strip_prefix("//!"))
        {
            return Some(body.strip_prefix(' ').unwrap_or(body).to_owned());
        }
        // An explicitly written `#[doc = "..."]` keeps its quoted text.
        let open = text.find('"')?;
        let close = text.rfind('"')?;
        (close > open).then(|| text[open + 1..close].to_owned())
    }

    /// Source text from just after the item's last attribute to `end`,
    /// truncated at the first boundary the [`Stop`] allows.
    fn signature(&self, attrs: &[Attribute], span: Span, end: u32, stop: Stop) -> String {
        let start = attrs
            .last()
            .map_or(span.start, |attribute| attribute.span.end);
        let end = end.max(start);
        let text = self.sources.text(Span::new(span.file, start, end));
        cut(text, stop).trim().to_owned()
    }
}

/// Truncates a signature slice at a depth-0 boundary.
///
/// Parenthesis and bracket depth guard semicolons nested in types such as
/// `[i32; 3]`; braces only terminate `BodyOrSemi` signatures so aggregate
/// initializers (`= Point { .. }`) survive the `Semi` form.
fn cut(text: &str, stop: Stop) -> &str {
    let mut depth = 0_i32;
    for (index, byte) in text.bytes().enumerate() {
        match byte {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b';' if depth == 0 => return &text[..index],
            b'{' if depth == 0 && matches!(stop, Stop::BodyOrSemi) => return &text[..index],
            _ => {}
        }
    }
    text
}

fn escape_into(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(ch),
        }
    }
}
