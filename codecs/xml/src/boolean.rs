//! Boolean spellings selected by generated field mappings.
use crate::{ValueError, scalar::boolean_text, space};

/// Field-level XML boolean representation. Unannotated fields accept
/// `true`, `false`, `1` and `0` and use the encoder's output preference.
///
/// ```
/// use xml::{Boolean, xml};
///
/// #[xml]
/// struct Status {
///     #[xml(boolean = Boolean::NonZero)]
///     #[xw(boolean = Boolean::Text)]
///     enabled: bool,
/// }
/// let status = Status::decode_exact(b"<Status><enabled>-2</enabled></Status>")?;
/// assert_eq!(status.to_xml()?, "<Status><enabled>true</enabled></Status>");
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// The field item must be a boolean. A representation can be specified
/// once per direction and cannot be combined with another scalar codec.
///
/// ```compile_fail
/// use xml::{Boolean, xml};
/// #[xml]
/// struct Bad { #[xml(boolean = Boolean::Numeric)] flag: u8 }
/// ```
///
/// ```compile_fail
/// use xml::{Boolean, xml};
/// #[xml]
/// struct Bad { #[xml(list, boolean = Boolean::Text)] flags: Vec<String> }
/// ```
///
/// ```compile_fail
/// use xml::{Boolean, xml};
/// #[xml]
/// struct Bad {
///     #[xr(boolean = Boolean::Text)]
///     #[xr(boolean = Boolean::NonZero)]
///     flag: bool,
/// }
/// ```
///
/// ```compile_fail
/// use xml::{Boolean, xml};
/// #[xml]
/// struct Bad {
///     #[xw(boolean = Boolean::Text, boolean = Boolean::Numeric)]
///     flag: bool,
/// }
/// ```
///
/// ```compile_fail
/// use xml::{Boolean, xml};
/// mod adapter {
///     pub fn encode(b: &bool) -> Result<String, xml::EncodeError> { Ok(b.to_string()) }
///     pub fn decode(s: std::borrow::Cow<'_, str>) -> Result<bool, xml::ValueError> {
///         s.parse().map_err(|_| xml::ValueError::Invalid)
///     }
/// }
/// #[xml]
/// struct Bad { #[xml(with = adapter, boolean = Boolean::Text)] flag: bool }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Boolean {
    /// Accept and emit only `0` and `1`.
    Numeric,

    /// Accept and emit only lowercase `false` and `true`.
    Text,

    /// Accept ASCII decimal integers with an optional sign. Emit `0` or `1`.
    NonZero,
}

impl Boolean {
    #[doc(hidden)]
    #[must_use]
    pub fn spelling(self, value: bool) -> &'static str {
        boolean_text(value, self != Self::Text)
    }

    #[doc(hidden)]
    pub fn parse(self, text: &str) -> Result<bool, ValueError> {
        match (self, text.trim_matches(space)) {
            (Self::Numeric, "0") | (Self::Text, "false") => Ok(false),
            (Self::Numeric, "1") | (Self::Text, "true") => Ok(true),
            (Self::NonZero, number) => {
                let digits = number.strip_prefix(['+', '-']).unwrap_or(number);
                if digits.is_empty() {
                    return Err(ValueError::Invalid);
                }
                let mut nonzero = false;
                for digit in digits.bytes() {
                    if !digit.is_ascii_digit() {
                        return Err(ValueError::Invalid);
                    }
                    nonzero |= digit != b'0';
                }
                Ok(nonzero)
            }
            _ => Err(ValueError::Invalid),
        }
    }
}
