use proc_macro2::TokenStream;
use quote::quote;
use syn::{Attribute, Expr, Ident, Result, ext::IdentExt, meta::ParseNestedMeta};

/// Directional overrides shared by field and root names.
#[derive(Default)]
pub(super) struct Naming {
    /// Local name expression.
    pub name: Option<Expr>,

    /// Namespace URI expression.
    pub ns: Option<Expr>,
}

pub(super) fn set(dst: &mut Option<Expr>, m: &ParseNestedMeta<'_>) -> Result<()> {
    if dst.is_some() {
        return Err(m.error("duplicate XML option"));
    }
    *dst = Some(m.value()?.parse()?);
    Ok(())
}
impl Naming {
    fn parse(&mut self, m: &ParseNestedMeta<'_>) -> Result<()> {
        if m.path.is_ident("name") {
            set(&mut self.name, m)
        } else if m.path.is_ident("ns") {
            set(&mut self.ns, m)
        } else {
            Err(m.error("unsupported XML directive"))
        }
    }
}

/// Type-level mapping defaults.
#[derive(Default)]
pub(super) struct Container {
    /// Opt into single-field conversions.
    pub from: Option<Ident>,

    /// Protocol predicate checked when an annotated value is emitted.
    pub validate: Option<Expr>,

    /// Root overrides.
    pub naming: Naming,

    /// Element, text or attribute dispatch.
    pub kind: Kind,

    /// Resolve the schema instance type as an expanded name.
    pub xsi_type: Option<Ident>,

    /// Attribute selecting a variant.
    pub tag: Option<Expr>,

    /// Shared config expression.
    config: Option<Expr>,

    /// Retention and unknown-name policy expressions.
    policies: Vec<(Ident, Expr)>,

    /// Child case.
    case: Option<Expr>,

    /// Attribute case.
    attr_case: Option<Expr>,

    /// Generate just the reader.
    pub read_only: bool,

    /// Generate just the writer.
    pub write_only: bool,

    /// Suppress builder generation.
    pub no_builder: bool,
}

impl Container {
    pub(super) fn parse(&mut self, m: &ParseNestedMeta<'_>) -> Result<()> {
        if m.path.is_ident("from") && self.from.is_none() {
            self.from = m.path.get_ident().cloned();
        } else if m.path.is_ident("text") && self.kind == Kind::Child {
            self.kind = Kind::Text;
        } else if m.path.is_ident("xsi_type") && self.kind == Kind::Child {
            self.kind = Kind::Attribute;
            self.xsi_type = m.path.get_ident().cloned();
        } else if m.path.is_ident("tag") {
            set(&mut self.tag, m)?;
        } else if m.path.is_ident("attribute") && self.kind == Kind::Child {
            self.kind = Kind::Attribute;
        } else if m.path.is_ident("read_only") {
            self.read_only = true;
        } else if m.path.is_ident("write_only") {
            self.write_only = true;
        } else if m.path.is_ident("no_builder") {
            self.no_builder = true;
        } else if m.path.is_ident("validate") {
            set(&mut self.validate, m)?;
        } else if m.path.is_ident("config") {
            set(&mut self.config, m)?;
        } else if [
            "extensions",
            "unknown_attributes",
            "unknown_elements",
            "fidelity",
        ]
        .iter()
        .any(|key| m.path.is_ident(key))
        {
            let key = m.path.get_ident().unwrap().clone();
            if self.policies.iter().any(|(k, _)| *k == key) {
                return Err(m.error("duplicate XML policy"));
            }
            self.policies.push((key, m.value()?.parse()?));
        } else if m.path.is_ident("rename_all") {
            set(&mut self.case, m)?;
        } else if m.path.is_ident("rename_all_attributes") {
            set(&mut self.attr_case, m)?;
        } else {
            self.naming.parse(m)?;
        }
        if self.read_only && self.write_only {
            return Err(m.error("conflicting XML directions"));
        }
        Ok(())
    }

