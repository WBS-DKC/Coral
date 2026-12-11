//! Item parsing.

use coralc_ast::attr::{Attribute, Field, FieldKind, TupleField, TupleFieldKind, Visibility};
use coralc_ast::generics::{
    Clause, ClauseKind, ClauseModifier, Contract, ContractItem, ContractItemKind, ContractTarget,
};
use coralc_ast::items::{
    AssocTypeDecl, AssocTypeDef, Const, Enum, ExternBlock, ExternFunction, ExternItem,
    ExternItemKind, ExternStatic, FnQualifiers, Function, Impl, ImplItem, ImplItemKind, ImplMethod,
    Item, ItemKind, MacroArmKind, MacroDef, MacroInvocation, Module, ModuleBody, ModuleItems,
    Param, ParamKind, Proc, SelfReceiver, Static, Struct, StructKind, Tag, Trait, TraitItem,
    TraitItemKind, TraitMethod, TraitSignature, TypeAlias, Union, Use, UseAlias, UseSegment,
    UseTree, UseTreeKind, Variant, VariantFields, VariantKind,
};
use coralc_ast::node::{Ident, IdentKind};
use coralc_ast::path::{PathIdent, PathIdentKind, SimplePath, SimplePathKind};
use coralc_lexer::token::{Keyword, Punct, TokenKind};
use coralc_span::Span;

use super::Parser;

