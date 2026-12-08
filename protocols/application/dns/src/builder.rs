//! Common field assembly for DNS builders with typed validation errors.

/// Generate both finishes from the same required fields, defaults and normalization.
macro_rules! field_builder {
    ($ty:ident, $builder:ident, required { $($req:ident : $rt:ty),* }, defaults { $($opt:ident : $ot:ty = $default:expr),* }) => {
        #[doc = concat!("Field builder for [`", stringify!($ty), "`].")]
        #[derive(Debug,Default)]
        pub struct $builder {
            $(#[doc = concat!("Supplied value for `", stringify!($req), "`.")]
            $req: Option<$rt>,)*
            $(#[doc = concat!("Override for `", stringify!($opt), "`.")]
            $opt: Option<$ot>,)*
        }
        impl $ty {
            /// Start a builder with the default field values.
            #[must_use]
            pub fn builder() -> $builder { $builder::default() }
        }
        impl $builder {
            $(#[doc = concat!("Set `",stringify!($req),"`.")]
            #[must_use]
            pub fn $req(mut self, value:$rt)->Self { self.$req=Some(value); self })*
            $(#[doc = concat!("Set `",stringify!($opt),"`.")]
            #[must_use]
            pub fn $opt(mut self, value:$ot)->Self { self.$opt=Some(value); self })*

            fn assemble(self)->$crate::Result<$ty> {
                use bnb::NormalizeEnumAliases;
                Ok($ty {
                    $($req:self.$req.ok_or(bnb::BuilderError::MissingField(stringify!($req)))?,)*
                    $($opt:self.$opt.unwrap_or_else(||$default),)*
                }.into_normalized_enum_aliases())
            }

            /// Assemble and validate all locally checkable fields.
            ///
            /// # Errors
            /// Returns a missing-field, representation or validation error.
            pub fn build(self)->$crate::Result<$ty> {
                let value=self.assemble()?;
                value.validate()?;
                Ok(value)
            }

            /// Preserve explicit field values while checking their wire representation.
            ///
            /// # Errors
            /// Returns a missing-field or representation error.
            pub fn build_as_specified(self)->$crate::Result<$ty> {
                let value=self.assemble()?;
                value.check_structure()?;
                Ok(value)
            }
        }
    };
}
pub(crate) use field_builder;
