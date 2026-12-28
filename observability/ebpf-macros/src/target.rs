//! The event or function an attribute names.

use proc_macro2::TokenStream as Tokens;
use syn::ext::IdentExt;
use syn::parse::{ParseStream, Parser};
use syn::punctuated::Punctuated;
use syn::{Error, Ident, LitStr, Token};

use crate::syscalls::{self, Call};

/// What an attribute can name.
#[derive(Clone, Copy)]
pub(crate) enum Target {
    /// `category::event`, or nothing.
    Event,

    /// One kernel name, or nothing.
    Name,

    /// One system call.
    Syscall,

    /// Only the host can choose, from its own runtime inputs.
    Host,
}

/// A target as written, before checking it.
struct Written {
    /// Parts of the name in order, joined by `::` or by `/` in a string.
    parts: Vec<String>,

    /// Was it a string, for a name that Rust cannot spell?
    quoted: bool,
}

impl Written {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        if input.peek(LitStr) {
            let value = input.parse::<LitStr>()?.value();
            return Ok(Self {
                parts: value.split('/').map(Into::into).collect(),
                quoted: true,
            });
        }

        // Keywords are valid kernel names.
        let path = Punctuated::<Ident, Token![::]>::parse_separated_nonempty_with(
            input,
            Ident::parse_any,
        )?;
        Ok(Self {
            parts: path.iter().map(|part| part.unraw().to_string()).collect(),
            quoted: false,
        })
    }

    /// Is every part a name that needs no quotes?
    fn is_plain(&self) -> bool {
        self.parts.iter().all(|part| {
            Ident::parse_any
                .parse_str(part)
                .is_ok_and(|name| name == part)
        })
    }
}

/// A checked target.
#[derive(Debug, Eq, PartialEq)]
pub(crate) struct Resolved {
    /// The name in the form the ELF section uses.
    pub(crate) name: String,

    /// The system call, if the attribute names one from the table.
    pub(crate) call: Option<Call>,
}

impl Target {
    /// Check the tokens in an attribute's parentheses. Returns `None` for a
    /// choice left to the host.
    pub(crate) fn resolve(self, attribute: &str, target: Tokens) -> syn::Result<Option<Resolved>> {
        let (parts, example, quoted) = match self {
            Self::Event => (2, "sched::sched_switch", "category/event"),
            Self::Name => (1, "vfs_read", "vfs_read.cold"),
            Self::Syscall => (1, "execve", "brand_new"),
            Self::Host if target.is_empty() => return Ok(None),
            Self::Host => {
                return Err(Error::new_spanned(
                    target,
                    format!("#[{attribute}] takes no target: the host selects it when attaching"),
                ));
            }
        };
        let expected = format!(
            "expected a target like #[{attribute}({example})], or #[{attribute}(\"{quoted}\")] for a name that Rust cannot spell"
        );
        if target.is_empty() {
            return if matches!(self, Self::Syscall) {
                Err(Error::new_spanned(target, expected))
            } else {
                Ok(None)
            };
        }

        let written = Parser::parse2(Written::parse, target.clone())
            .map_err(|error| Error::new(error.span(), &expected))?;
        let valid = written.parts.len() == parts
            && written
                .parts
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_graphic()));
        if !valid {
            return Err(Error::new_spanned(target, expected));
        }
        let name = written.parts.join("/");

        // A string skips the check below, so it has to mean what it says.
        let call = syscalls::find(&name).filter(|_| matches!(self, Self::Syscall));
        let listed = !matches!(self, Self::Syscall) || call.is_some();
        if written.quoted && listed && written.is_plain() {
            let bare = written.parts.join("::");
            return Err(Error::new_spanned(
                target,
                format!("write this name without quotes: #[{attribute}({bare})]"),
            ));
        }
        if !matches!(self, Self::Syscall) || written.quoted {
            return Ok(Some(Resolved { name, call }));
        }
        if let Some(Call { event, .. }) = call {
            let name = event.into();
            return Ok(Some(Resolved { name, call }));
        }
        let hint = syscalls::suggest(&name)
            .map(|call| format!("did you mean `{call}`? "))
            .unwrap_or_default();
        Err(Error::new_spanned(
            target,
            format!(
                "unknown system call `{name}`: {hint}To use this name anyway write #[{attribute}(\"{name}\")]"
            ),
        ))
    }
}

