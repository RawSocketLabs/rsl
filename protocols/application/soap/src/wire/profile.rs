//! SOAP restrictions that also apply inside otherwise opaque XML content.
use crate::{Error, SOAP};
use xml::{DecodeError as E, ElementReader, Event, Limits, Name, Reader};

const LITERAL: &str = "http://www.w3.org/2003/05/soap-envelope/encoding/none";

pub(crate) fn trim(s: &str) -> &str {
    s.trim_matches([' ', '\t', '\n', '\r'])
}

// These attributes belong to this layer. They must not make a strict
// application model reject an otherwise recognized block or response.
pub(super) fn claim_controls(entry: &mut ElementReader<'_, '_>) {
    entry.claim_attributes(|name| {
        name.namespace == SOAP
            && matches!(
                name.local,
                "mustUnderstand" | "role" | "relay" | "encodingStyle"
            )
    });
}

pub(super) fn text(wire: &[u8], limits: Limits) -> Result<&str, Error> {
    let xml = |kind, offset| Error::Xml(E::Xml(xml::Error { kind, offset }));
    if wire.len() > limits.bytes {
        return Err(xml(xml::ErrorKind::Limit, 0));
    }
    core::str::from_utf8(wire).map_err(|e| xml(xml::ErrorKind::Character, e.valid_up_to()))
}

//~ implements soap12-part1#soapencattr
pub(super) fn check(text: &str, mut reader: Reader<'_>) -> Result<(), Error> {
    // This input has already passed XML validation. An XML declaration
    // is not a PI. Treat matching text in CDATA and comments as data.
    let mut rest = text.strip_prefix('\u{feff}').unwrap_or(text);
    if rest
        .strip_prefix("<?xml")
        .is_some_and(|r| r.starts_with([' ', '\t', '\n', '\r']))
    {
        rest = rest.split_once("?>").map_or(rest, |(_, suffix)| suffix);
    }
    let rest = trim(rest);
    if rest.starts_with("<!--") || rest.ends_with("-->") {
        return Err(Error::InvalidEnvelope);
    }
    let possible_pi = rest.contains("<?");
    if !possible_pi && !rest.contains(":encodingStyle") {
        return Ok(());
    }

    // Every qualified attribute requires a literal prefix separator.
    // Comments, CDATA and foreign names can only overestimate this count.
    // Stop once all candidates are accounted for unless a PI is possible.
    let mut remaining = rest.matches(":encodingStyle").count();

    // Track the depth of the application subtree that can carry an
    // encodingStyle. A nested element named Fault or Detail does not reset it.
    let mut depth = 0;
    let mut body = false;
    let mut detail = false;
    let mut content = None;
    while let Some(event) = reader.next_event().map_err(E::from)? {
        match event {
            Event::ProcessingInstruction(_) => return Err(Error::InvalidEnvelope),
            Event::Start(start) => {
                depth += 1;
                match depth {
                    2 => body = start.name() == Name::new(SOAP, "Body"),
                    3 if !body || start.name() != Name::new(SOAP, "Fault") => content = Some(depth),
                    4 if content.is_none() => detail = start.name() == Name::new(SOAP, "Detail"),
                    5 if detail => content = Some(depth),
                    _ => {}
                }
                if let Some(style) = start.attribute((SOAP, "encodingStyle")) {
                    if content.is_none() || trim(style) != LITERAL {
                        return Err(Error::UnsupportedEncoding);
                    }
                    remaining -= 1;
                    if remaining == 0 && !possible_pi {
                        break;
                    }
                }
            }
            Event::End(_) => {
                if content == Some(depth) {
                    content = None;
                }
                depth -= 1;
            }
            _ => {}
        }
    }
    Ok(())
}
