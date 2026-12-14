//! The `ctx` grammar: declared parameters, passed arguments, the `…Ctx` struct's name and
//! literals, and the scan that tells whether an encode body reads a parameter.

use crate::{has_name, same_name};
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::parse::{Parse, ParseStream};
use syn::{Ident, Token, Type, Visibility};

/// A declared context parameter `name: Ty` from `ctx(name: Ty, …)`.
pub(super) struct CtxParam {
    /// Parameter name exposed by the generated context.
    pub(super) name: Ident,

    /// Declared type carried by this parameter.
    pub(super) ty: Type,
}

impl Parse for CtxParam {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let name: Ident = input.parse()?;
        input.parse::<Token![:]>()?;
        let ty: Type = input.parse()?;
        Ok(CtxParam { name, ty })
    }
}

/// A context argument, either shorthand `name` or an alias `name = source`.
#[derive(Clone)]
pub(super) struct CtxArg {
    /// Destination field in the nested context.
    pub(super) name: Ident,

    /// Enclosing binding whose value supplies the argument.
    pub(super) source: Ident,
}

impl Parse for CtxArg {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let name: Ident = input.parse()?;
        let source = if input.peek(Token![=]) {
            input.parse::<Token![=]>()?;
            input.parse()?
        } else {
            name.clone()
        };
        Ok(Self { name, source })
    }
}

/// Keep a colliding match-arm field separate from an earlier context parameter.
pub(super) fn field_binding_ident(name: &Ident) -> Ident {
    let mut local = name.clone();
    local.set_span(name.span().resolved_at(proc_macro2::Span::mixed_site()));
    local
}

/// The generated context-struct name for a type/ident — `Foo` ⇒ `FooCtx`.
pub(super) fn ctx_struct_ident(name: &Ident) -> Ident {
    format_ident!("{}Ctx", name)
}

