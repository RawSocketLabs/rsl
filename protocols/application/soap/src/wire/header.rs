//! Identify mandatory blocks before decoding even the first service header.
use super::profile;
use crate::{Error, Header, Receiver, SOAP, uri};
use alloc::{borrow::Cow, vec::Vec};
use xml::{
    DecodeError as E, Element, ElementReader, Event, Match, Name, QName, Reader, XmlDecode,
    XmlDecodeValue, XmlElement,
};

const NEXT: &str = "http://www.w3.org/2003/05/soap-envelope/role/next";
const ULTIMATE: &str = "http://www.w3.org/2003/05/soap-envelope/role/ultimateReceiver";

/// Empty set of understood headers for the simple decode path.
pub(crate) enum NoHeader {}

impl XmlElement for NoHeader {
    fn element_name(&self) -> Name<'_> {
        match *self {}
    }

    fn match_name(_: Name<'_>) -> Match {
        Match::None
    }
}

impl<'de> XmlDecode<'de> for NoHeader {
    fn xml_decode(_: &mut ElementReader<'de, '_>) -> Result<Self, E> {
        Err(E::Unexpected)
    }
}

fn flag(block: &Element<'_>, name: &str) -> Result<bool, Error> {
    match block.attribute((SOAP, name)) {
        None => Ok(false),
        Some(value) => bool::decode_value(Cow::Borrowed(value)).map_err(|_| Error::InvalidHeader),
    }
}

//~ implements soap12-part1#procsoapmsgs
fn inspect<H: XmlElement>(
    receiver: &Receiver<'_>,
    block: &Element<'_>,
    position: usize,
    unhandled: &mut Option<QName>,
) -> Result<Option<Header<usize>>, Error> {
    let name = block.name();
    if name.namespace.is_empty() {
        return Err(Error::InvalidHeader);
    }
    if name.namespace == SOAP
        && matches!(name.local, "Upgrade" | "NotUnderstood")
        && block.attribute((SOAP, "encodingStyle")).is_some()
    {
        return Err(Error::UnsupportedEncoding);
    }
    let role = profile::trim(block.attribute((SOAP, "role")).unwrap_or(ULTIMATE));
    let must_understand = flag(block, "mustUnderstand")?;
    let relay = flag(block, "relay")?;
    match role {
        NEXT | ULTIMATE => {}
        uri::NONE => return Ok(None),
        _ if !uri::absolute(role) => return Err(Error::InvalidHeader),
        _ if !receiver.roles.contains(&role) => return Ok(None),
        _ => {}
    }
    if H::match_name(name) != Match::Exact {
        if must_understand && unhandled.is_none() {
            *unhandled = Some(QName::try_from(name).map_err(E::from)?);
        }
        return Ok(None);
    }
    Ok(Some(Header {
        value: position,
        role: role.into(),
        must_understand,
        relay,
    }))
}

// The caller has already identified Envelope/Header. A fresh cursor shares
// their input and stops at </Header>. Never pre-read the potentially large
// Body. Record indices so a skipped block cannot shift another block's role.
fn targets<H: XmlElement>(
    mut prefix: Reader<'_>,
    receiver: &Receiver<'_>,
) -> Result<Vec<Header<usize>>, Error> {
    let mut depth = 0usize;
    let mut position = 0;
    let mut targets = Vec::new();
    let mut unhandled = None;
    while let Some(event) = prefix.next_event().map_err(E::from)? {
        match event {
            Event::Start(start) => {
                if depth == 2 {
                    if let Some(target) = inspect::<H>(receiver, &start, position, &mut unhandled)?
                    {
                        targets.push(target);
                    }
                    position += 1;
                }
                depth += 1;
            }
            Event::End(_) if depth == 2 => {
                return unhandled.map_or(Ok(targets), |name| Err(Error::MustUnderstand(name)));
            }
            Event::End(_) => depth -= 1,
            _ => {}
        }
    }
    Err(Error::InvalidEnvelope)
}

pub(super) fn read<'de, H: XmlElement + XmlDecode<'de>>(
    header: &mut ElementReader<'de, '_>,
    prefix: Reader<'de>,
    receiver: &Receiver<'_>,
) -> Result<Vec<Header<H>>, Error> {
    let targets = targets::<H>(prefix, receiver)?;
    let mut blocks = Vec::with_capacity(targets.len());
    let mut targets = targets.into_iter().peekable();
    let mut position = 0;
    while header
        .next_child(|block| {
            if let Some(target) = targets.next_if(|t| t.value == position) {
                profile::claim_controls(block);
                blocks.push(Header {
                    value: H::xml_decode(block)?,
                    role: target.role,
                    must_understand: target.must_understand,
                    relay: target.relay,
                });
            } else {
                block.skip()?;
            }
            Ok(())
        })?
        .is_some()
    {
        position += 1;
    }
    Ok(blocks)
}