    pub(super) fn validation(&self, x: &TokenStream, writer: &TokenStream) -> Option<TokenStream> {
        self.validate.as_ref().map(|_| {
            quote! {
                if #writer.protocol_checks() {
                    self.validate().map_err(#x::EncodeError::Validation)?;
                }
            }
        })
    }

    pub(super) fn config(&self, x: &TokenStream) -> TokenStream {
        let mut cfg = self
            .config
            .as_ref()
            .map_or_else(|| quote!(#x::Config::new()), |e| quote!((#e)));
        if let Some(ns) = &self.naming.ns {
            cfg = quote!(#cfg.namespace(#ns));
        }
        if let Some(case) = &self.case {
            cfg = quote!(#cfg.rename_all(#case));
        }
        if let Some(case) = &self.attr_case {
            cfg = quote!(#cfg.rename_all_attributes(#case));
        }
        for (key, value) in &self.policies {
            if key == "extensions" {
                cfg = quote!(#cfg.extensions(#value));
            }
        }
        for (key, value) in &self.policies {
            if key != "extensions" {
                cfg = quote!(#cfg.#key(#value));
            }
        }
        cfg
    }
}

/// Location of one field on the wire.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Kind {
    /// Field-named child.
    #[default]
    Child,

    /// Scalar attribute.
    Attribute,

    /// Parent text.
    Text,

    /// Self-named child.
    Element,

    /// Field-named wrapper around a self-named child.
    Wrapped,

    /// Inline the attributes and children of a named record.
    Flatten,
}

/// Direction and name overrides on one field.
#[derive(Default)]
pub(super) struct Options {
    /// Common boolean representation.
    pub boolean: Option<Expr>,

    /// Input-only representation.
    pub read_boolean: Option<Expr>,

    /// Output-only representation.
    pub write_boolean: Option<Expr>,

    /// Request a CDATA section.
    pub cdata: Option<Ident>,

    /// Custom scalar conversion module.
    pub with: Option<syn::Path>,

    /// Explicit fallback variant.
    pub other: Option<Ident>,

    /// Collection shape and occurrence constraints.
    pub sequence: crate::collection::Sequence,

    /// Field location.
    pub kind: Kind,

    /// Common name.
    pub both: Naming,

    /// Decode name.
    read: Naming,

    /// Encode name.
    write: Naming,

    /// Exclude from input.
    pub skip_read: bool,

    /// Exclude from output.
    pub skip_write: bool,

    /// Explicit initialization.
    pub default: Option<Expr>,

    /// Infer a Default bound for bare default.
    pub implicit_default: bool,

    /// Conditional output.
    pub skip_if: Option<Expr>,
}

impl Options {
    fn parse(&mut self, m: &ParseNestedMeta<'_>) -> Result<()> {
        if m.path.is_ident("boolean") {
            return set(&mut self.boolean, m);
        }
        if m.path.is_ident("with") && self.with.is_none() {
            self.with = Some(m.value()?.parse()?);
            return Ok(());
        }
        if m.path.is_ident("cdata") && self.cdata.is_none() {
            self.cdata = m.path.get_ident().cloned();
            return Ok(());
        }
        if m.path.is_ident("other") && self.other.is_none() {
            self.other = m.path.get_ident().cloned();
            return Ok(());
        }
        let kind = if m.path.is_ident("attribute") {
            Kind::Attribute
        } else if m.path.is_ident("text") {
            Kind::Text
        } else if m.path.is_ident("element") {
            Kind::Element
        } else if m.path.is_ident("wrapped") {
            Kind::Wrapped
        } else if m.path.is_ident("flatten") {
            Kind::Flatten
        } else if m.path.is_ident("skip")
            || m.path.is_ident("read_only")
            || m.path.is_ident("write_only")
        {
            if self.skip_read || self.skip_write {
                return Err(m.error("conflicting XML field directions"));
            }
            self.skip_read = !m.path.is_ident("read_only");
            self.skip_write = !m.path.is_ident("write_only");
            return Ok(());
        } else if m.path.is_ident("default") {
            if !m.input.peek(syn::Token![=]) && self.default.is_none() {
                self.implicit_default = true;
                self.default = Some(syn::parse_quote!(::core::default::Default::default()));
                return Ok(());
            }
            return set(&mut self.default, m);
        } else if m.path.is_ident("skip_if") {
            return set(&mut self.skip_if, m);
        } else {
            if self.sequence.parse(m)? {
                return Ok(());
            }
            return self.both.parse(m);
        };
        if self.kind != Kind::Child {
            return Err(m.error("conflicting XML field locations"));
        }
        self.kind = kind;
        Ok(())
    }

    pub(super) fn take(attrs: &mut Vec<Attribute>) -> Result<Self> {
        let mut opts = Self::default();
        for attr in core::mem::take(attrs) {
            if attr.path().is_ident("xml") {
                attr.parse_nested_meta(|m| opts.parse(&m))?;
            } else if attr.path().is_ident("xr") {
                attr.parse_nested_meta(|m| {
                    if m.path.is_ident("boolean") {
                        set(&mut opts.read_boolean, &m)
                    } else {
                        opts.read.parse(&m)
                    }
                })?;
            } else if attr.path().is_ident("xw") {
                attr.parse_nested_meta(|m| {
                    if m.path.is_ident("boolean") {
                        set(&mut opts.write_boolean, &m)
                    } else {
                        opts.write.parse(&m)
                    }
                })?;
            } else {
                attrs.push(attr);
            }
        }
        Ok(opts)
    }

    pub(super) fn boolean_input(&self) -> Option<&Expr> {
        self.read_boolean.as_ref().or(self.boolean.as_ref())
    }

    pub(super) fn boolean_output(&self) -> Option<&Expr> {
        self.write_boolean.as_ref().or(self.boolean.as_ref())
    }

    pub(super) fn has_boolean(&self) -> bool {
        self.boolean.is_some() || self.remap_boolean()
    }

    pub(super) fn remap_boolean(&self) -> bool {
        self.write_boolean.is_some() || self.read_boolean.is_some()
    }

    pub(super) fn has_namespace(&self) -> bool {
        [&self.read, &self.write, &self.both]
            .iter()
            .any(|n| n.ns.is_some())
    }

    pub(super) fn directional(&self) -> bool {
        [&self.read, &self.write]
            .iter()
            .any(|n| n.ns.is_some() || n.name.is_some())
    }

    pub(super) fn has_name(&self) -> bool {
        [&self.read, &self.write, &self.both]
            .iter()
            .any(|n| n.ns.is_some() || n.name.is_some())
    }

    pub(super) fn name(&self, x: &TokenStream, id: &Ident, reading: bool) -> TokenStream {
        let dir = if reading { &self.read } else { &self.write };
        let attr = self.kind == Kind::Attribute;
        let ns = dir.ns.as_ref().or(self.both.ns.as_ref()).map_or_else(
            || {
                if attr {
                    quote!("")
                } else {
                    quote!(__xml_config.ns)
                }
            },
            |s| quote!(#s),
        );
        let local = dir.name.as_ref().or(self.both.name.as_ref()).map_or_else(
            || {
                let (original, pascal) = inferred_names(id);
                let case = if attr {
                    quote!(__xml_config.attributes)
                } else {
                    quote!(__xml_config.children)
                };
                quote!(#case.select(#original,#pascal))
            },
            |s| quote!(#s),
        );
        quote!(#x::Name::new(#ns,#local))
    }
}

/// Both spellings available to a shared configuration.
pub(super) fn inferred_names(id: &Ident) -> (String, String) {
    let original = id.unraw().to_string();
    let pascal: String = original
        .split('_')
        .filter_map(|word| {
            let mut chars = word.chars();
            Some(
                chars
                    .next()?
                    .to_uppercase()
                    .chain(chars)
                    .collect::<String>(),
            )
        })
        .collect();
    (original, pascal)
}