/// The `…Ctx` struct a `ctx(...)` type's front-end emits beside it, with its positional
/// `new`: one field per declared parameter, as visible as the type. `None` for a type that
/// declares no context.
pub(super) fn ctx_struct_def(
    vis: &Visibility,
    name: &Ident,
    ctx: &[(Ident, Type)],
) -> Option<TokenStream2> {
    if ctx.is_empty() {
        return None;
    }
    let ctx_name = ctx_struct_ident(name);
    let decls = ctx.iter().map(|(n, t)| {
        let doc = format!("The `{n}` context parameter.");
        quote!(#[doc = #doc] #vis #n: #t)
    });
    let params = ctx.iter().map(|(n, t)| quote!(#n: #t));
    let names = ctx.iter().map(|(n, _)| n);
    Some(quote! {
        #[derive(Clone)]
        #[doc = "Context for the matching `#[bin(ctx(...))]` type — pass it to `decode_with`."]
        #vis struct #ctx_name { #(#decls),* }
        impl #ctx_name {
            #[doc = "Construct the context positionally, in declaration order."]
            #vis fn new(#(#params),*) -> Self {
                Self { #(#names),* }
            }
        }
    })
}

/// The context-struct **type** for a field/element type — appends `Ctx` to the
/// last path segment so `m::Value` ⇒ `m::ValueCtx`. Seen through a `macro_rules!` type
/// fragment ([`crate::ungroup`]).
pub(super) fn ctx_struct_ty(ty: &Type) -> syn::Result<TokenStream2> {
    if let Type::Path(p) = crate::ungroup(ty) {
        let mut path = p.path.clone();
        if let Some(last) = path.segments.last_mut() {
            last.ident = ctx_struct_ident(&last.ident);
            last.arguments = syn::PathArguments::None;
            return Ok(quote!(#path));
        }
    }
    Err(syn::Error::new_spanned(
        ty,
        "a `ctx`-parameterized field must have a path type (so its `…Ctx` struct can be named)",
    ))
}

/// The context-struct literal for a `ctx { a, b }` pass, resolving each name:
/// on encode a parent **field** becomes `name: self.name`, anything else (the
/// parent's own ctx param, already a local) stays shorthand `name`. On decode all
/// names are locals, so all stay shorthand.
pub(super) fn ctx_literal(
    ctx_ty: &TokenStream2,
    names: &[CtxArg],
    field_set: Option<&[&Ident]>,
) -> TokenStream2 {
    let inits = names.iter().map(|arg| {
        let n = &arg.name;
        let source = &arg.source;
        match field_set {
            Some(fields) if has_name(fields, source) => quote!(#n: self.#source),
            _ if same_name(n, source) => quote!(#source),
            _ => quote!(#n: #source),
        }
    });
    quote!(#ctx_ty { #(#inits),* })
}

/// Rewrite free expression names while preserving local Rust binding scopes.
/// The boolean also serves context-use detection without inspecting generated code.
pub(super) fn resolve_expr(
    expr: &syn::Expr,
    replacements: &[(Ident, syn::Expr)],
) -> (syn::Expr, bool) {
    resolve_expr_mode(expr, replacements, NameUse::Projection)
}

/// For canonical helpers, a conditional binding can disappear. An explicit
/// import normally hides a temporary (which might be fallible to compute),
/// but importing a primitive type never binds a value.
pub(super) fn canonical_reads_temp(expr: &syn::Expr, name: &Ident) -> bool {
    resolve_expr_mode(
        expr,
        &[(name.clone(), syn::parse_quote!(#name))],
        NameUse::Canonical,
    )
    .1
}

/// Which binding decisions the caller needs from a shared scope traversal.
#[derive(Clone, Copy, PartialEq, Eq)]
enum NameUse {
    /// Rewrite references to preceding wire fields.
    Projection,

    /// Conservatively detect any use of external context.
    Context,

    /// Replay only temporaries needed by stored calculations.
    Canonical,
}

fn resolve_expr_mode(
    expr: &syn::Expr,
    replacements: &[(Ident, syn::Expr)],
    mode: NameUse,
) -> (syn::Expr, bool) {
    use syn::visit_mut::VisitMut;
    if replacements.is_empty() {
        return (expr.clone(), false);
    }
    let mut expr = expr.clone();
    let mut visitor = FreeNames {
        replacements,
        mode,
        shadowed: Vec::new(),
        found: false,
    };
    visitor.visit_expr_mut(&mut expr);
    (expr, visitor.found)
}

/// Declared parameters and bindings visible before the field determine context reads.
pub(super) fn write_reads_ctx(
    br: &super::field::FieldBr,
    names: &[&Ident],
    bound: &[&Ident],
    current: Option<&Ident>,
) -> bool {
    let mentions = |expr: &syn::Expr, after: bool| {
        let replacements: Vec<_> = names
            .iter()
            .filter(|name| {
                !(has_name(bound, name) || after && current.is_some_and(|id| same_name(id, name)))
            })
            .map(|name| ((**name).clone(), syn::parse_quote!(#name)))
            .collect();
        resolve_expr_mode(expr, &replacements, NameUse::Context).1
    };
    if br.pad_before.iter().any(|expr| mentions(expr, false))
        || br.pad_after.iter().any(|expr| mentions(expr, true))
    {
        return true;
    }
    if br.restore_position || br.ignore || br.br_calc.is_some() {
        return false;
    }
    if let Some(expr) = &br.calc {
        return br.temp && mentions(expr, false);
    }
    if let Some(expr) = &br.bw_map {
        return mentions(expr, false);
    }
    if let Some(expr) = &br.write_with {
        return mentions(expr, false);
    }
    br.ctx
        .iter()
        .flatten()
        .any(|arg| has_name(names, &arg.source) && !has_name(bound, &arg.source))
}

/// Preserve Copy values, including aliases, while borrowing non-Copy macro operands.
fn macro_alias_value(expr: &syn::Expr) -> TokenStream2 {
    quote!({
        #[allow(dead_code)]
        struct __BnbAlias<'a, T: ?::core::marker::Sized>(&'a T);
        #[allow(dead_code)]
        trait __BnbAliasValue<'a, T: ?::core::marker::Sized> {
            fn __bnb_value(self) -> &'a T;
        }
        impl<T: ::core::marker::Copy> __BnbAlias<'_, T> {
            fn __bnb_value(self) -> T { *self.0 }
        }
        impl<'a, T: ?::core::marker::Sized> __BnbAliasValue<'a, T> for __BnbAlias<'a, T> {
            fn __bnb_value(self) -> &'a T { self.0 }
        }
        __BnbAlias(&#expr).__bnb_value()
    })
}

/// Free expression paths, excluding local pattern bindings. Macro bodies are opaque,
/// so a mentioned candidate receives a same-named local alias around the invocation.
struct FreeNames<'a> {
    /// Original names and their encode-side places.
    replacements: &'a [(Ident, syn::Expr)],

    /// Scope rules for the current traversal.
    mode: NameUse,

    /// Bindings introduced by enclosing Rust expressions and statements.
    shadowed: Vec<Ident>,

    /// Whether an unshadowed candidate was encountered.
    found: bool,
}

/// Pattern bindings, including destructuring and or-patterns.
struct PatternNames {
    /// Names that are certainly introduced by the pattern.
    names: Vec<Ident>,

    /// Conditional parameters may be absent in the consumer's configuration.
    context_detection: bool,

    /// At least one binding may be absent in the consumer's configuration.
    conditional: bool,
}

impl PatternNames {
    /// Collect names and conditionality without modifying the original pattern.
    fn collect(pattern: &syn::Pat, context_detection: bool) -> Self {
        use syn::visit_mut::VisitMut;
        let mut names = Self {
            names: Vec::new(),
            context_detection,
            conditional: false,
        };
        names.visit_pat_mut(&mut pattern.clone());
        names
    }
}

impl syn::visit_mut::VisitMut for PatternNames {
    fn visit_expr_mut(&mut self, _expr: &mut syn::Expr) {
        // Expressions in guards do not add bindings to the pattern.
    }

    fn visit_pat_mut(&mut self, pattern: &mut syn::Pat) {
        if conditional_pattern(pattern) {
            self.conditional = true;
            if self.context_detection {
                return;
            }
        }
        syn::visit_mut::visit_pat_mut(self, pattern);
    }

    fn visit_field_pat_mut(&mut self, field: &mut syn::FieldPat) {
        if cfg_dependent(&field.attrs) {
            self.conditional = true;
            if self.context_detection {
                return;
            }
        }
        syn::visit_mut::visit_field_pat_mut(self, field);
    }

    fn visit_pat_ident_mut(&mut self, pattern: &mut syn::PatIdent) {
        self.names.push(pattern.ident.clone());
        syn::visit_mut::visit_pat_ident_mut(self, pattern);
    }
}

impl FreeNames<'_> {
    /// Record bindings after their initializer or matching expression is visited.
    fn bind(&mut self, pattern: &syn::Pat) {
        let names = PatternNames::collect(pattern, self.mode == NameUse::Context);
        self.shadowed.extend(names.names);
    }

    /// Add fallbacks at a conditional local's declaration, preserving earlier expressions.
    fn conditional_local_aliases(&self, local: &syn::Local) -> Vec<syn::Stmt> {
        let names = PatternNames::collect(&local.pat, false);
        if !names.conditional && !cfg_dependent(&local.attrs) {
            return Vec::new();
        }
        let mut aliases = Vec::new();
        for (name, replacement) in self.replacements {
            if !matches!(replacement, syn::Expr::Path(path) if path.path.get_ident().is_some())
                && !has_name(&self.shadowed, name)
                && has_name(&names.names, name)
            {
                let value = macro_alias_value(replacement);
                aliases.push(syn::parse_quote!(let #name = #value;));
                aliases.push(syn::parse_quote!(let _ = &#name;));
            }
        }
        aliases
    }
}

impl syn::visit_mut::VisitMut for FreeNames<'_> {
    fn visit_expr_mut(&mut self, expr: &mut syn::Expr) {
        if let syn::Expr::Path(path) = expr {
            if path.qself.is_none() {
                if let Some(name) = path.path.get_ident() {
                    if !has_name(&self.shadowed, name) {
                        if let Some((_, replacement)) =
                            self.replacements.iter().find(|(id, _)| same_name(id, name))
                        {
                            self.found = true;
                            *expr = replacement.clone();
                            return;
                        }
                    }
                }
            }
        }
        if let syn::Expr::Macro(invocation) = expr {
            let aliases: Vec<_> = self
                .replacements
                .iter()
                .filter(|(name, replacement)| {
                    !matches!(replacement, syn::Expr::Path(path) if path.path.get_ident().is_some())
                        && !has_name(&self.shadowed, name)
                        && tokens_mention_any(invocation.mac.tokens.clone(), &[name])
                })
                .map(|(name, replacement)| {
                    let value = macro_alias_value(replacement);
                    quote!(let #name = #value; let _ = &#name;)
                })
                .collect();
            self.visit_macro_mut(&mut invocation.mac);
            if !aliases.is_empty() {
                self.found = true;
                *expr = syn::parse_quote!({ #(#aliases)* #invocation });
            }
            return;
        }
        syn::visit_mut::visit_expr_mut(self, expr);
    }

    fn visit_macro_mut(&mut self, invocation: &mut syn::Macro) {
        fn rename(tokens: TokenStream2, visitor: &mut FreeNames<'_>) -> TokenStream2 {
            tokens
                .into_iter()
                .map(|token| match token {
                    proc_macro2::TokenTree::Ident(mut name)
                        if !has_name(&visitor.shadowed, &name) =>
                    {
                        if let Some((_, syn::Expr::Path(path))) = visitor
                            .replacements
                            .iter()
                            .find(|(candidate, _)| same_name(candidate, &name))
                        {
                            if let Some(local) = path.path.get_ident() {
                                visitor.found = true;
                                name.set_span(name.span().resolved_at(local.span()));
                                return proc_macro2::TokenTree::Ident(name);
                            }
                        }
                        proc_macro2::TokenTree::Ident(name)
                    }
                    proc_macro2::TokenTree::Group(group) => {
                        let mut renamed = proc_macro2::Group::new(
                            group.delimiter(),
                            rename(group.stream(), visitor),
                        );
                        renamed.set_span(group.span());
                        proc_macro2::TokenTree::Group(renamed)
                    }
                    other => other,
                })
                .collect()
        }
        let names: Vec<_> = self
            .replacements
            .iter()
            .filter(|(name, _)| !has_name(&self.shadowed, name))
            .map(|(name, _)| name)
            .collect();
        if tokens_capture_name(invocation.tokens.clone(), &names) {
            self.found = true;
        }
        invocation.tokens = rename(invocation.tokens.clone(), self);
    }

    fn visit_expr_closure_mut(&mut self, expr: &mut syn::ExprClosure) {
        let saved = self.shadowed.len();
        for pattern in &expr.inputs {
            self.bind(pattern);
        }
        self.visit_expr_mut(&mut expr.body);
        self.shadowed.truncate(saved);
    }

    fn visit_block_mut(&mut self, block: &mut syn::Block) {
        let mut glob = false;
        let mut ambiguous = Vec::new();
        for statement in &block.stmts {
            match statement {
                syn::Stmt::Item(item @ syn::Item::Use(import)) => {
                    glob |= has_glob(&import.tree);
                    ambiguous.extend(item_names(item, false));
                }
                syn::Stmt::Item(item) if cfg_dependent(item_attrs(item)) => {
                    ambiguous.extend(item_names(item, false));
                }
                _ => {}
            }
        }
        if glob || !ambiguous.is_empty() {
            let candidates: Vec<_> = self
                .replacements
                .iter()
                .filter(|(name, replacement)| {
                    !matches!(replacement, syn::Expr::Path(path) if path.path.get_ident().is_some())
                        && !has_name(&self.shadowed, name)
                        && (glob || has_name(&ambiguous, name))
                        && tokens_mention_any(quote!(#block), &[name])
                })
                .collect();
            if !candidates.is_empty() {
                let aliases: Vec<_> = candidates
                    .iter()
                    .map(|(name, replacement)| {
                        let value = macro_alias_value(replacement);
                        quote!(let #name = #value; let _ = &#name;)
                    })
                    .collect();
                let saved = self.shadowed.len();
                self.shadowed
                    .extend(candidates.iter().map(|(name, _)| name.clone()));
                let mut inner = block.clone();
                self.visit_block_mut(&mut inner);
                self.shadowed.truncate(saved);
                self.found = true;
                *block = syn::parse_quote!({ #(#aliases)* #inner });
                return;
            }
        }
        let saved = self.shadowed.len();
        // Item bindings are visible throughout the block, including before their declaration.
        for statement in &block.stmts {
            if let syn::Stmt::Item(item) = statement {
                if self.mode == NameUse::Canonical
                    && (cfg_disabled(item_attrs(item))
                        || matches!(item, syn::Item::Use(import) if primitive_import(&import.tree)))
                {
                    continue;
                }
                self.shadowed
                    .extend(item_names(item, self.mode == NameUse::Context));
            }
        }
        let mut statements = Vec::with_capacity(block.stmts.len());
        for mut statement in core::mem::take(&mut block.stmts) {
            if let syn::Stmt::Macro(invocation) = &mut statement {
                // Keep aliases and the invocation in the same block so a statement
                // macro can introduce bindings used by later statements.
                for (name, replacement) in self.replacements {
                    if !matches!(replacement, syn::Expr::Path(path) if path.path.get_ident().is_some())
                        && !has_name(&self.shadowed, name)
                        && tokens_mention_any(invocation.mac.tokens.clone(), &[name])
                    {
                        self.found = true;
                        let value = macro_alias_value(replacement);
                        statements.push(syn::parse_quote!(let #name = #value;));
                        statements.push(syn::parse_quote!(let _ = &#name;));
                        self.shadowed.push(name.clone());
                    }
                }
                self.visit_macro_mut(&mut invocation.mac);
            } else {
                let aliases = if let syn::Stmt::Local(local) = &statement {
                    self.conditional_local_aliases(local)
                } else {
                    Vec::new()
                };
                // Resolve the initializer before the conditional local enters scope.
                self.visit_stmt_mut(&mut statement);
                if !aliases.is_empty() {
                    self.found = true;
                }
                statements.extend(aliases);
            }
            statements.push(statement);
        }
        block.stmts = statements;
        self.shadowed.truncate(saved);
    }

    fn visit_local_mut(&mut self, local: &mut syn::Local) {
        if let Some(init) = &mut local.init {
            self.visit_expr_mut(&mut init.expr);
            if let Some((_, diverge)) = &mut init.diverge {
                self.visit_expr_mut(diverge);
            }
        }
        let absent = match self.mode {
            NameUse::Projection => false,
            NameUse::Context => cfg_dependent(&local.attrs),
            NameUse::Canonical => cfg_disabled(&local.attrs),
        };
        if !absent {
            self.bind(&local.pat);
        }
    }

    fn visit_item_mut(&mut self, _item: &mut syn::Item) {
        // Local items cannot capture enclosing runtime variables.
    }

    fn visit_expr_for_loop_mut(&mut self, expr: &mut syn::ExprForLoop) {
        self.visit_expr_mut(&mut expr.expr);
        let saved = self.shadowed.len();
        self.bind(&expr.pat);
        self.visit_block_mut(&mut expr.body);
        self.shadowed.truncate(saved);
    }

    fn visit_arm_mut(&mut self, arm: &mut syn::Arm) {
        let saved = self.shadowed.len();
        self.bind(&arm.pat);
        self.visit_pat_mut(&mut arm.pat);
        self.visit_expr_mut(&mut arm.body);
        self.shadowed.truncate(saved);
    }

    fn visit_expr_let_mut(&mut self, expr: &mut syn::ExprLet) {
        self.visit_expr_mut(&mut expr.expr);
        self.bind(&expr.pat);
    }

    fn visit_expr_if_mut(&mut self, expr: &mut syn::ExprIf) {
        let saved = self.shadowed.len();
        self.visit_expr_mut(&mut expr.cond);
        self.visit_block_mut(&mut expr.then_branch);
        self.shadowed.truncate(saved);
        if let Some((_, branch)) = &mut expr.else_branch {
            self.visit_expr_mut(branch);
        }
    }

    fn visit_expr_while_mut(&mut self, expr: &mut syn::ExprWhile) {
        let saved = self.shadowed.len();
        self.visit_expr_mut(&mut expr.cond);
        self.visit_block_mut(&mut expr.body);
        self.shadowed.truncate(saved);
    }

    fn visit_expr_struct_mut(&mut self, expr: &mut syn::ExprStruct) {
        for field in &mut expr.fields {
            self.visit_expr_mut(&mut field.expr);
            // Preserve shorthand with the rewritten binding's hygiene. A projection
            // needs an explicit colon because it is no longer a single identifier.
            if field.colon_token.is_none() {
                if let (syn::Member::Named(member), syn::Expr::Path(path)) =
                    (&mut field.member, &field.expr)
                {
                    if let Some(local) = path
                        .path
                        .get_ident()
                        .filter(|local| same_name(local, member))
                    {
                        member.set_span(member.span().resolved_at(local.span()));
                        continue;
                    }
                }
                field.colon_token = Some(syn::token::Colon::default());
            }
        }
        if let Some(rest) = &mut expr.rest {
            self.visit_expr_mut(rest);
        }
    }
}

/// A grouped import can contain a glob at any depth.
fn has_glob(tree: &syn::UseTree) -> bool {
    match tree {
        syn::UseTree::Glob(_) => true,
        syn::UseTree::Group(group) => group.items.iter().any(has_glob),
        syn::UseTree::Path(path) => has_glob(&path.tree),
        syn::UseTree::Name(_) | syn::UseTree::Rename(_) => false,
    }
}

/// Only discard locals whose guard is unconditionally false. The macro
/// cannot evaluate consumer features and must not speculate by replaying
/// potentially fallible initializers hidden behind active locals.
fn cfg_disabled(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path()
            .get_ident()
            .is_some_and(|id| crate::printed(id) == "cfg")
            && matches!(attr.parse_args::<syn::Meta>(), Ok(syn::Meta::List(list))
                if list.path.is_ident("any") && list.tokens.is_empty())
    })
}

/// These attributes can remove a binding in the consumer's configuration.
fn cfg_dependent(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path()
            .get_ident()
            .is_some_and(|id| matches!(crate::printed(id).as_str(), "cfg" | "cfg_attr"))
    })
}

/// Pattern attributes belong to their outer node, including untyped destructuring.
fn conditional_pattern(pattern: &syn::Pat) -> bool {
    let attrs = match pattern {
        syn::Pat::Const(pat) => &pat.attrs,
        syn::Pat::Guard(pat) => &pat.attrs,
        syn::Pat::Ident(pat) => &pat.attrs,
        syn::Pat::Lit(pat) => &pat.attrs,
        syn::Pat::Macro(pat) => &pat.attrs,
        syn::Pat::Or(pat) => &pat.attrs,
        syn::Pat::Paren(pat) => &pat.attrs,
        syn::Pat::Path(pat) => &pat.attrs,
        syn::Pat::Range(pat) => &pat.attrs,
        syn::Pat::Reference(pat) => &pat.attrs,
        syn::Pat::Rest(pat) => &pat.attrs,
        syn::Pat::Slice(pat) => &pat.attrs,
        syn::Pat::Struct(pat) => &pat.attrs,
        syn::Pat::Tuple(pat) => &pat.attrs,
        syn::Pat::TupleStruct(pat) => &pat.attrs,
        syn::Pat::Type(pat) => &pat.attrs,
        syn::Pat::Wild(pat) => &pat.attrs,
        _ => return true,
    };
    cfg_dependent(attrs)
}

/// Attributes of local items that can introduce a value binding.
fn item_attrs(item: &syn::Item) -> &[syn::Attribute] {
    match item {
        syn::Item::Use(item) => &item.attrs,
        syn::Item::Const(item) => &item.attrs,
        syn::Item::Static(item) => &item.attrs,
        syn::Item::Fn(item) => &item.attrs,
        syn::Item::Struct(item) => &item.attrs,
        _ => &[],
    }
}

/// Imports from the standard primitive modules occupy only the type namespace.
fn primitive_import(tree: &syn::UseTree) -> bool {
    matches!(tree, syn::UseTree::Path(root)
        if (root.ident == "core" || root.ident == "std")
            && matches!(&*root.tree, syn::UseTree::Path(path) if path.ident == "primitive"))
}

/// Explicit local items can shadow runtime context without capturing it.
fn item_names(item: &syn::Item, context_detection: bool) -> Vec<Ident> {
    fn imported(tree: &syn::UseTree, parent: Option<&Ident>, names: &mut Vec<Ident>) {
        match tree {
            syn::UseTree::Name(name) => {
                names.push(if name.ident == "self" {
                    parent.unwrap_or(&name.ident).clone()
                } else {
                    name.ident.clone()
                });
            }
            syn::UseTree::Rename(rename) => names.push(rename.rename.clone()),
            syn::UseTree::Path(path) => imported(&path.tree, Some(&path.ident), names),
            syn::UseTree::Group(group) => {
                for tree in &group.items {
                    imported(tree, parent, names);
                }
            }
            syn::UseTree::Glob(_) => {}
        }
    }
    if context_detection && cfg_dependent(item_attrs(item)) {
        return Vec::new();
    }
    let name = match item {
        syn::Item::Const(item) => Some(&item.ident),
        syn::Item::Static(item) => Some(&item.ident),
        syn::Item::Fn(item) => Some(&item.sig.ident),
        syn::Item::Struct(item) if !matches!(item.fields, syn::Fields::Named(_)) => {
            Some(&item.ident)
        }
        syn::Item::Use(_) if context_detection => return Vec::new(),
        syn::Item::Use(item) => {
            let mut names = Vec::new();
            imported(&item.tree, None, &mut names);
            return names;
        }
        _ => None,
    };
    name.cloned().into_iter().collect()
}

/// Implicit format captures are references even though they live inside a literal.
/// Escaped braces carry text. Width and precision names end in a dollar sign.
fn captures_name(text: &str, names: &[&Ident]) -> bool {
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '{' {
            continue;
        }
        if chars.peek() == Some(&'{') {
            chars.next();
            continue;
        }
        let mut field = String::new();
        for ch in chars.by_ref() {
            if ch == '}' {
                break;
            }
            field.push(ch);
        }
        let (capture, spec) = field.split_once(':').unwrap_or((&field, ""));
        if names.iter().any(|name| {
            let name = crate::printed(name);
            capture.trim() == name || spec.contains(&format!("{name}$"))
        }) {
            return true;
        }
    }
    false
}

/// Formatting capture names can occur in expression or statement macros.
fn tokens_capture_name(tokens: TokenStream2, names: &[&Ident]) -> bool {
    tokens.into_iter().any(|token| match token {
        proc_macro2::TokenTree::Literal(literal) => syn::parse2::<syn::LitStr>(quote!(#literal))
            .is_ok_and(|literal| captures_name(&literal.value(), names)),
        proc_macro2::TokenTree::Group(group) => tokens_capture_name(group.stream(), names),
        proc_macro2::TokenTree::Ident(_) | proc_macro2::TokenTree::Punct(_) => false,
    })
}

/// Conservative reference scan for opaque macro arguments, including nested groups.
fn tokens_mention_any(ts: TokenStream2, names: &[&Ident]) -> bool {
    ts.into_iter().any(|tt| match tt {
        proc_macro2::TokenTree::Ident(id) => has_name(names, &id),
        proc_macro2::TokenTree::Literal(literal) => syn::parse2::<syn::LitStr>(quote!(#literal))
            .is_ok_and(|literal| captures_name(&literal.value(), names)),
        proc_macro2::TokenTree::Group(g) => tokens_mention_any(g.stream(), names),
        proc_macro2::TokenTree::Punct(_) => false,
    })
}
