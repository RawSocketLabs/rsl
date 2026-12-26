//! Bootstrap the SOAP profile without detaching XML subtrees from their namespace scopes.
mod header;
pub(super) mod profile;

use crate::{Error, Header, Receiver, Reply, SOAP, fault};
use xml::{
    DecodeError as E, ElementReader, Limits, Match, Name, QName, Reader, XmlDecode, XmlElement,
};

pub(super) use header::NoHeader;

pub(super) fn receive<'de, T, H>(
    receiver: &Receiver<'_>,
    wire: &'de [u8],
    check: impl FnOnce(&[Header<H>]) -> Result<(), &'static str>,
) -> Result<Reply<T>, Error>
where
    T: XmlElement + XmlDecode<'de>,
    H: XmlElement + XmlDecode<'de>,
{
    let text = profile::text(wire, receiver.limits)?;
    let reader = Reader::from_text_with_limits(text, receiver.limits);
    let mut failure = None;
    let result = reader
        .clone()
        .visit_root(|root| envelope(root, &reader, receiver, check).map_err(abort(&mut failure)));
    let reply = result.map_err(|e| failure.unwrap_or(Error::Xml(e)))?;
    profile::check(text, reader)?;
    Ok(reply)
}

// XML callbacks use DecodeError to abort the enclosing scope. Retain the
// more specific protocol failure at the boundary, without retrying or
// draining a body that has already been rejected.
fn abort(slot: &mut Option<Error>) -> impl FnOnce(Error) -> E + '_ {
    |error| {
        *slot = Some(error);
        E::Unexpected
    }
}

fn child<'de, T>(
    element: &mut ElementReader<'de, '_>,
    visit: impl FnOnce(&mut ElementReader<'de, '_>) -> Result<T, Error>,
) -> Result<Option<T>, Error> {
    let mut failure = None;
    let result = element.next_child(|entry| visit(entry).map_err(abort(&mut failure)));
    result.map_err(|e| failure.unwrap_or(Error::Xml(e)))
}

fn container(element: &ElementReader<'_, '_>) -> Result<(), Error> {
    for attr in element.attributes() {
        let name = attr.tag.name();
        if name == Name::new(SOAP, "encodingStyle") {
            return Err(Error::UnsupportedEncoding);
        }
        if name.namespace.is_empty() {
            return Err(Error::InvalidEnvelope);
        }
    }
    Ok(())
}

//~ models soap12-part1#soapenvelope
fn envelope<'de, T, H>(
    root: &mut ElementReader<'de, '_>,
    prefix: &Reader<'de>,
    receiver: &Receiver<'_>,
    check: impl FnOnce(&[Header<H>]) -> Result<(), &'static str>,
) -> Result<Reply<T>, Error>
where
    T: XmlElement + XmlDecode<'de>,
    H: XmlElement + XmlDecode<'de>,
{
    if root.name().local != "Envelope" {
        return Err(Error::InvalidEnvelope);
    }
    if root.name().namespace != SOAP {
        return Err(Error::VersionMismatch);
    }
    container(root)?;

    // Hand the check to the first child only. A Header is optional and the
    // same check must run against an empty set if Body comes first.
    let first = child(root, |entry| {
        container(entry)?;
        if entry.name() == Name::new(SOAP, "Header") {
            let blocks = header::read(entry, prefix.clone(), receiver)?;
            check(&blocks).map_err(Error::Header)?;
            Ok(None)
        } else if entry.name() == Name::new(SOAP, "Body") {
            check(&[]).map_err(Error::Header)?;
            body(entry, receiver.limits).map(Some)
        } else {
            Err(Error::InvalidEnvelope)
        }
    })?
    .ok_or(Error::InvalidEnvelope)?;

    let reply = match first {
        Some(reply) => reply,
        None => child(root, |entry| {
            if entry.name() != Name::new(SOAP, "Body") {
                return Err(Error::InvalidEnvelope);
            }
            container(entry)?;
            body(entry, receiver.limits)
        })?
        .ok_or(Error::InvalidEnvelope)?,
    };
    child(root, |_| Err::<(), _>(Error::InvalidEnvelope))?;
    Ok(reply)
}

//~ rejects soap12-part1#soapbody reason="The service contract requires one explicit response or a fault."
fn body<'de, T: XmlElement + XmlDecode<'de>>(
    body: &mut ElementReader<'de, '_>,
    limits: Limits,
) -> Result<Reply<T>, Error> {
    let reply = child(body, |entry| {
        let name = entry.name();
        if name == Name::new(SOAP, "Fault") {
            return fault::read(entry, limits)
                .map(Reply::Fault)
                .map_err(Error::InvalidFault);
        }
        if name.namespace == SOAP || T::match_name(name) != Match::Exact {
            return Err(Error::UnexpectedResponse(
                QName::try_from(name).map_err(E::from)?,
            ));
        }
        profile::claim_controls(entry);
        Ok(Reply::Success(T::xml_decode(entry)?))
    })?
    .ok_or(Error::InvalidBody)?;
    child(body, |_| Err::<(), _>(Error::InvalidBody))?;
    Ok(reply)
}
