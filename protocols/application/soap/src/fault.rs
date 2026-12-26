//! Fault parsing keeps the `QName` scope of every individual Value.
use crate::{SOAP, uri, wire::profile};
use alloc::{string::String, vec::Vec};
use xml::{DecodeError as E, ElementReader, Limits, Name, QName, Reader, Writer};

const LANG: (&str, &str) = ("http://www.w3.org/XML/1998/namespace", "lang");
const MAX_SUBCODES: usize = 32;

/// The five high-level SOAP 1.2 fault codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultCode {
    /// The sender used a different envelope version.
    VersionMismatch,

    /// A mandatory header was not understood.
    MustUnderstand,

    /// The receiver did not understand the data encoding.
    DataEncodingUnknown,

    /// The sender's message needs correction.
    Sender,

    /// A failure occurred while processing the message at the receiver.
    Receiver,
}

/// A human-readable explanation in one language. Dispatch by [`Fault::code`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    /// This Text element's own `xml:lang`. An explicit empty string
    /// cancels an inherited language.
    pub lang: String,

    /// Decoded character data, preserving whitespace.
    pub text: String,
}

/// A remote SOAP 1.2 fault, independent of the requested service response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    /// Standard outer code in the SOAP namespace.
    pub code: FaultCode,

    /// Up to 32 expanded subcodes, outermost first.
    pub subcodes: Vec<QName>,

    /// One or more explanations, in wire order.
    pub reasons: Vec<Reason>,

    /// URI identifying the node that raised the fault.
    pub node: Option<String>,

    /// Role the faulting node was acting in.
    pub role: Option<String>,

    /// Self-contained UTF-8 Detail element, including inherited namespace
    /// bindings. This preserves markup for inspection, not byte identity.
    pub detail: Option<Vec<u8>>,
}

fn expect(entry: &ElementReader<'_, '_>, local: &str) -> Result<(), E> {
    if entry.name() == Name::new(SOAP, local) {
        Ok(())
    } else {
        Err(E::Unexpected)
    }
}

fn code(entry: &mut ElementReader<'_, '_>, subcodes: &mut Vec<QName>) -> Result<FaultCode, E> {
    expect(entry, "Code")?;
    let value = entry.value::<QName>((SOAP, "Value"))?;
    if value.name().namespace != SOAP {
        return Err(E::Unexpected);
    }
    let code = match value.name().local {
        "VersionMismatch" => FaultCode::VersionMismatch,
        "MustUnderstand" => FaultCode::MustUnderstand,
        "DataEncodingUnknown" => FaultCode::DataEncodingUnknown,
        "Sender" => FaultCode::Sender,
        "Receiver" => FaultCode::Receiver,
        _ => return Err(E::Unexpected),
    };
    entry.next_child(|child| subcode(child, subcodes))?;
    Ok(code)
}

fn subcode(entry: &mut ElementReader<'_, '_>, subcodes: &mut Vec<QName>) -> Result<(), E> {
    if subcodes.len() == MAX_SUBCODES {
        return Err(E::InvalidLimits);
    }
    expect(entry, "Subcode")?;
    subcodes.push(entry.value((SOAP, "Value"))?);
    entry.next_child(|child| subcode(child, subcodes))?;
    Ok(())
}

// The XML namespace schema permits xs:language or an explicit empty
// string. Missing xml:lang and whitespace-only strings are both invalid.
fn language(value: &str) -> Result<&str, E> {
    if value.is_empty() {
        return Ok(value);
    }
    let tag = profile::trim(value);
    for (index, part) in tag.split('-').enumerate() {
        if !(1..=8).contains(&part.len())
            || !part
                .bytes()
                .all(|c| c.is_ascii_alphabetic() || (index != 0 && c.is_ascii_digit()))
        {
            return Err(E::Unexpected);
        }
    }
    Ok(tag)
}

fn reasons(entry: &mut ElementReader<'_, '_>) -> Result<Vec<Reason>, E> {
    expect(entry, "Reason")?;
    let mut reasons = Vec::new();
    while let Some(reason) = entry.next_child(|child| {
        expect(child, "Text")?;
        let lang = child.attribute::<alloc::borrow::Cow<'_, str>>(LANG)?;
        Ok(Reason {
            lang: language(&lang)?.into(),
            text: child.text()?,
        })
    })? {
        reasons.push(reason);
    }
    if reasons.is_empty() {
        return Err(E::Missing);
    }
    Ok(reasons)
}

fn identifier(entry: &mut ElementReader<'_, '_>) -> Result<String, E> {
    let text: alloc::borrow::Cow<'_, str> = entry.text()?;
    let uri = profile::trim(&text);
    if !uri::absolute(uri) || (entry.name().local == "Role" && uri == uri::NONE) {
        return Err(E::Unexpected);
    }
    Ok(uri.into())
}

fn detail(entry: &mut ElementReader<'_, '_>, limits: Limits) -> Result<Vec<u8>, E> {
    let raw = entry.raw_element()?;
    let mut bytes = Vec::new();
    let mut writer = Writer::new(&mut bytes);
    writer
        .element(raw.name(), &raw)
        .map_err(|_| E::Unexpected)?;
    writer.finish()?;

    // Detail itself permits whitespace and entries. Mixed content inside
    // each application entry is opaque. Check the detached size as well.
    Reader::with_limits(&bytes, limits).visit_root(|root| {
        while root
            .next_child(|child| {
                child.skip()?;
                Ok(())
            })?
            .is_some()
        {}
        Ok(())
    })?;
    Ok(bytes)
}

//~ models soap12-part1#soapfault
pub(super) fn read(entry: &mut ElementReader<'_, '_>, limits: Limits) -> Result<Fault, E> {
    let mut subcodes = Vec::new();
    let code = entry
        .next_child(|child| code(child, &mut subcodes))?
        .ok_or(E::Missing)?;
    let reasons = entry.next_child(reasons)?.ok_or(E::Missing)?;
    let mut fault = Fault {
        code,
        subcodes,
        reasons,
        node: None,
        role: None,
        detail: None,
    };
    while entry
        .next_child(|child| {
            if child.name().namespace != SOAP || fault.detail.is_some() {
                return Err(E::Unexpected);
            }
            match child.name().local {
                "Node" if fault.node.is_none() && fault.role.is_none() => {
                    fault.node = Some(identifier(child)?);
                }
                "Role" if fault.role.is_none() => fault.role = Some(identifier(child)?),
                "Detail" => fault.detail = Some(detail(child, limits)?),
                _ => return Err(E::Unexpected),
            }
            Ok(())
        })?
        .is_some()
    {}
    Ok(fault)
}
