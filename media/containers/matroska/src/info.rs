//! What a file says about itself as a whole.

use alloc::string::String;
use alloc::vec::Vec;

use crate::ebml::{Field, Notes};
use crate::{Element, Error, ErrorKind, Id};

/// The EBML header: what kind of file this is.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Header {
    /// `matroska` or `webm`.
    pub doc_type: String,

    /// Matroska version the file was written to.
    pub version: u64,

    /// Oldest Matroska version whose readers can play it.
    pub read_version: u64,

    /// Where the element is.
    pub element: Element,

    /// Elements inside it that this crate does not interpret.
    pub other: Vec<Element>,
}

impl Header {
    /// The newest version this crate reads: the one RFC 9559 defines.
    pub(crate) const NEWEST: u64 = 4;

    pub(crate) fn read(ebml: &Field<'_>, notes: &mut Notes) -> Result<Self, Error> {
        let (mut doc_type, mut version, mut read_version) = (None, None, None);
        let mut ebml_version = None;
        for child in ebml.children() {
            let child = child?;
            match child.id() {
                Id::DOC_TYPE => child.fill(&mut doc_type, Field::text)?,
                Id::DOC_TYPE_VERSION => child.fill_unless_empty(&mut version, Field::nonzero)?,
                Id::DOC_TYPE_READ_VERSION => {
                    child.fill_unless_empty(&mut read_version, Field::nonzero)?;
                }
                Id::EBML_READ_VERSION => {
                    child.fill_unless_empty(&mut ebml_version, Field::nonzero)?;
                }
                _ => notes.other(child.element),
            }
        }
        let doc_type = doc_type.ok_or(ebml.element.error(ErrorKind::Missing(Id::DOC_TYPE)))?;
        let read_version = read_version.unwrap_or(1);
        let too_new = [(ebml_version.unwrap_or(1), 1), (read_version, Self::NEWEST)]
            .into_iter()
            .find(|(needed, known)| needed > known);
        if !matches!(doc_type.as_str(), "matroska" | "webm") {
            return Err(ebml.element.error(ErrorKind::DocType(doc_type)));
        }
        if let Some((needed, _)) = too_new {
            return Err(ebml.element.error(ErrorKind::Version(needed)));
        }
        Ok(Self {
            doc_type,
            version: version.unwrap_or(1),
            read_version,
            element: ebml.element.clone(),
            other: notes.take_other(),
        })
    }
}

/// Where the Segment's contents are. Positions stored in `SeekHead` and `Cues` count from the start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Segment {
    /// Offset of its first element.
    pub start: u64,

    /// Where it ends, or `None` if its size was left open, as in a live stream.
    pub end: Option<u64>,
}

/// The Segment's Info element.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct Info {
    /// Nanoseconds in one Segment Tick, the unit block and Cluster times are stored in.
    pub timestamp_scale: u32,

    /// Length of the file in Segment Ticks, if it says.
    pub duration: Option<f64>,

    /// Name of the whole file.
    pub title: Option<String>,

    /// Library that wrote the file.
    pub muxing_app: Option<String>,

    /// Program that wrote the file.
    pub writing_app: Option<String>,

    /// Where the element is.
    pub element: Element,

    /// Elements inside it that this crate does not interpret.
    pub other: Vec<Element>,
}

impl Info {
    /// A bad time scale would make every time wrong, so that is an error. Other faults go in
    /// `notes`.
    pub(crate) fn read(info: &Field<'_>, notes: &mut Notes) -> Result<Self, Error> {
        let (mut scale, mut duration, mut title) = (None, None, None);
        let (mut muxing_app, mut writing_app) = (None, None);
        for child in info.children() {
            let child = child?;
            match child.id() {
                Id::TIMESTAMP_SCALE => child.fill_unless_empty(&mut scale, Field::nonzero_u32)?,
                Id::DURATION => notes.fill(&child, &mut duration, Field::positive),
                Id::TITLE => notes.fill(&child, &mut title, Field::text),
                Id::MUXING_APP => notes.fill(&child, &mut muxing_app, Field::text),
                Id::WRITING_APP => notes.fill(&child, &mut writing_app, Field::text),
                _ => notes.other(child.element),
            }
        }
        Ok(Self {
            timestamp_scale: scale.unwrap_or(1_000_000),
            duration,
            title,
            muxing_app,
            writing_app,
            element: info.element.clone(),
            other: notes.take_other(),
        })
    }
}