impl Parser<'_> {
    pub(super) fn at_item_start(&self) -> bool {
        matches!(
            self.current().kind,
            TokenKind::Keyword(
                Keyword::Fn
                    | Keyword::Proc
                    | Keyword::Struct
                    | Keyword::Enum
                    | Keyword::Union
                    | Keyword::Trait
                    | Keyword::Impl
                    | Keyword::Type
                    | Keyword::Const
                    | Keyword::Static
                    | Keyword::Tag
                    | Keyword::Mod
                    | Keyword::Use
                    | Keyword::Extern
                    | Keyword::Macro
                    | Keyword::Pub
                    | Keyword::Async
            )
        )
    }

    pub(super) fn parse_item(&mut self) -> Option<Item> {
        let initial = self.current().span;
        let attrs = self.parse_outer_attributes();
        let visibility = self.parse_visibility();
        let start = attrs
            .first()
            .map(|attribute| attribute.span)
            .or_else(|| visibility.as_ref().map(|visibility| visibility.span))
            .unwrap_or(initial);
        let Some((kind, end)) = self.parse_item_kind(attrs, visibility) else {
            self.expected_item();
            if !self.at_eof() {
                self.bump();
            }
            return None;
        };
        Some(self.node(self.span_from(start, end), kind))
    }

    fn parse_item_kind(
        &mut self,
        attrs: Vec<Attribute>,
        visibility: Option<Visibility>,
    ) -> Option<(ItemKind, Span)> {
        match self.current().kind {
            TokenKind::Keyword(Keyword::Fn) => {
                let qualifiers = FnQualifiers::default();
                let (function, end) = self.parse_function(attrs, visibility, qualifiers);
                Some((ItemKind::Function(function), end))
            }
            TokenKind::Keyword(Keyword::Proc) => {
                let (proc_item, end) = self.parse_proc(attrs, visibility);
                Some((ItemKind::Proc(proc_item), end))
            }
            TokenKind::Keyword(Keyword::Struct) => {
                let (item, end) = self.parse_struct(attrs, visibility);
                Some((ItemKind::Struct(item), end))
            }
            TokenKind::Keyword(Keyword::Enum) => {
                let (item, end) = self.parse_enum(attrs, visibility);
                Some((ItemKind::Enum(item), end))
            }
            TokenKind::Keyword(Keyword::Union) => {
                let (item, end) = self.parse_union(attrs, visibility);
                Some((ItemKind::Union(item), end))
            }
            TokenKind::Keyword(Keyword::Trait) => {
                let (item, end) = self.parse_trait(attrs, visibility);
                Some((ItemKind::Trait(item), end))
            }
            TokenKind::Keyword(Keyword::Impl) => {
                let (item, end) = self.parse_impl(attrs);
                Some((ItemKind::Impl(item), end))
            }
            TokenKind::Keyword(Keyword::Type) => {
                let (item, end) = self.parse_type_alias(attrs, visibility);
                Some((ItemKind::TypeAlias(item), end))
            }
            TokenKind::Keyword(Keyword::Const) if self.qualifiers_lead_to_fn() => {
                let qualifiers = self.parse_fn_qualifiers();
                let (function, end) = self.parse_function(attrs, visibility, qualifiers);
                Some((ItemKind::Function(function), end))
            }
            TokenKind::Keyword(Keyword::Const) => {
                let (item, end) = self.parse_const(attrs, visibility);
                Some((ItemKind::Const(item), end))
            }
            TokenKind::Keyword(Keyword::Static) => {
                let (item, end) = self.parse_static(attrs, visibility);
                Some((ItemKind::Static(item), end))
            }
            TokenKind::Keyword(Keyword::Tag) => {
                let (item, end) = self.parse_tag(attrs, visibility);
                Some((ItemKind::Tag(item), end))
            }
            TokenKind::Keyword(Keyword::Mod) => {
                let (item, end) = self.parse_module(attrs, visibility);
                Some((ItemKind::Module(item), end))
            }
            TokenKind::Keyword(Keyword::Use) => {
                let (item, end) = self.parse_use(attrs, visibility);
                Some((ItemKind::Use(item), end))
            }
            TokenKind::Keyword(Keyword::Extern) if self.qualifiers_lead_to_fn() => {
                let qualifiers = self.parse_fn_qualifiers();
                let (function, end) = self.parse_function(attrs, visibility, qualifiers);
                Some((ItemKind::Function(function), end))
            }
            TokenKind::Keyword(Keyword::Extern) => {
                let (item, end) = self.parse_extern_block(attrs, visibility);
                Some((ItemKind::ExternBlock(item), end))
            }
            TokenKind::Keyword(Keyword::Macro) => {
                let (item, end) = self.parse_macro_def(attrs, visibility);
                Some((ItemKind::MacroDef(item), end))
            }
            TokenKind::Keyword(Keyword::Async) => {
                let qualifiers = self.parse_fn_qualifiers();
                let (function, end) = self.parse_function(attrs, visibility, qualifiers);
                Some((ItemKind::Function(function), end))
            }
            _ if self.macro_invocation_ahead() => {
                let (item, end) = self.parse_macro_invocation(attrs);
                Some((ItemKind::MacroInvocation(item), end))
            }
            _ => None,
        }
    }

    fn qualifiers_lead_to_fn(&self) -> bool {
        let mut probe = self.fork();
        probe.parse_fn_qualifiers();
        probe.at_keyword(Keyword::Fn)
    }

    fn macro_invocation_ahead(&self) -> bool {
        if !self.at_path_start() {
            return false;
        }
        let mut probe = self.fork();
        probe.parse_expr_path();
        probe.at_punct(Punct::Bang) && probe.peek_is_open_delimiter(1)
    }

    pub(super) fn parse_fn_qualifiers(&mut self) -> FnQualifiers {
        let mut qualifiers = FnQualifiers::default();
        if self.eat_keyword(Keyword::Async) {
            qualifiers.is_async = true;
        }
        if self.eat_keyword(Keyword::Const) {
            qualifiers.is_const = true;
        }
        if self.eat_keyword(Keyword::Extern) {
            let abi = if matches!(self.current().kind, TokenKind::Literal(_)) {
                self.parse_literal()
            } else {
                None
            };
            qualifiers.extern_abi = Some(abi);
        }
        qualifiers
    }

    fn parse_function(
        &mut self,
        attrs: Vec<Attribute>,
        visibility: Option<Visibility>,
        qualifiers: FnQualifiers,
    ) -> (Function, Span) {
        self.expect_keyword(Keyword::Fn, "`fn`");
        let name = self.parse_ident();
        let generics = self.parse_generics();
        let (params, _) = self.parse_params();
        let ret = if self.eat_punct(Punct::Arrow) {
            Some(self.parse_type())
        } else {
            None
        };
        let contract = self.parse_contract();
        let where_clause = self.parse_where_clause();
        let (body, end) = if self.at_punct(Punct::LBrace) {
            let block = self.parse_block();
            let span = block.span;
            (Some(block), span)
        } else {
            let semi = self.current().span;
            self.expect_punct(Punct::Semi, "`;`");
            (None, semi)
        };
        (
            Function {
                attrs,
                visibility,
                qualifiers,
                name,
                generics,
                params,
                ret,
                contract,
                where_clause,
                body,
            },
            end,
        )
    }

    fn parse_proc(
        &mut self,
        attrs: Vec<Attribute>,
        visibility: Option<Visibility>,
    ) -> (Proc, Span) {
        self.bump();
        let name = self.parse_ident();
        let generics = self.parse_generics();
        let (params, _) = self.parse_params();
        let ret = if self.eat_punct(Punct::Arrow) {
            Some(self.parse_type())
        } else {
            None
        };
        let contract = self.parse_contract();
        let where_clause = self.parse_where_clause();
        let body = self.parse_block();
        let end = body.span;
        (
            Proc {
                attrs,
                visibility,
                name,
                generics,
                params,
                ret,
                contract,
                where_clause,
                body,
            },
            end,
        )
    }

    fn parse_params(&mut self) -> (Vec<Param>, Span) {
        let mut params = Vec::new();
        self.expect_punct(Punct::LParen, "`(`");
        while !self.at_punct(Punct::RParen) && !self.at_eof() {
            params.push(self.parse_param());
            if self.eat_punct(Punct::Comma) {
                continue;
            }
            break;
        }
        let close = self.current().span;
        self.expect_punct(Punct::RParen, "`)`");
        (params, close)
    }

    fn parse_param(&mut self) -> Param {
        let start = self.current().span;
        if self.at_punct(Punct::Amp) {
            self.bump();
            let lifetime = self.parse_optional_lifetime();
            let mutable = self.eat_keyword(Keyword::Mut);
            if self.at_keyword(Keyword::SelfValue) {
                let end = self.bump().span;
                return self.node(
                    self.span_from(start, end),
                    ParamKind::Receiver(SelfReceiver {
                        by_ref: true,
                        lifetime,
                        mutable,
                    }),
                );
            }
            self.expected_token("`self`");
            let end = self.current().span;
            return self.node(
                self.span_from(start, end),
                ParamKind::Receiver(SelfReceiver {
                    by_ref: true,
                    lifetime,
                    mutable,
                }),
            );
        }
        if self.at_keyword(Keyword::Mut) && self.peek_keyword(1, Keyword::SelfValue) {
            self.bump();
            let end = self.bump().span;
            return self.node(
                self.span_from(start, end),
                ParamKind::Receiver(SelfReceiver {
                    by_ref: false,
                    lifetime: None,
                    mutable: true,
                }),
            );
        }
        if self.at_keyword(Keyword::SelfValue) {
            let end = self.bump().span;
            return self.node(
                self.span_from(start, end),
                ParamKind::Receiver(SelfReceiver {
                    by_ref: false,
                    lifetime: None,
                    mutable: false,
                }),
            );
        }
        let pattern = self.parse_pattern();
        let ty = if self.eat_punct(Punct::Colon) {
            Some(self.parse_type())
        } else {
            None
        };
        let end = ty.as_ref().map_or(pattern.span, |ty| ty.span);
        self.node(
            self.span_from(start, end),
            ParamKind::Typed {
                pattern: Box::new(pattern),
                ty,
            },
        )
    }

    fn parse_contract(&mut self) -> Option<Contract> {
        if !self.at_contract_clause() {
            return None;
        }
        let start = self.current().span;
        let mut clauses = Vec::new();
        loop {
            let clause = self.parse_contract_clause();
            clauses.push(clause);
            if self.at_punct(Punct::Semi) && self.peek_contract_clause(1) {
                self.bump();
                continue;
            }
            break;
        }
        let end = clauses.last().map_or(start, |clause| clause.span);
        Some(self.node(
            self.span_from(start, end),
            coralc_ast::generics::ContractKind { clauses },
        ))
    }

    fn at_contract_clause(&self) -> bool {
        matches!(
            self.current().kind,
            TokenKind::Keyword(Keyword::Ensures | Keyword::Preserves | Keyword::Break)
        )
    }

    fn peek_contract_clause(&self, distance: usize) -> bool {
        matches!(
            self.peek(distance).kind,
            TokenKind::Keyword(Keyword::Ensures | Keyword::Preserves | Keyword::Break)
        )
    }

    fn parse_contract_clause(&mut self) -> Clause {
        let start = self.current().span;
        let modifier = match self.current().kind {
            TokenKind::Keyword(Keyword::Ensures) => ClauseModifier::Ensures,
            TokenKind::Keyword(Keyword::Preserves) => ClauseModifier::Preserves,
            _ => ClauseModifier::Break,
        };
        self.bump();
        let mut items = Vec::new();
        let mut end = start;
        while !self.at_punct(Punct::Semi)
            && !self.at_punct(Punct::LBrace)
            && !self.at_keyword(Keyword::Where)
            && !self.at_eof()
        {
            let item = self.parse_contract_item();
            end = item.span;
            items.push(item);
            if self.eat_punct(Punct::Comma) {
                continue;
            }
            break;
        }
        self.node(self.span_from(start, end), ClauseKind { modifier, items })
    }

    fn parse_contract_item(&mut self) -> ContractItem {
        let start = self.current().span;
        let target = if self.at_keyword(Keyword::SelfValue) {
            self.bump();
            ContractTarget::SelfValue
        } else {
            ContractTarget::Ident(self.parse_ident())
        };
        self.expect_punct(Punct::Colon, "`:`");
        let tag = self.parse_tag_expr();
        let end = tag.span;
        self.node(self.span_from(start, end), ContractItemKind { target, tag })
    }

    fn parse_struct(
        &mut self,
        attrs: Vec<Attribute>,
        visibility: Option<Visibility>,
    ) -> (Struct, Span) {
        self.bump();
        let name = self.parse_ident();
        let generics = self.parse_generics();
        let where_clause = self.parse_where_clause();
        let (kind, end) = if self.at_punct(Punct::LBrace) {
            let (fields, close) = self.parse_named_fields();
            (StructKind::Named(fields), close)
        } else if self.at_punct(Punct::LParen) {
            let (fields, _) = self.parse_tuple_fields();
            let semi = self.current().span;
            self.expect_punct(Punct::Semi, "`;`");
            (StructKind::Tuple(fields), semi)
        } else {
            let semi = self.current().span;
            self.expect_punct(Punct::Semi, "`;`");
            (StructKind::Unit, semi)
        };
        (
            Struct {
                attrs,
                visibility,
                name,
                generics,
                where_clause,
                kind,
            },
            end,
        )
    }

    fn parse_named_fields(&mut self) -> (Vec<Field>, Span) {
        self.bump();
        let mut fields = Vec::new();
        while !self.at_punct(Punct::RBrace) && !self.at_eof() {
            let start = self.current().span;
            let attrs = self.parse_outer_attributes();
            let visibility = self.parse_visibility();
            let start = attrs
                .first()
                .map(|attribute| attribute.span)
                .or_else(|| visibility.as_ref().map(|visibility| visibility.span))
                .unwrap_or(start);
            let name = self.parse_ident();
            self.expect_punct(Punct::Colon, "`:`");
            let ty = self.parse_type();
            let end = ty.span;
            fields.push(self.node(
                self.span_from(start, end),
                FieldKind {
                    attrs,
                    visibility,
                    name,
                    ty,
                },
            ));
            if !self.eat_punct(Punct::Comma) {
                break;
            }
        }
        let close = self.current().span;
        self.expect_punct(Punct::RBrace, "`}`");
        (fields, close)
    }

    fn parse_tuple_fields(&mut self) -> (Vec<TupleField>, Span) {
        self.bump();
        let mut fields = Vec::new();
        while !self.at_punct(Punct::RParen) && !self.at_eof() {
            let start = self.current().span;
            let attrs = self.parse_outer_attributes();
            let visibility = self.parse_visibility();
            let start = attrs
                .first()
                .map(|attribute| attribute.span)
                .or_else(|| visibility.as_ref().map(|visibility| visibility.span))
                .unwrap_or(start);
            let ty = self.parse_type();
            let end = ty.span;
            fields.push(self.node(
                self.span_from(start, end),
                TupleFieldKind {
                    attrs,
                    visibility,
                    ty,
                },
            ));
            if !self.eat_punct(Punct::Comma) {
                break;
            }
        }
        let close = self.current().span;
        self.expect_punct(Punct::RParen, "`)`");
        (fields, close)
    }

    fn parse_enum(
        &mut self,
        attrs: Vec<Attribute>,
        visibility: Option<Visibility>,
    ) -> (Enum, Span) {
        self.bump();
        let name = self.parse_ident();
        let generics = self.parse_generics();
        let where_clause = self.parse_where_clause();
        self.expect_punct(Punct::LBrace, "`{`");
        let mut variants = Vec::new();
        while !self.at_punct(Punct::RBrace) && !self.at_eof() {
            variants.push(self.parse_variant());
            if !self.eat_punct(Punct::Comma) {
                break;
            }
        }
        let close = self.current().span;
        self.expect_punct(Punct::RBrace, "`}`");
        (
            Enum {
                attrs,
                visibility,
                name,
                generics,
                where_clause,
                variants,
            },
            close,
        )
    }

    fn parse_variant(&mut self) -> Variant {
        let initial = self.current().span;
        let attrs = self.parse_outer_attributes();
        let visibility = self.parse_visibility();
        let start = attrs
            .first()
            .map(|attribute| attribute.span)
            .or_else(|| visibility.as_ref().map(|visibility| visibility.span))
            .unwrap_or(initial);
        let name = self.parse_ident();
        let (fields, end) = if self.at_punct(Punct::LParen) {
            let (fields, close) = self.parse_tuple_fields();
            (VariantFields::Tuple(fields), close)
        } else if self.at_punct(Punct::LBrace) {
            let (fields, close) = self.parse_named_fields();
            (VariantFields::Struct(fields), close)
        } else {
            (VariantFields::Unit, name.span)
        };
        self.node(
            self.span_from(start, end),
            VariantKind {
                attrs,
                visibility,
                name,
                fields,
            },
        )
    }

    fn parse_union(
        &mut self,
        attrs: Vec<Attribute>,
        visibility: Option<Visibility>,
    ) -> (Union, Span) {
        self.bump();
        let name = self.parse_ident();
        let generics = self.parse_generics();
        let where_clause = self.parse_where_clause();
        let (fields, close) = self.parse_named_fields();
        (
            Union {
                attrs,
                visibility,
                name,
                generics,
                where_clause,
                fields,
            },
            close,
        )
    }

    fn parse_trait(
        &mut self,
        attrs: Vec<Attribute>,
        visibility: Option<Visibility>,
    ) -> (Trait, Span) {
        self.bump();
        let name = self.parse_ident();
        let generics = self.parse_generics();
        let supertraits = if self.eat_punct(Punct::Colon) {
            Some(self.parse_bounds())
        } else {
            None
        };
        let where_clause = self.parse_where_clause();
        self.expect_punct(Punct::LBrace, "`{`");
        let mut items = Vec::new();
        while !self.at_punct(Punct::RBrace) && !self.at_eof() {
            let before = (self.position, self.pending.is_some());
            if let Some(item) = self.parse_trait_item() {
                items.push(item);
            }
            if (self.position, self.pending.is_some()) == before {
                if self.at_punct(Punct::RBrace) || self.at_eof() {
                    break;
                }
                self.bump();
            }
        }
        let close = self.current().span;
        self.expect_punct(Punct::RBrace, "`}`");
        (
            Trait {
                attrs,
                visibility,
                name,
                generics,
                supertraits,
                where_clause,
                items,
            },
            close,
        )
    }

    fn parse_trait_item(&mut self) -> Option<TraitItem> {
        let initial = self.current().span;
        let attrs = self.parse_outer_attributes();
        let start = attrs.first().map_or(initial, |attribute| attribute.span);
        if self.at_keyword(Keyword::Fn) {
            let (kind, end) = self.parse_trait_method(attrs);
            let item = self.node(self.span_from(start, end), kind);
            return Some(item);
        }
        if self.at_keyword(Keyword::Type) {
            let (decl, end) = self.parse_assoc_type_decl(attrs);
            let item = self.node(self.span_from(start, end), TraitItemKind::AssocType(decl));
            return Some(item);
        }
        self.expected_item();
        None
    }

    fn parse_trait_method(&mut self, attrs: Vec<Attribute>) -> (TraitItemKind, Span) {
        self.bump();
        let name = self.parse_ident();
        let generics = self.parse_generics();
        let (params, _) = self.parse_params();
        let ret = if self.eat_punct(Punct::Arrow) {
            Some(self.parse_type())
        } else {
            None
        };
        let contract = self.parse_contract();
        let where_clause = self.parse_where_clause();
        if self.at_punct(Punct::LBrace) {
            let body = self.parse_block();
            let end = body.span;
            (
                TraitItemKind::Method(TraitMethod {
                    attrs,
                    name,
                    generics,
                    params,
                    ret,
                    contract,
                    where_clause,
                    body,
                }),
                end,
            )
        } else {
            let end = self.current().span;
            self.expect_punct(Punct::Semi, "`;`");
            (
                TraitItemKind::Signature(TraitSignature {
                    attrs,
                    name,
                    generics,
                    params,
                    ret,
                    contract,
                    where_clause,
                }),
                end,
            )
        }
    }

    fn parse_assoc_type_decl(&mut self, attrs: Vec<Attribute>) -> (AssocTypeDecl, Span) {
        self.bump();
        let name = self.parse_ident();
        let bounds = if self.eat_punct(Punct::Colon) {
            Some(self.parse_bounds())
        } else {
            None
        };
        let where_clause = self.parse_where_clause();
        let end = self.current().span;
        self.expect_punct(Punct::Semi, "`;`");
        (
            AssocTypeDecl {
                attrs,
                name,
                bounds,
                where_clause,
            },
            end,
        )
    }

    fn parse_impl(&mut self, attrs: Vec<Attribute>) -> (Impl, Span) {
        self.bump();
        let generics = self.parse_generics();
        let trait_impl = self.self_type_followed_by_for();
        let (trait_path, self_ty) = if trait_impl {
            let trait_path = self.parse_type_path();
            self.expect_keyword(Keyword::For, "`for`");
            (Some(trait_path), self.parse_type())
        } else {
            (None, self.parse_type())
        };
        let where_clause = self.parse_where_clause();
        self.expect_punct(Punct::LBrace, "`{`");
        let mut items = Vec::new();
        while !self.at_punct(Punct::RBrace) && !self.at_eof() {
            let before = (self.position, self.pending.is_some());
            if let Some(item) = self.parse_impl_item() {
                items.push(item);
            }
            if (self.position, self.pending.is_some()) == before {
                if self.at_punct(Punct::RBrace) || self.at_eof() {
                    break;
                }
                self.bump();
            }
        }
        let close = self.current().span;
        self.expect_punct(Punct::RBrace, "`}`");
        (
            Impl {
                attrs,
                generics,
                trait_path,
                self_ty,
                where_clause,
                items,
            },
            close,
        )
    }

    fn self_type_followed_by_for(&self) -> bool {
        if !self.at_path_start() {
            return false;
        }
        let mut probe = self.fork();
        probe.parse_type_path();
        probe.at_keyword(Keyword::For)
    }

    fn parse_impl_item(&mut self) -> Option<ImplItem> {
        let initial = self.current().span;
        let attrs = self.parse_outer_attributes();
        let visibility = self.parse_visibility();
        let start = attrs
            .first()
            .map(|attribute| attribute.span)
            .or_else(|| visibility.as_ref().map(|visibility| visibility.span))
            .unwrap_or(initial);
        if self.at_keyword(Keyword::Fn)
            || self.at_keyword(Keyword::Async)
            || self.at_keyword(Keyword::Extern)
            || (self.at_keyword(Keyword::Const) && self.qualifiers_lead_to_fn())
        {
            let qualifiers = self.parse_fn_qualifiers();
            let (method, end) = self.parse_impl_method(attrs, visibility, qualifiers);
            let item = self.node(
                self.span_from(start, end),
                ImplItemKind::Method(Box::new(method)),
            );
            return Some(item);
        }
        if self.at_keyword(Keyword::Type) {
            let (definition, end) = self.parse_assoc_type_def(attrs);
            let item = self.node(
                self.span_from(start, end),
                ImplItemKind::AssocType(Box::new(definition)),
            );
            return Some(item);
        }
        self.expected_item();
        None
    }

    fn parse_impl_method(
        &mut self,
        attrs: Vec<Attribute>,
        visibility: Option<Visibility>,
        qualifiers: FnQualifiers,
    ) -> (ImplMethod, Span) {
        self.expect_keyword(Keyword::Fn, "`fn`");
        let name = self.parse_ident();
        let generics = self.parse_generics();
        let (params, _) = self.parse_params();
        let ret = if self.eat_punct(Punct::Arrow) {
            Some(self.parse_type())
        } else {
            None
        };
        let contract = self.parse_contract();
        let where_clause = self.parse_where_clause();
        let body = self.parse_block();
        let end = body.span;
        (
            ImplMethod {
                attrs,
                visibility,
                qualifiers,
                name,
                generics,
                params,
                ret,
                contract,
                where_clause,
                body,
            },
            end,
        )
    }

    fn parse_assoc_type_def(&mut self, attrs: Vec<Attribute>) -> (AssocTypeDef, Span) {
        self.bump();
        let name = self.parse_ident();
        let where_clause = self.parse_where_clause();
        self.expect_punct(Punct::Eq, "`=`");
        let ty = self.parse_type();
        let end = self.current().span;
        self.expect_punct(Punct::Semi, "`;`");
        (
            AssocTypeDef {
                attrs,
                name,
                where_clause,
                ty,
            },
            end,
        )
    }

    fn parse_type_alias(
        &mut self,
        attrs: Vec<Attribute>,
        visibility: Option<Visibility>,
    ) -> (TypeAlias, Span) {
        self.bump();
        let name = self.parse_ident();
        let generics = self.parse_generics();
        let where_clause = self.parse_where_clause();
        self.expect_punct(Punct::Eq, "`=`");
        let ty = self.parse_type();
        let end = self.current().span;
        self.expect_punct(Punct::Semi, "`;`");
        (
            TypeAlias {
                attrs,
                visibility,
                name,
                generics,
                where_clause,
                ty,
            },
            end,
        )
    }

    fn parse_const(
        &mut self,
        attrs: Vec<Attribute>,
        visibility: Option<Visibility>,
    ) -> (Const, Span) {
        self.bump();
        let name = self.parse_ident();
        self.expect_punct(Punct::Colon, "`:`");
        let ty = self.parse_type();
        self.expect_punct(Punct::Eq, "`=`");
        let value = self.parse_expr();
        let end = self.current().span;
        self.expect_punct(Punct::Semi, "`;`");
        (
            Const {
                attrs,
                visibility,
                name,
                ty,
                value,
            },
            end,
        )
    }

    fn parse_static(
        &mut self,
        attrs: Vec<Attribute>,
        visibility: Option<Visibility>,
    ) -> (Static, Span) {
        self.bump();
        let mutable = self.eat_keyword(Keyword::Mut);
        let name = self.parse_ident();
        self.expect_punct(Punct::Colon, "`:`");
        let ty = self.parse_type();
        self.expect_punct(Punct::Eq, "`=`");
        let value = self.parse_expr();
        let end = self.current().span;
        self.expect_punct(Punct::Semi, "`;`");
        (
            Static {
                attrs,
                visibility,
                mutable,
                name,
                ty,
                value,
            },
            end,
        )
    }

    fn parse_tag(&mut self, attrs: Vec<Attribute>, visibility: Option<Visibility>) -> (Tag, Span) {
        self.bump();
        let name = self.parse_ident();
        let mut fragile = false;
        let mut infectious = false;
        loop {
            if self.at_contextual("fragile") {
                self.bump();
                fragile = true;
            } else if self.at_contextual("infectious") {
                self.bump();
                infectious = true;
            } else {
                break;
            }
        }
        let definition = if self.eat_punct(Punct::Eq) {
            Some(self.parse_tag_expr())
        } else {
            None
        };
        let end = self.current().span;
        self.expect_punct(Punct::Semi, "`;`");
        (
            Tag {
                attrs,
                visibility,
                name,
                fragile,
                infectious,
                definition,
            },
            end,
        )
    }

    fn parse_module(
        &mut self,
        attrs: Vec<Attribute>,
        visibility: Option<Visibility>,
    ) -> (Module, Span) {
        self.bump();
        let name = self.parse_ident();
        let (body, end) = if self.at_punct(Punct::LBrace) {
            self.bump();
            let items = self.parse_module_items();
            let close = self.current().span;
            self.expect_punct(Punct::RBrace, "`}`");
            (ModuleBody::Inline(ModuleItems { items }), close)
        } else {
            let end = self.current().span;
            self.expect_punct(Punct::Semi, "`;`");
            (ModuleBody::External, end)
        };
        (
            Module {
                attrs,
                visibility,
                name,
                body,
            },
            end,
        )
    }

    fn parse_use(&mut self, attrs: Vec<Attribute>, visibility: Option<Visibility>) -> (Use, Span) {
        self.bump();
        let tree = self.parse_use_tree();
        let end = self.current().span;
        self.expect_punct(Punct::Semi, "`;`");
        (
            Use {
                attrs,
                visibility,
                tree,
            },
            end,
        )
    }

    fn parse_use_tree(&mut self) -> UseTree {
        let start = self.current().span;
        let leading_colon = self.eat_punct(Punct::ColonColon);
        if self.at_punct(Punct::LBrace) {
            let (segment, end) = self.parse_use_group();
            return self.node(
                self.span_from(start, end),
                UseTreeKind {
                    prefix: None,
                    segment,
                },
            );
        }
        if self.at_punct(Punct::Star) {
            let end = self.bump().span;
            return self.node(
                self.span_from(start, end),
                UseTreeKind {
                    prefix: None,
                    segment: UseSegment::Glob,
                },
            );
        }
        let mut segments = vec![self.parse_path_ident()];
        loop {
            if !self.at_punct(Punct::ColonColon) {
                break;
            }
            self.bump();
            if self.at_punct(Punct::LBrace) {
                let prefix = self.make_simple_path(start, leading_colon, &segments);
                let (segment, end) = self.parse_use_group();
                return self.node(
                    self.span_from(start, end),
                    UseTreeKind {
                        prefix: Some(prefix),
                        segment,
                    },
                );
            }
            if self.at_punct(Punct::Star) {
                let prefix = self.make_simple_path(start, leading_colon, &segments);
                let end = self.bump().span;
                return self.node(
                    self.span_from(start, end),
                    UseTreeKind {
                        prefix: Some(prefix),
                        segment: UseSegment::Glob,
                    },
                );
            }
            segments.push(self.parse_path_ident());
        }
        let last = segments
            .pop()
            .unwrap_or_else(|| self.node(start, PathIdentKind::Ident(String::new())));
        let prefix = if segments.is_empty() {
            None
        } else {
            Some(self.make_simple_path(start, leading_colon, &segments))
        };
        let alias = if self.eat_keyword(Keyword::As) {
            if matches!(self.current().kind, TokenKind::Underscore) {
                self.bump();
                Some(UseAlias::Underscore)
            } else {
                Some(UseAlias::Ident(self.parse_ident()))
            }
        } else {
            None
        };
        let end = match &alias {
            Some(UseAlias::Ident(ident)) => ident.span,
            Some(UseAlias::Underscore) => self.previous_span(),
            None => last.span,
        };
        let name = path_ident_to_ident(self, &last);
        let segment = UseSegment::Name { name, alias };
        self.node(self.span_from(start, end), UseTreeKind { prefix, segment })
    }

    fn make_simple_path(
        &mut self,
        start: Span,
        leading_colon: bool,
        segments: &[PathIdent],
    ) -> SimplePath {
        let end = segments.last().map_or(start, |segment| segment.span);
        let span = self.span_from(start, end);
        self.node(
            span,
            SimplePathKind {
                leading_colon,
                segments: segments.to_vec(),
            },
        )
    }

    fn parse_use_group(&mut self) -> (UseSegment, Span) {
        self.bump();
        let mut trees = Vec::new();
        while !self.at_punct(Punct::RBrace) && !self.at_eof() {
            trees.push(self.parse_use_tree());
            if self.eat_punct(Punct::Comma) {
                continue;
            }
            break;
        }
        let close = self.current().span;
        self.expect_punct(Punct::RBrace, "`}`");
        (UseSegment::Group(trees), close)
    }

    fn parse_extern_block(
        &mut self,
        attrs: Vec<Attribute>,
        visibility: Option<Visibility>,
    ) -> (ExternBlock, Span) {
        self.bump();
        let abi = if matches!(self.current().kind, TokenKind::Literal(_)) {
            self.parse_literal()
        } else {
            None
        };
        self.expect_punct(Punct::LBrace, "`{`");
        let mut items = Vec::new();
        while !self.at_punct(Punct::RBrace) && !self.at_eof() {
            if self.at_inner_attribute_start() {
                let attribute = self.parse_attribute(true);
                let span = attribute.span;
                items.push(self.node(span, ExternItemKind::InnerAttribute(attribute)));
                continue;
            }
            let before = (self.position, self.pending.is_some());
            if let Some(item) = self.parse_extern_item() {
                items.push(item);
            }
            if (self.position, self.pending.is_some()) == before {
                if self.at_punct(Punct::RBrace) || self.at_eof() {
                    break;
                }
                self.bump();
            }
        }
        let close = self.current().span;
        self.expect_punct(Punct::RBrace, "`}`");
        (
            ExternBlock {
                attrs,
                visibility,
                abi,
                items,
            },
            close,
        )
    }

    fn parse_extern_item(&mut self) -> Option<ExternItem> {
        let initial = self.current().span;
        let attrs = self.parse_outer_attributes();
        let start = attrs.first().map_or(initial, |attribute| attribute.span);
        if self.at_keyword(Keyword::Fn) {
            self.bump();
            let name = self.parse_ident();
            let (params, _) = self.parse_params();
            let ret = if self.eat_punct(Punct::Arrow) {
                Some(self.parse_type())
            } else {
                None
            };
            let contract = self.parse_contract();
            let end = self.current().span;
            self.expect_punct(Punct::Semi, "`;`");
            let function = ExternFunction {
                attrs,
                name,
                params,
                ret,
                contract,
            };
            return Some(self.node(
                self.span_from(start, end),
                ExternItemKind::Function(function),
            ));
        }
        if self.at_keyword(Keyword::Static) {
            self.bump();
            let mutable = self.eat_keyword(Keyword::Mut);
            let name = self.parse_ident();
            self.expect_punct(Punct::Colon, "`:`");
            let ty = self.parse_type();
            let end = self.current().span;
            self.expect_punct(Punct::Semi, "`;`");
            let item = ExternStatic {
                attrs,
                mutable,
                name,
                ty,
            };
            return Some(self.node(self.span_from(start, end), ExternItemKind::Static(item)));
        }
        self.expected_item();
        None
    }

    fn parse_macro_def(
        &mut self,
        attrs: Vec<Attribute>,
        visibility: Option<Visibility>,
    ) -> (MacroDef, Span) {
        self.bump();
        let name = self.parse_ident();
        self.expect_punct(Punct::LBrace, "`{`");
        let mut arms = Vec::new();
        while !self.at_punct(Punct::RBrace) && !self.at_eof() {
            let before = (self.position, self.pending.is_some());
            let start = self.current().span;
            let matcher = self.parse_delimited_tree();
            let mut end = self.current().span;
            self.expect_punct(Punct::FatArrow, "`=>`");
            let transcriber = self.parse_delimited_tree();
            if let Some(tree) = &transcriber {
                end = tree.span();
            }
            let semi = self.eat_punct(Punct::Semi);
            if semi {
                end = self.previous_span();
            }
            if let (Some(matcher), Some(transcriber)) = (matcher, transcriber) {
                arms.push(self.node(
                    self.span_from(start, end),
                    MacroArmKind {
                        matcher,
                        transcriber,
                    },
                ));
            }
            if (self.position, self.pending.is_some()) == before {
                if self.at_punct(Punct::RBrace) || self.at_eof() {
                    break;
                }
                self.bump();
            }
        }
        let close = self.current().span;
        self.expect_punct(Punct::RBrace, "`}`");
        (
            MacroDef {
                attrs,
                visibility,
                name,
                arms,
            },
            close,
        )
    }

    fn parse_macro_invocation(&mut self, attrs: Vec<Attribute>) -> (MacroInvocation, Span) {
        let path = self.parse_expr_path();
        self.expect_punct(Punct::Bang, "`!`");
        let tree = self.parse_delimited_tree();
        let end = if let Some(tree) = &tree {
            tree.span()
        } else {
            self.current().span
        };
        let semi = self.eat_punct(Punct::Semi);
        let end = if semi { self.previous_span() } else { end };
        let tree = tree.unwrap_or_else(|| coralc_lexer::token::TokenTree::Delimited {
            delimiter: coralc_lexer::token::Delimiter::Parenthesis,
            open: Span::empty(path.span.file, path.span.end),
            children: Vec::new(),
            close: Span::empty(path.span.file, path.span.end),
        });
        (
            MacroInvocation {
                attrs,
                path,
                tree,
                semi,
            },
            end,
        )
    }
}

fn path_ident_to_ident(parser: &mut Parser<'_>, path_ident: &PathIdent) -> Ident {
    let name = match &path_ident.kind {
        PathIdentKind::Ident(name) => name.clone(),
        PathIdentKind::SelfValue => "self".to_owned(),
        PathIdentKind::SelfType => "Self".to_owned(),
        PathIdentKind::Super => "super".to_owned(),
        PathIdentKind::Crate => "crate".to_owned(),
    };
    parser.node(path_ident.span, IdentKind { name })
}