#[cfg(test)]
mod tests {
    use quote::quote;

    use super::*;

    fn resolve(target: Target, tokens: Tokens) -> Result<Option<String>, String> {
        target
            .resolve("hook", tokens)
            .map(|resolved| resolved.map(|target| target.name))
            .map_err(|error| error.to_string())
    }

    #[test]
    fn bare_names_cover_paths_and_keywords() {
        for (target, tokens, expected) in [
            (
                Target::Event,
                quote!(sched::sched_switch),
                "sched/sched_switch",
            ),
            (Target::Name, quote!(vfs_read), "vfs_read"),
            (Target::Name, quote!(yield), "yield"),
            (Target::Name, quote!(r#yield), "yield"),
            (Target::Syscall, quote!(stat), "newstat"),
        ] {
            assert_eq!(resolve(target, tokens).unwrap().unwrap(), expected);
        }
        assert_eq!(resolve(Target::Event, Tokens::new()).unwrap(), None);
        assert_eq!(resolve(Target::Host, Tokens::new()).unwrap(), None);
    }

    #[test]
    fn strings_are_for_names_that_rust_cannot_spell() {
        for (target, tokens, expected) in [
            (Target::Name, quote!("tcp.isra.0"), "tcp.isra.0"),
            (
                Target::Event,
                quote!("9p/9p_client_req"),
                "9p/9p_client_req",
            ),
            // Unknown calls are taken at their word.
            (Target::Syscall, quote!("brand_new"), "brand_new"),
        ] {
            assert_eq!(resolve(target, tokens).unwrap().unwrap(), expected);
        }
        for (target, tokens, bare) in [
            (Target::Name, quote!("vfs_read"), "#[hook(vfs_read)]"),
            (Target::Event, quote!("a/b"), "#[hook(a::b)]"),
            (Target::Syscall, quote!("execve"), "#[hook(execve)]"),
        ] {
            let error = resolve(target, tokens).unwrap_err();
            assert!(error.contains("without quotes"), "{error}");
            assert!(error.contains(bare), "{error}");
        }
    }

    #[test]
    fn a_malformed_target_shows_a_valid_one() {
        for bad in [
            quote!(sched_switch),
            quote!(a::b::c),
            quote!(a::),
            quote!(a::b, c::d),
            quote!(a / b),
            quote!(39),
            quote!("sched/"),
            quote!("a b/c"),
            quote!(""),
        ] {
            let error = resolve(Target::Event, bad).unwrap_err();
            assert!(
                error.contains("like #[hook(sched::sched_switch)]"),
                "{error}"
            );
        }

        // These need the string form, so the message has to show it.
        let error = resolve(Target::Event, quote!(9p::9p_client_req)).unwrap_err();
        assert!(error.contains(r#"#[hook("category/event")]"#), "{error}");
        let error = resolve(Target::Name, quote!(tcp.isra.0)).unwrap_err();
        assert!(error.contains(r#"#[hook("vfs_read.cold")]"#), "{error}");
        for bad in [Tokens::new(), quote!(syscalls::execve)] {
            let error = resolve(Target::Syscall, bad).unwrap_err();
            assert!(error.contains("like #[hook(execve)]"), "{error}");
        }
        let error = resolve(Target::Host, quote!(eth0)).unwrap_err();
        assert!(error.contains("takes no target"));
    }

    #[test]
    fn an_unknown_call_says_what_to_write_instead() {
        let error = resolve(Target::Syscall, quote!(exceve)).unwrap_err();
        assert!(error.contains("did you mean `execve`?"), "{error}");
        let error = resolve(Target::Syscall, quote!(something_new)).unwrap_err();
        assert!(!error.contains("did you mean"), "{error}");
        assert!(
            error.contains("write #[hook(\"something_new\")]"),
            "{error}"
        );
        // A new call can look like an old one.
        let error = resolve(Target::Syscall, quote!(openat3)).unwrap_err();
        assert!(error.contains("`openat`"), "{error}");
        assert!(error.contains("write #[hook(\"openat3\")]"), "{error}");
    }
}
